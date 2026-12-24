//! One download: probe, split into parts, run the connections, keep the
//! progress safe on disk, and finish the file.
//!
//! How the parts work: the file starts as one part. While fewer connections
//! run than allowed, the biggest part still left is cut in half and a new
//! connection takes the second half. When a connection finishes its part, it
//! frees a slot and the cutting repeats, so fast connections end up doing more
//! of the work and nobody waits for one slow connection at the end.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, ETAG, LAST_MODIFIED};
use reqwest::{Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::category::{OTHER, category_for};
use crate::checksum::Checksum;
use crate::config::{QueueId, Settings};
use crate::filename;
use crate::http;
use crate::limiter::RateLimiter;
use crate::sys;
use crate::types::{DownloadId, ErrorKind, Lane, RetryInfo, Route, SegmentView, Status};

/// Data written to disk in blocks of this size.
const WRITE_BUF: usize = 512 * 1024;
/// Bookkeeping tick of the connection loop (speeds, recovery).
const TICK: Duration = Duration::from_secs(1);
/// Progress is made durable after this many bytes, even before the timer
/// (a fast line then loses at most this much on a crash). High enough that
/// a fast disk never syncs more than about once a second.
const CHECKPOINT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Connections a download starts with; more are added while speed rises.
const START_CONNS: usize = 4;
/// The connection count is decided over this window.
const ADAPT_EVERY: Duration = Duration::from_secs(3);
/// One more connection must raise the speed by this share to keep growing.
const GROWTH: f64 = 1.08;
/// After a plateau or a cap, try one more connection after this long.
const PROBE_AGAIN: Duration = Duration::from_secs(20);
/// Endgame: the line counts as quiet below this share of the peak speed.
const ENDGAME_QUIET: f64 = 0.4;
/// Endgame races only tails of this size.
const ENDGAME_MIN: u64 = 64 * 1024;
const ENDGAME_MAX: u64 = 8 * 1024 * 1024;
/// Most bytes one download may fetch twice in endgame races.
const ENDGAME_BUDGET: u64 = 16 * 1024 * 1024;
/// Never cut off a piece that the current connections finish this fast.
const MIN_PIECE_SECS: f64 = 3.0;
/// How often connections are compared for the slow-connection rule.
const SLOW_CHECK: Duration = Duration::from_secs(10);
/// A connection slower than this share of the average is "slow".
const SLOW_SHARE: f64 = 0.2;

/// Everything saved about a download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    pub id: DownloadId,
    pub url: String,
    #[serde(default)]
    pub referrer: Option<String>,
    /// Browser headers (cookies, ...). Sealed on disk; dropped once finished.
    #[serde(default, with = "crate::secret::headers")]
    pub headers: Vec<(String, String)>,
    /// Address after redirects, used for the parts (a mirror redirector may
    /// pick another server each time). Falls back to `url` if it stops working.
    #[serde(default)]
    pub final_url: Option<String>,
    /// Original URL before redirects (from the browser), used as fallback.
    #[serde(default)]
    pub first_url: Option<String>,
    /// Headers sent on `first_url` before redirects (sealed on disk).
    #[serde(default, with = "crate::secret::headers")]
    pub first_headers: Vec<(String, String)>,
    /// HTTP method ("GET" or "POST"). Empty means "GET".
    #[serde(default)]
    pub method: String,
    /// POST request body bytes (sealed on disk; dropped once finished).
    #[serde(default, with = "crate::secret::bytes_opt")]
    pub body: Option<Vec<u8>>,
    /// Content-Type for the POST body.
    #[serde(default)]
    pub content_type: Option<String>,
    /// True when the browser confirmed `Content-Disposition: attachment`.
    #[serde(default)]
    pub is_attachment: bool,
    pub file_name: Option<String>,
    #[serde(default)]
    pub name_from_user: bool,
    /// Folder the user picked. `None`: decided by file type.
    pub dir: Option<PathBuf>,
    /// Final file path, known after the first response.
    pub path: Option<PathBuf>,
    pub category: String,
    pub total: Option<u64>,
    pub resumable: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// The part file exists and `remaining` is valid.
    pub started: bool,
    /// Byte ranges `[start, end)` still to download.
    pub remaining: Vec<(u64, u64)>,
    pub downloaded: u64,
    pub status: Status,
    #[serde(default)]
    pub lane: Lane,
    #[serde(default)]
    pub queue: Option<QueueId>,
    pub error: Option<String>,
    #[serde(default)]
    pub error_kind: Option<ErrorKind>,
    pub checksum: Option<Checksum>,
    pub checksum_ok: Option<bool>,
    pub connections: Option<usize>,
    #[serde(default)]
    pub route: Route,
    /// The part file lives in this folder instead of next to the target
    /// (a disk without sparse files, such as a USB stick).
    #[serde(default)]
    pub part_dir: Option<PathBuf>,
    /// Automatic retries of the whole download so far.
    #[serde(default)]
    pub auto_retries: u32,
    /// Who added it.
    #[serde(default)]
    pub source: crate::types::Source,
    /// A video stream (HLS): which pieces are in the file.
    #[serde(default)]
    pub stream: Option<crate::hls::StreamState>,
    /// Dual-file direct download + join state (video + separate audio URL).
    #[serde(default)]
    pub mux: Option<crate::mux::MuxState>,
    /// Media / stream / dual-file / page metadata.
    #[serde(default)]
    pub media: Option<crate::types::MediaSpec>,
    #[serde(default)]
    pub speed_limit: u64,
    pub added_at: i64,
    pub completed_at: Option<i64>,
    /// How long it has been downloading, in milliseconds: only the time it ran, without waiting and pauses.
    #[serde(default)]
    pub active_ms: u64,
}

impl Record {
    pub fn is_post(&self) -> bool {
        self.method.eq_ignore_ascii_case("POST")
    }

    /// Copies the fields a running download owns.
    pub fn copy_job_fields(&mut self, o: &Record) {
        self.file_name = o.file_name.clone();
        self.path = o.path.clone();
        self.category = o.category.clone();
        self.total = o.total;
        self.resumable = o.resumable;
        self.etag = o.etag.clone();
        self.last_modified = o.last_modified.clone();
        self.started = o.started;
        self.remaining = o.remaining.clone();
        self.downloaded = o.downloaded;
        self.final_url = o.final_url.clone();
        self.part_dir = o.part_dir.clone();
        self.stream = o.stream.clone();
        self.mux = o.mux.clone();
    }

    /// Where the unfinished data is.
    pub fn part_file(&self) -> Option<PathBuf> {
        let path = self.path.as_ref()?;
        Some(match &self.part_dir {
            Some(d) => d.join(format!("{}-{}.rdmpart", self.id.0, path.file_name()?.to_string_lossy())),
            None => part_path(path),
        })
    }

    pub fn segment_views(&self) -> Vec<SegmentView> {
        self.remaining
            .iter()
            .map(|&(s, e)| SegmentView { start: s, pos: s, end: e, active: false })
            .collect()
    }
}

pub(crate) fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".rdmpart");
    PathBuf::from(s)
}

/// How the engine hears from a running download.
pub(crate) trait Sink: Send + Sync + 'static {
    /// Saves the job-owned fields of `rec`. `notify`: tell the UI.
    fn save(&self, rec: &Record, notify: bool);
    /// True if another download already uses this path.
    fn path_taken(&self, id: DownloadId, path: &Path) -> bool;
    /// A line for the engine log.
    fn log(&self, line: String);
    /// Smart route: this site works directly (`false`) or needs the proxy.
    fn learned_route(&self, host: &str, proxy: bool);
}

/// Live numbers the engine reads for the UI.
#[derive(Debug, Default)]
pub(crate) struct Live {
    pub downloaded: AtomicU64,
    pub conns: AtomicUsize,
    pub segs: Mutex<Vec<Arc<Seg>>>,
    /// Every byte is here: tracks are joined, the file is written out and gets its name.
    pub finishing: AtomicBool,
    /// A retry is waiting: (attempt, of, when).
    pub retry: Mutex<Option<(u32, u32, Instant)>>,
}

impl Live {
    pub fn segment_views(&self) -> Vec<SegmentView> {
        let segs = self.segs.lock().unwrap();
        let mut v: Vec<SegmentView> = segs.iter().map(|s| s.view()).collect();
        v.sort_by_key(|s| s.start);
        v
    }

    /// Bytes that have not arrived yet. Two connections that race have the same end: the one that is ahead counts.
    pub fn missing(&self) -> Option<u64> {
        let mut v: Vec<(u64, u64)> = self.segs.lock().unwrap().iter().map(|s| s.received()).collect();
        if v.is_empty() || v.iter().any(|r| r.0 == u64::MAX) {
            return None;
        }
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.dedup_by_key(|r| r.0);
        Some(v.iter().map(|(end, at)| end.saturating_sub(*at)).sum())
    }

    pub fn retry_info(&self) -> Option<RetryInfo> {
        let r = *self.retry.lock().unwrap();
        r.map(|(attempt, of, at)| RetryInfo {
            attempt,
            of,
            in_secs: at.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64,
            whole: false,
        })
    }

    fn set_retry(&self, attempt: u32, of: u32, wait: Duration) {
        *self.retry.lock().unwrap() = Some((attempt, of, Instant::now() + wait));
    }

