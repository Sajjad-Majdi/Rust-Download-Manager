//! HLS video (`.m3u8`): the playlist lists the video in small pieces. RDM
//! picks the best variant, fetches the pieces over several connections,
//! decrypts AES-128 pieces, and joins them in order into one file:
//! MPEG-TS pieces give a `.ts` file, fMP4 pieces (with an init piece) give
//! an `.mp4`. The file grows in order, so a stop or a crash continues from
//! the last saved piece. Live streams and DRM (SAMPLE-AES) are refused.
//! DASH lists (`.mpd`) are read in `dash.rs` and fetched by the same code.

use std::collections::{BTreeMap, HashMap};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::download::{Failure, Job, part_path};
use crate::filename;
use crate::http;
use crate::types::ErrorKind;

/// A playlist bigger than this is not a playlist.
const MAX_PLAYLIST: usize = 8 * 1024 * 1024;
/// Pieces fetched ahead of the one being written, per connection.
const AHEAD_PER_CONN: usize = 2;
/// Progress is saved this often (and at every stop).
const SAVE_EVERY: Duration = Duration::from_secs(5);

/// Where a stream download is (saved with the download).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct StreamState {
    /// The media playlist (after picking the variant).
    pub media_url: String,
    /// Separate audio playlist URL (HLS `#EXT-X-MEDIA:TYPE=AUDIO`), when any.
    pub audio_url: Option<String>,
    /// Pieces already in the file.
    pub next: usize,
    /// Bytes already in the file.
    pub bytes: u64,
    pub pieces: usize,
    /// Fragments already numbered in a joined MP4 file.
    pub frags: u32,
    /// Track timescales/state for resume of multi-period DASH, WebM mux, and TS-to-MP4 mux.
    pub v_scale: u64,
    pub a_scale: u64,
    pub ts_v_base: Option<u64>,
    pub ts_a_base: Option<u64>,
    pub ts_v_dts: u64,
    pub ts_a_dts: u64,
}

/// Keeps only the asked bytes of a body. A server that ignores `Range`
/// answers 200 with the whole file: skip to the range, stop at its end.
struct Slice {
    skip: u64,
    want: Option<u64>,
}

impl Slice {
    fn new(range: Option<(u64, u64)>, status: u16) -> Slice {
        match range {
            Some((o, l)) if status == 200 => Slice { skip: o, want: Some(l) },
            _ => Slice { skip: 0, want: None },
        }
    }
    /// Adds the wanted part of a chunk; `false` once the range is complete.
    fn take(&mut self, body: &mut Vec<u8>, mut c: &[u8]) -> bool {
        let n = self.skip.min(c.len() as u64) as usize;
        c = &c[n..];
        self.skip -= n as u64;
        if let Some(w) = self.want.as_mut() {
            let n = (*w).min(c.len() as u64) as usize;
            c = &c[..n];
            *w -= n as u64;
        }
        body.extend_from_slice(c);
        self.want != Some(0)
    }
}

/// A link that looks like an HLS playlist or a DASH list.
pub(crate) fn is_playlist(url: &str, mime: Option<&str>) -> bool {
    let m = mime.unwrap_or("").to_ascii_lowercase();
    m.contains("mpegurl")
        || url.contains("#rdm-video=")
        || url.contains("#rdm-audio=")
        || url.contains("#rdm-hls-")
        || Url::parse(url).is_ok_and(|u| u.path().to_ascii_lowercase().ends_with(".m3u8"))
        || crate::dash::is_mpd_link(url, mime)
}

