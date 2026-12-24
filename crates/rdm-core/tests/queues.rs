mod common;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::Timelike;
use common::*;
use rdm_core::{
    AddRequest, DEFAULT_QUEUE, Engine, Event, Lane, LaterEndAction, Schedule, Settings, StartMode, Status, Weekday,
};

const MB: usize = 1024 * 1024;

fn queue_running(e: &Engine, id: rdm_core::QueueId) -> bool {
    e.queues().into_iter().find(|q| q.queue.id == id).is_some_and(|q| q.running)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_crud_validation_and_never_reuses_ids() {
    let root = temp_dir("q-crud");
    let e = engine(&root, |_| {});

    // Default queue always exists with empty name and cannot be removed.
    let qs = e.queues();
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].queue.id, DEFAULT_QUEUE);
    assert_eq!(qs[0].queue.name, "");
    assert_eq!(qs[0].queue.max_active, 1);
    assert!(!qs[0].running);
    assert!(e.remove_queue(DEFAULT_QUEUE).is_err());

    // Name validation: empty, whitespace, >60 chars rejected.
    assert!(e.add_queue("").is_err());
    assert!(e.add_queue("   ").is_err());
    assert!(e.add_queue(&"a".repeat(61)).is_err());

    // Add valid queue, trimmed, case-insensitive uniqueness.
    let q2 = e.add_queue("  Night  ").unwrap();
    assert_eq!(q2, 2);
    assert!(e.add_queue("night").is_err());
    assert!(e.add_queue("NIGHT").is_err());

    let q3 = e.add_queue("Movies").unwrap();
    assert_eq!(q3, 3);

    // Update clamps max_active into 1..=16 and validates name uniqueness.
    let mut cfg = e.queues().into_iter().find(|q| q.queue.id == q2).unwrap().queue;
    cfg.max_active = 99;
    cfg.end_action = LaterEndAction::Sleep;
    e.update_queue(cfg).unwrap();
    let updated = e.queues().into_iter().find(|q| q.queue.id == q2).unwrap().queue;
    assert_eq!(updated.max_active, 16);
    assert_eq!(updated.end_action, LaterEndAction::Sleep);

    let mut dup = updated.clone();
    dup.name = "movies".into();
    assert!(e.update_queue(dup).is_err());

    // Remove q3, restart engine, and ensure q3's id is never reused.
    e.remove_queue(q3).unwrap();
    e.shutdown().await;
    drop(e);

    let e2 = Engine::start(root.join("data")).unwrap();
    let q4 = e2.add_queue("Movies").unwrap();
    assert!(q4 > q3, "id {q4} must not reuse removed id {q3}");
    e2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn several_queues_at_once_and_per_queue_limit() {
    let root = temp_dir("q-multi");
    let data = body(800_000, 31);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 700_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 4;
        s.connections = 1;
    });

    let q_a = e.add_queue("Alpha").unwrap();
    let q_b = e.add_queue("Beta").unwrap();
    // Alpha: max_active = 1; Beta: max_active = 2.
    let mut qb_cfg = e.queues().into_iter().find(|q| q.queue.id == q_b).unwrap().queue;
    qb_cfg.max_active = 2;
    e.update_queue(qb_cfg).unwrap();
    let mut qa_cfg = e.queues().into_iter().find(|q| q.queue.id == q_a).unwrap().queue;
    assert_eq!(qa_cfg.max_active, 4, "a new queue begins with the general number");
    qa_cfg.max_active = 1;
    e.update_queue(qa_cfg).unwrap();

    let a1 = e.add(AddRequest { start: StartMode::Later, queue: Some(q_a), ..AddRequest::new(srv.url("/a1.bin")) }).unwrap();
    let a2 = e.add(AddRequest { start: StartMode::Later, queue: Some(q_a), ..AddRequest::new(srv.url("/a2.bin")) }).unwrap();
    let b1 = e.add(AddRequest { start: StartMode::Later, queue: Some(q_b), ..AddRequest::new(srv.url("/b1.bin")) }).unwrap();
    let _b2 = e.add(AddRequest { start: StartMode::Later, queue: Some(q_b), ..AddRequest::new(srv.url("/b2.bin")) }).unwrap();
    let b3 = e.add(AddRequest { start: StartMode::Later, queue: Some(q_b), ..AddRequest::new(srv.url("/b3.bin")) }).unwrap();

    assert_eq!(e.get(a1).unwrap().queue, Some(q_a));
    assert_eq!(e.get(b1).unwrap().queue, Some(q_b));

    e.start_queue(q_a);
    e.start_queue(q_b);

    let mut saw_both_running = false;
    let mut saw_b_two = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = e.list();
        let a_run = list.iter().filter(|i| i.queue == Some(q_a) && i.status == Status::Running).count();
        let b_run = list.iter().filter(|i| i.queue == Some(q_b) && i.status == Status::Running).count();
        assert!(a_run <= 1, "Alpha exceeded max_active=1: {a_run}");
        assert!(b_run <= 2, "Beta exceeded max_active=2: {b_run}");
        assert!(a_run + b_run <= 4, "exceeded global max_concurrent=4");
        if a_run >= 1 && b_run >= 1 {
            saw_both_running = true;
        }
        if b_run == 2 {
            saw_b_two = true;
        }
        if list.iter().all(|i| i.status == Status::Completed) {
            break;
        }
        assert!(Instant::now() < deadline, "stuck: {list:#?}");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    assert!(saw_both_running, "expected Alpha and Beta to run concurrently");
    assert!(saw_b_two, "expected Beta to run 2 downloads at once");
    // Within Alpha (max_active = 1), a1 finished before or with a2.
    assert!(e.get(a1).unwrap().completed_at.unwrap() <= e.get(a2).unwrap().completed_at.unwrap());
    assert_eq!(e.get(b3).unwrap().status, Status::Completed);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schedule_window_opens_and_closes_only_its_own_queue() {
    let root = temp_dir("q-window");
    let data = body(4 * MB, 32);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 400_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 4;
        s.connections = 1;
    });

    let q_win = e.add_queue("Windowed").unwrap();
    let q_man = e.add_queue("Manual").unwrap();

    let d_win = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q_win), ..AddRequest::new(srv.url("/w.bin")) })
        .unwrap();
    let d_man = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q_man), ..AddRequest::new(srv.url("/m.bin")) })
        .unwrap();

    // Start Manual queue by hand.
    e.start_queue(q_man);
    wait_for(&e, d_man, 10, |i| i.status == Status::Running).await;
    assert_eq!(e.get(d_win).unwrap().status, Status::Queued);

    // Open a schedule window covering the current local minute for Windowed.
    let now = chrono::Local::now().naive_local();
    let cur_min = (now.hour() * 60 + now.minute()) as u16;
    let start_min = (cur_min + 1439) % 1440;
    let stop_min = (cur_min + 5) % 1440;
    let mut cfg = e.queues().into_iter().find(|q| q.queue.id == q_win).unwrap().queue;
    cfg.schedule = Schedule { enabled: true, start_minute: start_min, stop_minute: Some(stop_min), days: vec![] };
    e.update_queue(cfg.clone()).unwrap();

    wait_for(&e, d_win, 10, |i| i.status == Status::Running).await;
    assert!(queue_running(&e, q_win));

    // Move the window completely into the past so the next tick sees it close.
    let past_start = (cur_min + 1430) % 1440;
    let past_stop = (cur_min + 1435) % 1440;
    cfg.schedule = Schedule { enabled: true, start_minute: past_start, stop_minute: Some(past_stop), days: vec![] };
    e.update_queue(cfg).unwrap();

    wait_for(&e, d_win, 10, |i| i.status == Status::Queued).await;
    assert!(!queue_running(&e, q_win));
    // Manual queue must keep running untouched!
    assert!(queue_running(&e, q_man));
    assert_eq!(e.get(d_man).unwrap().status, Status::Running);

    e.stop_queue(q_man);
    wait_for(&e, d_man, 10, |i| i.status == Status::Queued).await;
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn end_action_waits_for_other_queues_and_now_downloads_strongest_wins() {
    let root = temp_dir("q-end-action");
    let fast_srv = TestServer::start(body(100_000, 33), Opts::default()).await;
    let slow_srv = TestServer::start(body(1_200_000, 34), Opts { throttle_bps: 700_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 4;
        s.connections = 1;
    });

    let q_sleep = e.add_queue("SleepQ").unwrap();
    let q_shut = e.add_queue("ShutQ").unwrap();
    for (qid, act) in [(q_sleep, LaterEndAction::Sleep), (q_shut, LaterEndAction::Shutdown)] {
        let mut cfg = e.queues().into_iter().find(|q| q.queue.id == qid).unwrap().queue;
        cfg.end_action = act;
        e.update_queue(cfg).unwrap();
    }

    let mut rx = e.subscribe();

    // SleepQ finishes quickly; ShutQ finishes later; a Now download also runs.
    let d_sleep = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q_sleep), ..AddRequest::new(fast_srv.url("/s.bin")) })
        .unwrap();
    let d_shut = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q_shut), ..AddRequest::new(slow_srv.url("/h.bin")) })
        .unwrap();
    let d_now = e.add(AddRequest::new(slow_srv.url("/n.bin"))).unwrap();

    e.start_queue(q_sleep);
    e.start_queue(q_shut);

    // Wait for SleepQ's download to finish while ShutQ / Now are still running.
    wait_for(&e, d_sleep, 10, done).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Collect any events so far: no QueueFinished should have fired yet!
    let mut finished_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let Event::QueueFinished { .. } = ev {
            finished_events.push(ev);
        }
    }
    assert!(finished_events.is_empty(), "end action fired too early: {finished_events:?}");

    // Now wait for both ShutQ and Now download to complete.
    wait_for(&e, d_shut, 20, done).await;
    wait_for(&e, d_now, 20, done).await;

    // Receive the single coalesced QueueFinished event with strongest action = Shutdown.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(ev @ Event::QueueFinished { .. })) => {
                finished_events.push(ev);
                break;
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    // Give one more tick to confirm no duplicate event arrives.
    tokio::time::sleep(Duration::from_millis(600)).await;
    while let Ok(ev) = rx.try_recv() {
        if let Event::QueueFinished { .. } = ev {
            finished_events.push(ev);
        }
    }

    assert_eq!(finished_events.len(), 1, "expected exactly one QueueFinished: {finished_events:?}");
    match finished_events[0] {
        Event::QueueFinished { queue, finished, failed, action } => {
            assert_eq!(queue, q_shut);
            assert_eq!(finished, 2);
            assert_eq!(failed, 0);
            assert_eq!(action, LaterEndAction::Shutdown);
        }
        _ => unreachable!(),
    }
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn end_action_waits_for_now_download() {
    let root = temp_dir("q-end-now");
    let fast_srv = TestServer::start(body(60_000, 35), Opts::default()).await;
    let slow_srv = TestServer::start(body(1_000_000, 36), Opts { throttle_bps: 600_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 4;
        s.connections = 1;
    });

    let q_exit = e.add_queue("ExitQ").unwrap();
    let mut cfg = e.queues().into_iter().find(|q| q.queue.id == q_exit).unwrap().queue;
    cfg.end_action = LaterEndAction::Exit;
    e.update_queue(cfg).unwrap();

    let mut rx = e.subscribe();
    let d_q = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q_exit), ..AddRequest::new(fast_srv.url("/q.bin")) })
        .unwrap();
    let d_now = e.add(AddRequest::new(slow_srv.url("/now.bin"))).unwrap();

    e.start_queue(q_exit);
    wait_for(&e, d_q, 10, done).await;
    // Queue is done, but Now download is still active -> Exit must wait.
    assert_eq!(e.get(d_now).unwrap().status, Status::Running);
    while let Ok(ev) = rx.try_recv() {
        assert!(!matches!(ev, Event::QueueFinished { .. }), "fired while Now was still running: {ev:?}");
    }

    wait_for(&e, d_now, 20, done).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut got = None;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(ev @ Event::QueueFinished { .. })) => {
                got = Some(ev);
                break;
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    assert_eq!(
        got,
        Some(Event::QueueFinished { queue: q_exit, finished: 1, failed: 0, action: LaterEndAction::Exit })
    );
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_queue_with_running_downloads_moves_them_to_end_of_default() {
    let root = temp_dir("q-remove-run");
    let data = body(3 * MB, 37);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 400_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 4;
        s.connections = 1;
    });

    // Put one download in default queue first.
    let d_def = e
        .add(AddRequest { start: StartMode::Later, ..AddRequest::new(srv.url("/def.bin")) })
        .unwrap();
    let q2 = e.add_queue("TempQ").unwrap();
    let d_run = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q2), ..AddRequest::new(srv.url("/run.bin")) })
        .unwrap();
    let d_wait = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q2), ..AddRequest::new(srv.url("/wait.bin")) })
        .unwrap();

    e.start_queue(q2);
    wait_for(&e, d_run, 10, |i| i.status == Status::Running && i.downloaded > 50_000).await;

    // Remove q2 while d_run is actively downloading and DEFAULT_QUEUE is stopped.
    e.remove_queue(q2).unwrap();

    // d_run must stop back to Queued and belong to DEFAULT_QUEUE.
    wait_for(&e, d_run, 10, |i| i.status == Status::Queued).await;
    assert_eq!(e.get(d_run).unwrap().queue, Some(DEFAULT_QUEUE));
    assert_eq!(e.get(d_wait).unwrap().queue, Some(DEFAULT_QUEUE));
    assert_eq!(e.get(d_def).unwrap().queue, Some(DEFAULT_QUEUE));

    // Order in list: d_def comes BEFORE d_run and d_wait (moved to end of default queue).
    let ids: Vec<_> = e.list().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, vec![d_def, d_run, d_wait]);

    // Starting default queue completes all three.
    srv.set_throttle(0);
    e.start_queue(DEFAULT_QUEUE);
    for id in [d_def, d_run, d_wait] {
        let info = wait_for(&e, id, 20, done).await;
        assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    }
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrates_old_023_and_010_settings_and_active_files() {
    // 1) Migrate 0.2.3 settings + active.json with later_open & legacy Later record without queue field + unknown queue.
    let root = temp_dir("q-mig-023");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let dl_dir = root.join("dl");

    let settings_023 = serde_json::json!({
        "download_dir": dl_dir,
        "max_concurrent": 5,
        "connections": 8,
        "proxy": { "kind": "none" },
        "schedule": {
            "enabled": true,
            "start_minute": 180,
            "stop_minute": 420,
            "days": ["mon", "fri"]
        },
        "later_end_action": "sleep",
        "language": "fa"
    });
    std::fs::write(data_dir.join("settings.json"), serde_json::to_vec_pretty(&settings_023).unwrap()).unwrap();

    let active_023 = serde_json::json!({
        "version": 2,
        "next_id": 10,
        "later_open": true,
        "later_last_run": "2026-12-20",
        "order": [1, 2, 3],
        "downloads": [
            {
                "id": 1,
                "url": "http://127.0.0.1:9/a.bin",
                "file_name": "a.bin",
                "dir": null,
                "path": null,
                "category": "other",
                "total": null,
                "resumable": false,
                "etag": null,
                "last_modified": null,
                "started": false,
                "remaining": [],
                "downloaded": 0,
                "status": "paused",
                "lane": "later",
                "error": null,
                "checksum": null,
                "checksum_ok": null,
                "connections": null,
                "added_at": 100,
                "completed_at": null
            },
            {
                "id": 2,
                "url": "http://127.0.0.1:9/b.bin",
                "file_name": "b.bin",
                "dir": null,
                "path": null,
                "category": "other",
                "total": null,
                "resumable": false,
                "etag": null,
                "last_modified": null,
                "started": false,
                "remaining": [],
                "downloaded": 0,
                "status": "paused",
                "lane": "later",
                "queue": 999,
                "error": null,
                "checksum": null,
                "checksum_ok": null,
                "connections": null,
                "added_at": 101,
                "completed_at": null
            },
            {
                "id": 3,
                "url": "http://127.0.0.1:9/c.bin",
                "file_name": "c.bin",
                "dir": null,
                "path": null,
                "category": "other",
                "total": null,
                "resumable": false,
                "etag": null,
                "last_modified": null,
                "started": false,
                "remaining": [],
                "downloaded": 0,
                "status": "paused",
                "lane": "now",
                "error": null,
                "checksum": null,
                "checksum_ok": null,
                "connections": null,
                "added_at": 102,
                "completed_at": null
            }
        ]
    });
    std::fs::write(data_dir.join("active.json"), serde_json::to_vec_pretty(&active_023).unwrap()).unwrap();

    let e = Engine::start(&data_dir).unwrap();
    let s = e.settings();
    assert_eq!(s.language, "fa");
    assert_eq!(s.max_concurrent, 5);
    assert_eq!(s.queues.len(), 1);
    let q1 = &s.queues[0];
    assert_eq!(q1.id, DEFAULT_QUEUE);
    assert_eq!(q1.name, "");
    assert_eq!(q1.max_active, 5);
    assert_eq!(q1.end_action, LaterEndAction::Sleep);
    assert_eq!(q1.schedule.enabled, true);
    assert_eq!(q1.schedule.start_minute, 180);
    assert_eq!(q1.schedule.stop_minute, Some(420));
    assert_eq!(q1.schedule.days, vec![Weekday::Mon, Weekday::Fri]);

    // Check migrated records: Later without queue -> 1, unknown queue 999 -> 1, Now -> None.
    assert_eq!(e.get(rdm_core::DownloadId(1)).unwrap().queue, Some(DEFAULT_QUEUE));
    assert_eq!(e.get(rdm_core::DownloadId(2)).unwrap().queue, Some(DEFAULT_QUEUE));
    assert_eq!(e.get(rdm_core::DownloadId(3)).unwrap().queue, Some(DEFAULT_QUEUE));
    e.shutdown().await;

    // 2) Migrate 0.1.0 settings (no later_end_action, no theme, no catch).
    let settings_010 = serde_json::json!({
        "download_dir": dl_dir,
        "sort_by_type": false,
        "max_concurrent": 4,
        "connections": 8,
        "proxy": { "kind": "none" },
        "schedule": {
            "enabled": true,
            "start_minute": 60,
            "stop_minute": null,
            "days": ["sat"]
        },
        "resume_on_start": true,
        "read_timeout_secs": 45
    });
    let parsed: Settings = serde_json::from_value(settings_010).unwrap();
    assert!(!parsed.sort_by_type);
    assert_eq!(parsed.read_timeout_secs, 45);
    assert_eq!(parsed.queues.len(), 1);
    assert_eq!(parsed.queues[0].id, DEFAULT_QUEUE);
    assert_eq!(parsed.queues[0].max_active, 4);
    assert_eq!(parsed.queues[0].end_action, LaterEndAction::Nothing);
    assert_eq!(parsed.queues[0].schedule.start_minute, 60);
    assert_eq!(parsed.queues[0].schedule.stop_minute, None);
    assert_eq!(parsed.queues[0].schedule.days, vec![Weekday::Sat]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_in_the_middle_of_a_queue_run_continues_and_finishes() {
    let root = temp_dir("q-restart");
    let data = body(4 * MB, 38);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 1_200_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 2;
        s.connections = 2;
    });

    let q2 = e.add_queue("Overnight").unwrap();
    let mut cfg = e.queues().into_iter().find(|q| q.queue.id == q2).unwrap().queue;
    cfg.end_action = LaterEndAction::Exit;
    e.update_queue(cfg).unwrap();

    let d1 = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q2), ..AddRequest::new(srv.url("/part1.bin")) })
        .unwrap();
    let d2 = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q2), ..AddRequest::new(srv.url("/part2.bin")) })
        .unwrap();

    e.start_queue(q2);
    wait_for(&e, d1, 10, |i| i.downloaded > 800_000).await;
    assert!(queue_running(&e, q2));

    // Shut down mid-run and restart.
    e.shutdown().await;
    drop(e);

    srv.set_throttle(0);
    let e2 = Engine::start(root.join("data")).unwrap();
    let mut rx = e2.subscribe();
    assert!(queue_running(&e2, q2), "queue should still be running after restart");

    let i1 = wait_for(&e2, d1, 20, done).await;
    let i2 = wait_for(&e2, d2, 20, done).await;
    assert_eq!(i1.status, Status::Completed, "{:?}", i1.error);
    assert_eq!(i2.status, Status::Completed, "{:?}", i2.error);
    assert_eq!(std::fs::read(i1.path.unwrap()).unwrap(), data);
    assert_eq!(std::fs::read(i2.path.unwrap()).unwrap(), data);

    // QueueFinished fires once with both downloads counted and Exit action preserved.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut got = None;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(ev @ Event::QueueFinished { .. })) => {
                got = Some(ev);
                break;
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    assert_eq!(
        got,
        Some(Event::QueueFinished { queue: q2, finished: 2, failed: 0, action: LaterEndAction::Exit })
    );
    assert!(!queue_running(&e2, q2));
    e2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn set_queue_set_lane_and_start_now_behaviour() {
    let root = temp_dir("q-set-lane");
    let data = body(200_000, 39);
    let srv = TestServer::start(data.clone(), Opts::default()).await;
    let e = engine(&root, |_| {});

    let q2 = e.add_queue("Docs").unwrap();
    let id = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q2), ..AddRequest::new(srv.url("/doc.bin")) })
        .unwrap();
    assert_eq!(e.get(id).unwrap().queue, Some(q2));
    assert_eq!(e.get(id).unwrap().lane, Lane::Later);

    // set_lane(Later) moves to DEFAULT_QUEUE.
    e.set_lane(id, Lane::Later).unwrap();
    assert_eq!(e.get(id).unwrap().queue, Some(q2));
    e.set_queue(id, Some(DEFAULT_QUEUE)).unwrap();
    assert_eq!(e.get(id).unwrap().queue, Some(DEFAULT_QUEUE));
    assert_eq!(e.get(id).unwrap().lane, Lane::Later);

    // Move back to q2; still queued (not started).
    e.set_queue(id, Some(q2)).unwrap();
    assert_eq!(e.get(id).unwrap().queue, Some(q2));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(srv.st.requests.load(Ordering::Relaxed), 0);

    // start_now starts a queued download immediately and moves it to Now (queue = None).
    e.start_now(id).unwrap();
    let info = wait_for(&e, id, 10, done).await;
    assert_eq!(info.status, Status::Completed);
    assert_eq!(info.lane, Lane::Now);
    assert_eq!(info.queue, Some(q2));

    // Unknown queue errors.
    assert!(e.set_queue(id, Some(999)).is_err());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_takes_paused_ones_stop_and_pause_all_stop_everything() {
    let root = temp_dir("q-start-paused");
    let data = body(900_000, 57);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 150_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 2;
        s.connections = 1;
    });
    let q = e.add_queue("Work").unwrap();
    let mut cfg = e.queues().into_iter().find(|x| x.queue.id == q).unwrap().queue;
    cfg.end_action = rdm_core::LaterEndAction::Shutdown;
    e.update_queue(cfg).unwrap();
    let ids: Vec<_> = (0..3)
        .map(|n| e.add(AddRequest { start: StartMode::Paused, queue: Some(q), ..AddRequest::new(srv.url(&format!("/p{n}.bin"))) }).unwrap())
        .collect();
    let other = e.add(AddRequest { start: StartMode::Paused, ..AddRequest::new(srv.url("/other.bin")) }).unwrap();
    let runs = |id| e.get(id).unwrap().status == Status::Running;
    let open = || e.queues().into_iter().find(|x| x.queue.id == q).unwrap().running;
    let pause = || tokio::time::sleep(Duration::from_millis(900));
    let mut events = e.subscribe();

    // all paused: the start takes them from the top, as many as the settings allow, and no other queue
    e.start_queue(q);
    pause().await;
    assert!(open() && runs(ids[0]) && runs(ids[1]));
    assert_eq!((e.get(ids[2]).unwrap().status, e.get(other).unwrap().status), (Status::Queued, Status::Paused));
    // stop: nothing runs, all wait
    e.stop_queue(q);
    pause().await;
    assert!(!open() && ids.iter().all(|i| e.get(*i).unwrap().status == Status::Queued));

    // one link alone: only that one
    e.resume(ids[2]).unwrap();
    pause().await;
    assert!(!open() && runs(ids[2]) && !runs(ids[0]) && !runs(ids[1]));
    // the queue's stop stops that one too
    e.stop_queue(q);
    pause().await;
    assert_eq!(e.get(ids[2]).unwrap().status, Status::Queued);
    e.resume(ids[2]).unwrap();
    pause().await;
    assert!(runs(ids[2]));
    // pause all stops it, and a started queue too, without the end action
    e.pause_all();
    pause().await;
    assert_eq!(e.get(ids[2]).unwrap().status, Status::Paused);
    e.start_queue(q);
    pause().await;
    assert!(runs(ids[0]));
    e.pause_all();
    pause().await;
    assert!(!open() && ids.iter().all(|i| e.get(*i).unwrap().status == Status::Paused));
    while let Ok(ev) = events.try_recv() {
        assert!(!matches!(ev, rdm_core::Event::QueueFinished { action: rdm_core::LaterEndAction::Shutdown, .. }), "stopped by hand is not finished");
    }
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn now_downloads_and_running_queue_share_global_slots_in_order() {
    let root = temp_dir("q-fair");
    let data = body(300_000, 40);
    let srv = TestServer::start(data.clone(), Opts { throttle_bps: 1_500_000, ..Default::default() }).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 1;
        s.connections = 1;
    });

    let q2 = e.add_queue("Batch").unwrap();
    // Order: q_item1, now_item, q_item2. With max_concurrent=1 and Batch running, order decides.
    let q_item1 = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q2), ..AddRequest::new(srv.url("/q1.bin")) })
        .unwrap();
    let now_item = e.add(AddRequest { start: StartMode::Paused, ..AddRequest::new(srv.url("/n.bin")) }).unwrap();
    let q_item2 = e
        .add(AddRequest { start: StartMode::Later, queue: Some(q2), ..AddRequest::new(srv.url("/q2.bin")) })
        .unwrap();

    e.start_queue(q2);
    wait_for(&e, q_item1, 10, |i| i.status == Status::Running).await;
    // Unpause now_item while q_item1 is running: now_item sits ahead of q_item2 in list order,
    // so q_item2 must not starve now_item.
    e.resume(now_item).unwrap();

    for id in [q_item1, now_item, q_item2] {
        let info = wait_for(&e, id, 20, done).await;
        assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    }
    let t_q1 = e.get(q_item1).unwrap().completed_at.unwrap();
    let t_now = e.get(now_item).unwrap().completed_at.unwrap();
    let t_q2 = e.get(q_item2).unwrap().completed_at.unwrap();
    assert!(t_q1 <= t_now && t_now <= t_q2, "order violated: q1={t_q1}, now={t_now}, q2={t_q2}");
    e.shutdown().await;
}

