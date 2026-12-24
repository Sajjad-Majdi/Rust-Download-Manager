//! Dual-file direct download + joiner (video + separate audio URL -> one file).
//!
//! Supports MP4/M4V + M4A/MP4 -> `.mp4` (fragmented or non-fragmented via `mp4.rs`),
//! and WebM + Opus/WebM -> `.webm` (via `webm.rs`). Both tracks download with
//! multiple connections, speed limits, retries, and pause/resume; incompatible
//! containers are refused before downloading large files.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, ETAG, LAST_MODIFIED};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::download::{Failure, Job, part_path};
use crate::filename;
use crate::http;
use crate::types::ErrorKind;

const CHUNK_SIZE: u64 = 1024 * 1024;
const SAVE_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Container {
    Mp4,
    WebM,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct TrackState {
    pub url: String,
    pub total: Option<u64>,
    pub resumable: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub remaining: Vec<(u64, u64)>,
    pub downloaded: u64,
    pub done: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct MuxState {
    pub container: Option<Container>,
    pub video: TrackState,
    pub audio: TrackState,
}

pub(crate) fn video_part(part: &Path) -> PathBuf {
    let mut s = part.as_os_str().to_owned();
    s.push(".v");
    PathBuf::from(s)
}

pub(crate) fn audio_part(part: &Path) -> PathBuf {
    let mut s = part.as_os_str().to_owned();
    s.push(".a");
    PathBuf::from(s)
}

fn strip_media_ext(name: &str) -> String {
    const EXTS: &[&str] = &["mp4", "m4v", "m4a", "webm", "mkv", "mov", "opus", "aac", "ogg", "ts"];
    let (stem, ext) = filename::split_ext(name);
    if !ext.is_empty() && EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
        stem.to_string()
    } else {
        name.to_string()
    }
}

fn container_from_hints(url: &str, mime: Option<&str>, head: &[u8]) -> Option<Container> {
    if crate::webm::is_ebml(head) {
        return Some(Container::WebM);
    }
    if crate::mp4::is_mp4(head) {
        return Some(Container::Mp4);
    }
    let m = mime.unwrap_or("").to_ascii_lowercase();
    if m.contains("webm") || m.contains("matroska") {
        return Some(Container::WebM);
    }
    if m.contains("mp4") || m.contains("m4a") || m.contains("m4v") || m.contains("quicktime") {
        return Some(Container::Mp4);
    }
    let path = reqwest::Url::parse(url).ok().map(|u| u.path().to_ascii_lowercase()).unwrap_or_default();
    if path.ends_with(".webm") || path.ends_with(".mkv") {
        return Some(Container::WebM);
    }
    if path.ends_with(".mp4") || path.ends_with(".m4a") || path.ends_with(".m4v") {
        return Some(Container::Mp4);
    }
    None
}

struct TrackProbe {
    final_url: String,
    total: Option<u64>,
    resumable: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    mime: Option<String>,
    head: Vec<u8>,
}

async fn probe_track(
    job: &Job,
    url: &str,
    headers: &[(String, String)],
    origin: &str,
) -> Result<TrackProbe, Failure> {
    let limit = Duration::from_secs(job.settings.read_timeout_secs);
    // Ask for the first 32 bytes so we get both Content-Range/total AND magic bytes to validate containers up front!
    let req = http::request_with_origin(
        &job.client,
        url,
        headers,
        job.rec.referrer.as_deref(),
        Some((0, Some(31))),
        None,
        Some(origin),
    );
    let resp = tokio::select! {
        _ = job.cancel.cancelled() => return Err(Failure::new(ErrorKind::Other, "stopped")),
        r = tokio::time::timeout(limit, req.send()) => match r {
            Err(_) => return Err(Failure::new(ErrorKind::Network, "the server did not answer (timed out)")),
            Ok(Err(e)) => return Err(Failure::new(ErrorKind::Network, e.to_string())),
            Ok(Ok(r)) => r,
        }
    };
    let code = resp.status().as_u16();
    if !(code == 200 || code == 206) {
        let kind = match code {
            401 | 407 => ErrorKind::Login,
            403 | 410 => ErrorKind::LinkExpired,
            404 => ErrorKind::NotFound,
            c if http::retryable_status(c) => ErrorKind::Server,
            _ => ErrorKind::Other,
        };
        return Err(Failure::new(kind, http::status_text(code)));
    }
    let final_url = resp.url().to_string();
    let h = resp.headers();
    let get = |n| h.get(n).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok()).map(str::to_string);
    let etag = get(ETAG);
    let last_modified = get(LAST_MODIFIED);
    let mime = get(CONTENT_TYPE);
    let (total, resumable) = if code == 206 {
        match get(CONTENT_RANGE).as_deref().and_then(http::parse_content_range) {
            Some((0, _, Some(t))) => (Some(t), true),
            _ => (None, false),
        }
    } else {
        (resp.content_length(), false)
    };
    let mut resp = resp;
    let mut head = Vec::with_capacity(32);
    while head.len() < 32 {
        match tokio::time::timeout(limit, resp.chunk()).await {
            Ok(Ok(Some(c))) => {
                let take = (32 - head.len()).min(c.len());
                head.extend_from_slice(&c[..take]);
            }
            _ => break,
        }
    }
    Ok(TrackProbe { final_url, total, resumable, etag, last_modified, mime, head })
}