    fn clear_retry(&self) {
        let mut r = self.retry.lock().unwrap();
        if r.is_some() {
            *r = None;
        }
    }
}

/// One part of the file.
#[derive(Debug)]
pub(crate) struct Seg {
    st: Mutex<SegState>,
}

#[derive(Debug, Clone, Copy)]
struct SegState {
    start: u64,
    /// Bytes handed to the write buffer.
    claimed: u64,
    /// Bytes safely written to the file.
    written: u64,
    /// Exclusive end. `u64::MAX`: size unknown.
    end: u64,
    active: bool,
    /// Part of an endgame race: never cut.
    keep_whole: bool,
}

impl Seg {
    fn new(start: u64, end: u64) -> Arc<Seg> {
        Arc::new(Seg {
            st: Mutex::new(SegState { start, claimed: start, written: start, end, active: false, keep_whole: false }),
        })
    }

    fn view(&self) -> SegmentView {
        let s = *self.st.lock().unwrap();
        SegmentView { start: s.start, pos: s.written, end: s.end, active: s.active }
    }

    fn remaining_range(&self) -> Option<(u64, u64)> {
        let s = self.st.lock().unwrap();
        (s.written < s.end).then_some((s.written, s.end))
    }

    /// (end, how far the bytes have come in)
    fn received(&self) -> (u64, u64) {
        let s = self.st.lock().unwrap();
        (s.end, s.claimed)
    }

    fn written(&self) -> u64 {
        self.st.lock().unwrap().written
    }

    fn end(&self) -> u64 {
        self.st.lock().unwrap().end
    }

    fn is_done(&self) -> bool {
        let s = self.st.lock().unwrap();
        s.written >= s.end
    }

    /// Takes up to `n` bytes for writing. Returns how many fit before the end.
    fn claim(&self, n: usize) -> usize {
        let mut s = self.st.lock().unwrap();
        let room = s.end.saturating_sub(s.claimed);
        let take = (n as u64).min(room);
        s.claimed += take;
        take as usize
    }

    fn set_written(&self, w: u64) {
        let mut s = self.st.lock().unwrap();
        s.written = w;
    }

    /// Forgets claimed-but-unwritten bytes. Returns how many were dropped.
    fn reset_claim(&self) -> u64 {
        let mut s = self.st.lock().unwrap();
        let dropped = s.claimed - s.written;
        s.claimed = s.written;
        dropped
    }

    /// Starts over from `start` (servers that can't resume).
    fn rewind(&self) -> u64 {
        let mut s = self.st.lock().unwrap();
        let had = s.claimed - s.start;
        s.claimed = s.start;
        s.written = s.start;
        had
    }

    /// End of a download whose size was unknown.
    fn close_at_written(&self) {
        let mut s = self.st.lock().unwrap();
        s.end = s.written;
    }

    fn set_active(&self, a: bool) {
        self.st.lock().unwrap().active = a;
    }

    /// Cuts this part in half if at least `min * 2` is left. Returns the new
    /// second half.
    fn no_split(&self) {
        self.st.lock().unwrap().keep_whole = true;
    }

    fn can_split(&self) -> bool {
        !self.st.lock().unwrap().keep_whole
    }

    fn split(&self, min: u64) -> Option<Arc<Seg>> {
        let mut s = self.st.lock().unwrap();
        if s.end == u64::MAX || s.keep_whole {
            return None;
        }
        let left = s.end.saturating_sub(s.claimed);
        if left < min * 2 {
            return None;
        }
        let mid = s.claimed + left / 2;
        let old_end = s.end;
        s.end = mid;
        Some(Seg::new(mid, old_end))
    }

    fn left(&self) -> u64 {
        let s = self.st.lock().unwrap();
        s.end.saturating_sub(s.claimed)
    }
}

/// Everything a download needs to run.
pub(crate) struct Job {
    pub rec: Record,
    pub client: Client,
    pub settings: Arc<Settings>,
    pub dl_limiter: Arc<RateLimiter>,
    pub global_limiter: Arc<RateLimiter>,
    pub cancel: CancellationToken,
    pub live: Arc<Live>,
    pub sink: Arc<dyn Sink>,
    /// Where a part file may go when the target disk has no sparse files.
    pub staging_dir: Option<PathBuf>,
    /// Data directory (`<data_dir>/tools`, `<data_dir>/tmp`).
    pub data_dir: PathBuf,
    /// Smart route: the proxy client to switch to when the direct way is
    /// filtered (`client` is the direct one then).
    pub alt_client: Option<Client>,
    /// Host of the link (for the smart route memory).
    pub host: String,
}

/// Why a download failed, for the user and for the retry rules.
#[derive(Debug, Clone)]
pub(crate) struct Failure {
    pub msg: String,
    pub kind: ErrorKind,
}

impl Failure {
    pub fn new(kind: ErrorKind, msg: impl Into<String>) -> Failure {
        Failure { msg: msg.into(), kind }
    }

    fn status(code: u16) -> Failure {
        let kind = match code {
            401 | 407 => ErrorKind::Login,
            403 | 410 => ErrorKind::LinkExpired,
            404 => ErrorKind::NotFound,
            c if http::retryable_status(c) => ErrorKind::Server,
            _ => ErrorKind::Other,
        };
        Failure::new(kind, http::status_text(code))
    }

    fn net(msg: impl Into<String>) -> Failure {
        Failure::new(ErrorKind::Network, msg)
    }

    pub(crate) fn disk(e: &std::io::Error) -> Failure {
        let full = e.kind() == std::io::ErrorKind::StorageFull || e.raw_os_error() == Some(112);
        if full {
            Failure::new(ErrorKind::DiskFull, "the disk is full")
        } else {
            Failure::new(ErrorKind::Disk, format!("disk error: {e}"))
        }
    }
}

#[derive(Debug)]
pub(crate) enum Outcome {
    Completed,
    Stopped,
    Failed(Failure),
}

/// Why a download stopped early.
#[derive(Debug)]
enum Stop {
    Cancelled,
    Fatal(Failure),
    /// The file changed on the server: start over.
    Restart(String),
}

pub(crate) async fn run(mut job: Job) -> Outcome {
    let mut restarts = 0;
    loop {
        match run_once(&mut job).await {
            Ok(()) => return Outcome::Completed,
            Err(Stop::Cancelled) => return Outcome::Stopped,
            Err(Stop::Fatal(e)) => return Outcome::Failed(e),
            Err(Stop::Restart(why)) => {
                restarts += 1;
                if restarts > 2 {
                    return Outcome::Failed(Failure::new(ErrorKind::FileChanged, why));
                }
                reset_for_restart(&mut job);
            }
        }
    }
}

fn reset_for_restart(job: &mut Job) {
    let rec = &mut job.rec;
    if let Some(p) = rec.part_file() {
        let _ = std::fs::remove_file(p);
    }
    rec.started = false;
    rec.path = None;
    rec.part_dir = None;
    rec.final_url = None;
    rec.stream = None;
    rec.mux = None;
    rec.total = None;
    rec.remaining.clear();
    rec.downloaded = 0;
    rec.etag = None;
    rec.last_modified = None;
    if !rec.name_from_user {
        rec.file_name = None;
    }
    job.live.downloaded.store(0, Ordering::Relaxed);
    job.live.finishing.store(false, Ordering::Relaxed);
    job.live.segs.lock().unwrap().clear();
    job.sink.save(&job.rec, true);
}