/// Links that were started (not put off) run in the order of the list, as many together as their queue allows,
/// and share the speed limit of the queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn started_links_keep_to_the_number_and_speed_of_their_queue() {
    let root = temp_dir("q-started");
    let srv = TestServer::start(body(300_000, 7), Opts::default()).await;
    let e = engine(&root, |s| {
        s.max_concurrent = 4;
        s.connections = 1;
    });
    let q = e.add_queue("Series").unwrap();
    let mut cfg = e.queues().into_iter().find(|x| x.queue.id == q).unwrap().queue;
    cfg.max_active = 1;
    cfg.speed_limit = 600_000;
    e.update_queue(cfg).unwrap();
    let t0 = Instant::now();
    let ids: Vec<_> = (0..4).map(|k| e.add(AddRequest { queue: Some(q), ..AddRequest::new(srv.url(&format!("/s{k}.bin"))) }).unwrap()).collect();
    let mut order = vec![];
    while order.len() < 4 {
        assert!(t0.elapsed() < Duration::from_secs(20), "stuck: {:#?}", e.list());
        let list = e.list();
        assert!(list.iter().filter(|i| i.status == Status::Running).count() <= 1, "more than one at a time");
        for i in list.iter().filter(|i| i.status == Status::Completed) {
            if !order.contains(&i.id) {
                order.push(i.id);
            }
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(order, ids);
    // 1.2 MB at 0.6 MB/s
    assert!(t0.elapsed() > Duration::from_millis(1400), "the queue's speed limit was not kept: {:?}", t0.elapsed());
}
