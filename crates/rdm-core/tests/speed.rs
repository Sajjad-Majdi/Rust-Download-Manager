//! Speed and staying power: adaptive connection count, plateau, endgame,
//! smart route (direct first, proxy for filtered sites), web pages in place
//! of files, network coming back, fresh links and the source tag.
mod common;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use rdm_core::{AddRequest, ErrorKind, ProxyConfig, Source, SourceKind, Status};

const MB: usize = 1024 * 1024;

fn read(info: &rdm_core::DownloadInfo) -> Vec<u8> {
    std::fs::read(info.path.as_ref().expect("has path")).expect("file exists")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_grow_while_speed_rises() {
    let root = temp_dir("grow");
    let data = body(20 * MB, 51);
    // Each connection is slow by itself: more connections, more speed.
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 400_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 12);
    let id = e.add(AddRequest::new(srv.url("/grow.bin"))).unwrap();
    let info = wait_for(&e, id, 60, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    let most = srv.st.max_serving.load(Ordering::Relaxed);
    assert!(most > 4, "never grew past the start: {most}");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_stop_growing_at_a_plateau() {
    let root = temp_dir("plateau");
    let data = body(16 * MB, 52);
    // One shared 2 MB/s line: past one connection nothing gets faster.
    let srv = TestServer::start(data.clone(), Opts { total_bps: 2_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 16);
    let id = e.add(AddRequest::new(srv.url("/line.bin"))).unwrap();
    let info = wait_for(&e, id, 60, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    let most = srv.st.max_serving.load(Ordering::Relaxed);
    assert!(most <= 8, "kept adding connections on a full line: {most}");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn endgame_races_a_stalled_tail() {
    let root = temp_dir("endgame");
    let data = body(6 * MB, 53);
    // The answer that holds the end of the file crawls for its last MB; a
    // second connection on the same tail is fast.
    let srv = TestServer::start(data.clone(), Opts { tail_stall: true, ..Default::default() }).await;
    // Big minimum parts: nothing can be split, only the endgame helps.
    let e = engine(&root, |s| {
        s.min_segment_size = 4 * MB as u64;
        s.connections = 2;
    });
    let t = Instant::now();
    let id = e.add(AddRequest::new(srv.url("/tail.bin"))).unwrap();
    let info = wait_for(&e, id, 60, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    // The crawl alone would take about 50 s.
    assert!(t.elapsed() < Duration::from_secs(25), "took {:?}", t.elapsed());
    e.shutdown().await;
    let log = std::fs::read_to_string(root.join("data").join("engine.log")).unwrap();
    assert!(log.contains("endgame: a second connection"), "{log}");
    assert!(log.contains("endgame: the second connection won"), "{log}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn filtered_site_switches_to_the_proxy_and_is_remembered() {
    let root = temp_dir("smart");
    let data = body(MB, 54);
    // Direct requests are cut; the same server as an HTTP proxy works.
    let srv = TestServer::start(data.clone(), Opts { direct_reset: true, ..Default::default() }).await;
    let proxy = format!("http://{}", srv.addr);
    let e = engine(&root, |s| {
        s.proxy = ProxyConfig::Http { url: proxy.clone() };
        s.smart_route = true;
    });
    let id = e.add(AddRequest::new(srv.url("/f.bin"))).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    let hosts = std::fs::read_to_string(root.join("data").join("hosts.json")).unwrap();
    assert!(hosts.contains("\"127.0.0.1\":true"), "{hosts}");
    // Next time the site goes straight to the proxy: no direct try at all.
    let before = srv.st.requests.load(Ordering::Relaxed);
    let absolute_before = srv.st.absolute_requests.load(Ordering::Relaxed);
    let id2 = e.add(AddRequest::new(srv.url("/f.bin"))).unwrap();
    wait_for(&e, id2, 30, done).await;
    let direct = (srv.st.requests.load(Ordering::Relaxed) - before)
        - (srv.st.absolute_requests.load(Ordering::Relaxed) - absolute_before);
    assert_eq!(direct, 0, "tried direct again");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn open_site_stays_direct_with_a_proxy_set() {
    let root = temp_dir("smart-direct");
    let data = body(MB, 55);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let proxy = format!("http://{}", srv.addr);
    let e = engine(&root, |s| {
        s.proxy = ProxyConfig::Http { url: proxy };
        s.smart_route = true;
    });
    let id = e.add(AddRequest::new(srv.url("/d.bin"))).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(srv.st.absolute_requests.load(Ordering::Relaxed), 0, "went through the proxy");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn web_page_is_never_saved_as_the_file() {
    let root = temp_dir("webpage");
    let srv = TestServer::start(body(10, 56), Opts { html: true, ..Default::default() }).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/movie.mkv"))).unwrap();
    let info = wait_for(&e, id, 10, |i| i.status == Status::Failed).await;
    assert_eq!(info.error_kind, Some(ErrorKind::WebPage));
    assert!(ErrorKind::WebPage.needs_new_link());
    // No file and no part file named movie.mkv.
    let dl = root.join("dl");
    let any = walk(&dl).into_iter().any(|p| p.to_string_lossy().contains("movie"));
    assert!(!any, "a web page was saved");
    e.shutdown().await;
}

fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn continues_as_soon_as_the_network_is_back() {
    let root = temp_dir("netback");
    let data = body(MB, 57);
    // A port with nothing behind it: the network is "down".
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let e = engine(&root, |s| {
        s.max_retries = 1;
        // Automatic retries start at 30 s with this delay.
        s.retry_delay_ms = 2000;
    });
    let id = e.add(AddRequest::new(format!("http://127.0.0.1:{port}/back.bin"))).unwrap();
    let failed = wait_for(&e, id, 20, |i| i.status == Status::Failed).await;
    assert_eq!(failed.error_kind, Some(ErrorKind::Network));
    // The network comes back: the download goes on long before its timer.
    let t = Instant::now();
    let _srv = TestServer::start_on(port, data.clone(), Opts::default()).await;
    let info = wait_for(&e, id, 25, |i| i.status == Status::Completed).await;
    assert!(t.elapsed() < Duration::from_secs(20), "waited for the timer: {:?}", t.elapsed());
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fresh_link_from_the_browser_continues_the_same_file() {
    let root = temp_dir("fresh");
    let data = body(4 * MB, 58);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 800_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 2);
    let id = e.add(AddRequest::new(srv.url("/v1/report.zip?token=old"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > MB as u64).await;
    e.pause(id).unwrap();
    let paused = wait_for(&e, id, 10, |i| i.status == Status::Paused).await;
    // The browser hands over a new link to the same file.
    let target = e.find_link_target("report.zip", Some(data.len() as u64));
    assert_eq!(target, Some(id));
    assert_eq!(e.find_link_target("report.zip", Some(5)), None);
    srv.set_throttle(0);
    e.refresh_link(
        id,
        AddRequest {
            headers: vec![("Cookie".into(), "fresh=1".into())],
            ..AddRequest::new(srv.url("/v2/report.zip?token=new"))
        },
    )
    .unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    assert!(info.url.contains("token=new"));
    assert!(paused.downloaded > 0);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_tag_is_kept() {
    let root = temp_dir("source");
    let e = engine(&root, |_| {});
    let id = e
        .add(AddRequest {
            source: Source { kind: SourceKind::Agent, by: Some("model-trainer".into()) },
            start: rdm_core::StartMode::Paused,
            ..AddRequest::new("http://example.com/a.bin")
        })
        .unwrap();
    let info = e.get(id).unwrap();
    assert_eq!(info.source.kind, SourceKind::Agent);
    assert_eq!(info.source.by.as_deref(), Some("model-trainer"));
    e.shutdown().await;
    drop(e);
    let e = rdm_core::Engine::start(root.join("data")).unwrap();
    assert_eq!(e.get(id).unwrap().source.by.as_deref(), Some("model-trainer"));
    e.shutdown().await;
}