async fn run_once(job: &mut Job) -> Result<(), Stop> {
    if job.rec.media.as_ref().is_some_and(|m| m.kind == crate::types::MediaKind::Page) {
        let dd = job.data_dir.clone();
        match crate::site::run_page(job, &dd).await {
            Ok(true) => return finish(job).await,
            Ok(false) => return Err(Stop::Cancelled),
            Err(_) if job.cancel.is_cancelled() => return Err(Stop::Cancelled),
            Err(f) if f.msg == "__RDM_DIRECT_READY__" => {
                // `run_page` resolved a single direct HTTP URL + headers onto `job.rec`;
                // fall through into our standard multi-connection segmented downloader!
            }
            Err(f) => return Err(Stop::Fatal(f)),
        }
    }
    if job.rec.stream.is_some() {
        return run_stream(job, None).await;
    }
    if job.rec.mux.is_some()
        || job.rec.media.as_ref().is_some_and(|m| m.audio_url.is_some())
    {
        return match crate::mux::run(job).await {
            Ok(true) => finish(job).await,
            Ok(false) => Err(Stop::Cancelled),
            Err(_) if job.cancel.is_cancelled() => Err(Stop::Cancelled),
            Err(f) => Err(Stop::Fatal(f)),
        };
    }
    let mut first = None;
    let mut prefetched: Option<Vec<u8>> = None;
    if !job.rec.started {
        if let Some(inline) = job.rec.media.as_ref().and_then(|m| m.manifest.clone()) {
            return run_stream(job, Some(inline)).await;
        }
        let mut probe = probe(job).await?;
        let explicit_stream = job
            .rec
            .media
            .as_ref()
            .is_some_and(|m| matches!(m.kind, crate::types::MediaKind::Hls | crate::types::MediaKind::Dash));
        if explicit_stream || crate::hls::is_playlist(&probe.final_url, probe.mime.as_deref()) {
            let text = match probe.response.take() {
                Some(r) => read_text(r, Vec::new()).await,
                None => None,
            };
            preserve_final_fragment(job, &probe.final_url);
            return run_stream(job, text).await;
        }
        // F-12: sniff extensionless manifests served with generic MIME types.
        if should_sniff_manifest(&probe)
            && let Some(mut resp) = probe.response.take()
        {
            match tokio::time::timeout(Duration::from_secs(job.settings.read_timeout_secs), resp.chunk()).await {
                Ok(Ok(Some(first_chunk))) => {
                    let head = String::from_utf8_lossy(&first_chunk[..first_chunk.len().min(4096)]);
                    if crate::hls::is_manifest_text(&head) {
                        let text = read_text(resp, first_chunk.to_vec()).await;
                        preserve_final_fragment(job, &probe.final_url);
                        return run_stream(job, text).await;
                    }
                    prefetched = Some(first_chunk.to_vec());
                    probe.response = Some(resp);
                }
                Ok(Ok(None)) => {
                    // Empty response body: keep probe as-is.
                }
                _ => {
                    // Network error during sniff: let transfer() retry cleanly.
                }
            }
        }
        prepare_file(job, &probe)?;
        if job.rec.total == Some(0) {
            return finish(job).await;
        }
        first = probe.response;
    } else if finished_before_crash(&job.rec) {
        // The app stopped right after the final rename, before saving.
        let total = job.rec.total.unwrap_or(0);
        job.rec.remaining.clear();
        job.rec.downloaded = total;
        job.live.downloaded.store(total, Ordering::Relaxed);
        job.sink.save(&job.rec, true);
        return Ok(());
    } else if job.rec.is_post() && !job.rec.resumable {
        // Honest refusal: a non-resumable POST cannot be resumed or blindly repeated.
        return Err(Stop::Fatal(Failure::new(
            ErrorKind::LinkExpired,
            "This POST download does not support resume and cannot be repeated automatically; start it again from the browser.",
        )));
    }
    transfer(job, first, prefetched).await?;
    finish(job).await
}

fn preserve_final_fragment(job: &mut Job, final_url: &str) {
    if final_url != job.rec.url {
        let mut f = final_url.to_string();
        if !f.contains('#')
            && let Some((_, frag)) = job.rec.url.split_once('#')
        {
            f.push('#');
            f.push_str(frag);
        }
        job.rec.final_url = Some(f);
    }
}

fn should_sniff_manifest(probe: &Probe) -> bool {
    if probe.total.is_some_and(|t| t > 2 * 1024 * 1024) {
        return false;
    }
    let m = probe.mime.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    m.is_empty()
        || m.starts_with("text/")
        || m.contains("xml")
        || m.starts_with("application/octet-stream")
        || m.starts_with("binary/octet-stream")
}

async fn run_stream(job: &mut Job, first_text: Option<String>) -> Result<(), Stop> {
    match crate::hls::run(job, first_text).await {
        Ok(true) => finish(job).await,
        Ok(false) => Err(Stop::Cancelled),
        Err(_) if job.cancel.is_cancelled() => Err(Stop::Cancelled),
        Err(f) => Err(Stop::Fatal(f)),
    }
}

/// A small text body (a playlist), at most 8 MB.
async fn read_text(mut r: Response, mut body: Vec<u8>) -> Option<String> {
    while let Ok(Ok(Some(c))) = tokio::time::timeout(Duration::from_secs(30), r.chunk()).await {
        body.extend_from_slice(&c);
        if body.len() > 8 * 1024 * 1024 {
            return None;
        }
    }
    String::from_utf8(body).ok()
}

/// The part file is gone but the finished file is there with the right size.
fn finished_before_crash(rec: &Record) -> bool {
    let (Some(path), Some(total), Some(part)) = (&rec.path, rec.total, rec.part_file()) else { return false };
    !part.exists() && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == total)
}

/// Sends a request, giving up when no answer arrives in `limit` (a server
/// or proxy can accept the connection and never answer). `Ok(None)`: cancelled.
async fn send(req: RequestBuilder, limit: Duration, cancel: &CancellationToken) -> Result<Option<Response>, Failure> {
    tokio::select! {
        _ = cancel.cancelled() => Ok(None),
        r = tokio::time::timeout(limit, req.send()) => match r {
            Err(_) => Err(Failure::net("the server did not answer (timed out)")),
            Ok(Err(e)) => Err(Failure::net(describe(&e))),
            Ok(Ok(resp)) => Ok(Some(resp)),
        },
    }
}

struct Probe {
    response: Option<Response>,
    total: Option<u64>,
    resumable: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    name: Option<String>,
    mime: Option<String>,
    final_url: String,
}

