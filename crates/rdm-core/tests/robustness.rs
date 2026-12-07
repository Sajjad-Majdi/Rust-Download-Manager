//! Tests for the hard cases from the backend review: stuck servers, mirror
//! redirectors, capped ranges and connections, crashes mid-write, two
//! processes on one folder, damaged state files, secrets at rest, Mark of
//! the Web, automatic retries and the file API.
mod common;

use std::time::{Duration, Instant};

use common::*;
use rdm_core::{AddRequest, Engine, Error, ErrorKind, Status};

const MB: usize = 1024 * 1024;

fn read(info: &rdm_core::DownloadInfo) -> Vec<u8> {
    std::fs::read(info.path.as_ref().expect("has path")).expect("file exists")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_that_never_answers_is_retried() {
    let root = temp_dir("hang");
    let data = body(MB, 31);
    // The first two requests are accepted and never answered.
    let srv = TestServer::start(data.clone(), Opts { hang: 2, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.read_timeout_secs = 5;
        s.connections = 2;
    });
    let id = e.add(AddRequest::new(srv.url("/stuck.bin"))).unwrap();
    // While the first answer is missing, the UI sees a waiting retry.
    let waiting = wait_for(&e, id, 20, |i| i.retry.is_some() || i.status == Status::Completed).await;
    let info = wait_for(&e, id, 40, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    assert!(srv.st.hung.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    assert!(waiting.retry.is_some() || waiting.status == Status::Completed);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mirror_redirector_with_different_etags() {
    let root = temp_dir("mirrors");
    let data = body(4 * MB, 32);
    let srv = TestServer::start(data.clone(), Opts { mirrors: true, throttle_bps: 4_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 6);
    let id = e.add(AddRequest::new(srv.url("/mirror/iso.bin"))).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    // Every part went to the mirror the first answer came from.
    let hits = srv.st.mirror_hits.lock().unwrap().clone();
    assert!(hits.len() > 1, "{hits:?}");
    assert!(hits.iter().all(|h| h == &hits[0]), "parts went to two mirrors: {hits:?}");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pinned_mirror_that_expires_falls_back_to_the_link() {
    let root = temp_dir("mirror-dead");
    let data = body(3 * MB, 33);
    let srv = TestServer::start(data.clone(), Opts { mirrors: true, throttle_bps: 1_000_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 2);
    let id = e.add(AddRequest::new(srv.url("/mirror/a.bin"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > 300_000).await;
    e.pause(id).unwrap();
    wait_for(&e, id, 10, |i| i.status == Status::Paused).await;
    // The pinned mirror link dies; the original link now redirects to the
    // other mirror (another ETag), so the download starts over there.
    srv.set_opts(|o| {
        o.mirrors_dead = true;
        o.throttle_bps = 0;
    });
    e.resume(id).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn range_capped_server() {
    let root = temp_dir("rangecap");
    let data = body(3 * MB + 777, 34);
    // Each answer carries at most 256 KB, whatever was asked for.
    let srv = TestServer::start(data.clone(), Opts { range_cap: 256 * 1024, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 4);
    let id = e.add(AddRequest::new(srv.url("/capped.bin"))).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_extra_connections_are_a_cap_not_a_failure() {
    let root = temp_dir("cap403");
    let data = body(3 * MB, 35);
    let srv = TestServer::start(
        data.clone(),
        Opts { max_conns: 2, cap_status: 403, throttle_bps: 2_000_000, ..Default::default() },
    )
    .await;
    let e = engine(&root, |s| s.connections = 8);
    let id = e.add(AddRequest::new(srv.url("/cap.bin"))).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_come_back_after_a_cap() {
    let root = temp_dir("recover");
    let data = body(24 * MB, 36);
    let srv = TestServer::start(data.clone(), Opts { max_conns: 2, throttle_bps: 300_000, ..Default::default() }).await;
    let e = engine(&root, |s| s.connections = 6);
    let id = e.add(AddRequest::new(srv.url("/r.bin"))).unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > 500_000).await;
    // Let the cap be found first: at most 2 bodies at once.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(srv.st.max_serving.load(std::sync::atomic::Ordering::Relaxed) <= 2);
    srv.set_opts(|o| o.max_conns = 0);
    // Recovery adds one connection every 20 s.
    let deadline = Instant::now() + Duration::from_secs(50);
    while srv.st.serving.load(std::sync::atomic::Ordering::Relaxed) <= 2 {
        assert!(Instant::now() < deadline, "connections never came back");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    srv.set_throttle(0);
    let info = wait_for(&e, id, 60, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_connection_gives_away_half_its_part() {
    let root = temp_dir("slowconn");
    let data = body(6 * MB, 45);
    // The first answer (byte 0) crawls; the others are fast.
    let srv = TestServer::start(
        data.clone(),
        Opts { throttle_bps: 1_000_000, first_bps: 30_000, ..Default::default() },
    )
    .await;
    let e = engine(&root, |s| s.connections = 2);
    let t = Instant::now();
    let id = e.add(AddRequest::new(srv.url("/s.bin"))).unwrap();
    let info = wait_for(&e, id, 60, done).await;
    // With the crawler keeping half the file it would take minutes.
    assert!(t.elapsed() < Duration::from_secs(30), "took {:?}", t.elapsed());
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_engine_on_the_same_folder_is_refused() {
    let root = temp_dir("lock");
    let e = engine(&root, |_| {});
    match Engine::start(root.join("data")) {
        Err(Error::Locked(_)) => {}
        Err(other) => panic!("wrong error: {other}"),
        Ok(_) => panic!("two engines on one folder"),
    }
    e.shutdown().await;
    drop(e);
    // After the first one is gone, the folder is free again.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let again = Engine::start(root.join("data"));
    assert!(again.is_ok(), "folder still locked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreadable_state_file_is_never_overwritten() {
    let root = temp_dir("unreadable");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    // A folder where the list should be: every read fails.
    std::fs::create_dir_all(data_dir.join("active.json")).unwrap();
    match Engine::start(&data_dir) {
        Err(Error::StateUnreadable(_)) => {}
        Err(other) => panic!("wrong error: {other}"),
        Ok(_) => panic!("started with an unreadable list"),
    }
    assert!(data_dir.join("active.json").is_dir(), "the unreadable file was touched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_bad_record_does_not_lose_the_others() {
    let root = temp_dir("badrec");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let good = |id: u64| {
        serde_json::json!({
            "id": id, "url": format!("http://example.com/{id}.zip"), "file_name": null, "dir": null,
            "path": null, "category": "archive", "total": null, "resumable": false, "etag": null,
            "last_modified": null, "started": false, "remaining": [], "downloaded": 0,
            "status": "paused", "error": null, "checksum": null, "checksum_ok": null,
            "connections": null, "added_at": 1, "completed_at": null
        })
    };
    let list = serde_json::json!({
        "version": 2, "next_id": 5, "later_open": false, "order": [1, 2, 3],
        "downloads": [good(1), {"id": 2, "url": 7}, good(3)]
    });
    std::fs::write(data_dir.join("active.json"), list.to_string()).unwrap();
    let e = Engine::start(&data_dir).unwrap();
    let ids: Vec<u64> = e.list().iter().map(|i| i.id.0).collect();
    assert_eq!(ids, vec![1, 3]);
    let kept = std::fs::read_dir(&data_dir)
        .unwrap()
        .flatten()
        .any(|f| f.file_name().to_string_lossy().starts_with("active.broken-"));
    assert!(kept, "no copy of the damaged file");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn list_from_a_newer_version_is_refused() {
    let root = temp_dir("newer");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(data_dir.join("active.json"), r#"{"version": 99, "downloads": []}"#).unwrap();
    assert!(matches!(Engine::start(&data_dir), Err(Error::StateUnreadable(_))));
    let still = std::fs::read_to_string(data_dir.join("active.json")).unwrap();
    assert!(still.contains("99"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn garbage_list_falls_back_to_the_backup() {
    let root = temp_dir("backup");
    let data = body(200_000, 37);
    let srv = TestServer::start(data, Opts::default()).await;
    {
        let e = engine(&root, |_| {});
        let id = e.add(AddRequest::new(srv.url("/keep.bin"))).unwrap();
        wait_for(&e, id, 10, done).await;
        e.shutdown().await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    // A second start makes the backup copies of the good files.
    {
        let e = Engine::start(root.join("data")).unwrap();
        e.shutdown().await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::write(root.join("data").join("history.json"), b"\0\0garbage").unwrap();
    let e = Engine::start(root.join("data")).unwrap();
    assert_eq!(e.list().len(), 1, "the finished download was lost");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn old_single_file_list_is_migrated() {
    let root = temp_dir("migrate");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let old = serde_json::json!({
        "next_id": 8, "later_open": false,
        "downloads": [{
            "id": 7, "url": "http://example.com/a.zip", "file_name": "a.zip", "dir": null,
            "path": null, "category": "archive", "total": null, "resumable": false, "etag": null,
            "last_modified": null, "started": false, "remaining": [], "downloaded": 0,
            "status": "paused", "error": null, "checksum": null, "checksum_ok": null,
            "connections": null, "added_at": 1, "completed_at": null,
            "headers": [["Cookie", "sid=topsecret"]]
        }]
    });
    std::fs::write(data_dir.join("downloads.json"), old.to_string()).unwrap();
    let e = Engine::start(&data_dir).unwrap();
    assert_eq!(e.list().len(), 1);
    e.shutdown().await;
    drop(e);
    let active = std::fs::read_to_string(data_dir.join("active.json")).unwrap();
    assert!(active.contains("\"version\":2"), "{active}");
    if cfg!(windows) {
        assert!(!active.contains("topsecret"), "cookie saved in plain text: {active}");
    }
    // A new id never reuses an old one.
    let e = Engine::start(&data_dir).unwrap();
    let id = e.add(AddRequest::new("http://example.com/b.zip")).unwrap();
    assert!(id.0 >= 8);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cookies_are_dropped_when_finished() {
    let root = temp_dir("cookies");
    let data = body(300_000, 38);
    let srv = TestServer::start(data, Opts::default()).await;
    let e = engine(&root, |_| {});
    let id = e
        .add(AddRequest {
            headers: vec![("Cookie".into(), "session=verysecret".into())],
            ..AddRequest::new(srv.url("/c.bin"))
        })
        .unwrap();
    wait_for(&e, id, 10, done).await;
    e.shutdown().await;
    for f in ["active.json", "history.json"] {
        let text = std::fs::read_to_string(root.join("data").join(f)).unwrap_or_default();
        assert!(!text.contains("verysecret"), "{f} keeps the cookie");
    }
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn finished_file_has_mark_of_the_web() {
    let root = temp_dir("motw");
    let data = body(100_000, 39);
    let srv = TestServer::start(data, Opts::default()).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/setup.exe"))).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    let mut ads = info.path.unwrap().into_os_string();
    ads.push(":Zone.Identifier");
    let zone = std::fs::read_to_string(&ads).expect("no Zone.Identifier");
    assert!(zone.contains("ZoneId=3") && zone.contains("/setup.exe"), "{zone}");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_download_retries_by_itself() {
    let root = temp_dir("autoretry");
    let data = body(500_000, 40);
    // 503 for longer than one round of connection retries.
    let srv = TestServer::start(data.clone(), Opts { fail_first: 4, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_retries = 1;
        s.retry_delay_ms = 50;
    });
    let id = e.add(AddRequest::new(srv.url("/later.bin"))).unwrap();
    let failed = wait_for(&e, id, 10, |i| i.status == Status::Failed).await;
    assert_eq!(failed.error_kind, Some(ErrorKind::Server));
    let r = failed.retry.expect("an automatic retry is waiting");
    assert!(r.whole && r.attempt == 1, "{r:?}");
    let info = wait_for(&e, id, 60, |i| i.status == Status::Completed).await;
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dead_link_is_not_retried_and_says_so() {
    let root = temp_dir("deadlink");
    let srv = TestServer::start(body(10, 41), Opts::default()).await;
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(srv.url("/missing"))).unwrap();
    let info = wait_for(&e, id, 10, |i| i.status == Status::Failed).await;
    assert_eq!(info.error_kind, Some(ErrorKind::NotFound));
    assert!(info.retry.is_none());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn low_speed_limit_reacts_at_once_when_raised() {
    let root = temp_dir("lowlimit");
    let data = body(2 * MB, 42);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |s| s.connections = 16);
    let id = e
        .add(AddRequest { speed_limit: Some(20_000), ..AddRequest::new(srv.url("/slow.bin")) })
        .unwrap();
    wait_for(&e, id, 10, |i| i.downloaded > 30_000).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    // No connection may be asleep on an old debt after the limit goes up.
    e.set_speed_limit(id, 0).unwrap();
    let t = Instant::now();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert!(t.elapsed() < Duration::from_secs(8), "took {:?} after the limit was lifted", t.elapsed());
    assert_eq!(read(&info), data);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rename_move_duplicates_and_undo() {
    let root = temp_dir("fileapi");
    let data = body(150_000, 43);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |_| {});
    let url = srv.url("/report.pdf");
    let id = e.add(AddRequest::new(url.clone())).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    let first = info.path.clone().unwrap();

    // Rename on disk.
    e.rename(id, "final report.pdf").unwrap();
    let renamed = e.get(id).unwrap().path.unwrap();
    assert_eq!(renamed.file_name().unwrap(), "final report.pdf");
    assert!(renamed.exists() && !first.exists());

    // Move to another folder.
    let other = root.join("elsewhere");
    e.move_to_folder(id, &other).unwrap();
    let moved = e.get(id).unwrap().path.unwrap();
    assert_eq!(moved, other.join("final report.pdf"));
    assert_eq!(std::fs::read(&moved).unwrap(), data);

    // Duplicate check finds it by link and by name.
    assert_eq!(e.find_duplicates(&url, None).len(), 1);
    assert_eq!(e.find_duplicates("http://other/x", Some("FINAL REPORT.pdf")).len(), 1);
    assert!(e.find_duplicates("http://other/x", Some("nope.pdf")).is_empty());

    // Remove with the file, then undo: both come back.
    e.remove(id, true).unwrap();
    assert!(e.get(id).is_none());
    e.undo_remove(id).unwrap();
    assert!(e.get(id).is_some());
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(moved.exists(), "undo did not keep the file");

    // File moved outside RDM: marked missing.
    std::fs::rename(&moved, root.join("gone.pdf")).unwrap();
    e.check_files();
    let info = wait_for(&e, id, 5, |i| i.file_missing).await;
    assert!(info.file_missing);
    e.shutdown().await;
}

/// Child side of the crash test: downloads until killed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_child() {
    let (Ok(dir), Ok(url)) = (std::env::var("RDM_CRASH_DIR"), std::env::var("RDM_CRASH_URL")) else { return };
    let root = std::path::PathBuf::from(dir);
    let e = engine(&root, |s| {
        s.connections = 4;
        s.checkpoint_secs = 1;
    });
    e.add(AddRequest::new(url)).unwrap();
    tokio::time::sleep(Duration::from_secs(120)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn killed_mid_write_resumes_correctly() {
    let root = temp_dir("crash");
    let data = body(12 * MB, 44);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 600_000, ..Default::default() }).await;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child", "--nocapture", "--test-threads=1"])
        .env("RDM_CRASH_DIR", &root)
        .env("RDM_CRASH_URL", srv.url("/crash.bin"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // Wait for a durable checkpoint with real progress, then kill it hard.
    let active = root.join("data").join("active.json");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "the child never saved progress");
        if let Ok(t) = std::fs::read_to_string(&active)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
            && v["downloads"][0]["downloaded"].as_u64().unwrap_or(0) > 2 * MB as u64
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    child.kill().unwrap();
    let _ = child.wait();

    srv.set_throttle(0);
    let e = Engine::start(root.join("data")).expect("the lock went with the killed process");
    let id = e.list()[0].id;
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(read(&info), data, "the file is damaged after the crash");
    e.shutdown().await;
}
