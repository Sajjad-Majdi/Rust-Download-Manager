//! HLS against a local server: master playlist, AES-128 pieces, fMP4 with
//! byte ranges, pause and resume, live streams refused.
mod common;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{done, engine, temp_dir, wait_for};
use rdm_core::{AddRequest, Status};

/// Path -> bytes, with Range support and a delay per answer.
struct Site {
    files: Mutex<HashMap<String, Vec<u8>>>,
    delay_ms: u64,
    hits: Mutex<Vec<String>>,
    served: AtomicUsize,
}

fn serve(site: Arc<Site>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let site = site.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                let mut req = vec![];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let path = text.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
                let range = text.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    (k.trim().eq_ignore_ascii_case("range")).then(|| v.trim().to_string())
                });
                site.hits.lock().unwrap().push(path.clone());
                std::thread::sleep(Duration::from_millis(site.delay_ms));
                let Some(body) = site.files.lock().unwrap().get(&path).cloned() else {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                };
                let ctype = if path.ends_with(".m3u8") { "application/vnd.apple.mpegurl" } else { "application/octet-stream" };
                let (status, part, extra) = match range.as_deref().and_then(|r| r.strip_prefix("bytes=")) {
                    Some(spec) => {
                        let (a, b) = spec.split_once('-').unwrap_or((spec, ""));
                        let a: usize = a.parse().unwrap_or(0).min(body.len());
                        let b: usize = b.parse::<usize>().map(|b| (b + 1).min(body.len())).unwrap_or(body.len());
                        ("206 Partial Content", body[a..b].to_vec(), format!("Content-Range: bytes {a}-{}/{}\r\n", b.max(1) - 1, body.len()))
                    }
                    None => ("200 OK", body, String::new()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                    part.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&part);
                site.served.fetch_add(1, Ordering::Relaxed);
            });
        }
    });
    format!("http://{addr}")
}

fn piece(i: usize) -> Vec<u8> {
    (0..65_536).map(|j| ((i * 31 + j * 7) % 251) as u8).collect()
}