/// Sends the first request: `Range: bytes=0-`. Its answer tells the size,
/// whether parts work, and the name. The body becomes the first part.
///
/// Smart route: while trying a site directly, a timeout, a reset or a filter
/// page switches this download to the proxy (and the site is remembered).
/// A web page that comes back instead of the file is never saved as it.
async fn probe(job: &mut Job) -> Result<Probe, Stop> {
    let mut attempt = 0;
    let mut try_range = true;
    let mut tried_first_fallback = false;
    loop {
        // A filtered site hangs: decide quickly while a proxy is waiting.
        let limit = if job.alt_client.is_some() {
            Duration::from_secs(job.settings.read_timeout_secs.min(10))
        } else {
            Duration::from_secs(job.settings.read_timeout_secs)
        };
        let method = if job.rec.is_post() { "POST" } else { "GET" };
        let req = http::request_full(
            &job.client,
            method,
            &job.rec.url,
            &job.rec.headers,
            job.rec.referrer.as_deref(),
            try_range.then_some((0, None)),
            None,
            Some(&job.rec.url),
            job.rec.body.as_deref(),
            job.rec.content_type.as_deref(),
        );
        let err = match send(req, limit, &job.cancel).await {
            Ok(None) => return Err(Stop::Cancelled),
            Ok(Some(resp)) => {
                if is_filter_page(&resp) {
                    if switch_to_proxy(job, "a filter page came back") {
                        continue;
                    }
                    return Err(Stop::Fatal(Failure::new(
                        ErrorKind::WebPage,
                        "the site is blocked on this network (a filter page came back): set a proxy",
                    )));
                }
                let code = resp.status().as_u16();
                if code == 200 || code == 206 {
                    if let Some(f) = web_page_instead_of_file(&resp, &job.rec) {
                        return Err(Stop::Fatal(f));
                    }
                    job.live.clear_retry();
                    if job.alt_client.is_some() {
                        job.sink.learned_route(&job.host, false);
                    }
                    return Ok(probe_from(resp));
                }
                if code == 416 {
                    let total = resp
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(http::parse_unsatisfied_total);
                    if total == Some(0) {
                        let mut p = probe_from(resp);
                        p.response = None;
                        p.total = Some(0);
                        p.resumable = false;
                        return Ok(p);
                    }
                }
                if try_range && matches!(code, 400 | 405 | 416 | 501) {
                    try_range = false;
                    continue;
                }
                // If the browser's final_url expired, fall back once to first_url + first_headers.
                if !tried_first_fallback
                    && matches!(code, 401 | 403 | 404 | 410)
                    && let Some(first_u) = job.rec.first_url.clone()
                {
                    tried_first_fallback = true;
                    let old_u = std::mem::replace(&mut job.rec.url, first_u);
                    if !job.rec.first_headers.is_empty() {
                        job.rec.headers = job.rec.first_headers.clone();
                    } else if !http::same_origin(&old_u, &job.rec.url) {
                        // Never leak final_url's credentials to a different-origin first_url.
                        job.rec.headers.retain(|(k, _)| http::forwardable(k, true));
                    }
                    continue;
                }
                if job.rec.is_post() && matches!(code, 400 | 403 | 404 | 405 | 409 | 410) {
                    return Err(Stop::Fatal(Failure::new(
                        ErrorKind::LinkExpired,
                        format!(
                            "HTTP {code}: this POST download could not be repeated by the server; start it again from the browser."
                        ),
                    )));
                }
                let f = Failure::status(code);
                if !http::retryable_status(code) {
                    return Err(Stop::Fatal(f));
                }
                f
            }
            Err(f) => {
                if switch_to_proxy(job, &f.msg) {
                    continue;
                }
                f
            }
        };
        attempt += 1;
        if attempt > job.settings.max_retries {
            job.live.clear_retry();
            return Err(Stop::Fatal(err));
        }
        let wait = backoff_time(Duration::from_millis(job.settings.retry_delay_ms), attempt);
        job.live.set_retry(attempt + 1, job.settings.max_retries + 1, wait);
        tokio::select! {
            _ = job.cancel.cancelled() => return Err(Stop::Cancelled),
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

/// Smart route: the direct way failed; continue through the proxy.
fn switch_to_proxy(job: &mut Job, why: &str) -> bool {
    let Some(proxy) = job.alt_client.take() else { return false };
    job.client = proxy;
    job.sink.learned_route(&job.host, true);
    job.sink.log(format!("#{} {}: direct failed ({why}); using the proxy for this site", job.rec.id.0, job.host));
    true
}

/// The national filter answers with its own page (a redirect to 10.10.34.x
/// or peyvandha.ir) instead of the site.
fn is_filter_page(resp: &Response) -> bool {
    match resp.url().host_str() {
        Some(h) => h.starts_with("10.10.34.") || h == "peyvandha.ir" || h.ends_with(".peyvandha.ir"),
        None => false,
    }
}

const HTML_EXTS: [&str; 7] = ["htm", "html", "xhtml", "shtml", "mht", "mhtml", "php"];

/// The user asked for a web page (an .html file or similar).
fn wants_html(rec: &Record) -> bool {
    let name = rec.file_name.clone().or_else(|| filename::from_url(&rec.url)).unwrap_or_default();
    let ext = filename::split_ext(&name).1.trim_start_matches('.').to_ascii_lowercase();
    HTML_EXTS.contains(&ext.as_str())
}

fn is_html(resp: &Response) -> bool {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|t| {
            let t = t.trim().to_ascii_lowercase();
            t.starts_with("text/html") || t.starts_with("application/xhtml")
        })
        .unwrap_or(false)
}

/// A login, error or expired-link page in place of the file. A real file
/// that only has a wrong type (an attachment, or a big body) still passes.
fn web_page_instead_of_file(resp: &Response, rec: &Record) -> Option<Failure> {
    if !is_html(resp) || wants_html(rec) || rec.is_attachment {
        return None;
    }
    let attachment = resp
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("attachment"));
    let big = resp.content_length().is_some_and(|n| n > 20 * 1024 * 1024)
        || resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(http::parse_content_range)
            .and_then(|(_, _, t)| t)
            .is_some_and(|t| t > 20 * 1024 * 1024);
    if attachment || big {
        return None;
    }
    Some(Failure::new(
        ErrorKind::WebPage,
        "the link gave a web page, not the file (it may need a login, or it expired)",
    ))
}

/// Extended probe details for `rdm-control` (keeps [`crate::types::FileProbe`] stable).
#[derive(Debug, Clone)]
pub struct DetailedProbe {
    pub probe: crate::types::FileProbe,
    pub is_attachment: bool,
    pub final_url: String,
    pub etag: Option<String>,
}

pub(crate) async fn inspect_detailed_with_timeout(
    client: &Client,
    settings: &Settings,
    url: &str,
    headers: &[(String, String)],
    referrer: Option<&str>,
    file_name: Option<&str>,
    timeout: Duration,
) -> Result<DetailedProbe, String> {
    let req = http::request_with_origin(client, url, headers, referrer, Some((0, Some(0))), None, Some(url));
    let mut resp = tokio::time::timeout(timeout, req.send())
        .await
        .map_err(|_| "the server did not answer".to_string())?
        .map_err(|e| describe(&e))?;
    if is_filter_page(&resp) {
        return Err("the site is blocked on this network (a filter page came back)".into());
    }
    let mut code = resp.status().as_u16();
    let mut zero_byte = false;
    if code == 416
        && resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(http::parse_unsatisfied_total)
            == Some(0)
    {
        zero_byte = true;
    } else if matches!(code, 400 | 405 | 416 | 501) {
        // Some servers/CDNs reject Range: bytes=0-0 (e.g. playlists); retry without Range.
        drop(resp);
        let req2 = http::request_with_origin(client, url, headers, referrer, None, None, Some(url));
        resp = tokio::time::timeout(timeout, req2.send())
            .await
            .map_err(|_| "the server did not answer".to_string())?
            .map_err(|e| describe(&e))?;
        if is_filter_page(&resp) {
            return Err("the site is blocked on this network (a filter page came back)".into());
        }
        code = resp.status().as_u16();
    }
    if !zero_byte && !(code == 200 || code == 206) {
        return Err(http::status_text(code));
    }
    let final_url = resp.url().to_string();
    let h = resp.headers();
    let mime = h.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let etag = h.get(ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
    let is_attachment = h
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("attachment"));
    let (size, resumable) = if zero_byte {
        (Some(0), false)
    } else if code == 206 {
        match h.get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(http::parse_content_range) {
            Some((0, _, t)) => (t, t.is_some()),
            _ => (None, false),
        }
    } else {
        (resp.content_length(), false)
    };
    let detected = h
        .get(CONTENT_DISPOSITION)
        .and_then(|v| filename::from_content_disposition(v.as_bytes()))
        .or_else(|| filename::from_url(&final_url))
        .or_else(|| filename::from_url(url));
    drop(resp);
    let raw = file_name.map(str::to_string).or(detected).unwrap_or_else(|| "download".into());
    let mut name = filename::sanitize_file_name(&raw);
    if filename::split_ext(&name).1.is_empty()
        && let Some(ext) = mime.as_deref().and_then(filename::ext_for_mime) {
            name = format!("{name}.{ext}");
        }
    let cat = category_for(&settings.categories, &name);
    let folder = match cat {
        Some(c) if settings.sort_by_type => settings.download_dir.join(&c.folder),
        _ => settings.download_dir.clone(),
    };
    Ok(DetailedProbe {
        probe: crate::types::FileProbe {
            file_name: name,
            size,
            resumable,
            category: cat.map(|c| c.key.clone()).unwrap_or_else(|| OTHER.into()),
            folder,
            mime,
        },
        is_attachment,
        final_url,
        etag,
    })
}

fn probe_from(resp: Response) -> Probe {
    let h = resp.headers();
    let text = |n| h.get(n).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok()).map(str::to_string);
    let etag = text(ETAG);
    let last_modified = text(LAST_MODIFIED);
    let mime = text(CONTENT_TYPE);
    let mut usable = true;
    let (total, resumable) = if resp.status().as_u16() == 206 {
        match text(CONTENT_RANGE).as_deref().and_then(http::parse_content_range) {
            Some((0, _, Some(t))) => (Some(t), true),
            // A 206 that doesn't start at 0 or has no size: don't trust its
            // body, fetch the file in one piece instead.
            Some((_, _, t)) => {
                usable = false;
                (t, false)
            }
            None => {
                usable = false;
                (None, false)
            }
        }
    } else {
        (resp.content_length(), false)
    };
    let name = h
        .get(CONTENT_DISPOSITION)
        .and_then(|v| filename::from_content_disposition(v.as_bytes()))
        .or_else(|| filename::from_url(resp.url().as_str()));
    let final_url = resp.url().to_string();
    Probe { total, resumable, etag, last_modified, name, mime, final_url, response: usable.then_some(resp) }
}

/// Picks the final name and folder and creates the part file.
fn prepare_file(job: &mut Job, p: &Probe) -> Result<(), Stop> {
    let s = &job.settings;
    let rec = &mut job.rec;
    let raw = rec
        .file_name
        .clone()
        .or_else(|| p.name.clone())
        .or_else(|| filename::from_url(&rec.url))
        .unwrap_or_else(|| "download".into());
    let mut name = filename::sanitize_file_name(&raw);
    if filename::split_ext(&name).1.is_empty()
        && let Some(ext) = p.mime.as_deref().and_then(filename::ext_for_mime) {
            name = format!("{name}.{ext}");
        }
    let cat = category_for(&s.categories, &name);
    let dir = match &rec.dir {
        Some(d) => d.clone(),
        None => match cat {
            Some(c) if s.sort_by_type => s.download_dir.join(&c.folder),
            _ => s.download_dir.clone(),
        },
    };
    std::fs::create_dir_all(&dir).map_err(|e| {
        Stop::Fatal(Failure::new(ErrorKind::Disk, format!("can't create folder {}: {e}", dir.display())))
    })?;

    // Will it fit, and can this disk take it?
    let disk = sys::disk_info(&dir);
    if let Some(t) = p.total {
        if let Some(max) = disk.max_file().filter(|m| t > *m) {
            return Err(Stop::Fatal(Failure::new(
                ErrorKind::Disk,
                format!("{} can't hold files over {} (this one is {})", disk.fs, human(max), human(t)),
            )));
        }
        if let Some(free) = disk.free.filter(|f| t > *f) {
            return Err(Stop::Fatal(Failure::new(
                ErrorKind::DiskFull,
                format!("not enough free space: needs {}, {} free", human(t), human(free)),
            )));
        }
    }
    // A disk without sparse files (exFAT, FAT32) fills the gap with zeros
    // before any write far into the file, which stalls a multi-part download.
    // Download onto a disk that has them, and move the file at the end.
    let staged = match (&job.staging_dir, p.total) {
        (Some(st), Some(t)) if p.resumable && !disk.sparse() && t > 4 * 1024 * 1024 => {
            let sd = sys::disk_info(st);
            (sd.sparse() && sd.free.is_some_and(|f| f > t.saturating_add(t / 10)) && std::fs::create_dir_all(st).is_ok())
                .then(|| st.clone())
        }
        _ => None,
    };

    let id = rec.id;
    let sink = job.sink.clone();
    let mut tries = 0;
    let (path, part, file) = loop {
        let path = filename::unique_path(&dir, &name, |c| {
            c.exists() || part_path(c).exists() || sink.path_taken(id, c)
        });
        let mut probe_rec = Record { path: Some(path.clone()), part_dir: staged.clone(), ..rec.clone() };
        probe_rec.id = id;
        let part = probe_rec.part_file().expect("path set");
        match OpenOptions::new().write(true).create_new(true).open(&part) {
            Ok(f) => break (path, part, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 100 => {
                tries += 1;
                if staged.is_some() {
                    let _ = std::fs::remove_file(&part);
                }
            }
            Err(e) => {
                return Err(Stop::Fatal(Failure::new(
                    ErrorKind::Disk,
                    format!("can't create file in {}: {e}", dir.display()),
                )));
            }
        }
    };
    if let Some(t) = p.total {
        if p.resumable {
            sys_io::set_sparse(&file, true);
        }
        if let Err(e) = file.set_len(t) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err(Stop::Fatal(Failure::disk(&e)));
        }
    }

    rec.file_name = Some(path.file_name().unwrap().to_string_lossy().into_owned());
    rec.category = cat.map(|c| c.key.clone()).unwrap_or_else(|| OTHER.into());
    rec.path = Some(path);
    rec.part_dir = staged;
    rec.final_url = (p.final_url != rec.url).then(|| p.final_url.clone());
    rec.total = p.total;
    rec.resumable = p.resumable;
    rec.etag = p.etag.clone();
    rec.last_modified = p.last_modified.clone();
    rec.started = true;
    rec.downloaded = 0;
    rec.remaining = match p.total {
        Some(0) => vec![],
        Some(t) => vec![(0, t)],
        None => vec![(0, u64::MAX)],
    };
    job.sink.save(rec, true);
    Ok(())
}

