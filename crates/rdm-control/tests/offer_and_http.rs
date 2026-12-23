//! Tests for Item 1 (ping features, catch_settings), Item 4 (headers,
//! cross-origin cookie/auth protection, final_url, compressed, HTML attachment,
//! single-use link no needless probe, POST with body & resume/refusal), and
//! Item 5 (`find_link_target` safety, F-23).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rdm_core::{AddRequest, DownloadId, Engine, ProxyConfig, Settings, Status};
use rdm_ipc::{CatchSettingsPatch, Item, Outcome, Request, RequestBody, Source, reason};

struct TestHost;
impl rdm_control::Host for TestHost {
    fn quit(&self) {}
}

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "rdm-ctrl-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn start_engine(root: &std::path::Path) -> Engine {
    let e = Engine::start(root.join("data")).unwrap();
    e.update_settings(Settings {
        download_dir: root.join("dl"),
        proxy: ProxyConfig::None,
        smart_route: false,
        retry_delay_ms: 50,
        ..Settings::default()
    })
    .unwrap();
    e
}

fn pipe_name(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    if cfg!(windows) {
        PathBuf::from(format!(r"\\.\pipe\rdm-ctrl-test-{tag}-{}-{n}", std::process::id()))
    } else {
        std::env::temp_dir().join(format!("rdm-ctrl-test-{tag}-{}-{n}.sock", std::process::id()))
    }
}