/// 24 TS pieces from sequence 5; pieces 8.. are AES-128 encrypted (IV from
/// the sequence number). Returns the files and the joined plain video.
fn ts_stream(live: bool) -> (HashMap<String, Vec<u8>>, Vec<u8>) {
    let key: [u8; 16] = *b"0123456789abcdef";
    let mut files = HashMap::new();
    let mut plain = vec![];
    let mut media = String::from("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:5\n");
    for i in 0..24 {
        if i == 8 {
            media += "#EXT-X-KEY:METHOD=AES-128,URI=\"../keys/k.bin\"\n";
        }
        media += &format!("#EXTINF:4.0,\nseg{i}.ts\n");
        let p = piece(i);
        plain.extend_from_slice(&p);
        let body = if i >= 8 {
            let mut iv = [0u8; 16];
            iv[8..].copy_from_slice(&((5 + i) as u64).to_be_bytes());
            rdm_core::testing::aes128_cbc_encrypt(&key, &iv, &p)
        } else {
            p
        };
        files.insert(format!("/v/high/seg{i}.ts"), body);
    }
    if !live {
        media += "#EXT-X-ENDLIST\n";
    }
    files.insert("/v/keys/k.bin".into(), key.to_vec());
    files.insert("/v/high/index.m3u8".into(), media.into_bytes());
    files.insert("/v/low/index.m3u8".into(), b"#EXTM3U\n#EXTINF:4,\nnope.ts\n#EXT-X-ENDLIST\n".to_vec());
    files.insert(
        "/v/master.m3u8".into(),
        b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=400000\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080\nhigh/index.m3u8\n".to_vec(),
    );
    (files, plain)
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn master_playlist_with_encrypted_pieces_becomes_one_ts() {
    let root = temp_dir("hls-ts");
    let (files, plain) = ts_stream(false);
    let site = Arc::new(Site { files: Mutex::new(files), delay_ms: 0, hits: Mutex::new(vec![]), served: AtomicUsize::new(0) });
    let base = serve(site.clone());
    let e = engine(&root, |s| s.connections = 6);
    let id = e
        .add(AddRequest { file_name: Some("Big Buck Bunny".into()), ..AddRequest::new(format!("{base}/v/master.m3u8")) })
        .unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.path.clone().unwrap();
    assert_eq!(path.file_name().unwrap(), "Big Buck Bunny.ts");
    assert_eq!(std::fs::read(&path).unwrap(), plain, "joined video differs");
    assert_eq!(info.total, Some(plain.len() as u64));
    // The low variant was never fetched; the key once.
    let hits = site.hits.lock().unwrap().clone();
    assert!(!hits.iter().any(|h| h.contains("/low/")), "{hits:?}");
    assert_eq!(hits.iter().filter(|h| h.ends_with("k.bin")).count(), 1);
    e.shutdown().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_and_resume_continues_after_the_saved_piece() {
    let root = temp_dir("hls-resume");
    let (files, plain) = ts_stream(false);
    let site = Arc::new(Site { files: Mutex::new(files), delay_ms: 120, hits: Mutex::new(vec![]), served: AtomicUsize::new(0) });
    let base = serve(site.clone());
    let e = engine(&root, |s| s.connections = 2);
    let id = e.add(AddRequest::new(format!("{base}/v/high/index.m3u8"))).unwrap();
    wait_for(&e, id, 20, |i| i.downloaded > 6 * 65_536).await;
    e.pause(id).unwrap();
    wait_for(&e, id, 10, |i| i.status == Status::Paused).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = site.hits.lock().unwrap().len();
    e.resume(id).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(std::fs::read(info.path.unwrap()).unwrap(), plain);
    // After the resume the first pieces were not fetched again.
    let after: Vec<String> = site.hits.lock().unwrap()[before..].to_vec();
    assert!(!after.iter().any(|h| h.ends_with("/seg0.ts")), "{after:?}");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fmp4_with_byte_ranges_becomes_one_mp4() {
    let root = temp_dir("hls-fmp4");
    let init: Vec<u8> = b"ftypisom-init-moov".repeat(20);
    let all: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    let mut media = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"init.mp4\"\n");
    let mut off = 0;
    for len in [100_000usize, 120_000, 80_000] {
        media += &format!("#EXTINF:4,\n#EXT-X-BYTERANGE:{len}@{off}\nall.m4s\n");
        off += len;
    }
    media += "#EXT-X-ENDLIST\n";
    let mut files = HashMap::new();
    files.insert("/f/index.m3u8".to_string(), media.into_bytes());
    files.insert("/f/init.mp4".to_string(), init.clone());
    files.insert("/f/all.m4s".to_string(), all.clone());
    let site = Arc::new(Site { files: Mutex::new(files), delay_ms: 0, hits: Mutex::new(vec![]), served: AtomicUsize::new(0) });
    let base = serve(site);
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest { file_name: Some("clip.m3u8".into()), ..AddRequest::new(format!("{base}/f/index.m3u8")) }).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.path.unwrap();
    assert_eq!(path.extension().unwrap(), "mp4");
    let mut want = init;
    want.extend_from_slice(&all);
    assert_eq!(std::fs::read(path).unwrap(), want);
    e.shutdown().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_stream_is_refused_with_a_clear_error() {
    let root = temp_dir("hls-live");
    let (files, _) = ts_stream(true);
    let site = Arc::new(Site { files: Mutex::new(files), delay_ms: 0, hits: Mutex::new(vec![]), served: AtomicUsize::new(0) });
    let base = serve(site);
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(format!("{base}/v/high/index.m3u8"))).unwrap();
    let info = wait_for(&e, id, 20, |i| i.status == Status::Failed).await;
    assert!(info.error.unwrap_or_default().contains("live"));
    e.shutdown().await;
}