/// True if the text looks like an HLS playlist or a DASH MPD manifest.
pub(crate) fn is_manifest_text(text: &str) -> bool {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    t.starts_with("#EXTM3U") || crate::dash::is_mpd(t)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Key {
    /// `None` = no encryption.
    uri: Option<String>,
    iv: Option<[u8; 16]>,
}

impl Key {
    pub(crate) fn none() -> Key {
        Key { uri: None, iv: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Piece {
    pub url: String,
    /// `(start, length)` within the resource.
    pub range: Option<(u64, u64)>,
    pub key: Key,
    pub seq: u64,
    /// The track number in a joined file (1 video, 2 sound).
    pub track: u32,
    /// Period time offset in seconds (for multi-Period DASH).
    pub offset_secs: f64,
    /// A whole file (DASH without an index), of any size: it goes to disk, not to memory.
    pub whole: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Media {
    /// Init pieces: none, one, or (video + sound) two to merge.
    pub inits: Vec<Piece>,
    pub pieces: Vec<Piece>,
    pub ended: bool,
    /// The file type; `None`: `.mp4` with an init piece, `.ts` without.
    pub ext: Option<&'static str>,
    /// fMP4 pieces: drop their own index boxes and fix offsets.
    pub fmp4: bool,
    /// Two tracks joined: renumber tracks and fragments.
    pub mux: bool,
    /// Two WebM tracks joined via `webm.rs`.
    pub webm_mux: bool,
    /// HLS separate-audio mux where video and/or audio pieces are MPEG-TS/ADTS
    /// converted on the fly to fMP4 fragments and merged into one `.mp4`.
    pub ts_mux: bool,
    pub video_is_ts: bool,
    pub audio_is_ts: bool,
    /// Total duration in seconds when known from the manifest (e.g. DASH MPD).
    pub duration_secs: Option<f64>,
}

/// `KEY=VALUE,KEY="quoted, value"` attribute lists.
fn attrs(s: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else { break };
        let key = rest[..eq].trim().to_ascii_uppercase();
        rest = &rest[eq + 1..];
        let value;
        if let Some(r) = rest.strip_prefix('"') {
            let end = r.find('"').unwrap_or(r.len());
            value = r[..end].to_string();
            rest = r.get(end + 1..).unwrap_or("");
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            value = rest[..end].trim().to_string();
            rest = &rest[end..];
        }
        rest = rest.trim_start_matches(',').trim_start();
        out.insert(key, value);
    }
    out
}

fn join(base: &Url, rel: &str) -> Result<String, Failure> {
    base.join(rel.trim())
        .map(|u| u.to_string())
        .map_err(|_| Failure::new(ErrorKind::Other, format!("bad link in the playlist: {rel}")))
}

fn parse_iv(s: &str) -> Option<[u8; 16]> {
    let h = s.trim().strip_prefix("0x").or_else(|| s.trim().strip_prefix("0X"))?;
    let h = format!("{h:0>32}");
    let mut iv = [0u8; 16];
    for (i, b) in iv.iter_mut().enumerate() {
        *b = u8::from_str_radix(h.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(iv)
}

/// `len[@offset]`; without an offset the range follows the previous one.
fn parse_byterange(s: &str, prev_end: u64) -> Option<(u64, u64)> {
    let (len, off) = match s.split_once('@') {
        Some((l, o)) => (l.trim().parse().ok()?, o.trim().parse().ok()?),
        None => (s.trim().parse().ok()?, prev_end),
    };
    Some((off, len))
}

#[derive(Debug, Clone)]
struct Variant {
    url: String,
    bandwidth: u64,
    width: u32,
    height: u32,
    audio_group: Option<String>,
}

#[derive(Debug, Clone)]
struct AudioRendition {
    group: String,
    name: String,
    lang: String,
    uri: Option<String>,
    is_default: bool,
    autoselect: bool,
}

#[derive(Debug, Default)]
struct Master {
    variants: Vec<Variant>,
    audios: Vec<AudioRendition>,
    drm: Option<String>,
}

fn parse_resolution(s: &str) -> (u32, u32) {
    let Some((w, h)) = s.trim().split_once(['x', 'X']) else { return (0, 0) };
    (w.trim().parse().unwrap_or(0), h.trim().parse().unwrap_or(0))
}

fn parse_master(text: &str, base: &Url) -> Result<Master, Failure> {
    let mut m = Master::default();
    let mut pending: Option<(u64, u32, u32, Option<String>)> = None;
    for line in text.lines().map(str::trim) {
        if let Some(a) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
            let a = attrs(a);
            if let Some(method) = a.get("METHOD").map(String::as_str)
                && method != "NONE"
                && method != "AES-128"
            {
                m.drm = Some(method.to_string());
            }
        } else if let Some(a) = line.strip_prefix("#EXT-X-MEDIA:") {
            let a = attrs(a);
            if a.get("TYPE").map(|t| t.eq_ignore_ascii_case("AUDIO")).unwrap_or(false) {
                let uri = match a.get("URI") {
                    Some(u) if !u.trim().is_empty() => Some(join(base, u)?),
                    _ => None,
                };
                m.audios.push(AudioRendition {
                    group: a.get("GROUP-ID").cloned().unwrap_or_default(),
                    name: a.get("NAME").cloned().unwrap_or_default(),
                    lang: a.get("LANGUAGE").cloned().unwrap_or_default(),
                    uri,
                    is_default: a.get("DEFAULT").is_some_and(|v| v.eq_ignore_ascii_case("YES")),
                    autoselect: a.get("AUTOSELECT").is_some_and(|v| v.eq_ignore_ascii_case("YES")),
                });
            }
        } else if let Some(a) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let a = attrs(a);
            let bw = a.get("BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0);
            let (w, h) = a.get("RESOLUTION").map(|r| parse_resolution(r)).unwrap_or((0, 0));
            let audio_group = a.get("AUDIO").cloned().filter(|g| !g.is_empty());
            pending = Some((bw, w, h, audio_group));
        } else if let Some((bw, w, h, audio_group)) = pending.take().filter(|_| !line.is_empty() && !line.starts_with('#')) {
            m.variants.push(Variant {
                url: join(base, line)?,
                bandwidth: bw,
                width: w,
                height: h,
                audio_group,
            });
        }
    }
    Ok(m)
}

fn frag_param(url: &str, key: &str) -> Option<String> {
    let frag = url.split_once('#')?.1;
    let raw = frag.split('&').find_map(|kv| kv.strip_prefix(key))?;
    percent_encoding::percent_decode_str(raw).decode_utf8().ok().map(|s| s.into_owned())
}

fn strip_frag(url: &str) -> &str {
    url.split_once('#').map(|(u, _)| u).unwrap_or(url)
}

fn pick_audio_for_group<'a>(audios: &'a [AudioRendition], group: &str) -> Option<&'a AudioRendition> {
    let mut matching: Vec<&AudioRendition> = audios.iter().filter(|a| a.group == group).collect();
    if matching.is_empty() {
        return None;
    }
    matching
        .iter()
        .copied()
        .find(|a| a.is_default)
        .or_else(|| matching.iter().copied().find(|a| a.autoselect))
        .or_else(|| matching.drain(..).next())
}

fn pick_master_selection(
    master: &Master,
    url: &str,
    spec: Option<&crate::types::MediaSpec>,
) -> Result<(Option<String>, Option<String>), Failure> {
    if let Some(drm) = &master.drm {
        return Err(Failure::new(
            ErrorKind::Other,
            format!("This video is protected with DRM ({drm}) and cannot be downloaded."),
        ));
    }
    let want_v = spec
        .and_then(|s| s.video.clone())
        .or_else(|| frag_param(url, "rdm-hls-video="))
        .or_else(|| frag_param(url, "rdm-video="));
    let want_a = spec
        .and_then(|s| s.audio.clone())
        .or_else(|| frag_param(url, "rdm-hls-audio="))
        .or_else(|| frag_param(url, "rdm-audio="));
    let audio_only = spec.is_some_and(|s| s.audio_only)
        || (want_v.is_none() && want_a.is_some() && master.variants.is_empty());
    let want_h = spec.and_then(|s| s.height).filter(|&h| h > 0);

    let find_audio = |sel: &str| -> Option<String> {
        if sel.starts_with("http://") || sel.starts_with("https://") {
            return Some(sel.to_string());
        }
        master
            .audios
            .iter()
            .find(|a| {
                a.uri.as_deref() == Some(sel)
                    || a.name.eq_ignore_ascii_case(sel)
                    || a.group.eq_ignore_ascii_case(sel)
                    || a.lang.eq_ignore_ascii_case(sel)
            })
            .and_then(|a| a.uri.clone())
    };

    if audio_only {
        let a_url = want_a
            .as_deref()
            .and_then(find_audio)
            .or_else(|| master.audios.iter().find(|a| a.is_default && a.uri.is_some()).and_then(|a| a.uri.clone()))
            .or_else(|| master.audios.iter().find_map(|a| a.uri.clone()));
        return Ok((None, a_url));
    }

    if master.variants.is_empty() {
        // Not a master playlist. Still honor explicit fragment/spec video+audio URLs if given.
        let v_url = want_v.filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        let a_url = want_a.filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        return Ok((v_url, a_url));
    }

    let chosen_variant: Option<&Variant> = if let Some(sel) = want_v.as_deref() {
        let sel_clean = strip_frag(sel);
        master
            .variants
            .iter()
            .find(|v| strip_frag(&v.url) == sel_clean || v.url.ends_with(sel_clean))
            .or_else(|| {
                sel.trim_end_matches('p').parse::<u32>().ok().and_then(|h| {
                    master.variants.iter().filter(|v| v.height == h || (v.width > 0 && v.width.min(v.height) == h)).max_by_key(|v| v.bandwidth)
                })
            })
    } else if let Some(h) = want_h {
        master.variants.iter().min_by_key(|v| {
            let eff = if v.width > 0 && v.height > 0 { v.width.min(v.height) } else { v.height };
            (eff.abs_diff(h), std::cmp::Reverse(v.bandwidth))
        })
    } else {
        None
    }
    .or_else(|| {
        master.variants.iter().max_by_key(|v| {
            let eff = if v.width > 0 && v.height > 0 { v.width.min(v.height) } else { v.height };
            (eff, v.bandwidth)
        })
    });

    // If caller passed a direct http(s) variant URL not listed in master, honor it.
    let v_url = match (&want_v, chosen_variant) {
        (Some(sel), Some(v)) if (sel.starts_with("http://") || sel.starts_with("https://")) && strip_frag(&v.url) != strip_frag(sel) => {
            sel.clone()
        }
        (_, Some(v)) => v.url.clone(),
        _ => return Ok((None, None)),
    };

    let a_url = if let Some(sel) = want_a.as_deref() {
        find_audio(sel)
    } else if let Some(group) = chosen_variant.and_then(|v| v.audio_group.as_deref()) {
        pick_audio_for_group(&master.audios, group).and_then(|a| a.uri.clone())
    } else {
        None
    };

    Ok((Some(v_url), a_url))
}

fn parse_media(text: &str, base: &Url) -> Result<Media, Failure> {
    let mut m = Media::default();
    let mut key = Key { uri: None, iv: None };
    let mut seq: u64 = 0;
    let mut range: Option<(u64, u64)> = None;
    let mut prev_end: HashMap<String, u64> = HashMap::new();
    let mut in_piece = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            seq = v.trim().parse().unwrap_or(0);
        } else if let Some(a) = line.strip_prefix("#EXT-X-KEY:") {
            let a = attrs(a);
            match a.get("METHOD").map(String::as_str) {
                Some("NONE") | None => key = Key { uri: None, iv: None },
                Some("AES-128") => {
                    let uri = a.get("URI").ok_or_else(|| Failure::new(ErrorKind::Other, "a key without a link"))?;
                    key = Key { uri: Some(join(base, uri)?), iv: a.get("IV").and_then(|v| parse_iv(v)) };
                }
                Some(other) => {
                    return Err(Failure::new(
                        ErrorKind::Other,
                        format!("This video is protected with DRM ({other}) and cannot be downloaded."),
                    ));
                }
            }
        } else if let Some(a) = line.strip_prefix("#EXT-X-MAP:") {
            let a = attrs(a);
            let uri = a.get("URI").ok_or_else(|| Failure::new(ErrorKind::Other, "an init piece without a link"))?;
            let url = join(base, uri)?;
            let r = a.get("BYTERANGE").and_then(|b| parse_byterange(b, 0));
            m.inits = vec![Piece { url, range: r, key: Key::none(), seq: 0, track: 0, offset_secs: 0.0, whole: false }];
        } else if let Some(v) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = Some((0, 0)).and(Some(v.to_string())).and_then(|v| {
                // Offset defaults to the end of the previous range of the same resource.
                parse_byterange(&v, 0).map(|(o, l)| (if v.contains('@') { o } else { u64::MAX }, l))
            });
        } else if line.starts_with("#EXTINF") {
            in_piece = true;
        } else if line == "#EXT-X-ENDLIST" {
            m.ended = true;
        } else if !line.starts_with('#') && in_piece {
            in_piece = false;
            let url = join(base, line)?;
            let r = match range.take() {
                Some((o, l)) => {
                    let off = if o == u64::MAX { *prev_end.get(&url).unwrap_or(&0) } else { o };
                    let end = off.checked_add(l).ok_or_else(|| Failure::new(ErrorKind::Other, "invalid playlist byte range"))?;
                    prev_end.insert(url.clone(), end);
                    Some((off, l))
                }
                None => None,
            };
            m.pieces.push(Piece { url, range: r, key: key.clone(), seq, track: 0, offset_secs: 0.0, whole: false });
            seq = seq.wrapping_add(1);
        }
    }
    Ok(m)
}

