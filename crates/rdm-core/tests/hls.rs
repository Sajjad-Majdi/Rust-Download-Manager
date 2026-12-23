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
    assert!(info.error.unwrap_or_default().to_lowercase().contains("live"));
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hls_separate_fmp4_audio_choice_inline_extensionless_and_dots() {
    use rdm_core::testing::{mp4, mp4_describe};
    use rdm_core::{MediaKind, MediaSpec};

    let root = temp_dir("hls-sep-fmp4");
    let mut files = HashMap::new();
    let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,URI=\"audio_en.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Persian\",LANGUAGE=\"fa\",URI=\"audio_fa.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,AUDIO=\"aud\"
v360.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080,AUDIO=\"aud\"
v1080.m3u8
";
    let v360 = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"v360_init.mp4\"\n#EXTINF:2,\nv360_0.m4s\n#EXTINF:2,\nv360_1.m4s\n#EXT-X-ENDLIST\n";
    let v1080 = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"v1080_init.mp4\"\n#EXTINF:2,\nv1080_0.m4s\n#EXTINF:2,\nv1080_1.m4s\n#EXT-X-ENDLIST\n";
    let a_en = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"aen_init.mp4\"\n#EXTINF:2,\naen_0.m4s\n#EXTINF:2,\naen_1.m4s\n#EXT-X-ENDLIST\n";
    let a_fa = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"afa_init.mp4\"\n#EXTINF:2,\nafa_0.m4s\n#EXTINF:2,\nafa_1.m4s\n#EXT-X-ENDLIST\n";

    // Extensionless URL served with application/octet-stream!
    files.insert("/stream".into(), master.as_bytes().to_vec());
    files.insert("/v360.m3u8".into(), v360.as_bytes().to_vec());
    files.insert("/v1080.m3u8".into(), v1080.as_bytes().to_vec());
    files.insert("/audio_en.m3u8".into(), a_en.as_bytes().to_vec());
    files.insert("/audio_fa.m3u8".into(), a_fa.as_bytes().to_vec());
    files.insert("/v360_init.mp4".into(), mp4::init(1, 1000, b"vide", 0));
    files.insert("/v1080_init.mp4".into(), mp4::init(1, 1000, b"vide", 0));
    files.insert("/aen_init.mp4".into(), mp4::init(1, 48000, b"soun", 0));
    files.insert("/afa_init.mp4".into(), mp4::init(1, 48000, b"soun", 0));
    for i in 0..2 {
        files.insert(format!("/v360_{i}.m4s"), mp4::fragment(1, i + 1, i as u64 * 2000, b"V360DATA", None));
        files.insert(format!("/v1080_{i}.m4s"), mp4::fragment(1, i + 1, i as u64 * 2000, b"V1080DAT", None));
        files.insert(format!("/aen_{i}.m4s"), mp4::fragment(1, i + 1, i as u64 * 96000, b"AEN_DATA", None));
        files.insert(format!("/afa_{i}.m4s"), mp4::fragment(1, i + 1, i as u64 * 96000, b"AFA_DATA", None));
    }

    let site = Arc::new(Site { files: Mutex::new(files), delay_ms: 0, hits: Mutex::new(vec![]), served: AtomicUsize::new(0) });
    let base = serve(site.clone());
    let e = engine(&root, |s| s.connections = 4);

    // 1) Extensionless manifest + default best (1080p + English audio) + title with dots!
    let id = e.add(AddRequest {
        file_name: Some("Episode 1.5".into()),
        ..AddRequest::new(format!("{base}/stream?token=xyz"))
    }).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.path.unwrap();
    assert_eq!(path.file_name().unwrap(), "Episode 1.5.mp4");
    let out = std::fs::read(&path).unwrap();
    assert_eq!(
        mp4_describe(&out).unwrap(),
        "ftyp moov[trak1][trak2][trex1][trex2] moof(1,t1) mdat moof(2,t2) mdat moof(3,t1) mdat moof(4,t2) mdat"
    );
    assert!(out.windows(8).any(|w| w == b"V1080DAT") && out.windows(8).any(|w| w == b"AEN_DATA"));

    // 2) Inline manifest + explicit choice of 360p + Persian audio!
    let hits_before = site.hits.lock().unwrap().len();
    let id2 = e.add(AddRequest {
        media: Some(MediaSpec {
            kind: MediaKind::Hls,
            video: Some(format!("{base}/v360.m3u8")),
            audio: Some("Persian".into()),
            title: Some("Release v2.0".into()),
            manifest: Some(master.to_string()),
            ..Default::default()
        }),
        ..AddRequest::new(format!("{base}/never-fetched"))
    }).unwrap();
    let info2 = wait_for(&e, id2, 20, done).await;
    assert_eq!(info2.status, Status::Completed, "{:?}", info2.error);
    let path2 = info2.path.unwrap();
    assert_eq!(path2.file_name().unwrap(), "Release v2.0.mp4");
    let out2 = std::fs::read(&path2).unwrap();
    assert!(out2.windows(8).any(|w| w == b"V360DATA") && out2.windows(8).any(|w| w == b"AFA_DATA"));
    let hits_after = site.hits.lock().unwrap()[hits_before..].to_vec();
    assert!(!hits_after.iter().any(|h| h.contains("never-fetched")), "{hits_after:?}");

    // 3) Audio-only selection -> .m4a
    let id3 = e.add(AddRequest {
        media: Some(MediaSpec {
            kind: MediaKind::Hls,
            audio: Some("fa".into()),
            audio_only: true,
            title: Some("Only Sound 3.1".into()),
            manifest: Some(master.to_string()),
            ..Default::default()
        }),
        ..AddRequest::new(format!("{base}/master"))
    }).unwrap();
    let info3 = wait_for(&e, id3, 20, done).await;
    assert_eq!(info3.status, Status::Completed, "{:?}", info3.error);
    assert_eq!(info3.path.unwrap().file_name().unwrap(), "Only Sound 3.1.m4a");

    // 4) DRM via SESSION-KEY refused in plain words
    let drm_master = "#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXT-X-STREAM-INF:BANDWIDTH=1000\nv360.m3u8\n";
    let id4 = e.add(AddRequest {
        media: Some(MediaSpec { kind: MediaKind::Hls, manifest: Some(drm_master.into()), ..Default::default() }),
        ..AddRequest::new(format!("{base}/drm"))
    }).unwrap();
    let info4 = wait_for(&e, id4, 20, |i| i.status == Status::Failed).await;
    let err4 = info4.error.unwrap_or_default().to_lowercase();
    assert!(err4.contains("drm") || err4.contains("protected"), "{err4}");

    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn small_plain_file_is_not_corrupted_by_manifest_sniffer() {
    let root = temp_dir("hls-plain-small");
    let mut files = HashMap::new();
    let plain = b"Hello world, this is a plain file with no extension and not a playlist.\n".repeat(20);
    files.insert("/download".into(), plain.clone());
    let site = Arc::new(Site { files: Mutex::new(files), delay_ms: 0, hits: Mutex::new(vec![]), served: AtomicUsize::new(0) });
    let base = serve(site);
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(format!("{base}/download"))).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_eq!(std::fs::read(info.path.unwrap()).unwrap(), plain);
    e.shutdown().await;
}
