//! Real-internet verification tests (Item 8):
//! - YouTube (`https://www.youtube.com/watch?v=jNQXAC9IVRw`) through local proxy `http://127.0.0.1:10820`
//!   whose certificate file is named by `RDM_TEST_CERT`
//! - Aparat (`https://www.aparat.com/v/q45xwm3`) direct (no proxy)
//!
//! Marked `#[ignore]` so normal `cargo test --offline` never touches the network.
//! Run explicitly with:
//! `cargo test --offline -p rdm-core --test real_sites -- --ignored --nocapture --test-threads=1`

mod common;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{engine, temp_dir};
use rdm_core::{AddRequest, DownloadId, DownloadInfo, Engine, MediaKind, MediaSpec, ProxyConfig, Status};

fn copy_local_tools(data_dir: &Path) {
    let tools_dst = data_dir.join("tools");
    std::fs::create_dir_all(&tools_dst).unwrap();
    // a folder with yt-dlp.exe and qjs.exe
    let src = std::path::PathBuf::from(std::env::var_os("RDM_TEST_TOOLS").expect("RDM_TEST_TOOLS"));
    std::fs::copy(src.join("yt-dlp.exe"), tools_dst.join("yt-dlp.exe"))
        .expect("yt-dlp.exe must be in RDM_TEST_TOOLS");
    std::fs::copy(src.join("qjs.exe"), tools_dst.join("qjs.exe"))
        .expect("qjs.exe must be in RDM_TEST_TOOLS");
}

fn to_wsl_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.len() >= 2 && s.as_bytes()[1] == b':' {
        let drive = (s.as_bytes()[0] as char).to_ascii_lowercase();
        format!("/mnt/{drive}{}", &s[2..])
    } else {
        s
    }
}