/// One piece of a stream is held in memory: a server must not fill it without end.
const MAX_PIECE: usize = 256 << 20;

fn piece_too_large() -> Failure {
    Failure::new(ErrorKind::Other, "a piece of the video is too large (over 256 MB)")
}

/// Fetches a small text (a playlist) through the download's client.
async fn fetch_text(job: &Job, url: &str) -> Result<String, Failure> {
    let bytes = fetch_inner(job, url, None, Some(MAX_PLAYLIST), false).await?;
    String::from_utf8(bytes).map_err(|_| Failure::new(ErrorKind::WebPage, "the playlist is not text"))
}

/// One GET (optionally a byte range), the whole body, with retries.
pub(crate) async fn fetch(job: &Job, url: &str, range: Option<(u64, u64)>) -> Result<Vec<u8>, Failure> {
    fetch_inner(job, url, range, None, true).await
}

async fn fetch_inner(
    job: &Job,
    url: &str,
    range: Option<(u64, u64)>,
    max_bytes: Option<usize>,
    count_progress: bool,
) -> Result<Vec<u8>, Failure> {
    if let Some((_, 0)) = range {
        return Ok(vec![]);
    }
    let limit = Duration::from_secs(job.settings.read_timeout_secs);
    let mut attempt = 0;
    loop {
        let r = match range {
            Some((o, l)) => {
                let end = o.checked_add(l - 1).ok_or_else(|| Failure::new(ErrorKind::Other, "invalid byte range"))?;
                Some((o, Some(end)))
            }
            None => None,
        };
        let req = http::request_with_origin(
            &job.client,
            url,
            &job.rec.headers,
            job.rec.referrer.as_deref(),
            r,
            None,
            Some(&job.rec.url),
        );
        let res = async {
            let resp = tokio::time::timeout(limit, req.send())
                .await
                .map_err(|_| Failure::new(ErrorKind::Network, "the server did not answer"))?
                .map_err(|e| Failure::new(ErrorKind::Network, http::error_text(&e)))?;
            let code = resp.status().as_u16();
            if !(200..300).contains(&code) {
                let kind = if http::retryable_status(code) { ErrorKind::Server } else { ErrorKind::LinkExpired };
                return Err(Failure::new(kind, http::status_text(code)));
            }
            let mut resp = resp;
            let mut slice = Slice::new(range, code);
            let mut body = Vec::with_capacity(range.map_or(resp.content_length().unwrap_or(0), |r| r.1).min(64 << 20) as usize);
            loop {
                for l in [&job.dl_limiter, &job.global_limiter] {
                    l.ready().await;
                }
                match tokio::time::timeout(limit, resp.chunk()).await {
                    Err(_) => return Err(Failure::new(ErrorKind::Network, "no data from the server (timed out)")),
                    Ok(Err(e)) => return Err(Failure::new(ErrorKind::Network, e.to_string())),
                    Ok(Ok(None)) => break,
                    Ok(Ok(Some(c))) => {
                        job.dl_limiter.charge(c.len());
                        job.global_limiter.charge(c.len());
                        if count_progress {
                            job.live.downloaded.fetch_add(c.len() as u64, Ordering::Relaxed);
                        }
                        let more = slice.take(&mut body, &c);
                        if max_bytes.is_some_and(|m| body.len() > m) {
                            return Err(Failure::new(ErrorKind::Other, "the playlist is too large"));
                        }
                        if body.len() > MAX_PIECE {
                            return Err(piece_too_large());
                        }
                        if !more {
                            break;
                        }
                    }
                }
            }
            Ok(body)
        };
        let out = tokio::select! {
            _ = job.cancel.cancelled() => return Err(Failure::new(ErrorKind::Other, "stopped")),
            r = res => r,
        };
        match out {
            Ok(b) => return Ok(b),
            Err(f) if matches!(f.kind, ErrorKind::Network | ErrorKind::Server) && attempt < job.settings.max_retries => {
                attempt += 1;
                let wait = Duration::from_millis(job.settings.retry_delay_ms).saturating_mul(1 << attempt.min(5));
                tokio::select! {
                    _ = job.cancel.cancelled() => return Err(Failure::new(ErrorKind::Other, "stopped")),
                    _ = tokio::time::sleep(wait.min(Duration::from_secs(30))) => {}
                }
            }
            Err(f) => return Err(f),
        }
    }
}

/// A media playlist's pieces (HLS).
fn hls_media(text: &str, url: &str) -> Result<Media, Failure> {
    let base = Url::parse(url).map_err(|_| Failure::new(ErrorKind::Other, "bad playlist link"))?;
    if !text.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U") {
        return Err(Failure::new(ErrorKind::WebPage, "the link gave something else than a playlist"));
    }
    let media = parse_media(text, &base)?;
    if !media.ended {
        return Err(Failure::new(
            ErrorKind::Other,
            "This is a live stream; RDM can only download finished videos.",
        ));
    }
    Ok(media)
}

/// Strips only known media/playlist extensions so titles with dots (e.g. "Episode 1.5", "v2.0") stay intact.
fn strip_media_ext(name: &str) -> String {
    const MEDIA_EXTS: &[&str] = &[
        "m3u8", "mpd", "mp4", "m4v", "m4a", "ts", "m2ts", "webm", "mkv", "mov", "flv", "aac", "mp3", "opus", "ogg",
        "wav", "txt", "xml",
    ];
    let (stem, ext) = filename::split_ext(name);
    if !ext.is_empty() && MEDIA_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
        stem.to_string()
    } else {
        name.to_string()
    }
}