/// A finished durable checkpoint: what to save once the sync is done.
struct Synced {
    remaining: Vec<(u64, u64)>,
    downloaded: u64,
}

/// Runs the connections until every part is done.
///
/// The connection count adapts: a download starts with a few connections and
/// adds one every few seconds while the total speed still rises; it stops at
/// a plateau and drops to what works when the server refuses more. Near the
/// end, when the line has gone quiet and nothing can be split any more, a
/// second connection races the slowest tail (endgame).
async fn transfer(job: &mut Job, mut first: Option<Response>, mut prefetched: Option<Vec<u8>>) -> Result<(), Stop> {
    let part = job.rec.part_file().expect("started download has a path");
    let file = match OpenOptions::new().write(true).open(&part) {
        Ok(f) => Arc::new(f),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Stop::Restart("the unfinished file was deleted".into()));
        }
        Err(e) => return Err(Stop::Fatal(Failure::disk(&e))),
    };

    let resumable = job.rec.resumable;
    let segs: Vec<Arc<Seg>> = if resumable {
        job.rec.remaining.iter().map(|&(s, e)| Seg::new(s, e)).collect()
    } else {
        // Can't continue: start over from byte 0.
        vec![Seg::new(0, job.rec.total.unwrap_or(u64::MAX))]
    };
    let left: u64 = segs.iter().map(|s| s.left()).fold(0, u64::saturating_add);
    let done = match job.rec.total {
        Some(t) if resumable => t.saturating_sub(left),
        _ => 0,
    };
    job.live.downloaded.store(done, Ordering::Relaxed);
    *job.live.segs.lock().unwrap() = segs.clone();

    let ctx = Arc::new(WorkerCtx {
        client: job.client.clone(),
        url: job.rec.url.clone(),
        final_url: job.rec.final_url.clone(),
        fell_back: AtomicBool::new(false),
        headers: job.rec.headers.clone(),
        referrer: job.rec.referrer.clone(),
        is_post: job.rec.is_post(),
        body: job.rec.body.clone(),
        content_type: job.rec.content_type.clone(),
        if_range: http::if_range_value(job.rec.etag.as_deref(), job.rec.last_modified.as_deref()),
        etag: job.rec.etag.clone(),
        last_modified: job.rec.last_modified.clone(),
        html_ok: wants_html(&job.rec) || job.rec.is_attachment,
        total: job.rec.total,
        resumable,
        file: file.clone(),
        live: job.live.clone(),
        dl_limiter: job.dl_limiter.clone(),
        global_limiter: job.global_limiter.clone(),
        max_retries: job.settings.max_retries,
        retry_delay: Duration::from_millis(job.settings.retry_delay_ms),
        read_timeout: Duration::from_secs(job.settings.read_timeout_secs),
    });

    let id = job.rec.id.0;
    let stop = job.cancel.child_token();
    let mut pending: VecDeque<Arc<Seg>> = segs.into_iter().filter(|s| !s.is_done()).collect();
    let max_conns = if resumable { job.rec.connections.unwrap_or(job.settings.connections).max(1) } else { 1 };
    // A download the user pinned to N connections uses N at once.
    let mut target = if job.rec.connections.is_some() { max_conns } else { max_conns.min(START_CONNS) };
    let min_split = job.settings.min_segment_size;
    let mut set: JoinSet<(Arc<Seg>, WorkerEnd)> = JoinSet::new();
    let mut workers = Workers::default();

    // The first answer carries the start of the file.
    if let Some(resp) = first.take()
        && let Some(i) = pending.iter().position(|s| s.written() == 0) {
            let seg = pending.remove(i).unwrap();
            workers.spawn(&mut set, ctx.clone(), seg, Some((resp, prefetched.take())), &stop);
        }

    let checkpoint_every = Duration::from_secs(job.settings.checkpoint_secs);
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    let mut last_durable = Instant::now();
    let mut durable_bytes = done;
    let mut syncing: Option<tokio::task::JoinHandle<Synced>> = None;
    // Speed per connection, for not cutting off pieces that end in seconds.
    let (mut last_bytes, mut last_at, mut conn_speed) = (done, Instant::now(), 0.0f64);
    // Adaptive connection count.
    let mut grow = true;
    let mut base_speed = 0.0f64;
    let mut held_since: Option<Instant> = None;
    let (mut win_at, mut win_bytes, mut win_speed, mut peak) = (Instant::now(), done, 0.0f64, 0.0f64);
    // Slow-connection rule: written bytes of each part at the last check.
    let mut slow_marks: Vec<(Arc<Seg>, u64)> = vec![];
    let mut slow_checked = Instant::now();
    // Endgame races.
    let mut twins: Vec<Twin> = vec![];
    let mut dup_budget = ENDGAME_BUDGET;
    let mut failure: Option<Stop> = None;
    loop {
        // Fill free slots: waiting parts first, then cut the biggest one.
        if failure.is_none() && !job.cancel.is_cancelled() {
            let min_piece = min_split.max((conn_speed * MIN_PIECE_SECS) as u64);
            while set.len() < target {
                if let Some(seg) = pending.pop_front() {
                    workers.spawn(&mut set, ctx.clone(), seg, None, &stop);
                    continue;
                }
                let biggest = workers.active.iter().filter(|s| !s.is_done()).max_by_key(|s| s.left()).cloned();
                match biggest.and_then(|b| b.split(min_piece)) {
                    Some(new) => {
                        job.live.segs.lock().unwrap().push(new.clone());
                        workers.spawn(&mut set, ctx.clone(), new, None, &stop);
                    }
                    None => break,
                }
            }
        }
        if set.is_empty() {
            break;
        }
        tokio::select! {
            _ = tick.tick() => {
                let now = Instant::now();
                let bytes = job.live.downloaded.load(Ordering::Relaxed);
                let dt = now.duration_since(last_at).as_secs_f64();
                if dt > 0.2 {
                    let per = bytes.saturating_sub(last_bytes) as f64 / dt / set.len().max(1) as f64;
                    conn_speed = if conn_speed == 0.0 { per } else { conn_speed * 0.7 + per * 0.3 };
                    (last_bytes, last_at) = (bytes, now);
                }
                let min_piece = min_split.max((conn_speed * MIN_PIECE_SECS) as u64);

                // Adaptive connection count, decided over a few seconds.
                if win_at.elapsed() >= ADAPT_EVERY {
                    win_speed = bytes.saturating_sub(win_bytes) as f64 / win_at.elapsed().as_secs_f64();
                    peak = peak.max(win_speed);
                    (win_at, win_bytes) = (now, bytes);
                    if resumable && target < max_conns && failure.is_none() {
                        if grow {
                            // Decide only while every allowed slot works.
                            if set.len() >= target {
                                if base_speed == 0.0 || win_speed > base_speed * GROWTH {
                                    base_speed = win_speed;
                                    target += 1;
                                } else {
                                    // Plateau: more connections do not help.
                                    grow = false;
                                    held_since = Some(now);
                                }
                            }
                        } else if held_since.is_none_or(|t| t.elapsed() >= PROBE_AGAIN) {
                            // Things change (a cap may have been a hiccup): try one more.
                            grow = true;
                            base_speed = win_speed;
                            target += 1;
                        }
                    }
                }

                // A crawling connection keeps a big part to itself: give
                // half of it to a new connection (the fast ones take more).
                if resumable && slow_checked.elapsed() >= SLOW_CHECK {
                    let secs = slow_checked.elapsed().as_secs_f64();
                    slow_checked = now;
                    let slow = workers
                        .active
                        .iter()
                        .filter(|s| !s.is_done())
                        .filter_map(|s| {
                            let before = slow_marks.iter().find(|(m, _)| Arc::ptr_eq(m, s)).map(|(_, w)| *w)?;
                            let rate = s.written().saturating_sub(before) as f64 / secs;
                            (conn_speed > 64.0 * 1024.0 && rate < conn_speed * SLOW_SHARE).then(|| s.clone())
                        })
                        .max_by_key(|s| s.left());
                    if let Some(new) = slow.and_then(|s| s.split(min_piece)) {
                        job.live.segs.lock().unwrap().push(new.clone());
                        workers.spawn(&mut set, ctx.clone(), new, None, &stop);
                    }
                    slow_marks = workers.active.iter().map(|s| (s.clone(), s.written())).collect();
                }

                // Endgame: nothing left to split, the line has gone quiet
                // (never while it is full), a small tail is still running.
                // A second connection races it; the first to finish wins.
                if resumable
                    && failure.is_none()
                    && pending.is_empty()
                    && twins.len() < 2
                    && peak > 0.0
                    && win_speed < peak * ENDGAME_QUIET
                    && !workers.active.iter().any(|s| !s.is_done() && s.left() >= 2 * min_piece && s.can_split())
                    && let Some(orig) = workers
                        .active
                        .iter()
                        .filter(|s| !s.is_done() && s.can_split())
                        .filter(|s| (ENDGAME_MIN..=ENDGAME_MAX.min(dup_budget)).contains(&s.left()))
                        .max_by_key(|s| s.left())
                        .cloned()
                {
                    if let Some((from, to)) = orig.remaining_range().filter(|&(f, t)| f < t) {
                        let twin = Seg::new(from, to);
                        orig.no_split();
                        twin.no_split();
                        dup_budget = dup_budget.saturating_sub(to - from);
                        let per_conn = (win_speed / set.len().max(1) as f64).max(1.0);
                        job.live.segs.lock().unwrap().push(twin.clone());
                        workers.spawn(&mut set, ctx.clone(), twin.clone(), None, &stop);
                        job.sink.log(format!("#{id} endgame: a second connection races the last {} KB", (to - from) / 1024));
                        twins.push(Twin { orig, twin, started: now, est_secs: (to - from) as f64 / per_conn });
                    }
                }

                let due = last_durable.elapsed() >= checkpoint_every
                    || bytes.saturating_sub(durable_bytes) >= CHECKPOINT_BYTES;
                if due && syncing.is_none() {
                    syncing = Some(start_checkpoint(job, &file));
                    last_durable = now;
                    durable_bytes = bytes;
                }
            }
            synced = async { syncing.as_mut().unwrap().await }, if syncing.is_some() => {
                syncing = None;
                if let Ok(s) = synced {
                    save_synced(job, s, &ctx);
                }
            }
            joined = set.join_next() => {
                let Some(joined) = joined else { break };
                let (seg, end) = match joined {
                    Ok(v) => v,
                    Err(e) => {
                        // A worker panicked: nothing sane to do but stop.
                        failure.get_or_insert(Stop::Fatal(Failure::new(ErrorKind::Other, format!("internal error: {e}"))));
                        stop.cancel();
                        continue;
                    }
                };
                workers.finished(&seg);
                // One side of an endgame race ended.
                if let Some(i) = twins.iter().position(|t| Arc::ptr_eq(&t.orig, &seg) || Arc::ptr_eq(&t.twin, &seg)) {
                    let t = twins.remove(i);
                    let won_by_twin = Arc::ptr_eq(&t.twin, &seg);
                    let other = if won_by_twin { &t.orig } else { &t.twin };
                    if matches!(end, WorkerEnd::Done) {
                        other.close_at_written();
                        workers.cancel(other);
                        let took = t.started.elapsed().as_secs_f64();
                        if won_by_twin {
                            job.sink.log(format!(
                                "#{id} endgame: the second connection won in {took:.1} s (the first needed about {:.1} s more)",
                                (t.est_secs - took).max(0.0)
                            ));
                        } else {
                            job.sink.log(format!("#{id} endgame: the first connection won in {took:.1} s"));
                        }
                        continue;
                    }
                    if won_by_twin {
                        // The racer failed: drop its duplicate range; the first connection still has it.
                        seg.close_at_written();
                        continue;
                    }
                    if workers.active.iter().any(|s| Arc::ptr_eq(s, &t.twin)) {
                        // The original failed while the racer is still alive: hand the tail to the racer.
                        seg.close_at_written();
                        continue;
                    }
                }
                match end {
                    WorkerEnd::Done | WorkerEnd::Cancelled => {}
                    // The server limits connections (or refused an extra
                    // one while the others work): use fewer, keep going.
                    WorkerEnd::GaveUp(_) | WorkerEnd::Fatal(_) if !set.is_empty() && resumable => {
                        target = set.len().max(1);
                        grow = false;
                        held_since = Some(Instant::now());
                        pending.push_back(seg);
                    }
                    WorkerEnd::GaveUp(e) | WorkerEnd::Fatal(e) => {
                        if failure.is_none() {
                            failure = Some(Stop::Fatal(e));
                            stop.cancel();
                        }
                    }
                    WorkerEnd::Disk(e) => {
                        if failure.is_none() {
                            failure = Some(Stop::Fatal(e));
                            stop.cancel();
                        }
                    }
                    WorkerEnd::Restart(e) => {
                        if failure.is_none() {
                            failure = Some(Stop::Restart(e));
                            stop.cancel();
                        }
                    }
                }
            }
        }
    }

    job.live.finishing.store(failure.is_none() && !job.cancel.is_cancelled(), Ordering::Relaxed);
    if let Some(h) = syncing.take()
        && let Ok(s) = h.await {
            save_synced(job, s, &ctx);
        }
    if let Some(f) = failure {
        checkpoint_now(job, &file, &ctx).await;
        return Err(f);
    }
    if job.cancel.is_cancelled() {
        checkpoint_now(job, &file, &ctx).await;
        return Err(Stop::Cancelled);
    }
    // Every part is written.
    let segs = job.live.segs.lock().unwrap().clone();
    if !resumable && job.rec.total.is_none() {
        let size = segs.first().map(|s| s.written()).unwrap_or(0);
        job.rec.total = Some(size);
    }
    job.rec.remaining.clear();
    job.rec.downloaded = job.rec.total.unwrap_or(0);
    Ok(())
}

