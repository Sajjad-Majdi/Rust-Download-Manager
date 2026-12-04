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
use std::time::Duration;

use reqwest::header::{CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, ETAG, LAST_MODIFIED};
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::category::{OTHER, category_for};
use crate::checksum::Checksum;
use crate::config::Settings;
use crate::filename;
use crate::http;
use crate::limiter::RateLimiter;
use crate::types::{DownloadId, Lane, SegmentView, Status};

/// Data written to disk in blocks of this size.
const WRITE_BUF: usize = 512 * 1024;
/// How often progress is made durable.
const CHECKPOINT_EVERY: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Everything saved about a download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    pub id: DownloadId,
    pub url: String,
    #[serde(default)]
    pub referrer: Option<String>,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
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
    pub error: Option<String>,
    pub checksum: Option<Checksum>,
    pub checksum_ok: Option<bool>,
    pub connections: Option<usize>,
    #[serde(default)]
    pub speed_limit: u64,
    pub added_at: i64,
    pub completed_at: Option<i64>,
}

impl Record {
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
}

/// Live numbers the engine reads for the UI.
#[derive(Debug, Default)]
pub(crate) struct Live {
    pub downloaded: AtomicU64,
    pub conns: AtomicUsize,
    pub segs: Mutex<Vec<Arc<Seg>>>,
}

