mod common;

use std::time::{Duration, Instant};

use common::*;
use rdm_core::{AddRequest, ChecksumKind, Engine, Lane, ProxyConfig, StartMode, Status, compute_file_checksum};

const MB: usize = 1024 * 1024;

fn read(info: &rdm_core::DownloadInfo) -> Vec<u8> {
    std::fs::read(info.path.as_ref().expect("has path")).expect("file exists")
}

fn no_part_files(dir: &std::path::Path) -> bool {
    fn walk(d: &std::path::Path) -> bool {
        std::fs::read_dir(d).map_or(true, |rd| {
            rd.flatten().all(|e| {
                let p = e.path();
                if p.is_dir() { walk(&p) } else { !p.to_string_lossy().ends_with(".rdmpart") }
            })
        })
    }
    walk(dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multi_connection_download() {
    let root = temp_dir("multi");
    let data = body(4 * MB, 1);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 3 * MB as u64, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 8);
    let id = e.add(AddRequest::new(srv.url("/files/data.bin"))).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    assert_eq!(info.path.as_ref().unwrap(), &root.join("dl").join("data.bin"));
    assert!(srv.max_active() >= 4, "used {} connections", srv.max_active());
    // Splitting must not download much twice.
    assert!(srv.sent() < (data.len() as u64) * 11 / 10, "sent {}", srv.sent());
    assert!(no_part_files(&root));
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn persian_name_sorted_into_category_and_unique() {
    let root = temp_dir("names");
    let data = body(300_000, 2);
    let srv = TestServer::start(
        data.clone(),
        Opts {
            disposition: Some(
                "attachment; filename=\"x.zip\"; filename*=UTF-8''%D9%81%DB%8C%D9%84%D9%85.zip".into(),
            ),
            ..Default::default()
        },
    )
    .await;
    let e = engine(&root, |_| {});
    let a = e.add(AddRequest::new(srv.url("/get?id=1"))).unwrap();
    let a = wait_for(&e, a, 10, done).await;
    let b = e.add(AddRequest::new(srv.url("/get?id=1"))).unwrap();
    let b = wait_for(&e, b, 10, done).await;
    let dir = root.join("dl").join("Compressed");
    assert_eq!(a.path.unwrap(), dir.join("فیلم.zip"));
    assert_eq!(b.path.unwrap(), dir.join("فیلم (1).zip"));
    assert_eq!(b.category, "archive");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_folder_and_name_win() {
    let root = temp_dir("userdir");
    let data = body(100_000, 3);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |_| {});
    let mine = root.join("mine");
    let id = e
        .add(AddRequest {
            file_name: Some("report:final?.mp4".into()),
            dir: Some(mine.clone()),
            ..AddRequest::new(srv.url("/a.bin"))
        })
        .unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.path.unwrap(), mine.join("report_final_.mp4"));
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_without_ranges_uses_one_connection() {
    let root = temp_dir("norange");
    let data = body(2 * MB, 4);
    let srv = TestServer::start(data.clone(), Opts { ranges: false, ..Default::default() }).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/f.bin"))).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed);
    assert_eq!(read(&info), data);
    assert_eq!(srv.max_active(), 1);
    assert!(!info.resumable);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unknown_size_download() {
    let root = temp_dir("nolen");
    let data = body(MB + 123, 5);
    let srv = TestServer::start(data.clone(), Opts { ranges: false, content_length: false, ..Default::default() }).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/stream"))).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(info.total, Some(data.len() as u64));
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn empty_file() {
    let root = temp_dir("empty");
    let srv = TestServer::start(vec![], Opts::default()).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/empty.txt"))).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info).len(), 0);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retries_through_drops_and_503s() {
    let root = temp_dir("flaky");
    let data = body(3 * MB, 6);
    let srv = TestServer::start(
        data.clone(),
        Opts { drop_after: 200_000, drops: 6, fail_first: 2, ..Default::default() },
    )
    .await;
    let e = engine(&root, |s| s.connections = 4);
    let id = e.add(AddRequest::new(srv.url("/flaky.bin"))).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_resumable_retry_starts_over() {
    let root = temp_dir("flaky-norange");
    let data = body(MB, 7);
    let srv =
        TestServer::start(data.clone(), Opts { ranges: false, drop_after: 300_000, drops: 2, ..Default::default() })
            .await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/x.bin"))).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_and_resume() {
    let root = temp_dir("pause");
    let data = body(4 * MB, 8);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 1_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 2);
    let began = std::time::Instant::now();
    let id = e.add(AddRequest::new(srv.url("/p.bin"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > 600_000).await;
    e.pause(id).unwrap();
    let paused = wait_for(&e, id, 10, |i| i.status == Status::Paused).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    let still = e.get(id).unwrap();
    assert_eq!(still.downloaded, paused.downloaded, "no progress while paused");
    assert_eq!(still.active_ms, paused.active_ms, "a pause is no download time");
    assert!(still.downloaded > 0 && still.downloaded < data.len() as u64);

    // Keep a throttle: on loopback an unthrottled server pushes whole ranges
    // into socket buffers, which would inflate the byte count.
    srv.set_throttle(4_000_000);
    e.resume(id).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    let wall = began.elapsed().as_millis() as u64;
    assert!(info.active_ms > paused.active_ms && info.active_ms + 650 < wall, "{} of {wall} ms", info.active_ms);
    assert!(info.average_speed().unwrap() > 100_000.0);
    assert!(srv.sent() < data.len() as u64 * 13 / 10, "re-downloaded too much: {}", srv.sent());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resumes_after_app_restart() {
    let root = temp_dir("restart");
    let data = body(6 * MB, 9);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 1_500_000, ..Default::default() }).await;

    let e = engine(&root, |s| s.connections = 4);
    let id = e.add(AddRequest::new(srv.url("/big.iso"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > 2 * MB as u64).await;
    e.shutdown().await;
    drop(e);
    // Let the old connections finish closing before counting.
    let deadline = Instant::now() + Duration::from_secs(5);
    while srv.active() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let saved = std::fs::read_to_string(root.join("data").join("active.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let remaining: Vec<(u64, u64)> = serde_json::from_value(saved["downloads"][0]["remaining"].clone()).unwrap();
    assert!(!remaining.is_empty());
    let left: u64 = remaining.iter().map(|(a, b)| b - a).sum();
    assert!(left < data.len() as u64 - MB as u64, "saved progress too small: {remaining:?}");
    let requests_before = srv.st.range_starts.lock().unwrap().len();

    // A new engine on the same folder picks it up by itself.
    srv.set_throttle(0);
    let e2 = Engine::start(root.join("data")).unwrap();
    assert_eq!(e2.settings().download_dir, root.join("dl"));
    let info = wait_for(&e2, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    // Every request of the second run asks only for bytes that were missing.
    let starts = srv.st.range_starts.lock().unwrap()[requests_before..].to_vec();
    assert!(!starts.is_empty());
    for s in &starts {
        assert!(remaining.iter().any(|(a, b)| a <= s && s < b), "request at {s} outside {remaining:?}");
    }
    e2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changed_file_on_server_restarts_cleanly() {
    let root = temp_dir("changed");
    let old = body(3 * MB, 10);
    let new = body(2 * MB + 77, 11);
    let srv = TestServer::start(old, Opts { throttle_bps: 1_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 2);
    let id = e.add(AddRequest::new(srv.url("/c.bin"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > 500_000).await;
    e.pause(id).unwrap();
    wait_for(&e, id, 10, |i| i.status == Status::Paused).await;

    srv.set_body(new.clone(), "\"v2\"");
    srv.set_throttle(0);
    e.resume(id).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), new);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn global_speed_limit() {
    let root = temp_dir("limit");
    let data = body(MB, 12);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |s| s.speed_limit = 400 * 1024);
    let t = Instant::now();
    let id = e.add(AddRequest::new(srv.url("/l.bin"))).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    let took = t.elapsed();
    assert_eq!(info.status, Status::Completed);
    assert_eq!(read(&info), data);
    // 1 MiB at 400 KiB/s is 2.56 s, minus a quarter second of burst.
    assert!(took >= Duration::from_millis(2000), "too fast: {took:?}");
    assert!(took <= Duration::from_secs(8), "too slow: {took:?}");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_download_speed_limit() {
    let root = temp_dir("dl-limit");
    let data = body(600 * 1024, 13);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |_| {});
    let t = Instant::now();
    let id = e
        .add(AddRequest { speed_limit: Some(300 * 1024), ..AddRequest::new(srv.url("/d.bin")) })
        .unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed);
    assert!(t.elapsed() >= Duration::from_millis(1500), "{:?}", t.elapsed());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checksum_match_and_mismatch() {
    let root = temp_dir("checksum");
    let data = body(700_000, 14);
    let ref_file = root.join("ref.bin");
    std::fs::write(&ref_file, &data).unwrap();
    let sha = compute_file_checksum(&ref_file, ChecksumKind::Sha256).unwrap();
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |_| {});

    let good = e
        .add(AddRequest { checksum: Some(format!("SHA-256: {}", sha.to_uppercase())), ..AddRequest::new(srv.url("/g.bin")) })
        .unwrap();
    let good = wait_for(&e, good, 10, |i| i.status == Status::Completed && i.checksum_ok.is_some()).await;
    assert_eq!(good.checksum_ok, Some(true));

    let bad = e
        .add(AddRequest { checksum: Some("0".repeat(64)), ..AddRequest::new(srv.url("/b.bin")) })
        .unwrap();
    let bad = wait_for(&e, bad, 10, |i| i.status == Status::Completed && i.checksum_ok.is_some()).await;
    assert_eq!(bad.checksum_ok, Some(false));
    assert!(bad.error.unwrap().contains("does not match"));

    assert!(e.add(AddRequest { checksum: Some("nope".into()), ..AddRequest::new(srv.url("/x")) }).is_err());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_runs_one_at_a_time() {
    let root = temp_dir("queue");
    let data = body(400_000, 15);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 2_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 1;
        s.connections = 1;
    });
    let ids: Vec<_> = (0..3).map(|i| e.add(AddRequest::new(srv.url(&format!("/q{i}.bin")))).unwrap()).collect();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let list = e.list();
        let running = list.iter().filter(|i| i.status == Status::Running).count();
        assert!(running <= 1, "{running} running at once");
        if list.iter().all(|i| i.status == Status::Completed) {
            break;
        }
        assert!(Instant::now() < deadline, "queue stuck: {list:#?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Finished in queue order.
    let done: Vec<_> = ids.iter().map(|id| e.get(*id).unwrap().completed_at.unwrap()).collect();
    assert!(done.windows(2).all(|w| w[0] <= w[1]));
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_now_skips_the_queue() {
    let root = temp_dir("force");
    let data = body(MB, 16);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 500_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.max_concurrent = 1);
    let a = e.add(AddRequest::new(srv.url("/a.bin"))).unwrap();
    let b = e.add(AddRequest::new(srv.url("/b.bin"))).unwrap();
    wait_for(&e, a, 5, |i| i.status == Status::Running).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(e.get(b).unwrap().status, Status::Queued);
    e.start_now(b).unwrap();
    wait_for(&e, b, 5, |i| i.status == Status::Running).await;
    assert_eq!(e.get(a).unwrap().status, Status::Running);
    e.remove(a, true).unwrap();
    e.remove(b, true).unwrap();
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn later_list_waits_until_started() {
    let root = temp_dir("later");
    let data = body(200_000, 17);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |_| {});
    let id = e
        .add(AddRequest { start: StartMode::Later, ..AddRequest::new(srv.url("/later.bin")) })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let info = e.get(id).unwrap();
    assert_eq!((info.status, info.lane), (Status::Queued, Lane::Later));
    assert_eq!(srv.st.requests.load(std::sync::atomic::Ordering::Relaxed), 0);

    e.start_queue(rdm_core::DEFAULT_QUEUE);
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed);
    // Closes itself when empty.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!e.queues().into_iter().find(|q| q.queue.id == rdm_core::DEFAULT_QUEUE).unwrap().running);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn through_socks5_proxy() {
    let root = temp_dir("socks");
    let data = body(MB, 18);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let (proxy, tunnels) = socks5_proxy().await;
    let e = engine(&root, |s| s.proxy = ProxyConfig::Socks5 { url: format!("socks5://{proxy}") });
    let id = e.add(AddRequest::new(srv.url("/s.bin"))).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    assert!(tunnels.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn through_http_proxy() {
    let root = temp_dir("httpproxy");
    let data = body(MB, 19);
    // The test server answers absolute-form requests, like a proxy would.
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |s| s.proxy = ProxyConfig::Http { url: format!("http://{}", srv.addr) });
    let id = e.add(AddRequest::new("http://files.rdm-test.invalid/h.bin")).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    assert!(srv.st.absolute_requests.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adapts_to_connection_cap() {
    let root = temp_dir("cap");
    let data = body(3 * MB, 20);
    let srv =
        TestServer::start(data.clone(), Opts { max_conns: 2, throttle_bps: 4_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.connections = 8;
        s.max_retries = 2;
    });
    let id = e.add(AddRequest::new(srv.url("/cap.bin"))).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn not_found_fails_with_clear_error() {
    let root = temp_dir("404");
    let srv = TestServer::start(vec![1, 2, 3], Opts::default()).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/missing"))).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Failed);
    assert!(info.error.unwrap().contains("404"));
    assert_eq!(srv.st.requests.load(std::sync::atomic::Ordering::Relaxed), 1, "404 must not be retried");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn follows_redirects_and_names_from_final_url() {
    let root = temp_dir("redirect");
    let data = body(50_000, 21);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/redirect?to=x"))).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(info.file_name.as_deref(), Some("target.bin"));
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_running_deletes_part_file() {
    let root = temp_dir("remove");
    let data = body(4 * MB, 22);
    let srv = TestServer::start(data, Opts { throttle_bps: 500_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 2);
    let id = e.add(AddRequest::new(srv.url("/r.bin"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > 100_000).await;
    e.remove(id, true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while e.get(id).is_some() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(e.list().is_empty());
    // The part file stays for the Undo time, then goes.
    let deadline = Instant::now() + Duration::from_secs(15);
    while !no_part_files(&root.join("dl")) {
        assert!(Instant::now() < deadline, "part file still there");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejects_bad_urls() {
    let root = temp_dir("badurl");
    let e = engine(&root, |_| {});
    assert!(e.add(AddRequest::new("not a url")).is_err());
    assert!(e.add(AddRequest::new("file:///etc/passwd")).is_err());
    assert!(e.add(AddRequest::new("ftp://x.com/a")).is_err());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_are_sent() {
    let root = temp_dir("events");
    let srv = TestServer::start(body(100_000, 23), Opts::default()).await;
    let e = engine(&root, |_| {});
    let mut rx = e.subscribe();
    let id = e.add(AddRequest::new(srv.url("/e.bin"))).unwrap();
    let mut got_added = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await.expect("events in time") {
            Ok(rdm_core::Event::Added(x)) if x == id => got_added = true,
            Ok(rdm_core::Event::Completed(x)) if x == id => break,
            _ => {}
        }
    }
    assert!(got_added);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inspect_shows_name_and_size_without_downloading() {
    let root = temp_dir("inspect");
    let srv = TestServer::start(
        body(5 * MB, 24),
        Opts { disposition: Some("attachment; filename=\"movie.mkv\"".into()), ..Default::default() },
    )
    .await;
    let e = engine(&root, |_| {});
    let p = e.inspect(&AddRequest::new(srv.url("/watch?v=1"))).await.unwrap();
    assert_eq!(p.file_name, "movie.mkv");
    assert_eq!(p.size, Some(5 * MB as u64));
    assert!(p.resumable);
    assert_eq!(p.category, "video");
    assert_eq!(p.folder, root.join("dl").join("Video"));
    assert!(srv.sent() < 64 * 1024, "inspect downloaded {} bytes", srv.sent());
    assert!(e.list().is_empty());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_closes_connections() {
    let root = temp_dir("linger");
    let srv = TestServer::start(body(8 * MB, 25), Opts { throttle_bps: 1_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 4);
    let id = e.add(AddRequest::new(srv.url("/linger.bin"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > MB as u64 && i.connections >= 3).await;
    e.pause(id).unwrap();
    wait_for(&e, id, 10, |i| i.status == Status::Paused).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while srv.active() > 0 {
        assert!(Instant::now() < deadline, "{} connections still open after pause", srv.active());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let sent = srv.sent();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(srv.sent(), sent, "server kept sending after pause");
    e.shutdown().await;
}