async fn plan_hls_av(job: &Job, v_url: &str, a_url: &str) -> Result<Media, Failure> {
    let v_text = fetch_text(job, v_url).await?;
    let a_text = fetch_text(job, a_url).await?;
    let vm = hls_media(&v_text, v_url)?;
    let am = hls_media(&a_text, a_url)?;
    if vm.pieces.is_empty() || am.pieces.is_empty() {
        return Err(Failure::new(ErrorKind::Other, "the video or audio playlist has no pieces"));
    }
    let v_is_ts = vm.inits.is_empty();
    let a_is_ts = am.inits.is_empty();
    let pieces = crate::dash::interleave(vm.pieces, am.pieces);
    if !v_is_ts && !a_is_ts {
        Ok(Media {
            inits: vec![vm.inits[0].clone(), am.inits[0].clone()],
            pieces,
            ended: true,
            ext: Some("mp4"),
            fmp4: true,
            mux: true,
            webm_mux: false,
            ts_mux: false,
            video_is_ts: false,
            audio_is_ts: false,
            duration_secs: None,
        })
    } else {
        let mut inits = Vec::new();
        if !v_is_ts {
            let mut p = vm.inits[0].clone();
            p.track = 1;
            inits.push(p);
        }
        if !a_is_ts {
            let mut p = am.inits[0].clone();
            p.track = 2;
            inits.push(p);
        }
        Ok(Media {
            inits,
            pieces,
            ended: true,
            ext: Some("mp4"),
            fmp4: true,
            mux: true,
            webm_mux: false,
            ts_mux: true,
            video_is_ts: v_is_ts,
            audio_is_ts: a_is_ts,
            duration_secs: None,
        })
    }
}

