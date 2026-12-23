//! Local tests for Item 7: component installation with source fallback, resume,
//! SHA-256 verification, bad-checksum rejection, daily update check, and status.
mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{engine, temp_dir};
use rdm_core::site::{self, SiteError, ToolSources};
use rdm_core::AddRequest;
use sha2::{Digest, Sha256};

fn sha256_hex(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for x in d.as_slice() {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn component_install_fallback_resume_and_checksum_verification() {
    let root = temp_dir("site-comp");
    let e = engine(&root, |_| {});

    // 1) Before install: formats returns NeedsComponent with component size.
    let err = e.formats(&AddRequest::new("https://www.youtube.com/watch?v=dQw4w9WgXcQ")).await.unwrap_err();
    assert!(matches!(err, SiteError::NeedsComponent { size } if size > 0), "{err:?}");
    let st0 = e.component_status();
    assert!(!st0.installed && !st0.loading);

    // 2) Fake binaries + SHA2-256SUMS served by local HTTP server:
    //    - Primary `/yt-dlp.exe` breaks off after 4096 bytes (simulates interrupted download)
    //    - Mirror `/mirror/yt-dlp.exe` supports Range and finishes the rest (tests fallback + resume!)
    //    - `/bad/yt-dlp.exe` returns corrupted bytes (tests SHA-256 mismatch rejection!)
    let yt_bytes: Vec<u8> = (0..64_000u32).map(|i| (i * 13 % 251) as u8).collect();
    let qjs_bytes: Vec<u8> = (0..16_000u32).map(|i| (i * 17 % 241) as u8).collect();
    let yt_sha = sha256_hex(&yt_bytes);
    let qjs_sha = sha256_hex(&qjs_bytes);
    let sums = format!("{yt_sha}  yt-dlp.exe\n{qjs_sha}  qjs.exe\n");

    let range_resumed = Arc::new(AtomicUsize::new(0));
    let sums_hits = Arc::new(AtomicUsize::new(0));
    let sums_state = Arc::new(Mutex::new(sums.clone()));
    let yt_state = Arc::new(Mutex::new(yt_bytes.clone()));

    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    {
        let range_resumed = range_resumed.clone();
        let sums_hits = sums_hits.clone();
        let sums_state = sums_state.clone();
        let yt_state = yt_state.clone();
        let qjs_bytes = qjs_bytes.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut buf = [0u8; 4096];
                let mut req = Vec::new();
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let txt = String::from_utf8_lossy(&req).to_string();
                let path = txt.split(' ').nth(1).unwrap_or("/").to_string();
                let range_start: Option<usize> = txt.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("range") {
                        v.trim().strip_prefix("bytes=")?.split_once('-')?.0.parse().ok()
                    } else {
                        None
                    }
                });
                match path.as_str() {
                    "/SHA2-256SUMS" | "/mirror/SHA2-256SUMS" => {
                        sums_hits.fetch_add(1, Ordering::SeqCst);
                        let body = sums_state.lock().unwrap().clone();
                        let h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = s.write_all(h.as_bytes());
                        let _ = s.write_all(body.as_bytes());
                    }
                    "/yt-dlp.exe" => {
                        // Primary cuts connection early after 4096 bytes!
                        let body = yt_state.lock().unwrap().clone();
                        let h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = s.write_all(h.as_bytes());
                        let _ = s.write_all(&body[..4096]);
                    }
                    "/mirror/yt-dlp.exe" => {
                        let body = yt_state.lock().unwrap().clone();
                        if let Some(off) = range_start.filter(|&o| o > 0 && o < body.len()) {
                            range_resumed.fetch_add(1, Ordering::SeqCst);
                            let part = &body[off..];
                            let h = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {off}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len() - 1,
                                body.len(),
                                part.len()
                            );
                            let _ = s.write_all(h.as_bytes());
                            let _ = s.write_all(part);
                        } else {
                            let h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = s.write_all(h.as_bytes());
                            let _ = s.write_all(&body);
                        }
                    }
                    "/qjs.exe" | "/mirror/qjs.exe" => {
                        let h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", qjs_bytes.len());
                        let _ = s.write_all(h.as_bytes());
                        let _ = s.write_all(&qjs_bytes);
                    }
                    "/bad/yt-dlp.exe" => {
                        let bad = vec![0xAAu8; 1024];
                        let h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bad.len());
                        let _ = s.write_all(h.as_bytes());
                        let _ = s.write_all(&bad);
                    }
                    _ => {
                        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
    }

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let bad_sources = ToolSources {
        ytdlp: vec![format!("http://{addr}/bad/yt-dlp.exe")],
        ytdlp_sums: vec![format!("http://{addr}/SHA2-256SUMS")],
        qjs: vec![format!("http://{addr}/qjs.exe")],
        qjs_sums: vec![format!("http://{addr}/SHA2-256SUMS")],
    };
    let bad_dir = root.join("bad-data");
    site::start_install_with_sources(bad_dir.clone(), client.clone(), bad_sources);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let st = site::status(&bad_dir);
        if !st.loading {
            assert!(!st.installed, "bad checksum must NOT install");
            assert!(st.error.unwrap_or_default().contains("checksum"), "expected checksum error");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // 3) Valid install with primary drop + mirror resume + SHA-256 verification!
    let good_sources = ToolSources {
        ytdlp: vec![format!("http://{addr}/yt-dlp.exe"), format!("http://{addr}/mirror/yt-dlp.exe")],
        ytdlp_sums: vec![format!("http://{addr}/SHA2-256SUMS")],
        qjs: vec![format!("http://{addr}/qjs.exe")],
        qjs_sums: vec![format!("http://{addr}/SHA2-256SUMS")],
    };
    site::start_install_with_sources(e.data_dir(), client.clone(), good_sources.clone());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let st = e.component_status();
        if !st.loading {
            assert!(st.installed, "install failed: {:?}", st.error);
            assert_eq!(st.percent, 100);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(range_resumed.load(Ordering::SeqCst) >= 1, "expected mirror to resume partial file via Range");
    assert_eq!(std::fs::read(site::ytdlp_path(&e.data_dir())).unwrap(), yt_bytes);
    assert_eq!(std::fs::read(site::qjs_path(&e.data_dir())).unwrap(), qjs_bytes);

    // 4) Daily update check: calling again immediately does NOT hit the server!
    let hits_before = sums_hits.load(Ordering::SeqCst);
    assert!(!site::maybe_check_update(&e.data_dir(), &client, &good_sources, false).await);
    assert_eq!(sums_hits.load(Ordering::SeqCst), hits_before, "update check must run at most once per day");

    // 5) On site failure (on_failure=true): checks server and updates when checksum changed!
    let yt_v2: Vec<u8> = (0..32_000u32).map(|i| (i * 29 % 251) as u8).collect();
    let yt_v2_sha = sha256_hex(&yt_v2);
    *yt_state.lock().unwrap() = yt_v2.clone();
    *sums_state.lock().unwrap() = format!("{yt_v2_sha}  yt-dlp.exe\n{qjs_sha}  qjs.exe\n");
    assert!(site::maybe_check_update(&e.data_dir(), &client, &good_sources, true).await);
    assert_eq!(std::fs::read(site::ytdlp_path(&e.data_dir())).unwrap(), yt_v2);

    e.shutdown().await;
}