impl Live {
    pub fn segment_views(&self) -> Vec<SegmentView> {
        let segs = self.segs.lock().unwrap();
        let mut v: Vec<SegmentView> = segs.iter().map(|s| s.view()).collect();
        v.sort_by_key(|s| s.start);
        v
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
}

impl Seg {
    fn new(start: u64, end: u64) -> Arc<Seg> {
        Arc::new(Seg {
            st: Mutex::new(SegState { start, claimed: start, written: start, end, active: false }),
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
    fn split(&self, min: u64) -> Option<Arc<Seg>> {
        let mut s = self.st.lock().unwrap();
        if s.end == u64::MAX {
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
}

#[derive(Debug)]
pub(crate) enum Outcome {
    Completed,
    Stopped,
    Failed(String),
}

/// Why a download stopped early.
#[derive(Debug)]
enum Stop {
    Cancelled,
    Fatal(String),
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
                    return Outcome::Failed(why);
                }
                reset_for_restart(&mut job);
            }
        }
    }
}

fn reset_for_restart(job: &mut Job) {
    let rec = &mut job.rec;
    if let Some(p) = &rec.path {
        let _ = std::fs::remove_file(part_path(p));
    }
    rec.started = false;
    rec.path = None;
    rec.total = None;
    rec.remaining.clear();
    rec.downloaded = 0;
    rec.etag = None;
    rec.last_modified = None;
    if !rec.name_from_user {
        rec.file_name = None;
    }
    job.live.downloaded.store(0, Ordering::Relaxed);
    job.live.segs.lock().unwrap().clear();
    job.sink.save(&job.rec, true);
}

async fn run_once(job: &mut Job) -> Result<(), Stop> {
    let mut first = None;
    if !job.rec.started {
        let probe = probe(job).await?;
        prepare_file(job, &probe)?;
        if job.rec.total == Some(0) {
            return finish(job).await;
        }
        first = probe.response;
    }
    transfer(job, first).await?;
    finish(job).await
}

struct Probe {
    response: Option<Response>,
    total: Option<u64>,
    resumable: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    name: Option<String>,
    mime: Option<String>,
}

/// Sends the first request: `Range: bytes=0-`. Its answer tells the size,
/// whether parts work, and the name. The body becomes the first part.
async fn probe(job: &Job) -> Result<Probe, Stop> {
    let mut attempt = 0;
    loop {
        let req = http::request(
            &job.client,
            &job.rec.url,
            &job.rec.headers,
            job.rec.referrer.as_deref(),
            Some((0, None)),
            None,
        );
        let res = tokio::select! {
            _ = job.cancel.cancelled() => return Err(Stop::Cancelled),
            r = req.send() => r,
        };
        let err = match res {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if code == 200 || code == 206 {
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
                if !http::retryable_status(code) {
                    return Err(Stop::Fatal(http::status_text(code)));
                }
                http::status_text(code)
            }
            Err(e) => describe(&e),
        };
        attempt += 1;
        if attempt > job.settings.max_retries {
            return Err(Stop::Fatal(err));
        }
        backoff(job, attempt, &job.cancel).await?;
    }
}

/// Looks at a link without downloading it: name, size, resume support.
pub(crate) async fn inspect(
    client: &Client,
    settings: &Settings,
    url: &str,
    headers: &[(String, String)],
    referrer: Option<&str>,
    file_name: Option<&str>,
) -> Result<crate::types::FileProbe, String> {
    let req = http::request(client, url, headers, referrer, Some((0, Some(0))), None);
    let resp = tokio::time::timeout(Duration::from_secs(20), req.send())
        .await
        .map_err(|_| "the server did not answer".to_string())?
        .map_err(|e| describe(&e))?;
    let code = resp.status().as_u16();
    if !(code == 200 || code == 206) {
        return Err(http::status_text(code));
    }
    let final_url = resp.url().to_string();
    let h = resp.headers();
    let mime = h.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let (size, resumable) = if code == 206 {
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
    Ok(crate::types::FileProbe {
        file_name: name,
        size,
        resumable,
        category: cat.map(|c| c.key.clone()).unwrap_or_else(|| OTHER.into()),
        folder,
        mime,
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
    Probe { total, resumable, etag, last_modified, name, mime, response: usable.then_some(resp) }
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
    std::fs::create_dir_all(&dir).map_err(|e| Stop::Fatal(format!("can't create folder {}: {e}", dir.display())))?;

    let id = rec.id;
    let sink = job.sink.clone();
    let mut tries = 0;
    let (path, file) = loop {
        let path = filename::unique_path(&dir, &name, |c| {
            c.exists() || part_path(c).exists() || sink.path_taken(id, c)
        });
        match OpenOptions::new().write(true).create_new(true).open(part_path(&path)) {
            Ok(f) => break (path, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 100 => tries += 1,
            Err(e) => return Err(Stop::Fatal(format!("can't create file in {}: {e}", dir.display()))),
        }
    };
    if let Some(t) = p.total {
        if p.resumable {
            sys::set_sparse(&file, true);
        }
        file.set_len(t).map_err(|e| Stop::Fatal(disk_error(&e)))?;
    }

    rec.file_name = Some(path.file_name().unwrap().to_string_lossy().into_owned());
    rec.category = cat.map(|c| c.key.clone()).unwrap_or_else(|| OTHER.into());
    rec.path = Some(path);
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

/// Runs the connections until every part is done.
async fn transfer(job: &mut Job, mut first: Option<Response>) -> Result<(), Stop> {
    let path = job.rec.path.clone().expect("started download has a path");
    let part = part_path(&path);
    let file = match OpenOptions::new().write(true).open(&part) {
        Ok(f) => Arc::new(f),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Stop::Restart("the unfinished file was deleted".into()));
        }
        Err(e) => return Err(Stop::Fatal(disk_error(&e))),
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
        headers: job.rec.headers.clone(),
        referrer: job.rec.referrer.clone(),
        if_range: http::if_range_value(job.rec.etag.as_deref(), job.rec.last_modified.as_deref()),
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

    let stop = job.cancel.child_token();
    let mut pending: VecDeque<Arc<Seg>> = segs.into_iter().filter(|s| !s.is_done()).collect();
    let mut target = if resumable { job.rec.connections.unwrap_or(job.settings.connections).max(1) } else { 1 };
    let min_split = job.settings.min_segment_size;
    let mut set: JoinSet<(Arc<Seg>, WorkerEnd)> = JoinSet::new();
    let mut active: Vec<Arc<Seg>> = Vec::new();

    // The first answer carries the start of the file.
    if let Some(resp) = first.take()
        && let Some(i) = pending.iter().position(|s| s.written() == 0) {
            let seg = pending.remove(i).unwrap();
            spawn_worker(&mut set, &mut active, ctx.clone(), seg, Some(resp), stop.clone());
        }

    let mut tick = tokio::time::interval(CHECKPOINT_EVERY);
    tick.tick().await;
    let mut failure: Option<Stop> = None;
    loop {
        // Fill free slots: waiting parts first, then cut the biggest one.
        if failure.is_none() && !job.cancel.is_cancelled() {
            while set.len() < target {
                if let Some(seg) = pending.pop_front() {
                    spawn_worker(&mut set, &mut active, ctx.clone(), seg, None, stop.clone());
                    continue;
                }
                let biggest = active.iter().filter(|s| !s.is_done()).max_by_key(|s| s.left()).cloned();
                match biggest.and_then(|b| b.split(min_split)) {
                    Some(new) => {
                        job.live.segs.lock().unwrap().push(new.clone());
                        spawn_worker(&mut set, &mut active, ctx.clone(), new, None, stop.clone());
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
                checkpoint(job, &file).await;
            }
            joined = set.join_next() => {
                let Some(joined) = joined else { break };
                let (seg, end) = match joined {
                    Ok(v) => v,
                    Err(e) => {
                        // A worker panicked: nothing sane to do but stop.
                        failure.get_or_insert(Stop::Fatal(format!("internal error: {e}")));
                        stop.cancel();
                        continue;
                    }
                };
                active.retain(|s| !Arc::ptr_eq(s, &seg));
                match end {
                    WorkerEnd::Done | WorkerEnd::Cancelled => {}
                    WorkerEnd::GaveUp { error } => {
                        if !set.is_empty() && resumable {
                            // Server may limit connections: use fewer.
                            target = set.len().max(1);
                            pending.push_back(seg);
                        } else if failure.is_none() {
                            failure = Some(Stop::Fatal(error));
                            stop.cancel();
                        }
                    }
                    WorkerEnd::Fatal(e) => {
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

    if let Some(f) = failure {
        checkpoint(job, &file).await;
        return Err(f);
    }
    if job.cancel.is_cancelled() {
        checkpoint(job, &file).await;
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

fn spawn_worker(
    set: &mut JoinSet<(Arc<Seg>, WorkerEnd)>,
    active: &mut Vec<Arc<Seg>>,
    ctx: Arc<WorkerCtx>,
    seg: Arc<Seg>,
    resp: Option<Response>,
    stop: CancellationToken,
) {
    active.push(seg.clone());
    set.spawn(async move {
        let end = worker(ctx, &seg, resp, stop).await;
        (seg, end)
    });
}

/// Saves which ranges are left. Reads the numbers first, then syncs the
/// file, so everything saved as done is really on disk.
async fn checkpoint(job: &mut Job, file: &Arc<File>) {
    let segs = job.live.segs.lock().unwrap().clone();
    let mut remaining: Vec<(u64, u64)> = segs.iter().filter_map(|s| s.remaining_range()).collect();
    remaining.sort_unstable();
    if job.rec.resumable {
        let f = file.clone();
        let _ = tokio::task::spawn_blocking(move || f.sync_data()).await;
        let left: u64 = remaining.iter().map(|(s, e)| e - s).sum();
        job.rec.downloaded = job.rec.total.map(|t| t.saturating_sub(left)).unwrap_or(0);
        job.rec.remaining = remaining;
    } else {
        job.rec.downloaded = job.live.downloaded.load(Ordering::Relaxed);
    }
    job.sink.save(&job.rec, false);
}

/// Makes the part file the real file.
async fn finish(job: &mut Job) -> Result<(), Stop> {
    let path = job.rec.path.clone().expect("path");
    let part = part_path(&path);
    let total = job.rec.total.unwrap_or(0);
    let sink = job.sink.clone();
    let id = job.rec.id;
    let final_path = tokio::task::spawn_blocking(move || -> std::io::Result<PathBuf> {
        {
            let f = OpenOptions::new().write(true).open(&part)?;
            if f.metadata()?.len() != total {
                f.set_len(total)?;
            }
            sys::set_sparse(&f, false);
            f.sync_all()?;
        }
        let target = if path.exists() {
            let dir = path.parent().unwrap_or(Path::new("."));
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            filename::unique_path(dir, &name, |c| c.exists() || sink.path_taken(id, c))
        } else {
            path
        };
        std::fs::rename(&part, &target)?;
        Ok(target)
    })
    .await
    .map_err(|e| Stop::Fatal(e.to_string()))?
    .map_err(|e| Stop::Fatal(disk_error(&e)))?;

    job.rec.file_name = Some(final_path.file_name().unwrap().to_string_lossy().into_owned());
    job.rec.path = Some(final_path);
    job.rec.remaining.clear();
    job.rec.downloaded = total;
    job.live.downloaded.store(total, Ordering::Relaxed);
    job.sink.save(&job.rec, true);
    Ok(())
}

struct WorkerCtx {
    client: Client,
    url: String,
    headers: Vec<(String, String)>,
    referrer: Option<String>,
    if_range: Option<String>,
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

enum WorkerEnd {
    Done,
    Cancelled,
    /// Network kept failing; the part is handed back.
    GaveUp { error: String },
    Fatal(String),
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
    Disk(String),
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

async fn worker(ctx: Arc<WorkerCtx>, seg: &Seg, mut resp: Option<Response>, stop: CancellationToken) -> WorkerEnd {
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
        ctx.live.downloaded.fetch_sub(dropped, Ordering::Relaxed);
        if !ctx.resumable && resp.is_none() {
            // No ranges: every new connection starts at byte 0.
            let had = seg.rewind();
            ctx.live.downloaded.fetch_sub(had, Ordering::Relaxed);
        }

        let response = match resp.take() {
            Some(r) => r,
            None => match open_range(&ctx, seg, &stop).await {
                Ok(Some(r)) => r,
                Ok(None) => return WorkerEnd::Cancelled,
                Err(RangeErr::Retry(e)) => {
                    attempt += 1;
                    if attempt > ctx.max_retries {
                        return WorkerEnd::GaveUp { error: e };
                    }
                    if wait_backoff(ctx.retry_delay, attempt, &stop).await.is_err() {
                        return WorkerEnd::Cancelled;
                    }
                    continue;
                }
                Err(RangeErr::Fatal(e)) => return WorkerEnd::Fatal(e),
                Err(RangeErr::Restart(e)) => return WorkerEnd::Restart(e),
            },
        };

        let before = seg.written();
        let result = stream(&ctx, seg, response, &stop).await;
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
                "the server closed the connection early".to_string()
            }
            Err(StreamErr::Disk(e)) => return WorkerEnd::Fatal(e),
            Err(StreamErr::Net(e)) => e,
        };
        attempt += 1;
        if attempt > ctx.max_retries {
            return WorkerEnd::GaveUp { error: err };
        }
        if wait_backoff(ctx.retry_delay, attempt, &stop).await.is_err() {
            return WorkerEnd::Cancelled;
        }
    }
}

enum RangeErr {
    Retry(String),
    Fatal(String),
    Restart(String),
}

/// Asks the server for the rest of this part.
async fn open_range(ctx: &WorkerCtx, seg: &Seg, stop: &CancellationToken) -> Result<Option<Response>, RangeErr> {
    let pos = seg.written();
    let end = seg.end();
    let range = ctx.resumable.then(|| (pos, (end != u64::MAX).then(|| end - 1)));
    let req = http::request(
        &ctx.client,
        &ctx.url,
        &ctx.headers,
        ctx.referrer.as_deref(),
        range,
        ctx.if_range.as_deref(),
    );
    let resp = tokio::select! {
        _ = stop.cancelled() => return Ok(None),
        r = req.send() => r.map_err(|e| RangeErr::Retry(describe(&e)))?,
    };
    let code = resp.status().as_u16();
    match code {
        206 if ctx.resumable => {
            let cr = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(http::parse_content_range);
            match cr {
                Some((s, _, t)) if s == pos && (t.is_none() || t == ctx.total) => Ok(Some(resp)),
                Some((_, _, t)) if t.is_some() && t != ctx.total => {
                    Err(RangeErr::Restart("the file changed on the server".into()))
                }
                _ => Err(RangeErr::Retry("the server sent the wrong part".into())),
            }
        }
        200 if !ctx.resumable => Ok(Some(resp)),
        200 => {
            if pos == 0 && resp.content_length() == ctx.total {
                Ok(Some(resp))
            } else {
                Err(RangeErr::Restart("the file changed on the server".into()))
            }
        }
        206 => Err(RangeErr::Retry("unexpected partial answer".into())),
        416 => Err(RangeErr::Restart("the file changed on the server".into())),
        c if http::retryable_status(c) => Err(RangeErr::Retry(http::status_text(c))),
        c => Err(RangeErr::Fatal(http::status_text(c))),
    }
}

/// Reads the body into the part, through the speed limits, in big writes.
async fn stream(ctx: &WorkerCtx, seg: &Seg, mut resp: Response, stop: &CancellationToken) -> Result<StreamEnd, StreamErr> {
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BUF);
    let mut off = seg.written();
    let end = loop {
        let next = tokio::select! {
            biased;
            _ = stop.cancelled() => break Ok(StreamEnd::Cancelled),
            r = tokio::time::timeout(ctx.read_timeout, resp.chunk()) => r,
        };
        let chunk = match next {
            Err(_) => break Err(StreamErr::Net("no data from the server (timed out)".into())),
            Ok(Err(e)) => break Err(StreamErr::Net(describe(&e))),
            Ok(Ok(None)) => break Ok(StreamEnd::Eof),
            Ok(Ok(Some(c))) => c,
        };
        let wait = ctx.dl_limiter.reserve(chunk.len()).max(ctx.global_limiter.reserve(chunk.len()));
        if !wait.is_zero() {
            tokio::select! {
                _ = stop.cancelled() => {},
                _ = tokio::time::sleep(wait) => {},
            }
        }
        let take = seg.claim(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
        ctx.live.downloaded.fetch_add(take as u64, Ordering::Relaxed);
        if buf.len() >= WRITE_BUF {
            flush(ctx, seg, &mut buf, &mut off).await?;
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
        let r = sys::write_all_at(&file, &data, at);
        (data, r)
    })
    .await
    .map_err(|e| StreamErr::Disk(e.to_string()))?;
    res.map_err(|e| StreamErr::Disk(disk_error(&e)))?;
    *off += data.len() as u64;
    seg.set_written(*off);
    *buf = data;
    buf.clear();
    Ok(())
}

async fn backoff(job: &Job, attempt: u32, cancel: &CancellationToken) -> Result<(), Stop> {
    wait_backoff(Duration::from_millis(job.settings.retry_delay_ms), attempt, cancel)
        .await
        .map_err(|_| Stop::Cancelled)
}

async fn wait_backoff(base: Duration, attempt: u32, cancel: &CancellationToken) -> Result<(), ()> {
    let factor = 1u32 << attempt.saturating_sub(1).min(10);
    let wait = base.saturating_mul(factor).min(MAX_BACKOFF);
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

fn disk_error(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::StorageFull || e.raw_os_error() == Some(112) {
        "the disk is full".into()
    } else {
        format!("disk error: {e}")
    }
}

mod sys {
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
    /// big multi-part downloads. A sparse file skips that.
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