/// Everything about one stream download. `Ok(true)`: finished; `Ok(false)`:
/// stopped (pause or close); `Err`: failed.
pub(crate) async fn run(job: &mut Job, first_text: Option<String>) -> Result<bool, Failure> {
    // Which media playlist (resume keeps the one picked before).
    let mut state = job.rec.stream.clone().unwrap_or_default();
    let fresh = state.media_url.is_empty();
    let spec = job.rec.media.clone();
    let media = if fresh {
        let url = job.rec.final_url.clone().unwrap_or_else(|| job.rec.url.clone());
        let text = match first_text.or_else(|| spec.as_ref().and_then(|s| s.manifest.clone())) {
            Some(t) => t,
            None => fetch_text(job, strip_frag(&url)).await?,
        };
        if crate::dash::is_mpd(&text) {
            state.media_url = url.clone();
            crate::dash::plan(job, &text, &url).await?
        } else {
            let base = Url::parse(strip_frag(&url)).map_err(|_| Failure::new(ErrorKind::Other, "bad playlist link"))?;
            let master = parse_master(&text, &base)?;
            let (v_pick, a_pick) = pick_master_selection(&master, &url, spec.as_ref())?;
            match (v_pick, a_pick) {
                (Some(v), Some(a)) => {
                    state.media_url = v.clone();
                    state.audio_url = Some(a.clone());
                    plan_hls_av(job, &v, &a).await?
                }
                (Some(v), None) => {
                    state.media_url = v.clone();
                    let t = fetch_text(job, &v).await?;
                    hls_media(&t, &v)?
                }
                (None, Some(a)) => {
                    state.media_url = a.clone();
                    let t = fetch_text(job, &a).await?;
                    let mut m = hls_media(&t, &a)?;
                    if !m.inits.is_empty() {
                        m.ext = Some("m4a");
                    }
                    m
                }
                (None, None) => {
                    state.media_url = url.clone();
                    hls_media(&text, &url)?
                }
            }
        }
    } else if let Some(a_url) = state.audio_url.clone() {
        plan_hls_av(job, &state.media_url, &a_url).await?
    } else {
        let use_inline = fresh || strip_frag(&state.media_url) == strip_frag(&job.rec.url);
        let text = match spec.as_ref().filter(|_| use_inline).and_then(|s| s.manifest.clone()) {
            Some(t) => t,
            None => fetch_text(job, strip_frag(&state.media_url)).await?,
        };
        if crate::dash::is_mpd(&text) {
            crate::dash::plan(job, &text, &state.media_url).await?
        } else {
            let base = Url::parse(strip_frag(&state.media_url)).map_err(|_| Failure::new(ErrorKind::Other, "bad playlist link"))?;
            let master = parse_master(&text, &base)?;
            let (v_pick, a_pick) = pick_master_selection(&master, &state.media_url, spec.as_ref())?;
            match (v_pick, a_pick) {
                (Some(v), Some(a)) => {
                    state.media_url = v.clone();
                    state.audio_url = Some(a.clone());
                    plan_hls_av(job, &v, &a).await?
                }
                (Some(v), None) => {
                    state.media_url = v.clone();
                    let t = fetch_text(job, &v).await?;
                    hls_media(&t, &v)?
                }
                (None, Some(a)) => {
                    state.media_url = a.clone();
                    let t = fetch_text(job, &a).await?;
                    let mut m = hls_media(&t, &a)?;
                    if !m.inits.is_empty() {
                        m.ext = Some("m4a");
                    }
                    m
                }
                (None, None) => hls_media(&text, &state.media_url)?,
            }
        }
    };
    if media.pieces.is_empty() {
        return Err(Failure::new(ErrorKind::Other, "the playlist has no pieces"));
    }
    state.pieces = media.pieces.len();

    // The file: a name of the video, .mp4 for fMP4/joined pieces, .ts otherwise.
    if fresh || job.rec.path.is_none() {
        let ext = media.ext.unwrap_or(if media.inits.is_empty() { "ts" } else { "mp4" });
        let preferred_title = job
            .rec
            .file_name
            .clone()
            .or_else(|| spec.as_ref().and_then(|s| s.title.clone()));
        let base_name = preferred_title
            .map(|n| strip_media_ext(&n))
            .filter(|n| !n.is_empty() && !["index", "playlist", "master", "manifest", "stream"].iter().any(|g| n.eq_ignore_ascii_case(g)))
            .unwrap_or_else(|| format!("video-{}", job.rec.id.0));
        let name = filename::sanitize_file_name(&format!("{base_name}.{ext}"));
        let dir = job.rec.dir.clone().unwrap_or_else(|| {
            let s = &job.settings;
            let cat = crate::category::category_for(&s.categories, &name);
            match cat {
                Some(c) if s.sort_by_type => s.download_dir.join(&c.folder),
                _ => s.download_dir.clone(),
            }
        });
        std::fs::create_dir_all(&dir).map_err(|e| Failure::new(ErrorKind::Disk, format!("can't create folder: {e}")))?;
        let id = job.rec.id;
        let sink = job.sink.clone();
        let path = filename::unique_path(&dir, &name, |c| c.exists() || part_path(c).exists() || sink.path_taken(id, c));
        job.rec.file_name = Some(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        job.rec.category = if ext == "m4a" || ext == "aac" { "music".into() } else { "video".into() };
        job.rec.path = Some(path);
        job.rec.started = true;
        job.rec.resumable = true;
        state.next = 0;
        state.bytes = 0;
        state.frags = 0;
    }
    let part = job.rec.part_file().expect("path set");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&part)
        .map_err(|e| Failure::disk(&e))?;
    // Anything after the last saved piece came from a stop mid-write.
    file.set_len(state.bytes).map_err(|e| Failure::disk(&e))?;
    let file = Arc::new(file);
    job.live.downloaded.store(state.bytes, Ordering::Relaxed);
    job.rec.stream = Some(state.clone());
    job.sink.save(&job.rec, true);

    // Keys, fetched once each.
    let mut keys: HashMap<String, [u8; 16]> = HashMap::new();
    for p in media.pieces.iter().skip(state.next) {
        if let Some(uri) = &p.key.uri
            && !keys.contains_key(uri)
        {
            let k = fetch_inner(job, uri, None, Some(1024), false).await?;
            let k: [u8; 16] = k.try_into().map_err(|_| Failure::new(ErrorKind::Other, "the video key is not 16 bytes"))?;
            keys.insert(uri.clone(), k);
        }
    }

    let decrypt_piece = |piece: &Piece, data: Vec<u8>, keys: &HashMap<String, [u8; 16]>| -> Result<Vec<u8>, Failure> {
        match &piece.key.uri {
            None => Ok(data),
            Some(uri) => {
                let iv = piece.key.iv.unwrap_or_else(|| {
                    let mut iv = [0u8; 16];
                    iv[8..].copy_from_slice(&piece.seq.to_be_bytes());
                    iv
                });
                aes128_cbc_decrypt(&keys[uri], &iv, &data)
            }
        }
    };

    // Prefetched first pieces (for TS-to-MP4 init extraction without double-fetching).
    let mut ready: BTreeMap<usize, Vec<u8>> = BTreeMap::new();

    // The init piece of an fMP4/WebM/TS-mux stream goes first.
    let mut offset = state.bytes;
    if state.next == 0 && offset == 0 {
        if media.ts_mux {
            // Video init (from fMP4 init or demuxed from first video TS piece).
            let v_init = if media.video_is_ts {
                let idx = media.pieces.iter().position(|p| p.track == 1).ok_or_else(|| Failure::new(ErrorKind::Other, "no video pieces"))?;
                let raw = fetch(job, &media.pieces[idx].url, media.pieces[idx].range).await?;
                let raw = decrypt_piece(&media.pieces[idx], raw, &keys)?;
                let demuxed = crate::ts_mp4::demux_segment(&raw, true, 0, None).map_err(|e| Failure::new(ErrorKind::Other, e))?;
                let codec = demuxed.codec.ok_or_else(|| Failure::new(ErrorKind::Other, "video track has no H.264/H.265 codec header"))?;
                state.v_scale = demuxed.timescale as u64;
                if let Some(first) = demuxed.samples.first() {
                    state.ts_v_base = Some(first.dts);
                }
                ready.insert(idx, raw);
                crate::ts_mp4::build_init(&codec, demuxed.timescale)
            } else {
                let init_p = media.inits.iter().find(|p| p.track == 1).ok_or_else(|| Failure::new(ErrorKind::Other, "missing video init"))?;
                let d = fetch(job, &init_p.url, init_p.range).await?;
                state.v_scale = crate::mp4::track_timescale(&d).unwrap_or(90_000) as u64;
                d
            };
            // Audio init (from fMP4 init or demuxed from first audio TS/ADTS piece).
            let a_init = if media.audio_is_ts {
                let idx = media.pieces.iter().position(|p| p.track == 2).ok_or_else(|| Failure::new(ErrorKind::Other, "no audio pieces"))?;
                let raw = fetch(job, &media.pieces[idx].url, media.pieces[idx].range).await?;
                let raw = decrypt_piece(&media.pieces[idx], raw, &keys)?;
                let demuxed = crate::ts_mp4::demux_segment(&raw, false, 0, None).map_err(|e| Failure::new(ErrorKind::Other, e))?;
                let codec = demuxed.codec.ok_or_else(|| Failure::new(ErrorKind::Other, "audio track has no AAC codec header"))?;
                state.a_scale = demuxed.timescale as u64;
                if let Some(first) = demuxed.samples.first() {
                    state.ts_a_base = Some(first.dts);
                }
                ready.insert(idx, raw);
                crate::ts_mp4::build_init(&codec, demuxed.timescale)
            } else {
                let init_p = media.inits.iter().find(|p| p.track == 2).ok_or_else(|| Failure::new(ErrorKind::Other, "missing audio init"))?;
                let d = fetch(job, &init_p.url, init_p.range).await?;
                state.a_scale = crate::mp4::track_timescale(&d).unwrap_or(48_000) as u64;
                d
            };
            let merged = crate::mp4::merge_inits(&v_init, &a_init).map_err(|e| Failure::new(ErrorKind::Other, e))?;
            write_at(&file, &merged, offset).await?;
            offset += merged.len() as u64;
        } else if media.webm_mux && media.inits.len() == 2 {
            let v_init = fetch(job, &media.inits[0].url, media.inits[0].range).await?;
            let a_init = fetch(job, &media.inits[1].url, media.inits[1].range).await?;
            let (hdr, vs, as_) =
                crate::webm::merge_inits_with_duration(&v_init, &a_init, media.duration_secs.map(|s| s * 1000.0))
                    .map_err(|e| Failure::new(ErrorKind::Other, e))?;
            state.v_scale = vs;
            state.a_scale = as_;
            write_at(&file, &hdr, offset).await?;
            offset += hdr.len() as u64;
        } else if !media.inits.is_empty() {
            let mut data = vec![];
            for init in &media.inits {
                data.push(fetch(job, &init.url, init.range).await?);
            }
            let data = match data.as_slice() {
                [one] => {
                    state.v_scale = crate::mp4::track_timescale(one).unwrap_or(1000) as u64;
                    one.clone()
                }
                [v, a] => {
                    state.v_scale = crate::mp4::track_timescale(v).unwrap_or(1000) as u64;
                    state.a_scale = crate::mp4::track_timescale(a).unwrap_or(48_000) as u64;
                    crate::mp4::merge_inits(v, a).map_err(|e| Failure::new(ErrorKind::Other, e))?
                }
                _ => return Err(Failure::new(ErrorKind::Other, "too many init pieces")),
            };
            write_at(&file, &data, offset).await?;
            offset += data.len() as u64;
        }
    }
    let (fmp4, mux, webm_mux, ts_mux, video_is_ts, audio_is_ts) =
        (media.fmp4, media.mux, media.webm_mux, media.ts_mux, media.video_is_ts, media.audio_is_ts);

    let conns = job.rec.connections.unwrap_or(job.settings.connections).clamp(1, 16);
    let ahead = conns * AHEAD_PER_CONN;
    let pieces = Arc::new(media.pieces);
    let keys = Arc::new(keys);
    let mut set: JoinSet<(usize, Result<Vec<u8>, Failure>)> = JoinSet::new();
    // Where a whole-file piece waits for its turn; removed however this ends.
    let mut spills = Spills(Vec::new());
    let mut next_start = state.next;
    let mut next_write = state.next;
    let mut last_save = Instant::now();
    let total = pieces.len();
    loop {
        // Keep the connections busy, but never run far ahead of the writer.
        while set.len() < conns && next_start < total && next_start < next_write + ahead {
            let i = next_start;
            next_start += 1;
            if ready.contains_key(&i) {
                continue;
            }
            let piece = pieces[i].clone();
            let job_view = JobView::of(job);
            let keys = keys.clone();
            // (a joined WebM is rewritten in memory; its pieces are never whole files)
            let spill = (piece.whole && !webm_mux).then(|| spill_path(&part, i));
            spills.0.extend(spill.clone());
            set.spawn(async move {
                let r = async {
                    let data = job_view.fetch(&piece.url, piece.range, spill.as_deref()).await?;
                    match &piece.key.uri {
                        None => Ok(data),
                        Some(uri) => {
                            let iv = piece.key.iv.unwrap_or_else(|| {
                                let mut iv = [0u8; 16];
                                iv[8..].copy_from_slice(&piece.seq.to_be_bytes());
                                iv
                            });
                            aes128_cbc_decrypt(&keys[uri], &iv, &data)
                        }
                    }
                }
                .await;
                (i, r)
            });
        }
        // Drain any already-ready pieces (e.g. prefetched TS init pieces) before awaiting set.
        if ready.contains_key(&next_write) {
            // Fall through to writer loop below without awaiting if nothing needed yet.
        } else if set.is_empty() {
            break;
        } else {
            let joined = tokio::select! {
                _ = job.cancel.cancelled() => {
                    set.abort_all();
                    save(job, &file, &mut state, next_write, offset).await;
                    return Ok(false);
                }
                j = set.join_next() => j,
            };
            let Some(joined) = joined else { break };
            let (i, res) = match joined {
                Ok(v) => v,
                Err(e) => {
                    set.abort_all();
                    save(job, &file, &mut state, next_write, offset).await;
                    return Err(Failure::new(ErrorKind::Other, format!("internal error: {e}")));
                }
            };
            match res {
                Ok(data) => {
                    ready.insert(i, data);
                }
                Err(f) => {
                    set.abort_all();
                    save(job, &file, &mut state, next_write, offset).await;
                    return Err(f);
                }
            }
        }
        // Write every piece that is now in order.
        while let Some(data) = ready.remove(&next_write) {
            let p = &pieces[next_write];
            if p.whole && !webm_mux {
                let scale = if p.track == 2 { state.a_scale } else { state.v_scale };
                let tfdt_off = if p.offset_secs > 0.0 && scale > 0 { (p.offset_secs * scale as f64).round() as u64 } else { 0 };
                let boxes = fmp4.then_some((mux.then_some(p.track), mux.then_some(state.frags + 1), tfdt_off));
                let (src, out) = (spill_path(&part, next_write), file.clone());
                let done = tokio::task::spawn_blocking(move || {
                    let r = append_whole(&src, &out, offset, boxes);
                    let _ = std::fs::remove_file(&src);
                    r
                })
                .await
                .unwrap_or_else(|e| Err(Failure::new(ErrorKind::Other, format!("internal error: {e}"))));
                match done {
                    Ok((end, n)) => {
                        offset = end;
                        state.frags += n;
                    }
                    Err(e) => {
                        set.abort_all();
                        save(job, &file, &mut state, next_write, offset).await;
                        return Err(e);
                    }
                }
                next_write += 1;
                continue;
            }
            let data = if webm_mux {
                let scale = if p.track == 2 { state.a_scale.max(1) } else { state.v_scale.max(1) };
                let off_ms = (p.offset_secs * 1000.0).round() as u64;
                match crate::webm::fix_clusters(&data, p.track.max(1) as u8, scale, off_ms) {
                    Ok(d) => d,
                    Err(e) => {
                        set.abort_all();
                        save(job, &file, &mut state, next_write, offset).await;
                        return Err(Failure::new(ErrorKind::Other, e));
                    }
                }
            } else if ts_mux && ((p.track == 1 && video_is_ts) || (p.track == 2 && audio_is_ts)) {
                let is_video = p.track == 1;
                let fallback = if is_video { state.ts_v_dts } else { state.ts_a_dts };
                let known_rate = (!is_video && state.a_scale > 0).then_some(state.a_scale as u32);
                match crate::ts_mp4::demux_segment(&data, is_video, fallback, known_rate) {
                    Ok(demuxed) => {
                        if demuxed.samples.is_empty() {
                            Vec::new()
                        } else {
                            let base_dts = if is_video {
                                let base = *state.ts_v_base.get_or_insert(demuxed.samples[0].dts);
                                let rel = demuxed.samples[0].dts.saturating_sub(base);
                                let use_dts = if state.ts_v_dts > 0 && rel < state.ts_v_dts {
                                    state.ts_v_dts
                                } else {
                                    rel
                                };
                                let dur_sum: u64 = demuxed.samples.iter().map(|s| s.duration as u64).sum();
                                state.ts_v_dts = use_dts + dur_sum;
                                use_dts
                            } else {
                                let use_dts = state.ts_a_dts;
                                let dur_sum: u64 = demuxed.samples.iter().map(|s| s.duration as u64).sum();
                                state.ts_a_dts = use_dts + dur_sum;
                                use_dts
                            };
                            state.frags += 1;
                            crate::ts_mp4::build_fragment(p.track, state.frags, base_dts, &demuxed.samples, is_video)
                        }
                    }
                    Err(e) => {
                        set.abort_all();
                        save(job, &file, &mut state, next_write, offset).await;
                        return Err(Failure::new(ErrorKind::Other, e));
                    }
                }
            } else if fmp4 {
                let scale = if p.track == 2 { state.a_scale } else { state.v_scale };
                let tfdt_off = if p.offset_secs > 0.0 && scale > 0 {
                    (p.offset_secs * scale as f64).round() as u64
                } else {
                    0
                };
                let fixed = crate::mp4::fix_fragment_shifted(
                    &data,
                    mux.then_some(p.track),
                    mux.then_some(state.frags + 1),
                    p.range.map_or(0, |r| r.0),
                    offset,
                    tfdt_off,
                );
                match fixed {
                    Ok((d, n)) => {
                        state.frags += n;
                        d
                    }
                    Err(e) => {
                        set.abort_all();
                        save(job, &file, &mut state, next_write, offset).await;
                        return Err(Failure::new(ErrorKind::Other, e));
                    }
                }
            } else {
                data
            };
            if !data.is_empty()
                && let Err(e) = write_at(&file, &data, offset).await
            {
                set.abort_all();
                save(job, &file, &mut state, next_write, offset).await;
                return Err(e);
            }
            offset += data.len() as u64;
            next_write += 1;
        }
        if last_save.elapsed() >= SAVE_EVERY {
            last_save = Instant::now();
            save(job, &file, &mut state, next_write, offset).await;
        }
        let _ = total;
    }
    save(job, &file, &mut state, next_write, offset).await;
    job.rec.total = Some(offset);
    job.rec.remaining.clear();
    job.rec.downloaded = offset;
    Ok(true)
}