async fn wait_done(e: &Engine, id: DownloadId) -> rdm_core::DownloadInfo {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let i = e.get(id).unwrap();
        if matches!(i.status, Status::Completed | Status::Failed) {
            return i;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out: {i:#?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[derive(Debug, Clone)]
struct ReqLog {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_http_request(s: &mut std::net::TcpStream) -> Option<ReqLog> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = s.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split(' ');
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = Vec::new();
    let mut content_len = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if k == "content-length" {
                content_len = v.parse().unwrap_or(0);
            }
            headers.push((k, v));
        }
    }
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_len {
        let n = s.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    Some(ReqLog { method, path, headers, body })
}

fn hdr<'a>(req: &'a ReqLog, name: &str) -> Option<&'a str> {
    req.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn custom_headers_forwarded_and_cross_origin_credentials_never_leaked() {
    let root = temp_dir("hdrs");
    let e = start_engine(&root);

    // Server B (different port = different origin): serves HLS segment and redirect target.
    let b_logs: Arc<Mutex<Vec<ReqLog>>> = Arc::new(Mutex::new(vec![]));
    let l_b = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr_b = l_b.local_addr().unwrap();
    {
        let logs = b_logs.clone();
        std::thread::spawn(move || {
            for s in l_b.incoming() {
                let Ok(mut s) = s else { break };
                let Some(req) = read_http_request(&mut s) else { continue };
                logs.lock().unwrap().push(req);
                let body = b"SEGMENT_PAYLOAD_OK";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.write_all(body);
            }
        });
    }

    // Server A (origin): requires X-Custom, Client-ID, Sec-Fetch-Mode, Referer, Cookie, Authorization.
    // Serves both a redirect to Server B and an HLS playlist pointing to Server B.
    let a_logs: Arc<Mutex<Vec<ReqLog>>> = Arc::new(Mutex::new(vec![]));
    let l_a = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr_a = l_a.local_addr().unwrap();
    {
        let logs = a_logs.clone();
        std::thread::spawn(move || {
            for s in l_a.incoming() {
                let Ok(mut s) = s else { break };
                let Some(req) = read_http_request(&mut s) else { continue };
                logs.lock().unwrap().push(req.clone());
                if hdr(&req, "referer") != Some("https://page.example/watch")
                    || hdr(&req, "x-playback-session") != Some("sess-99")
                    || hdr(&req, "client-id") != Some("cid-42")
                    || hdr(&req, "sec-fetch-mode") != Some("cors")
                    || hdr(&req, "cookie") != Some("sid=secret")
                    || hdr(&req, "authorization") != Some("Bearer tok")
                {
                    let _ = s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                if req.path == "/master.m3u8" {
                    let m = format!("#EXTM3U\n#EXTINF:2,\nhttp://{addr_b}/seg0.ts\n#EXT-X-ENDLIST\n");
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        m.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.write_all(m.as_bytes());
                } else {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr_b}/final.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });
    }

    let headers = vec![
        ("Cookie".into(), "sid=secret".into()),
        ("Authorization".into(), "Bearer tok".into()),
        ("X-Playback-Session".into(), "sess-99".into()),
        ("Client-ID".into(), "cid-42".into()),
        ("Sec-Fetch-Mode".into(), "cors".into()),
    ];

    // 1) HLS manifest on Server A -> segment on Server B (different origin):
    // Server A receives all headers (incl. custom + Cookie + Auth); Server B gets NO Cookie/Auth!
    let id1 = e.add(AddRequest {
        referrer: Some("https://page.example/watch".into()),
        headers: headers.clone(),
        ..AddRequest::new(format!("http://{addr_a}/master.m3u8"))
    }).unwrap();
    let i1 = wait_done(&e, id1).await;
    assert_eq!(i1.status, Status::Completed, "{:?}", i1.error);
    assert_eq!(std::fs::read(i1.path.unwrap()).unwrap(), b"SEGMENT_PAYLOAD_OK");

    // 2) Cross-origin 302 redirect from Server A -> Server B:
    let id2 = e.add(AddRequest {
        referrer: Some("https://page.example/watch".into()),
        headers,
        ..AddRequest::new(format!("http://{addr_a}/go.bin"))
    }).unwrap();
    let i2 = wait_done(&e, id2).await;
    assert_eq!(i2.status, Status::Completed, "{:?}", i2.error);

    let b = b_logs.lock().unwrap();
    assert!(b.len() >= 2);
    for r in b.iter() {
        assert!(hdr(r, "cookie").is_none(), "LEAKED Cookie to cross-origin server: {r:?}");
        assert!(hdr(r, "authorization").is_none(), "LEAKED Authorization to cross-origin server: {r:?}");
    }
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offer_handles_single_use_final_url_compressed_html_attachment_and_post() {
    let root = temp_dir("offers");
    let e = start_engine(&root);
    let ep = pipe_name("offers");
    let host: Arc<dyn rdm_control::Host> = Arc::new(TestHost);
    let e_srv = e.clone();
    let ep_srv = ep.clone();
    tokio::spawn(async move {
        let _ = rdm_control::serve(e_srv, host, &ep_srv).await;
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let once_hits = Arc::new(AtomicUsize::new(0));
    let post_hits = Arc::new(AtomicUsize::new(0));
    let post_logs: Arc<Mutex<Vec<ReqLog>>> = Arc::new(Mutex::new(vec![]));
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    {
        let once_hits = once_hits.clone();
        let post_hits = post_hits.clone();
        let post_logs = post_logs.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let Some(req) = read_http_request(&mut s) else { continue };
                match req.path.as_str() {
                    // Single-use signed link: only works ONCE!
                    "/once" => {
                        let n = once_hits.fetch_add(1, Ordering::SeqCst);
                        if n > 0 {
                            let _ = s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        } else {
                            let body = b"ONE_TIME_TOKEN_FILE_DATA";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"once.bin\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = s.write_all(resp.as_bytes());
                            let _ = s.write_all(body);
                        }
                    }
                    // HTML export with Content-Disposition: attachment
                    "/export" => {
                        let body = b"<html><body><h1>Quarterly Report</h1></body></html>";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Disposition: attachment; filename=\"report.html\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes());
                        let _ = s.write_all(body);
                    }
                    // Uncompressed 2000-byte body (browser saw 500 compressed bytes)
                    "/gzipped" => {
                        let body = vec![b'A'; 2000];
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes());
                        let _ = s.write_all(&body);
                    }
                    // POST download (no Range support): returns body echoing posted payload
                    "/post-dl" => {
                        post_hits.fetch_add(1, Ordering::SeqCst);
                        post_logs.lock().unwrap().push(req.clone());
                        if req.method != "POST" || req.body != b"report=q4&fmt=csv" {
                            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        } else {
                            let body = b"col1,col2\n1,2\n3,4\n";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Disposition: attachment; filename=\"q4.csv\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = s.write_all(resp.as_bytes());
                            let _ = s.write_all(body);
                        }
                    }
                    // POST download that breaks off mid-stream (no Range support)
                    "/post-drop" => {
                        let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(resp.as_bytes());
                        let _ = s.write_all(&vec![b'X'; 4096]);
                        // Drop socket early!
                    }
                    _ => {
                        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
    }

    let call = |req: Request| {
        let ep = ep.clone();
        tokio::task::spawn_blocking(move || rdm_ipc::call_at(&ep, &req).unwrap())
    };

    // 1) Ping advertises version, protocol, and all features.
    let pong = call(Request::Ping).await.unwrap();
    let d = pong.data.unwrap();
    assert_eq!(d["protocol"], 1);
    assert!(d["features"].as_array().unwrap().iter().any(|f| f == "post"));
    assert!(d["features"].as_array().unwrap().iter().any(|f| f == "catch_settings"));

    // 2) CatchSettings round-trip.
    let cs = call(Request::CatchSettings {
        set: Some(CatchSettingsPatch { min_size_mb: Some(3.5), exclude_sites: Some("example.org".into()), ..Default::default() }),
    }).await.unwrap();
    assert_eq!(cs.data.as_ref().unwrap()["min_size_mb"], 3.5);
    assert_eq!(cs.data.as_ref().unwrap()["exclude_sites"], "example.org");

    // 3) Single-use link + final_url: original url is /dead (404), final_url is /once (works only once!).
    let r_once = call(Request::Offer {
        item: Item {
            url: format!("http://{addr}/dead"),
            final_url: Some(format!("http://{addr}/once")),
            file_name: Some("once.bin".into()),
            disposition: true,
            ..Default::default()
        },
        size: Some(24),
        mime: Some("application/octet-stream".into()),
        ask: false,
        source: Source::Download,
        wait_ms: None,
    }).await.unwrap();
    assert!(r_once.is_taken(), "{r_once:?}");
    let i_once = wait_done(&e, DownloadId(r_once.ids[0])).await;
    assert_eq!(i_once.status, Status::Completed, "{:?}", i_once.error);
    assert_eq!(once_hits.load(Ordering::SeqCst), 1, "single-use link must only be hit ONCE");

    // 4) HTML attachment (text/html + disposition: true) is accepted & saved!
    let r_html = call(Request::Offer {
        item: Item {
            url: format!("http://{addr}/export"),
            mime: Some("text/html".into()),
            disposition: true,
            ..Default::default()
        },
        size: None,
        mime: Some("text/html".into()),
        ask: false,
        source: Source::Link,
        wait_ms: None,
    }).await.unwrap();
    assert!(r_html.is_taken(), "{r_html:?}");
    let i_html = wait_done(&e, DownloadId(r_html.ids[0])).await;
    assert_eq!(i_html.status, Status::Completed, "{:?}", i_html.error);

    // 5) Compressed response (browser saw 500 bytes, RDM gets 2000 uncompressed) -> no MISMATCH!
    let r_gz = call(Request::Offer {
        item: Item {
            url: format!("http://{addr}/gzipped"),
            compressed: true,
            ..Default::default()
        },
        size: Some(500),
        mime: Some("text/plain".into()),
        ask: false,
        source: Source::Link,
        wait_ms: None,
    }).await.unwrap();
    assert!(r_gz.is_taken(), "{r_gz:?}");
    let i_gz = wait_done(&e, DownloadId(r_gz.ids[0])).await;
    assert_eq!(i_gz.status, Status::Completed, "{:?}", i_gz.error);
    assert_eq!(std::fs::read(i_gz.path.unwrap()).unwrap().len(), 2000);

    // 6) POST download with form body -> hits /post-dl ONCE with POST + body!
    let r_post = call(Request::Offer {
        item: Item {
            url: format!("http://{addr}/post-dl"),
            method: "POST".into(),
            has_body: true,
            body: Some(RequestBody::Form {
                fields: vec![("report".into(), "q4".into()), ("fmt".into(), "csv".into())],
            }),
            file_name: Some("q4.csv".into()),
            ..Default::default()
        },
        size: None,
        mime: Some("text/csv".into()),
        ask: false,
        source: Source::Download,
        wait_ms: None,
    }).await.unwrap();
    assert!(r_post.is_taken(), "{r_post:?}");
    let i_post = wait_done(&e, DownloadId(r_post.ids[0])).await;
    assert_eq!(i_post.status, Status::Completed, "{:?}", i_post.error);
    assert_eq!(std::fs::read(i_post.path.unwrap()).unwrap(), b"col1,col2\n1,2\n3,4\n");
    assert_eq!(post_hits.load(Ordering::SeqCst), 1, "POST must not be probed twice");

    // 7) Non-resumable POST that drops and is resumed gives an honest refusal instead of repeating blindly.
    let id_drop = e.add(AddRequest {
        method: "POST".into(),
        body: Some(b"a=1".to_vec()),
        content_type: Some("application/x-www-form-urlencoded".into()),
        ..AddRequest::new(format!("http://{addr}/post-drop"))
    }).unwrap();
    // Wait until it starts and fails from drop, then pause/resume -> honest message.
    let i_drop = wait_done(&e, id_drop).await;
    assert_eq!(i_drop.status, Status::Failed);
    e.resume(id_drop).unwrap();
    let i_drop2 = wait_done(&e, id_drop).await;
    assert_eq!(i_drop2.status, Status::Failed);
    let msg = i_drop2.error.unwrap_or_default().to_lowercase();
    assert!(msg.contains("post") && msg.contains("resume"), "expected honest POST non-resumable message, got: {msg}");

    // 8) Turning catch.on = false declines Download offers with reason::DISABLED.
    let _ = call(Request::CatchSettings {
        set: Some(CatchSettingsPatch { on: Some(false), ..Default::default() }),
    }).await.unwrap();
    let r_off = call(Request::Offer {
        item: Item { url: format!("http://{addr}/gzipped"), ..Default::default() },
        size: None,
        mime: None,
        ask: false,
        source: Source::Download,
        wait_ms: None,
    }).await.unwrap();
    assert_eq!((r_off.outcome, r_off.reason.as_deref()), (Some(Outcome::Declined), Some(reason::DISABLED)));

    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn find_link_target_never_hijacks_unrelated_downloads() {
    let root = temp_dir("f23");
    let e = start_engine(&root);

    // Server serving a 500 KB file slowly so we can pause it after it starts.
    let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr1 = l1.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l1.incoming() {
            let Ok(mut s) = s else { break };
            let _ = read_http_request(&mut s);
            let resp = "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes 0-524287/524288\r\nContent-Length: 524288\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n";
            let _ = s.write_all(resp.as_bytes());
            for _ in 0..32 {
                if s.write_all(&[0u8; 16384]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        }
    });

    let id = e.add(AddRequest {
        file_name: Some("setup.exe".into()),
        ..AddRequest::new(format!("http://{addr1}/setup.exe"))
    }).unwrap();
    // Wait until started and total known, then pause.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let i = e.get(id).unwrap();
        if i.total == Some(524_288) && i.downloaded > 0 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    e.pause(id).unwrap();
    loop {
        if e.get(id).unwrap().status == Status::Paused {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // F-23 #1: Unknown size (None) must NEVER match!
    assert_eq!(e.find_link_target("setup.exe", None), None);
    assert_eq!(e.find_link_target_for(&format!("http://{addr1}/setup.exe"), "setup.exe", None, None), None);

    // F-23 #2: Different host with SAME filename and SAME size must NEVER hijack a paused download!
    assert_eq!(
        e.find_link_target_for("https://other-site.example/setup.exe", "setup.exe", Some(524_288), None),
        None
    );

    // F-23 #3: Same host + same filename + same exact size DOES match!
    assert_eq!(
        e.find_link_target_for(&format!("http://{addr1}/new-token/setup.exe"), "setup.exe", Some(524_288), None),
        Some(id)
    );

    e.shutdown().await;
}