/// Two connections on the same tail of the file (endgame).
struct Twin {
    orig: Arc<Seg>,
    twin: Arc<Seg>,
    started: Instant,
    /// Seconds the first connection was expected to need.
    est_secs: f64,
}

/// The running connections, each with its own stop switch.
#[derive(Default)]
struct Workers {
    active: Vec<Arc<Seg>>,
    stops: Vec<(Arc<Seg>, CancellationToken)>,
}

impl Workers {
    fn spawn(
        &mut self,
        set: &mut JoinSet<(Arc<Seg>, WorkerEnd)>,
        ctx: Arc<WorkerCtx>,
        seg: Arc<Seg>,
        resp: Option<(Response, Option<Vec<u8>>)>,
        stop: &CancellationToken,
    ) {
        let own = stop.child_token();
        self.active.push(seg.clone());
        self.stops.push((seg.clone(), own.clone()));
        set.spawn(async move {
            let end = worker(ctx, &seg, resp, own).await;
            (seg, end)
        });
    }

    fn finished(&mut self, seg: &Arc<Seg>) {
        self.active.retain(|s| !Arc::ptr_eq(s, seg));
        self.stops.retain(|(s, _)| !Arc::ptr_eq(s, seg));
    }

    fn cancel(&self, seg: &Arc<Seg>) {
        if let Some((_, t)) = self.stops.iter().find(|(s, _)| Arc::ptr_eq(s, seg)) {
            t.cancel();
        }
    }
}

/// Reads which ranges are left, then syncs the file in the background. The
/// numbers are read first, so everything saved as done is really on disk.
/// The connection loop keeps running meanwhile.
fn start_checkpoint(job: &Job, file: &Arc<File>) -> tokio::task::JoinHandle<Synced> {
    let segs = job.live.segs.lock().unwrap().clone();
    let mut ranges: Vec<(u64, u64)> = segs.iter().filter_map(|s| s.remaining_range()).collect();
    ranges.sort_unstable();
    // Endgame racers cover the same bytes: keep each range once.
    let mut remaining: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        match remaining.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => remaining.push((s, e)),
        }
    }
    let resumable = job.rec.resumable;
    let total = job.rec.total;
    let live_bytes = job.live.downloaded.load(Ordering::Relaxed);
    let f = file.clone();
    tokio::task::spawn_blocking(move || {
        if resumable {
            let _ = f.sync_data();
            let left: u64 = remaining.iter().map(|(s, e)| e - s).sum();
            Synced { downloaded: total.map(|t| t.saturating_sub(left)).unwrap_or(0), remaining }
        } else {
            Synced { downloaded: live_bytes, remaining }
        }
    })
}

fn save_synced(job: &mut Job, s: Synced, ctx: &WorkerCtx) {
    if job.rec.resumable {
        job.rec.remaining = s.remaining;
    }
    job.rec.downloaded = s.downloaded;
    if ctx.fell_back.load(Ordering::Relaxed) {
        job.rec.final_url = None;
    }
    job.sink.save(&job.rec, false);
}

async fn checkpoint_now(job: &mut Job, file: &Arc<File>, ctx: &WorkerCtx) {
    if let Ok(s) = start_checkpoint(job, file).await {
        save_synced(job, s, ctx);
    }
}