/// Syncs the file, then saves how far it is (so saved = really on disk).
async fn save(job: &mut Job, file: &Arc<std::fs::File>, state: &mut StreamState, next: usize, bytes: u64) {
    let f = file.clone();
    let _ = tokio::task::spawn_blocking(move || f.sync_data()).await;
    state.next = next;
    state.bytes = bytes;
    job.rec.stream = Some(state.clone());
    job.rec.downloaded = bytes;
    // An estimate of the size, for the progress bar.
    if next > 0 {
        job.rec.total = Some((bytes as u128 * state.pieces as u128 / next as u128).min(u64::MAX as u128) as u64);
    }
    job.sink.save(&job.rec, false);
}

async fn write_at(file: &Arc<std::fs::File>, data: &[u8], at: u64) -> Result<(), Failure> {
    let f = file.clone();
    let data = data.to_vec();
    tokio::task::spawn_blocking(move || write_all_at(&f, &data, at))
        .await
        .map_err(|e| Failure::new(ErrorKind::Other, e.to_string()))?
        .map_err(|e| Failure::disk(&e))
}

#[cfg(windows)]
fn write_all_at(f: &std::fs::File, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_write(buf, off)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_all_at(f: &std::fs::File, buf: &[u8], off: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(buf, off)
}

fn spill_path(part: &Path, i: usize) -> PathBuf {
    let mut p = part.as_os_str().to_owned();
    p.push(format!(".{i}"));
    p.into()
}

struct Spills(Vec<PathBuf>);

impl Drop for Spills {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Appends the file `src` to `out` at `at`, a little at a time. With `mp4` (track, first fragment number, time
/// offset) it does box by box what `fix_fragment_shifted` does to a piece in memory. Returns the new end and the
/// number of fragments.
fn append_whole(
    src: &Path,
    out: &std::fs::File,
    mut at: u64,
    mp4: Option<(Option<u32>, Option<u32>, u64)>,
) -> Result<(u64, u32), Failure> {
    let disk = |e: std::io::Error| Failure::disk(&e);
    let bad = || Failure::new(ErrorKind::Other, "the video file is damaged");
    let mut f = std::fs::File::open(src).map_err(disk)?;
    let len = f.metadata().map_err(disk)?.len();
    let (mut pos, mut n) = (0u64, 0u32);
    let mut buf = vec![0u8; 1 << 20];
    while pos < len {
        let (mut size, mut kind) = (len - pos, [0u8; 4]);
        f.seek(SeekFrom::Start(pos)).map_err(disk)?;
        if mp4.is_some() {
            let mut h = [0u8; 16];
            let got = (len - pos).min(16) as usize;
            f.read_exact(&mut h[..got]).map_err(disk)?;
            if got < 8 {
                return Err(bad());
            }
            kind.copy_from_slice(&h[4..8]);
            let mut head = 8;
            match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
                0 => {}
                1 if got == 16 => {
                    head = 16;
                    size = u64::from_be_bytes(h[8..16].try_into().unwrap_or_default());
                }
                s => size = s as u64,
            }
            if size < head || size > len - pos {
                return Err(bad());
            }
            f.seek(SeekFrom::Start(pos)).map_err(disk)?;
        }
        match (&kind, mp4) {
            (b"styp" | b"sidx" | b"ssix" | b"prft", Some(_)) => {}
            (b"moof", Some((track, seq, tfdt))) => {
                if size > MAX_PIECE as u64 {
                    return Err(piece_too_large());
                }
                let mut moof = vec![0u8; size as usize];
                f.read_exact(&mut moof).map_err(disk)?;
                let (d, k) = crate::mp4::fix_fragment_shifted(&moof, track, seq.map(|s| s + n), pos, at, tfdt)
                    .map_err(|e| Failure::new(ErrorKind::Other, e))?;
                write_all_at(out, &d, at).map_err(disk)?;
                at += d.len() as u64;
                n += k;
            }
            _ => {
                let mut left = size;
                while left > 0 {
                    let k = left.min(buf.len() as u64) as usize;
                    f.read_exact(&mut buf[..k]).map_err(disk)?;
                    write_all_at(out, &buf[..k], at).map_err(disk)?;
                    at += k as u64;
                    left -= k as u64;
                }
            }
        }
        pos += size;
    }
    Ok((at, n))
}

/// What a piece fetch needs from the job (the job itself is not shared).
struct JobView {
    client: reqwest::Client,
    origin_url: String,
    headers: Vec<(String, String)>,
    referrer: Option<String>,
    settings: Arc<crate::config::Settings>,
    dl: Arc<crate::limiter::RateLimiter>,
    global: Arc<crate::limiter::RateLimiter>,
    live: Arc<crate::download::Live>,
    cancel: tokio_util::sync::CancellationToken,
}

impl JobView {
    fn of(job: &Job) -> JobView {
        JobView {
            client: job.client.clone(),
            origin_url: job.rec.url.clone(),
            headers: job.rec.headers.clone(),
            referrer: job.rec.referrer.clone(),
            settings: job.settings.clone(),
            dl: job.dl_limiter.clone(),
            global: job.global_limiter.clone(),
            live: job.live.clone(),
            cancel: job.cancel.clone(),
        }
    }

    /// With `to`, the body goes into that file as it arrives (any size) and nothing is returned.
    async fn fetch(&self, url: &str, range: Option<(u64, u64)>, to: Option<&Path>) -> Result<Vec<u8>, Failure> {
        if let Some((_, 0)) = range {
            return Ok(vec![]);
        }
        let limit = Duration::from_secs(self.settings.read_timeout_secs);
        let mut attempt = 0;
        loop {
            let r = match range {
                Some((o, l)) => {
                    let end = o.checked_add(l - 1).ok_or_else(|| Failure::new(ErrorKind::Other, "invalid byte range"))?;
                    Some((o, Some(end)))
                }
                None => None,
            };
            let req = http::request_with_origin(
                &self.client,
                url,
                &self.headers,
                self.referrer.as_deref(),
                r,
                None,
                Some(&self.origin_url),
            );
            let got = async {
                let mut resp = tokio::time::timeout(limit, req.send())
                    .await
                    .map_err(|_| Failure::new(ErrorKind::Network, "the server did not answer"))?
                    .map_err(|e| Failure::new(ErrorKind::Network, http::error_text(&e)))?;
                let code = resp.status().as_u16();
                if !(200..300).contains(&code) {
                    let kind = if http::retryable_status(code) { ErrorKind::Server } else { ErrorKind::LinkExpired };
                    return Err(Failure::new(kind, http::status_text(code)));
                }
                let mut slice = Slice::new(range, code);
                // a new try starts the file again
                let mut file = to.map(std::fs::File::create).transpose().map_err(|e| Failure::disk(&e))?;
                let size = if file.is_some() { 0 } else { range.map_or(resp.content_length().unwrap_or(0), |r| r.1) };
                let mut body = Vec::with_capacity(size.min(64 << 20) as usize);
                loop {
                    self.dl.ready().await;
                    self.global.ready().await;
                    match tokio::time::timeout(limit, resp.chunk()).await {
                        Err(_) => return Err(Failure::new(ErrorKind::Network, "no data from the server (timed out)")),
                        Ok(Err(e)) => return Err(Failure::new(ErrorKind::Network, e.to_string())),
                        Ok(Ok(None)) => break,
                        Ok(Ok(Some(c))) => {
                            self.dl.charge(c.len());
                            self.global.charge(c.len());
                            self.live.downloaded.fetch_add(c.len() as u64, Ordering::Relaxed);
                            if let Some(f) = &mut file {
                                f.write_all(&c).map_err(|e| Failure::disk(&e))?;
                                continue;
                            }
                            let more = slice.take(&mut body, &c);
                            if body.len() > MAX_PIECE {
                                return Err(piece_too_large());
                            }
                            if !more {
                                break;
                            }
                        }
                    }
                }
                Ok(body)
            };
            let out = tokio::select! {
                _ = self.cancel.cancelled() => return Err(Failure::new(ErrorKind::Other, "stopped")),
                r = got => r,
            };
            match out {
                Ok(b) => return Ok(b),
                Err(f) if matches!(f.kind, ErrorKind::Network | ErrorKind::Server) && attempt < self.settings.max_retries => {
                    attempt += 1;
                    let wait = Duration::from_millis(self.settings.retry_delay_ms).saturating_mul(1 << attempt.min(5));
                    tokio::select! {
                        _ = self.cancel.cancelled() => return Err(Failure::new(ErrorKind::Other, "stopped")),
                        _ = tokio::time::sleep(wait.min(Duration::from_secs(30))) => {}
                    }
                }
                Err(f) => return Err(f),
            }
        }
    }
}

/// AES-128-CBC with PKCS#7 padding, by Windows' own crypto (no extra code
/// in the app).
#[cfg(windows)]
pub(crate) fn aes128_cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, Failure> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_AES_ALGORITHM, BCRYPT_ALG_HANDLE, BCRYPT_BLOCK_PADDING, BCRYPT_CHAIN_MODE_CBC, BCRYPT_CHAINING_MODE,
        BCRYPT_KEY_HANDLE, BCryptCloseAlgorithmProvider, BCryptDecrypt, BCryptDestroyKey, BCryptGenerateSymmetricKey,
        BCryptOpenAlgorithmProvider, BCryptSetProperty,
    };
    let bad = || Failure::new(ErrorKind::Other, "can't decrypt a piece of the video");
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(bad());
    }
    // SAFETY: handles are opened and closed here; buffers live for each call.
    unsafe {
        let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        if BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_AES_ALGORITHM, std::ptr::null(), 0) != 0 {
            return Err(bad());
        }
        let mode: Vec<u16> = {
            let mut p = BCRYPT_CHAIN_MODE_CBC;
            let mut v = vec![];
            while *p != 0 {
                v.push(*p);
                p = p.add(1);
            }
            v.push(0);
            v
        };
        let ok = BCryptSetProperty(alg, BCRYPT_CHAINING_MODE, mode.as_ptr() as *const u8, (mode.len() * 2) as u32, 0) == 0;
        let mut k: BCRYPT_KEY_HANDLE = std::ptr::null_mut();
        let ok = ok && BCryptGenerateSymmetricKey(alg, &mut k, std::ptr::null_mut(), 0, key.as_ptr(), 16, 0) == 0;
        let mut out = vec![0u8; data.len()];
        let mut iv_buf = *iv;
        let mut written = 0u32;
        let ok = ok
            && BCryptDecrypt(
                k,
                data.as_ptr(),
                data.len() as u32,
                std::ptr::null(),
                iv_buf.as_mut_ptr(),
                16,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut written,
                BCRYPT_BLOCK_PADDING,
            ) == 0;
        if !k.is_null() {
            BCryptDestroyKey(k);
        }
        BCryptCloseAlgorithmProvider(alg, 0);
        if !ok {
            return Err(bad());
        }
        out.truncate(written as usize);
        Ok(out)
    }
}