/// Runs a dual-file direct download + join. Returns `Ok(true)` when finished,
/// `Ok(false)` when paused/cancelled, `Err` on failure.
pub(crate) async fn run(job: &mut Job) -> Result<bool, Failure> {
    let media = job
        .rec
        .media
        .clone()
        .ok_or_else(|| Failure::new(ErrorKind::Other, "missing media info"))?;
    let audio_url = media
        .audio_url
        .clone()
        .ok_or_else(|| Failure::new(ErrorKind::Other, "missing audio_url"))?;
    let (audio_headers, audio_origin) = if media.audio_headers.is_empty() {
        (job.rec.headers.clone(), job.rec.url.clone())
    } else {
        (media.audio_headers.clone(), audio_url.clone())
    };

    let mut state = job.rec.mux.clone().unwrap_or_default();
    let fresh = state.container.is_none() || job.rec.path.is_none();

    if fresh {
        let v_url = job.rec.final_url.clone().unwrap_or_else(|| job.rec.url.clone());
        let (vp, ap) = tokio::try_join!(
            probe_track(job, &v_url, &job.rec.headers, &job.rec.url),
            probe_track(job, &audio_url, &audio_headers, &audio_origin)
        )?;
        let vc = container_from_hints(&vp.final_url, vp.mime.as_deref(), &vp.head);
        let ac = container_from_hints(&ap.final_url, ap.mime.as_deref(), &ap.head);
        let container = match (vc, ac) {
            (Some(Container::Mp4), Some(Container::Mp4)) => Container::Mp4,
            (Some(Container::WebM), Some(Container::WebM)) => Container::WebM,
            (Some(Container::Mp4), Some(Container::WebM)) | (Some(Container::WebM), Some(Container::Mp4)) => {
                return Err(Failure::new(
                    ErrorKind::Other,
                    "RDM cannot join video and audio of different container formats (MP4 and WebM); choose matching formats.",
                ));
            }
            (Some(c), None) | (None, Some(c)) => c,
            (None, None) => {
                return Err(Failure::new(
                    ErrorKind::Other,
                    "RDM can only join MP4/M4A or WebM/Opus direct files.",
                ));
            }
        };
        let ext = match container {
            Container::Mp4 => "mp4",
            Container::WebM => "webm",
        };
        let raw_title = job
            .rec
            .file_name
            .clone()
            .or_else(|| media.title.clone())
            .or_else(|| filename::from_url(&v_url))
            .unwrap_or_else(|| format!("video-{}", job.rec.id.0));
        let base_name = strip_media_ext(&raw_title);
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

        let init_track = |p: TrackProbe| -> TrackState {
            let remaining = match p.total {
                Some(0) => vec![],
                Some(t) => vec![(0, t)],
                None => vec![(0, u64::MAX)],
            };
            TrackState {
                url: p.final_url,
                total: p.total,
                resumable: p.resumable,
                etag: p.etag,
                last_modified: p.last_modified,
                remaining,
                downloaded: 0,
                done: p.total == Some(0),
            }
        };
        state = MuxState {
            container: Some(container),
            video: init_track(vp),
            audio: init_track(ap),
        };
        job.rec.file_name = Some(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        job.rec.category = "video".into();
        job.rec.path = Some(path);
        job.rec.started = true;
        job.rec.resumable = state.video.resumable && state.audio.resumable;
        job.rec.total = match (state.video.total, state.audio.total) {
            (Some(v), Some(a)) => Some(v.saturating_add(a)),
            _ => None,
        };
        job.rec.downloaded = 0;
        job.rec.mux = Some(state.clone());
        job.sink.save(&job.rec, true);
    }

    let part = job.rec.part_file().expect("path set");
    let v_path = video_part(&part);
    let a_path = audio_part(&part);
    job.live
        .downloaded
        .store(state.video.downloaded.saturating_add(state.audio.downloaded), Ordering::Relaxed);

    if !state.video.done {
        let headers = job.rec.headers.clone();
        let origin = job.rec.url.clone();
        let ok = download_track(job, &mut state, true, &v_path, &headers, &origin).await?;
        if !ok {
            return Ok(false);
        }
    }
    if !state.audio.done {
        let ok = download_track(job, &mut state, false, &a_path, &audio_headers, &audio_origin).await?;
        if !ok {
            return Ok(false);
        }
    }

    job.live.finishing.store(true, Ordering::Relaxed);
    // Join the two completed track files into `part`, then remove the temporary tracks.
    let container = state.container.unwrap_or(Container::Mp4);
    let vp = v_path.clone();
    let ap = a_path.clone();
    let out = part.clone();
    let final_size = tokio::task::spawn_blocking(move || match container {
        Container::Mp4 => crate::mp4::mux_files(&vp, &ap, &out),
        Container::WebM => crate::webm::mux_files(&vp, &ap, &out),
    })
    .await
    .map_err(|e| Failure::new(ErrorKind::Other, e.to_string()))?
    .map_err(|e| Failure::new(ErrorKind::Other, e))?;

    let _ = std::fs::remove_file(&v_path);
    let _ = std::fs::remove_file(&a_path);
    job.rec.total = Some(final_size);
    job.rec.downloaded = final_size;
    job.rec.remaining.clear();
    job.live.downloaded.store(final_size, Ordering::Relaxed);
    job.sink.save(&job.rec, true);
    Ok(true)
}

async fn download_track(
    job: &mut Job,
    state: &mut MuxState,
    is_video: bool,
    path: &Path,
    headers: &[(String, String)],
    origin: &str,
) -> Result<bool, Failure> {
    let tr = if is_video { &mut state.video } else { &mut state.audio };
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| Failure::disk(&e))?;
    if let Some(t) = tr.total
        && file.metadata().map(|m| m.len()).unwrap_or(0) != t
    {
        file.set_len(t).map_err(|e| Failure::disk(&e))?;
    }
    let file = Arc::new(file);

    // Split remaining ranges into chunks for parallel connections when resumable.
    let conns = if tr.resumable && tr.total.is_some() {
        job.rec.connections.unwrap_or(job.settings.connections).clamp(1, 8)
    } else {
        1
    };

    if !tr.resumable || tr.total.is_none() {
        // Single-stream download from byte 0.
        let url = tr.url.clone();
        let bytes = fetch_stream_to_file(job, &url, headers, origin, None, &file, 0).await?;
        if job.cancel.is_cancelled() {
            return Ok(false);
        }
        let tr = if is_video { &mut state.video } else { &mut state.audio };
        tr.total = Some(bytes);
        tr.downloaded = bytes;
        tr.remaining.clear();
        tr.done = true;
        save_mux(job, state);
        return Ok(true);
    }

    let total = tr.total.unwrap();
    // Build work queue of (start, end) ranges.
    let mut chunks: Vec<(u64, u64)> = Vec::new();
    for &(s, e) in &tr.remaining {
        let mut p = s;
        while p < e {
            let end = (p + CHUNK_SIZE).min(e);
            chunks.push((p, end));
            p = end;
        }
    }
    let url = tr.url.clone();
    let if_range = http::if_range_value(tr.etag.as_deref(), tr.last_modified.as_deref());
    let mut pending: std::collections::VecDeque<(u64, u64)> = chunks.into();
    let mut in_flight: Vec<(u64, u64)> = Vec::new();
    let mut set: JoinSet<((u64, u64), Result<(), Failure>)> = JoinSet::new();
    let mut last_save = Instant::now();

    loop {
        while set.len() < conns && !job.cancel.is_cancelled() {
            let Some(seg) = pending.pop_front() else { break };
            in_flight.push(seg);
            let client = job.client.clone();
            let url = url.clone();
            let headers = headers.to_vec();
            let referrer = job.rec.referrer.clone();
            let origin = origin.to_string();
            let if_range = if_range.clone();
            let file = file.clone();
            let dl = job.dl_limiter.clone();
            let global = job.global_limiter.clone();
            let live = job.live.clone();
            let cancel = job.cancel.clone();
            let settings = job.settings.clone();
            set.spawn(async move {
                let r = fetch_range_to_file(
                    &client,
                    &url,
                    &headers,
                    referrer.as_deref(),
                    &origin,
                    if_range.as_deref(),
                    seg,
                    &file,
                    &dl,
                    &global,
                    &live,
                    &cancel,
                    &settings,
                )
                .await;
                (seg, r)
            });
        }
        if set.is_empty() {
            break;
        }
        let joined = tokio::select! {
            _ = job.cancel.cancelled() => {
                set.abort_all();
                let mut left: Vec<(u64, u64)> = pending.into_iter().chain(in_flight.into_iter()).collect();
                merge_ranges(&mut left);
                let rem_bytes: u64 = left.iter().map(|(s, e)| e - s).sum();
                let tr = if is_video { &mut state.video } else { &mut state.audio };
                tr.remaining = left;
                tr.downloaded = total.saturating_sub(rem_bytes);
                let _ = file.sync_data();
                save_mux(job, state);
                return Ok(false);
            }
            j = set.join_next() => j,
        };
        let Some(joined) = joined else { break };
        let (seg, res) = match joined {
            Ok(v) => v,
            Err(e) => {
                set.abort_all();
                return Err(Failure::new(ErrorKind::Other, format!("internal error: {e}")));
            }
        };
        in_flight.retain(|&s| s != seg);
        if let Err(f) = res {
            set.abort_all();
            let mut left: Vec<(u64, u64)> = pending.into_iter().chain(in_flight.into_iter()).chain(std::iter::once(seg)).collect();
            merge_ranges(&mut left);
            let rem_bytes: u64 = left.iter().map(|(s, e)| e - s).sum();
            let tr = if is_video { &mut state.video } else { &mut state.audio };
            tr.remaining = left;
            tr.downloaded = total.saturating_sub(rem_bytes);
            let _ = file.sync_data();
            save_mux(job, state);
            return Err(f);
        }
        if last_save.elapsed() >= SAVE_EVERY {
            last_save = Instant::now();
            let mut left: Vec<(u64, u64)> = pending.iter().copied().chain(in_flight.iter().copied()).collect();
            merge_ranges(&mut left);
            let rem_bytes: u64 = left.iter().map(|(s, e)| e - s).sum();
            let tr = if is_video { &mut state.video } else { &mut state.audio };
            tr.remaining = left;
            tr.downloaded = total.saturating_sub(rem_bytes);
            save_mux(job, state);
        }
    }

    let _ = file.sync_data();
    let tr = if is_video { &mut state.video } else { &mut state.audio };
    tr.remaining.clear();
    tr.downloaded = total;
    tr.done = true;
    save_mux(job, state);
    Ok(true)
}