/// Makes the part file the real file.
async fn finish(job: &mut Job) -> Result<(), Stop> {
    job.live.finishing.store(true, Ordering::Relaxed);
    let path = job.rec.path.clone().expect("path");
    let part = job.rec.part_file().expect("path");
    let total = job.rec.total.unwrap_or(0);
    let sink = job.sink.clone();
    let id = job.rec.id;
    let t0 = Instant::now();
    let final_path = tokio::task::spawn_blocking(move || -> std::io::Result<PathBuf> {
        {
            let f = OpenOptions::new().write(true).open(&part)?;
            if f.metadata()?.len() != total {
                f.set_len(total)?;
            }
            sys_io::set_sparse(&f, false);
            f.sync_all()?;
        }
        let target = if path.exists() {
            let dir = path.parent().unwrap_or(Path::new("."));
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            filename::unique_path(dir, &name, |c| c.exists() || sink.path_taken(id, c))
        } else {
            path
        };
        move_file(&part, &target)?;
        Ok(target)
    })
    .await
    .map_err(|e| Stop::Fatal(Failure::new(ErrorKind::Other, e.to_string())))?
    .map_err(|e| Stop::Fatal(Failure::disk(&e)))?;

    let took = t0.elapsed().as_secs_f32();
    if took > 1.0 {
        job.sink.log(format!("#{} all bytes were in; writing out and naming the file took {took:.1} s", id.0));
    }
    sys::mark_of_the_web(&final_path, &job.rec.url, job.rec.referrer.as_deref());
    job.rec.file_name = Some(final_path.file_name().unwrap().to_string_lossy().into_owned());
    job.rec.path = Some(final_path);
    job.rec.part_dir = None;
    job.rec.remaining.clear();
    job.rec.downloaded = total;
    job.live.downloaded.store(total, Ordering::Relaxed);
    job.sink.save(&job.rec, true);
    Ok(())
}

/// Rename, or copy and delete when the part file is on another disk.
pub(crate) fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        // ERROR_NOT_SAME_DEVICE / EXDEV
        Err(e) if e.raw_os_error() == Some(17) || e.raw_os_error() == Some(18) => {
            let tmp = part_path(to);
            let copied = (|| -> std::io::Result<()> {
                std::fs::copy(from, &tmp)?;
                std::fs::File::open(&tmp)?.sync_all()?;
                std::fs::rename(&tmp, to)
            })();
            if let Err(e) = copied {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            std::fs::remove_file(from)
        }
        Err(e) => Err(e),
    }
}

fn human(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", U[i]) }
}

struct WorkerCtx {
    client: Client,
    url: String,
    /// Pinned address after redirects; `fell_back` once it stopped working.
    final_url: Option<String>,
    fell_back: AtomicBool,
    headers: Vec<(String, String)>,
    referrer: Option<String>,
    is_post: bool,
    body: Option<Vec<u8>>,
    content_type: Option<String>,
    if_range: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
    /// The user wants a web page (an .html file): no web-page check.
    html_ok: bool,
    total: Option<u64>,
    resumable: bool,
    file: Arc<File>,
    live: Arc<Live>,
    dl_limiter: Arc<RateLimiter>,
    global_limiter: Arc<RateLimiter>,
    max_retries: u32,
    retry_delay: Duration,
    read_timeout: Duration,
}

impl WorkerCtx {
    fn current_url(&self) -> (&str, bool) {
        match &self.final_url {
            Some(f) if !self.fell_back.load(Ordering::Relaxed) => (f, true),
            _ => (&self.url, false),
        }
    }

    /// The answer has the same file identity as the first one.
    fn same_file(&self, resp: &Response) -> bool {
        let h = resp.headers();
        let get = |n| h.get(n).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok());
        match (&self.etag, &self.last_modified) {
            (Some(e), _) => get(ETAG) == Some(e.as_str()),
            (None, Some(lm)) => get(LAST_MODIFIED) == Some(lm.as_str()),
            _ => false,
        }
    }
}

enum WorkerEnd {
    Done,
    Cancelled,
    /// Network kept failing; the part is handed back.
    GaveUp(Failure),
    /// The server refused this part.
    Fatal(Failure),
    /// The disk refused: no point in other connections.
    Disk(Failure),
    Restart(String),
}

enum StreamEnd {
    /// The part reached its end.
    Done,
    /// The server closed the body.
    Eof,
    Cancelled,
}

enum StreamErr {
    Net(String),
    Disk(Failure),
}

struct ActiveGuard<'a>(&'a Seg, &'a Live);

impl<'a> ActiveGuard<'a> {
    fn new(seg: &'a Seg, live: &'a Live) -> Self {
        seg.set_active(true);
        live.conns.fetch_add(1, Ordering::Relaxed);
        ActiveGuard(seg, live)
    }
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.set_active(false);
        self.1.conns.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn worker(
    ctx: Arc<WorkerCtx>,
    seg: &Seg,
    mut resp: Option<(Response, Option<Vec<u8>>)>,
    stop: CancellationToken,
) -> WorkerEnd {
    let _guard = ActiveGuard::new(seg, &ctx.live);
    let mut attempt: u32 = 0;
    loop {
        if stop.is_cancelled() {
            return WorkerEnd::Cancelled;
        }
        if seg.is_done() {
            return WorkerEnd::Done;
        }
        // Drop bytes from a broken try that never reached the disk.
        let dropped = seg.reset_claim();
        if dropped > 0 {
            let _ = ctx.live.downloaded.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some(v.saturating_sub(dropped)));
        }
        if !ctx.resumable && resp.is_none() {
            if ctx.is_post {
                return WorkerEnd::Fatal(Failure::new(
                    ErrorKind::LinkExpired,
                    "This POST download was interrupted and does not support resume; start it again from the browser.",
                ));
            }
            // No ranges: every new connection starts at byte 0.
            let had = seg.rewind();
            if had > 0 {
                let _ = ctx.live.downloaded.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some(v.saturating_sub(had)));
            }
        }

        let (response, initial) = match resp.take() {
            Some(r) => r,
            None => match open_range(&ctx, seg, &stop).await {
                Ok(Some(r)) => (r, None),
                Ok(None) => return WorkerEnd::Cancelled,
                Err(RangeErr::Retry(e)) => {
                    attempt += 1;
                    if attempt > ctx.max_retries {
                        return WorkerEnd::GaveUp(e);
                    }
                    if wait_backoff(&ctx, attempt, &stop).await.is_err() {
                        return WorkerEnd::Cancelled;
                    }
                    continue;
                }
                Err(RangeErr::Fatal(e)) => return WorkerEnd::Fatal(e),
                Err(RangeErr::Restart(e)) => return WorkerEnd::Restart(e),
            },
        };

        let before = seg.written();
        let result = stream(&ctx, seg, response, initial, &stop).await;
        if seg.written() > before {
            attempt = 0;
        }
        let err = match result {
            Ok(StreamEnd::Done) => return WorkerEnd::Done,
            Ok(StreamEnd::Cancelled) => return WorkerEnd::Cancelled,
            Ok(StreamEnd::Eof) => {
                if seg.end() == u64::MAX {
                    seg.close_at_written();
                    return WorkerEnd::Done;
                }
                if seg.is_done() {
                    return WorkerEnd::Done;
                }
                if !ctx.resumable && ctx.is_post {
                    return WorkerEnd::Fatal(Failure::new(
                        ErrorKind::LinkExpired,
                        "This POST download was interrupted and does not support resume; start it again from the browser.",
                    ));
                }
                Failure::net("the server closed the connection early")
            }
            Err(StreamErr::Disk(e)) => return WorkerEnd::Disk(e),
            Err(StreamErr::Net(e)) => {
                if !ctx.resumable && ctx.is_post {
                    return WorkerEnd::Fatal(Failure::new(
                        ErrorKind::LinkExpired,
                        format!("This POST download failed ({e}) and does not support resume; start it again from the browser."),
                    ));
                }
                Failure::net(e)
            }
        };
        attempt += 1;
        if attempt > ctx.max_retries {
            return WorkerEnd::GaveUp(err);
        }
        if wait_backoff(&ctx, attempt, &stop).await.is_err() {
            return WorkerEnd::Cancelled;
        }
    }
}

enum RangeErr {
    Retry(Failure),
    Fatal(Failure),
    Restart(String),
}

