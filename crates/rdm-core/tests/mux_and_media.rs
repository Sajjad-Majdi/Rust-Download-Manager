//! Direct dual-file muxing (Item 3: MP4+M4A fragmented & non-fragmented,
//! WebM+Opus) and real-ffmpeg verification of Item 2 (HLS TS+TS, HLS TS+ADTS,
//! DASH WebM VP9+Opus) + full ffprobe/ffmpeg decode checks.
mod common;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use common::{done, engine, temp_dir, wait_for};
use rdm_core::{AddRequest, MediaKind, MediaSpec, Status};

struct Site {
    files: Mutex<HashMap<String, Vec<u8>>>,
    ranges: bool,
    hits: Mutex<Vec<String>>,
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
                let Some(body) = site.files.lock().unwrap().get(&path).cloned() else {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                };
                let ctype = if path.ends_with(".m3u8") {
                    "application/vnd.apple.mpegurl"
                } else if path.ends_with(".mpd") {
                    "application/dash+xml"
                } else if path.ends_with(".webm") {
                    "video/webm"
                } else if path.ends_with(".m4a") {
                    "audio/mp4"
                } else if path.ends_with(".mp4") {
                    "video/mp4"
                } else {
                    "application/octet-stream"
                };
                let range = range.filter(|_| site.ranges);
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
            });
        }
    });
    format!("http://{addr}")
}

fn to_wsl_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if let Some(rest) = s.strip_prefix("C:/").or_else(|| s.strip_prefix("c:/")) {
        format!("/mnt/c/{rest}")
    } else if let Some(rest) = s.strip_prefix("D:/").or_else(|| s.strip_prefix("d:/")) {
        format!("/mnt/d/{rest}")
    } else {
        s
    }
}

