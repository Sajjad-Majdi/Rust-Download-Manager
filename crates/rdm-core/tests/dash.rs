//! DASH against a local server: a video and a sound track joined into one
//! MP4 (templates with a timeline and with numbers), one file with an
//! index, pause and resume, live and DRM refused.
mod common;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{done, engine, temp_dir, wait_for};
use rdm_core::testing::{mp4, mp4_describe};
use rdm_core::{AddRequest, Status};

struct Site {
    files: Mutex<HashMap<String, Vec<u8>>>,
    delay_ms: u64,
    hits: Mutex<Vec<String>>,
    /// `false`: answers every Range request with the whole file (200).
    ranges: bool,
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
                let ctype = if path.ends_with(".mpd") { "application/dash+xml" } else { "video/iso.segment" };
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

fn site(files: HashMap<String, Vec<u8>>, delay_ms: u64) -> Arc<Site> {
    Arc::new(Site { files: Mutex::new(files), delay_ms, hits: Mutex::new(vec![]), ranges: true })
}

fn payload(tag: &str, i: usize, len: usize) -> Vec<u8> {
    let mut p = format!("<{tag}{i:04}>").into_bytes();
    p.resize(len, b'.');
    p
}

/// A video (4 pieces per `vn`, by `$Time$` timeline) and a sound track
/// (by `$Number$`), two qualities each, plus subtitles and a DRM track.
/// Pieces carry track number 1 as real DASH does.
fn av_stream(vn: usize, an: usize, len: usize) -> HashMap<String, Vec<u8>> {
    let mut f = HashMap::new();
    let secs = vn * 2;
    let mpd = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT{secs}S" profiles="urn:mpeg:dash:profile:isoff-live:2011">
  <BaseURL>media/</BaseURL>
  <Period>
    <AdaptationSet mimeType="video/mp4" segmentAlignment="true">
      <SegmentTemplate timescale="1000" initialization="v/$RepresentationID$/init.mp4" media="v/$RepresentationID$/t$Time$.m4s">
        <SegmentTimeline><S t="0" d="2000" r="{}"/><S d="2000"/></SegmentTimeline>
      </SegmentTemplate>
      <Representation id="360p" bandwidth="800000" width="640" height="360" codecs="avc1.4d401e"/>
      <Representation id="1080p" bandwidth="5000000" width="1920" height="1080" codecs="avc1.640028"/>
    </AdaptationSet>
    <AdaptationSet mimeType="video/mp4">
      <ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/>
      <Representation id="drm4k" bandwidth="20000000" height="2160"/>
    </AdaptationSet>
    <AdaptationSet contentType="audio" mimeType="audio/mp4" lang="en">
      <SegmentTemplate timescale="48000" duration="{}" startNumber="1" initialization="a/$RepresentationID$/init.mp4" media="a/$RepresentationID$/$Number%03d$.m4s"/>
      <Representation id="aac64" bandwidth="64000"/>
      <Representation id="aac128" bandwidth="128000"/>
    </AdaptationSet>
    <AdaptationSet mimeType="text/vtt"><Representation id="en" bandwidth="100"><BaseURL>subs.vtt</BaseURL></Representation></AdaptationSet>
  </Period>
</MPD>"#,
        vn - 2,
        48000 * secs / an
    );
    f.insert("/d/talk.mpd".to_string(), mpd.into_bytes());
    f.insert("/d/media/v/1080p/init.mp4".into(), mp4::init(1, 1000, b"vide", 0));
    f.insert("/d/media/a/aac128/init.mp4".into(), mp4::init(1, 48000, b"soun", 0));
    for i in 0..vn {
        f.insert(format!("/d/media/v/1080p/t{}.m4s", i * 2000), mp4::fragment(1, i as u32 + 1, i as u64 * 2000, &payload("V", i, len), None));
    }
    for i in 0..an {
        f.insert(format!("/d/media/a/aac128/{:03}.m4s", i + 1), mp4::fragment(1, i as u32 + 1, i as u64 * 96000, &payload("A", i, len), None));
    }
    f
}