fn merge_ranges(r: &mut Vec<(u64, u64)>) {
    r.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(r.len());
    for (s, e) in r.drain(..) {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    *r = out;
}

fn save_mux(job: &mut Job, state: &MuxState) {
    job.rec.mux = Some(state.clone());
    job.rec.downloaded = state.video.downloaded.saturating_add(state.audio.downloaded);
    job.sink.save(&job.rec, false);
}

async fn fetch_stream_to_file(
    job: &Job,
    url: &str,
    headers: &[(String, String)],
    origin: &str,
    range: Option<(u64, Option<u64>)>,
    file: &Arc<File>,
    start_off: u64,
) -> Result<u64, Failure> {
    let limit = Duration::from_secs(job.settings.read_timeout_secs);
    let mut attempt = 0;
    loop {
        let req = http::request_with_origin(
            &job.client,
            url,
            headers,
            job.rec.referrer.as_deref(),
            range,
            None,
            Some(origin),
        );
        let run = async {
            let mut resp = tokio::time::timeout(limit, req.send())
                .await
                .map_err(|_| Failure::new(ErrorKind::Network, "the server did not answer"))?
                .map_err(|e| Failure::new(ErrorKind::Network, e.to_string()))?;
            let code = resp.status().as_u16();
            if !(200..300).contains(&code) {
                let kind = if http::retryable_status(code) { ErrorKind::Server } else { ErrorKind::LinkExpired };
                return Err(Failure::new(kind, http::status_text(code)));
            }
            let mut off = start_off;
            let mut written = 0u64;
            loop {
                job.dl_limiter.ready().await;
                job.global_limiter.ready().await;
                match tokio::time::timeout(limit, resp.chunk()).await {
                    Err(_) => return Err(Failure::new(ErrorKind::Network, "timed out reading stream")),
                    Ok(Err(e)) => return Err(Failure::new(ErrorKind::Network, e.to_string())),
                    Ok(Ok(None)) => break,
                    Ok(Ok(Some(c))) => {
                        job.dl_limiter.charge(c.len());
                        job.global_limiter.charge(c.len());
                        write_at(file, &c, off).await?;
                        off += c.len() as u64;
                        written += c.len() as u64;
                        job.live.downloaded.fetch_add(c.len() as u64, Ordering::Relaxed);
                    }
                }
            }
            Ok(written)
        };
        let out = tokio::select! {
            _ = job.cancel.cancelled() => return Ok(0),
            r = run => r,
        };
        match out {
            Ok(w) => return Ok(w),
            Err(f) if matches!(f.kind, ErrorKind::Network | ErrorKind::Server) && attempt < job.settings.max_retries => {
                attempt += 1;
                let wait = Duration::from_millis(job.settings.retry_delay_ms).saturating_mul(1 << attempt.min(5));
                tokio::select! {
                    _ = job.cancel.cancelled() => return Ok(0),
                    _ = tokio::time::sleep(wait.min(Duration::from_secs(30))) => {}
                }
            }
            Err(f) => return Err(f),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_range_to_file(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    referrer: Option<&str>,
    origin: &str,
    if_range: Option<&str>,
    seg: (u64, u64),
    file: &Arc<File>,
    dl: &Arc<crate::limiter::RateLimiter>,
    global: &Arc<crate::limiter::RateLimiter>,
    live: &Arc<crate::download::Live>,
    cancel: &tokio_util::sync::CancellationToken,
    settings: &Arc<crate::config::Settings>,
) -> Result<(), Failure> {
    let limit = Duration::from_secs(settings.read_timeout_secs);
    let mut attempt = 0;
    let want = seg.1 - seg.0;
    loop {
        let req = http::request_with_origin(
            client,
            url,
            headers,
            referrer,
            Some((seg.0, Some(seg.1 - 1))),
            if_range,
            Some(origin),
        );
        let run = async {
            let mut resp = tokio::time::timeout(limit, req.send())
                .await
                .map_err(|_| Failure::new(ErrorKind::Network, "the server did not answer"))?
                .map_err(|e| Failure::new(ErrorKind::Network, e.to_string()))?;
            let code = resp.status().as_u16();
            if !(code == 200 || code == 206) {
                let kind = if http::retryable_status(code) { ErrorKind::Server } else { ErrorKind::LinkExpired };
                return Err(Failure::new(kind, http::status_text(code)));
            }
            if code == 200 && if_range.is_some() {
                return Err(Failure::new(ErrorKind::FileChanged, "the file changed on the server"));
            }
            if code == 206 {
                let cr = resp
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(http::parse_content_range);
                if cr.is_none_or(|(s, _, _)| s != seg.0) {
                    return Err(Failure::new(ErrorKind::Network, "the server sent the wrong part"));
                }
            }
            // If server ignored Range (200 without If-Range), skip leading bytes and stop at seg.1.
            let mut skip = if code == 200 { seg.0 } else { 0 };
            let mut written = 0u64;
            while written < want {
                dl.ready().await;
                global.ready().await;
                match tokio::time::timeout(limit, resp.chunk()).await {
                    Err(_) => return Err(Failure::new(ErrorKind::Network, "timed out reading chunk")),
                    Ok(Err(e)) => return Err(Failure::new(ErrorKind::Network, e.to_string())),
                    Ok(Ok(None)) => break,
                    Ok(Ok(Some(c))) => {
                        dl.charge(c.len());
                        global.charge(c.len());
                        let mut slice: &[u8] = &c;
                        if skip > 0 {
                            let s = (skip as usize).min(slice.len());
                            slice = &slice[s..];
                            skip -= s as u64;
                        }
                        let take = ((want - written) as usize).min(slice.len());
                        if take > 0 {
                            write_at(file, &slice[..take], seg.0 + written).await?;
                            written += take as u64;
                            live.downloaded.fetch_add(take as u64, Ordering::Relaxed);
                        }
                    }
                }
            }
            if written < want {
                return Err(Failure::new(ErrorKind::Network, "server closed connection early"));
            }
            Ok(())
        };
        let out = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            r = run => r,
        };
        match out {
            Ok(()) => return Ok(()),
            Err(f) if matches!(f.kind, ErrorKind::Network | ErrorKind::Server) && attempt < settings.max_retries => {
                attempt += 1;
                let wait = Duration::from_millis(settings.retry_delay_ms).saturating_mul(1 << attempt.min(5));
                tokio::select! {
                    _ = cancel.cancelled() => return Ok(()),
                    _ = tokio::time::sleep(wait.min(Duration::from_secs(30))) => {}
                }
            }
            Err(f) => return Err(f),
        }
    }
}

async fn write_at(file: &Arc<File>, data: &[u8], at: u64) -> Result<(), Failure> {
    let f = file.clone();
    let data = data.to_vec();
    tokio::task::spawn_blocking(move || write_all_at(&f, &data, at))
        .await
        .map_err(|e| Failure::new(ErrorKind::Other, e.to_string()))?
        .map_err(|e| Failure::disk(&e))
}

#[cfg(windows)]
fn write_all_at(f: &File, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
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
fn write_all_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(buf, off)
}