/// Asks the server for the rest of this part.
async fn open_range(ctx: &WorkerCtx, seg: &Seg, stop: &CancellationToken) -> Result<Option<Response>, RangeErr> {
    let pos = seg.written();
    let end = seg.end();
    if end != u64::MAX && pos >= end {
        return Ok(None);
    }
    let range = ctx.resumable.then(|| (pos, (end != u64::MAX).then(|| end - 1)));
    let (url, pinned) = ctx.current_url();
    // If a POST redirected to another URL (e.g. 303 -> GET), fetch ranges with GET; otherwise replay POST with body.
    let use_post = ctx.is_post && !pinned;
    let method = if use_post { "POST" } else { "GET" };
    let req = http::request_full(
        &ctx.client,
        method,
        url,
        &ctx.headers,
        ctx.referrer.as_deref(),
        range,
        ctx.if_range.as_deref(),
        Some(&ctx.url),
        use_post.then_some(ctx.body.as_deref()).flatten(),
        use_post.then_some(ctx.content_type.as_deref()).flatten(),
    );
    let resp = match send(req, ctx.read_timeout, stop).await {
        Ok(None) => return Ok(None),
        Ok(Some(r)) => r,
        Err(f) => return Err(RangeErr::Retry(f)),
    };
    let code = resp.status().as_u16();
    // A filter or login page in place of a part: never written into the file.
    if is_filter_page(&resp) || ((code == 200 || code == 206) && !ctx.html_ok && is_html(&resp)) {
        return Err(RangeErr::Retry(Failure::new(
            ErrorKind::WebPage,
            "the server sent a web page instead of the file",
        )));
    }
    // The pinned mirror address expired: go back to the link the user gave.
    if pinned && matches!(code, 401 | 403 | 404 | 410) {
        ctx.fell_back.store(true, Ordering::Relaxed);
        return Err(RangeErr::Retry(Failure::status(code)));
    }
    if use_post && pos > 0 && matches!(code, 200 | 400 | 403 | 404 | 405 | 409 | 410 | 416) {
        return Err(RangeErr::Fatal(Failure::new(
            ErrorKind::LinkExpired,
            "The server refused to resume this POST download; start it again from the browser.",
        )));
    }
    match code {
        206 if ctx.resumable => {
            let cr = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(http::parse_content_range);
            match cr {
                Some((s, _, t)) if s == pos && (t.is_none() || t == ctx.total) => Ok(Some(resp)),
                Some((_, _, t)) if t.is_some() && t != ctx.total => {
                    Err(RangeErr::Restart("the file changed on the server".into()))
                }
                _ => Err(RangeErr::Retry(Failure::net("the server sent the wrong part"))),
            }
        }
        200 if !ctx.resumable => Ok(Some(resp)),
        // The whole file instead of a part: usable only for a part at byte 0
        // of the very same file (same validators), never a silent mix.
        200 if pos == 0 && resp.content_length() == ctx.total && ctx.same_file(&resp) => Ok(Some(resp)),
        200 => Err(RangeErr::Restart("the file changed on the server".into())),
        206 => Err(RangeErr::Retry(Failure::net("unexpected partial answer"))),
        416 => Err(RangeErr::Restart("the file changed on the server".into())),
        c if http::retryable_status(c) => Err(RangeErr::Retry(Failure::status(c))),
        c => Err(RangeErr::Fatal(Failure::status(c))),
    }
}

/// Reads the body into the part, through the speed limits, in big writes.
async fn stream(
    ctx: &WorkerCtx,
    seg: &Seg,
    mut resp: Response,
    mut initial: Option<Vec<u8>>,
    stop: &CancellationToken,
) -> Result<StreamEnd, StreamErr> {
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BUF);
    let mut off = seg.written();
    let limited = || ctx.dl_limiter.is_limited() || ctx.global_limiter.is_limited();
    let end = loop {
        // Wait until both limits are out of debt (short slices, so a new
        // rate or a pause is seen at once), then read and pay.
        if limited() {
            loop {
                let w = ctx.dl_limiter.wait_time().max(ctx.global_limiter.wait_time());
                if w.is_zero() {
                    break;
                }
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(w.min(crate::limiter::SLICE)) => {}
                }
            }
        }
        let chunk_buf: Vec<u8>;
        let chunk: &[u8] = if let Some(pre) = initial.take() {
            chunk_buf = pre;
            &chunk_buf
        } else {
            let next = tokio::select! {
                biased;
                _ = stop.cancelled() => break Ok(StreamEnd::Cancelled),
                r = tokio::time::timeout(ctx.read_timeout, resp.chunk()) => r,
            };
            match next {
                Err(_) => break Err(StreamErr::Net("no data from the server (timed out)".into())),
                Ok(Err(e)) => break Err(StreamErr::Net(describe(&e))),
                Ok(Ok(None)) => break Ok(StreamEnd::Eof),
                Ok(Ok(Some(c))) => {
                    chunk_buf = c.to_vec();
                    &chunk_buf
                }
            }
        };
        if limited() {
            ctx.dl_limiter.charge(chunk.len());
            ctx.global_limiter.charge(chunk.len());
        }
        let take = seg.claim(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
        ctx.live.downloaded.fetch_add(take as u64, Ordering::Relaxed);
        if buf.len() >= WRITE_BUF {
            flush(ctx, seg, &mut buf, &mut off).await?;
            ctx.live.clear_retry();
        }
        if take < chunk.len() || seg.left() == 0 {
            break Ok(StreamEnd::Done);
        }
    };
    flush(ctx, seg, &mut buf, &mut off).await?;
    end
}

async fn flush(ctx: &WorkerCtx, seg: &Seg, buf: &mut Vec<u8>, off: &mut u64) -> Result<(), StreamErr> {
    if buf.is_empty() {
        return Ok(());
    }
    let data = std::mem::take(buf);
    let file = ctx.file.clone();
    let at = *off;
    let (data, res) = tokio::task::spawn_blocking(move || {
        let r = sys_io::write_all_at(&file, &data, at);
        (data, r)
    })
    .await
    .map_err(|e| StreamErr::Disk(Failure::new(ErrorKind::Other, e.to_string())))?;
    res.map_err(|e| StreamErr::Disk(Failure::disk(&e)))?;
    *off += data.len() as u64;
    seg.set_written(*off);
    *buf = data;
    buf.clear();
    Ok(())
}

fn backoff_time(base: Duration, attempt: u32) -> Duration {
    let factor = 1u32 << attempt.saturating_sub(1).min(10);
    base.saturating_mul(factor).min(MAX_BACKOFF)
}

async fn wait_backoff(ctx: &WorkerCtx, attempt: u32, cancel: &CancellationToken) -> Result<(), ()> {
    let wait = backoff_time(ctx.retry_delay, attempt);
    ctx.live.set_retry(attempt + 1, ctx.max_retries + 1, wait);
    tokio::select! {
        _ = cancel.cancelled() => Err(()),
        _ = tokio::time::sleep(wait) => Ok(()),
    }
}

fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "the connection timed out".into()
    } else if e.is_connect() {
        "can't connect to the server".into()
    } else if e.is_body() || e.is_decode() {
        "the connection was interrupted".into()
    } else if e.is_redirect() {
        "too many redirects".into()
    } else {
        let mut s = e.to_string();
        let mut src = std::error::Error::source(e);
        while let Some(inner) = src {
            s = format!("{s}: {inner}");
            src = inner.source();
        }
        s
    }
}

mod sys_io {
    use std::fs::File;

    #[cfg(unix)]
    pub fn write_all_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        f.write_all_at(buf, off)
    }

    #[cfg(windows)]
    pub fn write_all_at(f: &File, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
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

    /// NTFS fills skipped space with zeros before a far write, which stalls
    /// big multi-part downloads. A sparse file skips that. Disks without
    /// sparse files refuse; those downloads are staged elsewhere.
    #[cfg(windows)]
    pub fn set_sparse(f: &File, on: bool) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        use windows_sys::Win32::System::Ioctl::{FILE_SET_SPARSE_BUFFER, FSCTL_SET_SPARSE};
        let input = FILE_SET_SPARSE_BUFFER { SetSparse: on as _ };
        let mut returned = 0u32;
        // SAFETY: valid handle, input buffer of the declared size, no output.
        unsafe {
            DeviceIoControl(
                f.as_raw_handle() as _,
                FSCTL_SET_SPARSE,
                &input as *const _ as *const _,
                std::mem::size_of::<FILE_SET_SPARSE_BUFFER>() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            );
        }
    }

    #[cfg(not(windows))]
    pub fn set_sparse(_f: &File, _on: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_race_counts_the_same_bytes_once() {
        let live = Live::default();
        assert_eq!(live.missing(), None);
        let (first, racer) = (Seg::new(600, 1000), Seg::new(700, 1000));
        *live.segs.lock().unwrap() = vec![Seg::new(0, 600), first.clone(), racer.clone()];
        first.claim(150);
        racer.claim(200);
        // the racer is ahead: 600 of the first part and 100 of the raced one are still to come
        assert_eq!(live.missing(), Some(700));
        racer.claim(500);
        assert_eq!(live.missing(), Some(600));
        first.set_written(750);
        first.close_at_written();
        assert_eq!(live.missing(), Some(600), "the loser takes nothing back");
        *live.segs.lock().unwrap() = vec![Seg::new(0, u64::MAX)];
        assert_eq!(live.missing(), None);
    }

    #[test]
    fn failure_kinds() {
        assert_eq!(Failure::status(403).kind, ErrorKind::LinkExpired);
        assert_eq!(Failure::status(404).kind, ErrorKind::NotFound);
        assert_eq!(Failure::status(401).kind, ErrorKind::Login);
        assert_eq!(Failure::status(503).kind, ErrorKind::Server);
        assert!(ErrorKind::Server.retryable() && !ErrorKind::NotFound.retryable());
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(4 * 1024 * 1024 * 1024 - 1), "4.0 GB");
    }

    #[test]
    fn split_keeps_last_pieces_whole() {
        let s = Seg::new(0, 10_000_000);
        assert!(s.split(6_000_000).is_none());
        assert!(s.split(1_000_000).is_some());
    }
}
