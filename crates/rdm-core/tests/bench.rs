//! Disk speed of a fast local download (run by hand):
//! `RDM_BENCH_DIR=D:\x RDM_BENCH_MB=1024 cargo test --release -p rdm-core --test bench -- --ignored --nocapture`
//! The server is local and unthrottled, so the disk and the save cadence
//! set the speed.
mod common;

use std::time::Instant;

use common::*;
use rdm_core::{AddRequest, Status};

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn bench_local_download() {
    let dir = std::env::var("RDM_BENCH_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| temp_dir("bench"));
    let mb: usize = std::env::var("RDM_BENCH_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(512);
    let runs: usize = std::env::var("RDM_BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let srv = TestServer::start(vec![], Opts { virtual_len: (mb * 1024 * 1024) as u64, ..Default::default() }).await;
    let mut speeds = vec![];
    for run in 0..runs {
        let root = dir.join(format!("run{run}-{}", std::process::id()));
        let e = engine(&root, |s| s.connections = 8);
        let t = Instant::now();
        let id = e.add(AddRequest::new(srv.url("/bench.bin"))).unwrap();
        let info = wait_for(&e, id, 600, done).await;
        let secs = t.elapsed().as_secs_f64();
        assert_eq!(info.status, Status::Completed, "{:?}", info.error);
        let speed = mb as f64 / secs;
        println!("run {run}: {mb} MB in {secs:.2} s = {speed:.0} MB/s");
        speeds.push(speed);
        e.shutdown().await;
        drop(e);
        let _ = std::fs::remove_dir_all(&root);
    }
    speeds.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("BENCH median {:.0} MB/s over {} runs", speeds[speeds.len() / 2], speeds.len());
}