/// The other way round, for tests.
#[cfg(windows)]
#[doc(hidden)]
pub(crate) fn encrypt(key: &[u8; 16], iv: &[u8; 16], pt: &[u8]) -> Vec<u8> {
    tests_support::encrypt(key, iv, pt)
}

#[cfg(windows)]
mod tests_support {
    pub fn encrypt(key: &[u8; 16], iv: &[u8; 16], pt: &[u8]) -> Vec<u8> {
        use windows_sys::Win32::Security::Cryptography::*;
        // SAFETY: handles opened and closed here; buffers live for each call.
        unsafe {
            let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
            BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_AES_ALGORITHM, std::ptr::null(), 0);
            let mut p = BCRYPT_CHAIN_MODE_CBC;
            let mut mode = vec![];
            while *p != 0 {
                mode.push(*p);
                p = p.add(1);
            }
            mode.push(0);
            BCryptSetProperty(alg, BCRYPT_CHAINING_MODE, mode.as_ptr() as *const u8, (mode.len() * 2) as u32, 0);
            let mut k: BCRYPT_KEY_HANDLE = std::ptr::null_mut();
            BCryptGenerateSymmetricKey(alg, &mut k, std::ptr::null_mut(), 0, key.as_ptr(), 16, 0);
            let mut out = vec![0u8; pt.len() + 16];
            let mut ivb = *iv;
            let mut n = 0u32;
            BCryptEncrypt(k, pt.as_ptr(), pt.len() as u32, std::ptr::null(), ivb.as_mut_ptr(), 16, out.as_mut_ptr(), out.len() as u32, &mut n, BCRYPT_BLOCK_PADDING);
            BCryptDestroyKey(k);
            BCryptCloseAlgorithmProvider(alg, 0);
            out.truncate(n as usize);
            out
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn aes128_cbc_decrypt(_key: &[u8; 16], _iv: &[u8; 16], _data: &[u8]) -> Result<Vec<u8>, Failure> {
    Err(Failure::new(ErrorKind::Other, "encrypted streams need Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_range_is_cut_from_the_whole_body() {
        let all: Vec<u8> = (0..100).collect();
        let mut body = vec![];
        let mut s = Slice::new(Some((30, 25)), 200);
        let mut more = true;
        for c in all.chunks(7) {
            more = s.take(&mut body, c);
            if !more {
                break;
            }
        }
        assert!(!more);
        assert_eq!(body, (30..55).collect::<Vec<u8>>());
        // A real 206 answer is kept as it is.
        let mut body = vec![];
        assert!(Slice::new(Some((30, 25)), 206).take(&mut body, &all[..25]));
        assert_eq!(body.len(), 25);
    }

    #[test]
    fn attribute_lists() {
        let a = attrs(r#"METHOD=AES-128,URI="https://k/x?a=1,b=2",IV=0x0102"#);
        assert_eq!(a["METHOD"], "AES-128");
        assert_eq!(a["URI"], "https://k/x?a=1,b=2");
        assert_eq!(parse_iv(&a["IV"]).unwrap()[15], 2);
    }

    #[test]
    fn master_picks_highest_bandwidth() {
        let base = Url::parse("https://cdn.example/v/master.m3u8").unwrap();
        let text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\nhigh/index.m3u8\n";
        let m = parse_master(text, &base).unwrap();
        let (v, a) = pick_master_selection(&m, base.as_str(), None).unwrap();
        assert_eq!(v.as_deref(), Some("https://cdn.example/v/high/index.m3u8"));
        assert!(a.is_none());
        let m2 = parse_master("#EXTM3U\n#EXTINF:4,\na.ts\n", &base).unwrap();
        assert_eq!(pick_master_selection(&m2, base.as_str(), None).unwrap(), (None, None));
    }

    #[test]
    fn media_playlist_with_keys_ranges_and_map() {
        let base = Url::parse("https://cdn.example/v/index.m3u8").unwrap();
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\"\n#EXTINF:4,\n#EXT-X-BYTERANGE:100@0\nall.m4s\n#EXTINF:4,\n#EXT-X-BYTERANGE:50\nall.m4s\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\nc.m4s\n#EXT-X-ENDLIST\n";
        let m = parse_media(text, &base).unwrap();
        assert!(m.ended && m.inits.len() == 1);
        assert_eq!(m.pieces.len(), 3);
        assert_eq!(m.pieces[0].seq, 7);
        assert_eq!(m.pieces[0].range, Some((0, 100)));
        assert_eq!(m.pieces[1].range, Some((100, 50)));
        assert_eq!(m.pieces[0].key.uri.as_deref(), Some("https://cdn.example/v/k.bin"));
        assert!(m.pieces[2].key.uri.is_none());
    }

    #[test]
    fn protected_streams_are_refused() {
        let base = Url::parse("https://x/i.m3u8").unwrap();
        let e = parse_media("#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"\n#EXTINF:4,\na.ts\n", &base).unwrap_err();
        assert!(e.msg.contains("protected"));
    }

    #[cfg(windows)]
    #[test]
    fn aes_known_answer() {
        // NIST SP 800-38A F.2.2 (CBC-AES128.Decrypt), first block, plus a
        // full PKCS#7 padding block made with the same key.
        let key = [0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c];
        let iv = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let ct1 = [0x76, 0x49, 0xab, 0xac, 0x81, 0x19, 0xb2, 0x46, 0xce, 0xe9, 0x8e, 0x9b, 0x12, 0xe9, 0x19, 0x7d];
        // Encrypt a padding block with Windows to build a valid message.
        let pt1 = [0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a];
        let enc = encrypt_for_test(&key, &iv, &pt1);
        assert_eq!(&enc[..16], &ct1);
        let dec = aes128_cbc_decrypt(&key, &iv, &enc).unwrap();
        assert_eq!(dec, pt1);
    }

    #[cfg(windows)]
    fn encrypt_for_test(key: &[u8; 16], iv: &[u8; 16], pt: &[u8]) -> Vec<u8> {
        use windows_sys::Win32::Security::Cryptography::*;
        unsafe {
            let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
            assert_eq!(BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_AES_ALGORITHM, std::ptr::null(), 0), 0);
            let mut p = BCRYPT_CHAIN_MODE_CBC;
            let mut mode = vec![];
            while *p != 0 {
                mode.push(*p);
                p = p.add(1);
            }
            mode.push(0);
            BCryptSetProperty(alg, BCRYPT_CHAINING_MODE, mode.as_ptr() as *const u8, (mode.len() * 2) as u32, 0);
            let mut k: BCRYPT_KEY_HANDLE = std::ptr::null_mut();
            BCryptGenerateSymmetricKey(alg, &mut k, std::ptr::null_mut(), 0, key.as_ptr(), 16, 0);
            let mut out = vec![0u8; pt.len() + 16];
            let mut ivb = *iv;
            let mut n = 0u32;
            assert_eq!(
                BCryptEncrypt(k, pt.as_ptr(), pt.len() as u32, std::ptr::null(), ivb.as_mut_ptr(), 16, out.as_mut_ptr(), out.len() as u32, &mut n, BCRYPT_BLOCK_PADDING),
                0
            );
            BCryptDestroyKey(k);
            BCryptCloseAlgorithmProvider(alg, 0);
            out.truncate(n as usize);
            out
        }
    }
}