fn verify_media_wsl(file: &Path, min_dur: f64, max_dur: f64) -> (String, String, u64, u64, f64) {
    let wp = to_wsl_path(file);
    let probe_cmd = format!(
        "ffprobe -v error -show_entries format=duration,format_name:stream=codec_type,codec_name,width,height -of json '{}'",
        wp.replace('\'', "'\\''")
    );
    let out = Command::new("wsl")
        .args(["-d", "browser-test", "-u", "bt", "--", "bash", "-lc", &probe_cmd])
        .output()
        .expect("wsl ffprobe failed to launch");
    assert!(
        out.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("invalid ffprobe json");
    let streams = json["streams"].as_array().expect("no streams");
    let v = streams
        .iter()
        .find(|s| s["codec_type"].as_str() == Some("video"))
        .expect("missing video stream");
    let a = streams
        .iter()
        .find(|s| s["codec_type"].as_str() == Some("audio"))
        .expect("missing audio stream");
    let vcodec = v["codec_name"].as_str().unwrap_or("?").to_string();
    let acodec = a["codec_name"].as_str().unwrap_or("?").to_string();
    let width = v["width"].as_u64().unwrap_or(0);
    let height = v["height"].as_u64().unwrap_or(0);
    assert!(width > 0 && height > 0, "invalid video dimensions {width}x{height}");
    let dur: f64 = json["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    assert!(
        dur >= min_dur && dur <= max_dur,
        "duration {dur:.2}s outside [{min_dur}, {max_dur}]"
    );

    // Full decode check with zero errors
    let dec_cmd = format!("ffmpeg -v error -i '{}' -f null -", wp.replace('\'', "'\\''"));
    let dec = Command::new("wsl")
        .args(["-d", "browser-test", "-u", "bt", "--", "bash", "-lc", &dec_cmd])
        .output()
        .expect("wsl ffmpeg decode failed to launch");
    let dec_err = String::from_utf8_lossy(&dec.stderr);
    assert!(
        dec.status.success() && dec_err.trim().is_empty(),
        "full decode error: status={:?} stderr={dec_err}",
        dec.status
    );
    (vcodec, acodec, width, height, dur)
}

async fn wait_done(engine: &Engine, id: DownloadId, timeout: Duration) -> DownloadInfo {
    let deadline = Instant::now() + timeout;
    loop {
        let info = engine.get(id).expect("record vanished");
        match info.status {
            Status::Completed => return info,
            Status::Failed => panic!("download {id:?} failed: {:?}", info.error),
            _ => {}
        }
        assert!(
            Instant::now() < deadline,
            "download {id:?} timed out (status={:?}, done={})",
            info.status,
            info.downloaded
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn real_youtube_formats_and_short_video_through_proxy() {
    let cert = std::path::PathBuf::from(std::env::var_os("RDM_TEST_CERT").expect("RDM_TEST_CERT"));
    assert!(cert.exists(), "proxy cert bundle missing at {}", cert.display());
    unsafe {
        std::env::set_var("SSL_CERT_FILE", &cert);
    }

    let root = temp_dir("real-yt");
    let e = engine(&root, |cfg| {
        cfg.connections = 4;
        cfg.proxy = ProxyConfig::Http {
            url: "http://127.0.0.1:10820".into(),
        };
    });
    copy_local_tools(&root.join("data"));

    let yt_url = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
    let fmt = e
        .formats(&AddRequest::new(yt_url))
        .await
        .expect("YouTube formats failed");
    println!("YT title={} dur={:?} rows={}", fmt.title, fmt.duration, fmt.rows.len());
    for r in &fmt.rows {
        println!(
            "  row id={} {}p fps={} fmt={} size={:?} approx={} audio_only={} note={}",
            r.id, r.height, r.fps, r.format, r.size, r.approx, r.audio_only, r.note
        );
    }
    assert!(fmt.title.contains("Me at the zoo"), "unexpected title: {}", fmt.title);
    assert!(fmt.rows.iter().any(|r| !r.audio_only), "expected video rows");
    assert!(fmt.rows.iter().any(|r| r.audio_only), "expected audio-only row");

    // Pick a dual-track adaptive row (video+audio joined by OUR engine!) with smallest height to stay light.
    let chosen = fmt
        .rows
        .iter()
        .filter(|r| !r.audio_only && r.id.contains('+'))
        .min_by_key(|r| r.height)
        .or_else(|| fmt.rows.iter().filter(|r| !r.audio_only).min_by_key(|r| r.height))
        .expect("no video row");
    println!("YT downloading chosen row: id={} {}p {}", chosen.id, chosen.height, chosen.format);

    let mut req = AddRequest::new(yt_url);
    req.media = Some(MediaSpec {
        kind: MediaKind::Page,
        video: Some(chosen.id.clone()),
        title: Some(fmt.title.clone()),
        ..Default::default()
    });
    let id = e.add(req).unwrap();
    let info = wait_done(&e, id, Duration::from_secs(120)).await;
    let file = info.path.expect("missing path");
    let bytes = std::fs::metadata(&file).unwrap().len();
    println!("YT completed file={} bytes={}", file.display(), bytes);
    assert!(bytes > 50_000, "file too small: {bytes}");

    let (vc, ac, w, h, dur) = verify_media_wsl(&file, 17.0, 21.0);
    println!("YT ffprobe+decode OK: video={vc}({w}x{h}) audio={ac} dur={dur:.2}s bytes={bytes}");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn real_aparat_formats_and_short_video_direct() {
    let root = temp_dir("real-aparat");
    let e = engine(&root, |cfg| {
        cfg.connections = 4;
        cfg.proxy = ProxyConfig::None;
    });
    copy_local_tools(&root.join("data"));

    let ap_url = "https://www.aparat.com/v/q45xwm3";
    let fmt = e
        .formats(&AddRequest::new(ap_url))
        .await
        .expect("Aparat formats failed");
    println!("Aparat title={} dur={:?} rows={}", fmt.title, fmt.duration, fmt.rows.len());
    for r in &fmt.rows {
        println!(
            "  row id={} {}p fmt={} size={:?} note={}",
            r.id, r.height, r.format, r.size, r.note
        );
    }
    assert!(!fmt.rows.is_empty(), "expected Aparat format rows");

    let chosen = fmt
        .rows
        .iter()
        .filter(|r| !r.audio_only)
        .min_by_key(|r| r.height)
        .expect("no video row");
    println!("Aparat downloading chosen row: id={} {}p {}", chosen.id, chosen.height, chosen.format);

    let mut req = AddRequest::new(ap_url);
    req.media = Some(MediaSpec {
        kind: MediaKind::Page,
        video: Some(chosen.id.clone()),
        title: Some(fmt.title.clone()),
        ..Default::default()
    });
    let id = e.add(req).unwrap();
    let info = wait_done(&e, id, Duration::from_secs(120)).await;
    let file = info.path.expect("missing path");
    let bytes = std::fs::metadata(&file).unwrap().len();
    println!("Aparat completed file={} bytes={}", file.display(), bytes);
    assert!(bytes > 50_000, "file too small: {bytes}");

    let (vc, ac, w, h, dur) = verify_media_wsl(&file, 65.0, 85.0);
    println!("Aparat ffprobe+decode OK: video={vc}({w}x{h}) audio={ac} dur={dur:.2}s bytes={bytes}");

    let _ = std::fs::remove_dir_all(&root);
}