fn run_wsl(cmd: &str) -> Option<(bool, String, String)> {
    let out = Command::new("wsl")
        .args(["-d", "browser-test", "-u", "bt", "--", "bash", "-lc", cmd])
        .output()
        .ok()?;
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// Runs ffprobe + full ffmpeg decode on `path` in WSL and verifies video + audio + duration.
fn verify_media_file(path: &Path, min_secs: f64, max_secs: f64) {
    let wp = to_wsl_path(path);
    let (ok, stdout, stderr) = run_wsl(&format!(
        "ffprobe -v error -show_entries stream=codec_type,codec_name -show_entries format=duration -of json '{}'",
        wp
    ))
    .expect("wsl ffprobe runs");
    assert!(ok, "ffprobe failed on {}: {stderr}", path.display());
    let j: serde_json::Value = serde_json::from_str(&stdout).expect("ffprobe json");
    let streams = j["streams"].as_array().expect("streams");
    let has_v = streams.iter().any(|s| s["codec_type"] == "video");
    let has_a = streams.iter().any(|s| s["codec_type"] == "audio");
    assert!(has_v && has_a, "expected both video and audio in {}: {stdout}", path.display());
    let dur: f64 = j["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    assert!(
        dur >= min_secs && dur <= max_secs,
        "duration {dur}s out of [{min_secs}, {max_secs}] for {}: {stdout}",
        path.display()
    );
    let (dec_ok, _, dec_err) = run_wsl(&format!("ffmpeg -v error -i '{}' -f null -", wp)).expect("ffmpeg decode");
    assert!(dec_ok && dec_err.trim().is_empty(), "ffmpeg decode errors on {}: {dec_err}", path.display());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_incompatible_containers_refused_before_full_download() {
    let root = temp_dir("mux-incompat");
    let mut files = HashMap::new();
    let mut mp4_fake = vec![0, 0, 0, 16, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 0, 0];
    mp4_fake.resize(200_000, 0);
    let mut webm_fake = vec![0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81, 0x01];
    webm_fake.resize(200_000, 0);
    files.insert("/v.mp4".into(), mp4_fake);
    files.insert("/a.webm".into(), webm_fake);
    let s = Arc::new(Site { files: Mutex::new(files), ranges: true, hits: Mutex::new(vec![]) });
    let base = serve(s.clone());
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest {
        media: Some(MediaSpec {
            kind: MediaKind::Direct,
            audio_url: Some(format!("{base}/a.webm")),
            title: Some("Bad Mix".into()),
            ..Default::default()
        }),
        ..AddRequest::new(format!("{base}/v.mp4"))
    }).unwrap();
    let info = wait_for(&e, id, 20, |i| i.status == Status::Failed).await;
    assert!(info.error.unwrap_or_default().to_lowercase().contains("format"));
    // Only the 2 initial 32-byte probes happened; never downloaded full 200 KB files.
    assert_eq!(s.hits.lock().unwrap().len(), 2);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_ffmpeg_hls_ts_dash_webm_and_direct_mux_decode_cleanly() {
    // Only runs when WSL browser-test + ffmpeg is available.
    if run_wsl("which ffmpeg ffprobe").is_none_or(|(ok, _, _)| !ok) {
        return;
    }
    let root = temp_dir("real-mux");
    let gen_dir = root.join("gen");
    std::fs::create_dir_all(&gen_dir).unwrap();
    let wg = to_wsl_path(&gen_dir);

    // Generate real 4-second media assets in WSL with ffmpeg:
    // 1. Standard non-fragmented MP4 video + M4A audio
    // 2. Fragmented MP4 video + fragmented M4A audio
    // 3. WebM VP9 video + WebM Opus audio
    // 4. HLS MPEG-TS video + separate MPEG-TS audio + separate raw ADTS audio
    // 5. DASH WebM (VP9 + Opus)
    let script = format!(
        r#"set -e
cd '{wg}'
# 1. Standard MP4 video + M4A audio
ffmpeg -y -v error -f lavfi -i testsrc2=size=320x180:rate=25:duration=4 -c:v libx264 -pix_fmt yuv420p -g 25 v_std.mp4
ffmpeg -y -v error -f lavfi -i sine=frequency=440:sample_rate=48000:duration=4 -c:a aac -b:a 96k a_std.m4a
# 2. Fragmented MP4 video + fragmented M4A audio
ffmpeg -y -v error -i v_std.mp4 -c copy -movflags frag_keyframe+empty_moov+default_base_moof v_frag.mp4
ffmpeg -y -v error -i a_std.m4a -c copy -movflags frag_keyframe+empty_moov+default_base_moof a_frag.m4a
# 3. Direct WebM VP9 video + WebM Opus audio
ffmpeg -y -v error -f lavfi -i testsrc2=size=320x180:rate=25:duration=4 -c:v libvpx-vp9 -b:v 200k -g 25 -deadline realtime v.webm
ffmpeg -y -v error -f lavfi -i sine=frequency=520:sample_rate=48000:duration=4 -c:a libopus -b:a 64k a.webm
# 4. HLS TS video + separate TS audio + raw ADTS audio
mkdir -p hls
ffmpeg -y -v error -i v_std.mp4 -c copy -hls_time 2 -hls_list_size 0 -hls_segment_filename hls/v%d.ts hls/v.m3u8
ffmpeg -y -v error -i a_std.m4a -c copy -hls_time 2 -hls_list_size 0 -hls_segment_filename hls/a%d.ts hls/a.m3u8
ffmpeg -y -v error -i a_std.m4a -c copy -f segment -segment_time 2 -segment_format adts -segment_list hls/adts.m3u8 hls/adts%d.aac
# 5. DASH WebM VP9 + Opus
mkdir -p dashw
(cd dashw && ffmpeg -y -v error -i ../v.webm -i ../a.webm -map 0:v -map 1:a -c copy -f dash -seg_duration 2 manifest.mpd)
"#
    );
    let (ok, _, err) = run_wsl(&script).expect("generate fixtures");
    assert!(ok, "ffmpeg fixture gen failed: {err}");

    // Load all generated files into our local HTTP test server.
    let mut files = HashMap::new();
    for rel in [
        "v_std.mp4", "a_std.m4a", "v_frag.mp4", "a_frag.m4a", "v.webm", "a.webm",
    ] {
        files.insert(format!("/{rel}"), std::fs::read(gen_dir.join(rel)).unwrap());
    }
    for sub in ["hls", "dashw"] {
        for ent in std::fs::read_dir(gen_dir.join(sub)).unwrap() {
            let ent = ent.unwrap();
            let name = ent.file_name().to_string_lossy().into_owned();
            files.insert(format!("/{sub}/{name}"), std::fs::read(ent.path()).unwrap());
        }
    }
    // Create HLS master playlists: one TS+TS, one TS+ADTS.
    let master_ts = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Main\",DEFAULT=YES,URI=\"a.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=1000000,RESOLUTION=320x180,AUDIO=\"a\"
v.m3u8
";
    let master_adts = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Main\",DEFAULT=YES,URI=\"adts.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=1000000,RESOLUTION=320x180,AUDIO=\"a\"
v.m3u8
";
    files.insert("/hls/master_ts.m3u8".into(), master_ts.as_bytes().to_vec());
    files.insert("/hls/master_adts.m3u8".into(), master_adts.as_bytes().to_vec());

    let s = Arc::new(Site { files: Mutex::new(files.clone()), ranges: true, hits: Mutex::new(vec![]) });
    let base = serve(s);
    // Also a server that ignores Range headers (200 OK with whole body).
    let s_norange = Arc::new(Site { files: Mutex::new(files), ranges: false, hits: Mutex::new(vec![]) });
    let base_norange = serve(s_norange);

    let e = engine(&root, |st| st.connections = 4);

    // Case A: Direct non-fragmented MP4 + M4A
    let id = e.add(AddRequest {
        media: Some(MediaSpec {
            kind: MediaKind::Direct,
            audio_url: Some(format!("{base}/a_std.m4a")),
            title: Some("Direct Std 1.0".into()),
            ..Default::default()
        }),
        ..AddRequest::new(format!("{base}/v_std.mp4"))
    }).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "std mp4: {:?}", info.error);
    let p = info.path.unwrap();
    assert_eq!(p.file_name().unwrap(), "Direct Std 1.0.mp4");
    verify_media_file(&p, 3.5, 4.5);

    // Case B: Direct fragmented MP4 + M4A (against server ignoring ranges!)
    let id = e.add(AddRequest {
        media: Some(MediaSpec {
            kind: MediaKind::Direct,
            audio_url: Some(format!("{base_norange}/a_frag.m4a")),
            title: Some("Direct Frag 2.0".into()),
            ..Default::default()
        }),
        ..AddRequest::new(format!("{base_norange}/v_frag.mp4"))
    }).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "frag mp4: {:?}", info.error);
    let p = info.path.unwrap();
    assert_eq!(p.file_name().unwrap(), "Direct Frag 2.0.mp4");
    verify_media_file(&p, 3.5, 4.5);

    // Case C: Direct WebM VP9 + Opus
    let id = e.add(AddRequest {
        media: Some(MediaSpec {
            kind: MediaKind::Direct,
            audio_url: Some(format!("{base}/a.webm")),
            title: Some("Direct WebM 3.0".into()),
            ..Default::default()
        }),
        ..AddRequest::new(format!("{base}/v.webm"))
    }).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "direct webm: {:?}", info.error);
    let p = info.path.unwrap();
    assert_eq!(p.file_name().unwrap(), "Direct WebM 3.0.webm");
    verify_media_file(&p, 3.5, 4.5);

    // Case D: HLS TS video + separate TS audio -> ONE playable MP4!
    let id = e.add(AddRequest {
        file_name: Some("HLS TS Audio 1.5".into()),
        ..AddRequest::new(format!("{base}/hls/master_ts.m3u8"))
    }).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "hls ts+ts: {:?}", info.error);
    let p = info.path.unwrap();
    assert_eq!(p.file_name().unwrap(), "HLS TS Audio 1.5.mp4");
    verify_media_file(&p, 3.5, 4.5);

    // Case E: HLS TS video + separate raw ADTS audio -> ONE playable MP4!
    let id = e.add(AddRequest {
        file_name: Some("HLS ADTS 2.5".into()),
        ..AddRequest::new(format!("{base}/hls/master_adts.m3u8"))
    }).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "hls ts+adts: {:?}", info.error);
    let p = info.path.unwrap();
    assert_eq!(p.file_name().unwrap(), "HLS ADTS 2.5.mp4");
    verify_media_file(&p, 3.5, 4.5);

    // Case F: DASH WebM (VP9 + Opus) -> ONE playable WebM!
    let id = e.add(AddRequest {
        file_name: Some("DASH WebM 4.0".into()),
        ..AddRequest::new(format!("{base}/dashw/manifest.mpd"))
    }).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "dash webm: {:?}", info.error);
    let p = info.path.unwrap();
    assert_eq!(p.file_name().unwrap(), "DASH WebM 4.0.webm");
    verify_media_file(&p, 3.5, 4.5);

    e.shutdown().await;
}