/// The payload tags in file order.
fn tags(d: &[u8]) -> Vec<String> {
    let mut out = vec![];
    let mut i = 0;
    while let Some(p) = d[i..].windows(1).position(|w| w[0] == b'<') {
        let at = i + p;
        if let Some(end) = d[at..].iter().position(|&c| c == b'>')
            && end == 6
        {
            out.push(String::from_utf8_lossy(&d[at + 1..at + end]).to_string());
        }
        i = at + 1;
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn video_and_sound_tracks_become_one_mp4() {
    let root = temp_dir("dash-av");
    let s = site(av_stream(4, 2, 2000), 0);
    let base = serve(s.clone());
    let e = engine(&root, |s| s.connections = 4);
    let id = e.add(AddRequest { file_name: Some("Talk".into()), ..AddRequest::new(format!("{base}/d/talk.mpd")) }).unwrap();
    let info = wait_for(&e, id, 30, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.path.clone().unwrap();
    assert_eq!(path.file_name().unwrap(), "Talk.mp4");
    let out = std::fs::read(&path).unwrap();
    assert_eq!(
        mp4_describe(&out).unwrap(),
        "ftyp moov[trak1][trak2][trex1][trex2] moof(1,t1) mdat moof(2,t2) mdat moof(3,t1) mdat moof(4,t1) mdat moof(5,t2) mdat moof(6,t1) mdat"
    );
    assert_eq!(tags(&out), ["V0000", "A0000", "V0001", "V0002", "A0001", "V0003"]);
    assert_eq!(info.total, Some(out.len() as u64));
    // Only the best video and sound were fetched; no DRM, no subtitles.
    let hits = s.hits.lock().unwrap().clone();
    assert!(!hits.iter().any(|h| h.contains("360p") || h.contains("aac64") || h.contains("drm") || h.contains("vtt")), "{hits:?}");
    e.shutdown().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_and_resume_keeps_the_joined_file_whole() {
    let root = temp_dir("dash-resume");
    let s = site(av_stream(16, 8, 65_536), 100);
    let base = serve(s.clone());
    let e = engine(&root, |s| s.connections = 2);
    let id = e.add(AddRequest::new(format!("{base}/d/talk.mpd"))).unwrap();
    wait_for(&e, id, 20, |i| i.downloaded > 6 * 65_536).await;
    e.pause(id).unwrap();
    wait_for(&e, id, 10, |i| i.status == Status::Paused).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = s.hits.lock().unwrap().len();
    e.resume(id).unwrap();
    let info = wait_for(&e, id, 60, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let out = std::fs::read(info.path.unwrap()).unwrap();
    let d = mp4_describe(&out).unwrap();
    assert!(d.starts_with("ftyp moov[trak1][trak2][trex1][trex2] moof(1,t1) mdat moof(2,t2) mdat"), "{d}");
    assert_eq!(d.matches("moof").count(), 24, "{d}");
    for (n, part) in d.split(" moof(").skip(1).enumerate() {
        assert!(part.starts_with(&format!("{},", n + 1)), "fragment numbers out of order: {d}");
    }
    let t = tags(&out);
    assert_eq!(t.len(), 24);
    assert_eq!(t.iter().filter(|x| x.starts_with('V')).count(), 16);
    // The first pieces were not fetched again; the init pieces neither.
    let after: Vec<String> = s.hits.lock().unwrap()[before..].to_vec();
    assert!(!after.iter().any(|h| h.ends_with("/t0.m4s") || h.ends_with("init.mp4")), "{after:?}");
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_file_with_an_index_is_fetched_by_ranges() {
    one_file_with_index(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_ignores_ranges_still_gives_the_right_pieces() {
    one_file_with_index(false).await;
}

async fn one_file_with_index(ranges: bool) {
    let root = temp_dir(if ranges { "dash-base" } else { "dash-norange" });
    // init | sidx | 3 fragments whose tfhd holds absolute data offsets.
    let init = mp4::init(1, 1000, b"vide", 0);
    let probe = mp4::fragment(1, 1, 0, &payload("S", 0, 3000), Some(0));
    let frag_len = probe.len();
    let sidx_len = mp4::sidx(&[0, 0, 0]).len();
    // Where the payload sits inside a fragment: after its mdat header.
    let data_in_frag = frag_len - 3000;
    let mut file = init.clone();
    file.extend_from_slice(&mp4::sidx(&[frag_len as u32; 3]));
    for i in 0..3 {
        let at = (init.len() + sidx_len + i * frag_len + data_in_frag) as u64;
        file.extend_from_slice(&mp4::fragment(1, i as u32 + 1, i as u64 * 2000, &payload("S", i, 3000), Some(at)));
    }
    let idx_end = init.len() + sidx_len - 1;
    let mpd = format!(
        r#"<MPD type="static" mediaPresentationDuration="PT6S"><Period><AdaptationSet mimeType="video/mp4">
        <Representation id="v" bandwidth="1000000"><BaseURL>clip.mp4</BaseURL>
        <SegmentBase indexRange="{}-{idx_end}"><Initialization range="0-{}"/></SegmentBase></Representation>
        </AdaptationSet></Period></MPD>"#,
        init.len(),
        init.len() - 1
    );
    let mut files = HashMap::new();
    files.insert("/s/manifest.mpd".to_string(), mpd.into_bytes());
    files.insert("/s/clip.mp4".to_string(), file);
    let s = Arc::new(Site { files: Mutex::new(files), delay_ms: 0, hits: Mutex::new(vec![]), ranges });
    let base = serve(s.clone());
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(format!("{base}/s/manifest.mpd"))).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.path.unwrap();
    assert_eq!(path.extension().unwrap(), "mp4");
    assert!(!path.file_name().unwrap().to_string_lossy().starts_with("manifest"));
    let out = std::fs::read(&path).unwrap();
    assert_eq!(mp4_describe(&out).unwrap(), "ftyp moov[trak1][trex1] moof(1,t1) mdat moof(2,t1) mdat moof(3,t1) mdat");
    // Each absolute data offset now points at its payload in the new file.
    let mut n = 0;
    for p in 0..out.len() - 4 {
        if &out[p..p + 4] == b"tfhd" {
            let base = u64::from_be_bytes(out[p + 12..p + 20].try_into().unwrap()) as usize;
            assert_eq!(&out[base..base + 6], format!("<S{n:04}").as_bytes(), "offset {n}");
            n += 1;
        }
    }
    assert_eq!(n, 3);
    e.shutdown().await;
}

/// A fragment as it is written: from its `moof` on.
fn plain(fragment: &[u8]) -> Vec<u8> {
    let mut at = 0;
    while &fragment[at + 4..at + 8] != b"moof" {
        at += u32::from_be_bytes(fragment[at..at + 4].try_into().unwrap()) as usize;
    }
    fragment[at..].to_vec()
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_whole_file_over_the_piece_cap_goes_to_disk() {
    let root = temp_dir("dash-whole");
    let init = mp4::init(1, 1000, b"vide", 0);
    let sidx = mp4::sidx(&[0]);
    // more than the 256 MB a piece in memory may have
    let data = vec![7u8; (256 << 20) + 4096];
    let head = mp4::fragment(1, 1, 0, &[], Some(0)).len();
    let file_of = |before: &[u8]| {
        let at = (init.len() + before.len() + head) as u64;
        [&init[..], before, &mp4::fragment(1, 1, 0, &data, Some(at))[..]].concat()
    };
    let mpd = r#"<MPD type="static" mediaPresentationDuration="PT2S"><Period><AdaptationSet mimeType="video/mp4">
        <Representation id="v" bandwidth="1000000"><BaseURL>clip.mp4</BaseURL></Representation>
        </AdaptationSet></Period></MPD>"#;
    let mut files = HashMap::new();
    files.insert("/w/manifest.mpd".to_string(), mpd.as_bytes().to_vec());
    files.insert("/w/clip.mp4".to_string(), file_of(&sidx));
    let base = serve(site(files, 0));
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(format!("{base}/w/manifest.mpd"))).unwrap();
    let info = wait_for(&e, id, 120, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.path.unwrap();
    // the index is left out and the data offset follows
    // the index and the other marks in front of a fragment are left out, and the data offset follows
    let at = (init.len() + plain(&mp4::fragment(1, 1, 0, &[], Some(0))).len()) as u64;
    let want = [&init[..], &plain(&mp4::fragment(1, 1, 0, &data, Some(at)))[..]].concat();
    let got = std::fs::read(&path).unwrap();
    assert_eq!(got.len(), want.len());
    assert!(got == want, "the joined file differs");
    let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|f| f.file_name()).collect();
    assert_eq!(left.len(), 1, "{left:?}");
    e.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_and_drm_lists_are_refused() {
    let root = temp_dir("dash-refuse");
    let mut files = HashMap::new();
    files.insert(
        "/x/live.mpd".to_string(),
        br#"<MPD type="dynamic"><Period><AdaptationSet mimeType="video/mp4"><Representation id="v"/></AdaptationSet></Period></MPD>"#.to_vec(),
    );
    files.insert(
        "/x/drm.mpd".to_string(),
        br#"<MPD type="static" mediaPresentationDuration="PT4S"><Period><AdaptationSet mimeType="video/mp4"><ContentProtection/><Representation id="v"/></AdaptationSet></Period></MPD>"#.to_vec(),
    );
    let base = serve(site(files, 0));
    let e = engine(&root, |_| {});
    let live = e.add(AddRequest::new(format!("{base}/x/live.mpd"))).unwrap();
    let drm = e.add(AddRequest::new(format!("{base}/x/drm.mpd"))).unwrap();
    let a = wait_for(&e, live, 20, |i| i.status == Status::Failed).await;
    let b = wait_for(&e, drm, 20, |i| i.status == Status::Failed).await;
    assert!(a.error.unwrap_or_default().to_lowercase().contains("live"));
    assert!(b.error.unwrap_or_default().to_lowercase().contains("protected"));
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multi_period_dash_joins_all_periods() {
    let root = temp_dir("dash-multiperiod");
    let mut f = HashMap::new();
    let mpd = r#"<?xml version="1.0"?>
<MPD type="static" mediaPresentationDuration="PT8S">
  <Period start="PT0S" duration="PT4S">
    <AdaptationSet mimeType="video/mp4">
      <SegmentTemplate timescale="1000" duration="2000" startNumber="1" initialization="p1/vinit.mp4" media="p1/v$Number$.m4s"/>
      <Representation id="v" bandwidth="2000000" height="720"/>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4">
      <SegmentTemplate timescale="48000" duration="96000" startNumber="1" initialization="p1/ainit.mp4" media="p1/a$Number$.m4s"/>
      <Representation id="a" bandwidth="128000"/>
    </AdaptationSet>
  </Period>
  <Period start="PT4S" duration="PT4S">
    <AdaptationSet mimeType="video/mp4">
      <SegmentTemplate timescale="1000" duration="2000" startNumber="1" initialization="p2/vinit.mp4" media="p2/v$Number$.m4s"/>
      <Representation id="v" bandwidth="2000000" height="720"/>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4">
      <SegmentTemplate timescale="48000" duration="96000" startNumber="1" initialization="p2/ainit.mp4" media="p2/a$Number$.m4s"/>
      <Representation id="a" bandwidth="128000"/>
    </AdaptationSet>
  </Period>
</MPD>"#;
    f.insert("/m/multi.mpd".into(), mpd.as_bytes().to_vec());
    f.insert("/m/p1/vinit.mp4".into(), mp4::init(1, 1000, b"vide", 0));
    f.insert("/m/p1/ainit.mp4".into(), mp4::init(1, 48000, b"soun", 0));
    for i in 1..=2 {
        f.insert(format!("/m/p1/v{i}.m4s"), mp4::fragment(1, i, (i - 1) as u64 * 2000, &payload("P", i as usize, 1000), None));
        f.insert(format!("/m/p1/a{i}.m4s"), mp4::fragment(1, i, (i - 1) as u64 * 96000, &payload("Q", i as usize, 1000), None));
        f.insert(format!("/m/p2/v{i}.m4s"), mp4::fragment(1, i, (i - 1) as u64 * 2000, &payload("R", i as usize, 1000), None));
        f.insert(format!("/m/p2/a{i}.m4s"), mp4::fragment(1, i, (i - 1) as u64 * 96000, &payload("S", i as usize, 1000), None));
    }
    let base = serve(site(f, 0));
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest { file_name: Some("Show 2.5".into()), ..AddRequest::new(format!("{base}/m/multi.mpd")) }).unwrap();
    let info = wait_for(&e, id, 20, done).await;
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.path.unwrap();
    assert_eq!(path.file_name().unwrap(), "Show 2.5.mp4");
    let out = std::fs::read(&path).unwrap();
    let desc = mp4_describe(&out).unwrap();
    assert_eq!(desc.matches("moof").count(), 8, "{desc}");
    assert_eq!(tags(&out).len(), 8);
    assert!(tags(&out).iter().any(|t| t.starts_with('R')) && tags(&out).iter().any(|t| t.starts_with('S')));
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mismatched_dash_containers_refused_before_downloading_segments() {
    let root = temp_dir("dash-mismatch");
    let mut f = HashMap::new();
    let mpd = r#"<MPD type="static" mediaPresentationDuration="PT4S"><Period>
      <AdaptationSet mimeType="video/webm">
        <SegmentTemplate timescale="1000" duration="2000" startNumber="1" initialization="vi.webm" media="v$Number$.webm"/>
        <Representation id="vw" bandwidth="1000000" height="720"/>
      </AdaptationSet>
      <AdaptationSet mimeType="audio/mp4">
        <SegmentTemplate timescale="48000" duration="96000" startNumber="1" initialization="ai.mp4" media="a$Number$.m4s"/>
        <Representation id="am" bandwidth="128000"/>
      </AdaptationSet>
    </Period></MPD>"#;
    f.insert("/x/mix.mpd".into(), mpd.as_bytes().to_vec());
    let s = site(f, 0);
    let base = serve(s.clone());
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(format!("{base}/x/mix.mpd"))).unwrap();
    let info = wait_for(&e, id, 20, |i| i.status == Status::Failed).await;
    assert!(info.error.unwrap_or_default().to_lowercase().contains("format"));
    // Refused BEFORE fetching any video/audio init or segment!
    let hits = s.hits.lock().unwrap().clone();
    assert_eq!(hits, vec!["/x/mix.mpd".to_string()]);
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mismatched_xml_tag_is_rejected() {
    let root = temp_dir("dash-badxml");
    let mut files = HashMap::new();
    files.insert(
        "/x/bad.mpd".to_string(),
        br#"<MPD type="static"><Period><AdaptationSet mimeType="video/mp4"></Period></AdaptationSet></MPD>"#.to_vec(),
    );
    let base = serve(site(files, 0));
    let e = engine(&root, |_| {});
    let id = e.add(AddRequest::new(format!("{base}/x/bad.mpd"))).unwrap();
    let info = wait_for(&e, id, 20, |i| i.status == Status::Failed).await;
    assert_eq!(info.status, Status::Failed);
    e.shutdown().await;
}
