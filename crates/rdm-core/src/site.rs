//! Site extractor component (`yt-dlp` + `QuickJS-ng`) for YouTube and other
//! watch pages.
//!
//! - Neither binary is shipped in the RDM installer. Both are fetched on demand
//!   into `<data_dir>/tools` with resume, time limits, and SHA-256 verification.
//! - Sources are defined in ONE place ([`ToolSources::default`]) and tried in
//!   order: official GitHub release first, then `gh-proxy.com` mirror.
//! - Daily update check (at most once every 24 h, or on site failure).
//! - `formats` runs `yt-dlp --dump-single-json --no-js-runtimes --js-runtimes quickjs:<qjs>`
//!   and converts its JSON into clean, deduplicated quality rows (one per height,
//!   best universal codec first, audio-only row, combined video+audio sizes).
//! - Page downloads hand resolved direct/dual/HLS/DASH URLs + headers to OUR
//!   multi-connection engine (Item 2 & Item 3), refreshing dead links automatically;
//!   only formats our engine cannot fetch fall back to hidden `yt-dlp` with live
//!   progress and Job-Object child termination on pause/quit.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_util::sync::CancellationToken;

use crate::config::{ProxyConfig, Settings};
use crate::download::{Failure, Job};
use crate::types::{ErrorKind, MediaKind, MediaSpec};

/// Approximate combined download size (yt-dlp ~23 MB + qjs ~1.9 MB) reported in `needs_component`.
pub const COMPONENT_SIZE_BYTES: u64 = 25_500_000;
const UPDATE_INTERVAL_SECS: i64 = 24 * 3600;
const FAILURE_UPDATE_COOLDOWN_SECS: i64 = 600;
const FORMATS_TIMEOUT: Duration = Duration::from_secs(45);
const SOURCE_TIMEOUT: Duration = Duration::from_secs(120);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const CACHE_TTL: Duration = Duration::from_secs(1800);
/// All tries of one read together; the browser waits a minute.
const READ_LIMIT: Duration = Duration::from_secs(50);

/// Our own copy of the checksum lists, for when github.com can't be reached.
const OWN_TOOLS: &str = "https://sajjad-majdi.ource--ode.workers.dev/dl/tools";

/// Single place to configure download URLs for `yt-dlp` and `QuickJS-ng` (and their checksum files).
#[derive(Debug, Clone)]
pub struct ToolSources {
    pub ytdlp: Vec<String>,
    pub ytdlp_sums: Vec<String>,
    pub qjs: Vec<String>,
    pub qjs_sums: Vec<String>,
}

impl Default for ToolSources {
    fn default() -> Self {
        if let Ok(base) = std::env::var("RDM_TOOL_BASE_URL")
            && !base.trim().is_empty()
        {
            let b = base.trim_end_matches('/');
            return ToolSources {
                ytdlp: vec![format!("{b}/yt-dlp.exe"), format!("{b}/mirror/yt-dlp.exe")],
                ytdlp_sums: vec![format!("{b}/SHA2-256SUMS"), format!("{b}/mirror/SHA2-256SUMS")],
                qjs: vec![format!("{b}/qjs.exe"), format!("{b}/mirror/qjs.exe")],
                qjs_sums: vec![format!("{b}/SHA2-256SUMS"), format!("{b}/mirror/SHA2-256SUMS")],
            };
        }
        let ytdlp_url = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
        let ytdlp_sums = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";
        let qjs_url = "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-windows-x86_64.exe";
        let qjs_sums = "https://github.com/quickjs-ng/quickjs/releases/latest/download/SHA256SUMS";
        ToolSources {
            ytdlp: vec![ytdlp_url.into(), format!("https://gh-proxy.com/{ytdlp_url}")],
            // The lists decide which program is run: never from a third-party mirror.
            ytdlp_sums: vec![ytdlp_sums.into(), format!("{OWN_TOOLS}/yt-dlp/SHA2-256SUMS")],
            qjs: vec![qjs_url.into(), format!("https://gh-proxy.com/{qjs_url}")],
            qjs_sums: vec![qjs_sums.into(), format!("{OWN_TOOLS}/quickjs/SHA256SUMS")],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct ToolMeta {
    last_check_ts: i64,
    last_failure_check_ts: i64,
    ytdlp_sha256: String,
    qjs_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentStatus {
    pub installed: bool,
    pub loading: bool,
    pub percent: u8,
    pub component: String,
    pub size: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatRow {
    pub id: String,
    pub height: u32,
    pub fps: u32,
    pub format: String,
    pub size: Option<u64>,
    pub approx: bool,
    pub audio_only: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatsOutput {
    pub title: String,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub rows: Vec<FormatRow>,
    pub more_later: bool,
}

#[derive(Debug, Clone)]
pub enum SiteError {
    NeedsComponent { size: u64 },
    ComponentLoading { percent: u8 },
    Login(String),
    Blocked(String),
    Unsupported(String),
    NotFound(String),
    Timeout(String),
    Other(String),
}

impl std::fmt::Display for SiteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SiteError::NeedsComponent { .. } => write!(f, "Site support component (yt-dlp + QuickJS) is not installed yet."),
            SiteError::ComponentLoading { percent } => write!(f, "Installing site support component ({percent}%)."),
            SiteError::Login(s)
            | SiteError::Blocked(s)
            | SiteError::Unsupported(s)
            | SiteError::NotFound(s)
            | SiteError::Timeout(s)
            | SiteError::Other(s) => write!(f, "{s}"),
        }
    }
}

struct InstallTracker {
    loading: AtomicBool,
    updating: AtomicBool,
    percent: AtomicU8,
    error: Mutex<Option<String>>,
}

fn tracker_for(dir: &Path) -> Arc<InstallTracker> {
    static MAP: OnceLock<Mutex<HashMap<PathBuf, Arc<InstallTracker>>>> = OnceLock::new();
    let map = MAP.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = map.lock().unwrap();
    g.entry(dir.to_path_buf())
        .or_insert_with(|| {
            Arc::new(InstallTracker {
                loading: AtomicBool::new(false),
                updating: AtomicBool::new(false),
                percent: AtomicU8::new(0),
                error: Mutex::new(None),
            })
        })
        .clone()
}

pub fn tools_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("tools")
}

pub fn ytdlp_path(data_dir: &Path) -> PathBuf {
    tools_dir(data_dir).join(if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" })
}

pub fn qjs_path(data_dir: &Path) -> PathBuf {
    tools_dir(data_dir).join(if cfg!(windows) { "qjs.exe" } else { "qjs" })
}

pub fn is_installed(data_dir: &Path) -> bool {
    ytdlp_path(data_dir).is_file() && qjs_path(data_dir).is_file()
}

pub fn status(data_dir: &Path) -> ComponentStatus {
    let tr = tracker_for(data_dir);
    let installed = is_installed(data_dir);
    let loading = tr.loading.load(Ordering::Relaxed);
    let percent = if installed && !loading { 100 } else { tr.percent.load(Ordering::Relaxed) };
    let error = tr.error.lock().unwrap().clone();
    ComponentStatus {
        installed,
        loading,
        percent,
        component: "yt-dlp".into(),
        size: COMPONENT_SIZE_BYTES,
        error,
    }
}

/// Starts fetching `yt-dlp` and `qjs` into `<data_dir>/tools` in the background
/// if not already installed or loading. Returns current status immediately.
pub fn start_install(data_dir: PathBuf, client: Client) -> ComponentStatus {
    start_install_with_sources(data_dir, client, ToolSources::default())
}

pub fn start_install_with_sources(data_dir: PathBuf, client: Client, sources: ToolSources) -> ComponentStatus {
    if is_installed(&data_dir) {
        return status(&data_dir);
    }
    let tr = tracker_for(&data_dir);
    if tr.loading.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        tr.percent.store(0, Ordering::Relaxed);
        *tr.error.lock().unwrap() = None;
        let tr2 = tr.clone();
        let dd = data_dir.clone();
        tokio::spawn(async move {
            let res = install_now(&dd, &client, &sources, &tr2).await;
            if let Err(e) = res {
                *tr2.error.lock().unwrap() = Some(e);
            } else {
                tr2.percent.store(100, Ordering::Relaxed);
            }
            tr2.loading.store(false, Ordering::SeqCst);
        });
    }
    status(&data_dir)
}

/// Synchronous-await installation helper (also used by tests and updater).
async fn install_now(
    data_dir: &Path,
    client: &Client,
    sources: &ToolSources,
    tr: &InstallTracker,
) -> Result<(), String> {
    let dir = tools_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't create tools folder: {e}"))?;

    // 1) Fetch SHA2-256SUMS for yt-dlp (required).
    let ytdlp_sums_text = fetch_text_from_sources(client, &sources.ytdlp_sums).await?;
    let expected_ytdlp = parse_sha256_sum(&ytdlp_sums_text, "yt-dlp.exe")
        .ok_or_else(|| "SHA2-256SUMS did not contain a checksum for yt-dlp.exe".to_string())?;
    tr.percent.store(5, Ordering::Relaxed);

    // 2) Download yt-dlp.exe with resume + checksum verification (5% -> 85%).
    let yt_dst = ytdlp_path(data_dir);
    let yt_sha = download_verified(client, &sources.ytdlp, &yt_dst, &expected_ytdlp, |p| {
        tr.percent.store(5 + ((p as u32 * 80) / 100) as u8, Ordering::Relaxed);
    })
    .await?;

    // 3) Fetch SHA256SUMS for qjs.exe (required), then download qjs.exe (85% -> 99%).
    let qjs_sums_text = fetch_text_from_sources(client, &sources.qjs_sums).await?;
    let expected_qjs = parse_sha256_sum(&qjs_sums_text, "qjs-windows-x86_64.exe")
        .or_else(|| parse_sha256_sum(&qjs_sums_text, "qjs.exe"))
        .ok_or_else(|| "SHA256SUMS did not contain a checksum for qjs.exe".to_string())?;
    let qjs_dst = qjs_path(data_dir);
    let qjs_sha = download_verified(client, &sources.qjs, &qjs_dst, &expected_qjs, |p| {
        tr.percent.store(85 + ((p as u32 * 14) / 100) as u8, Ordering::Relaxed);
    })
    .await?;

    let meta = ToolMeta {
        last_check_ts: chrono::Utc::now().timestamp(),
        last_failure_check_ts: 0,
        ytdlp_sha256: yt_sha,
        qjs_sha256: qjs_sha,
    };
    let _ = save_meta(data_dir, &meta);
    tr.percent.store(100, Ordering::Relaxed);
    Ok(())
}

/// Checks for a yt-dlp update at most once a day (or on site failure, rate-limited).
/// Only re-downloads yt-dlp.exe if its SHA-256 in `SHA2-256SUMS` changed.
pub async fn maybe_check_update(
    data_dir: &Path,
    client: &Client,
    sources: &ToolSources,
    on_failure: bool,
) -> bool {
    if !is_installed(data_dir) {
        return false;
    }
    let now = chrono::Utc::now().timestamp();
    let mut meta = load_meta(data_dir);
    let due = if on_failure {
        now.saturating_sub(meta.last_failure_check_ts) >= FAILURE_UPDATE_COOLDOWN_SECS
    } else {
        now.saturating_sub(meta.last_check_ts) >= UPDATE_INTERVAL_SECS
    };
    if !due {
        return false;
    }
    meta.last_check_ts = now;
    if on_failure {
        meta.last_failure_check_ts = now;
    }
    let _ = save_meta(data_dir, &meta);

    let Ok(sums) = fetch_text_from_sources(client, &sources.ytdlp_sums).await else {
        return false;
    };
    let Some(expected) = parse_sha256_sum(&sums, "yt-dlp.exe") else {
        return false;
    };
    if meta.ytdlp_sha256.eq_ignore_ascii_case(&expected) {
        return false;
    }
    let yt_dst = ytdlp_path(data_dir);
    if let Ok(actual) = file_sha256(&yt_dst)
        && actual.eq_ignore_ascii_case(&expected)
    {
        meta.ytdlp_sha256 = actual;
        let _ = save_meta(data_dir, &meta);
        return false;
    }

    let tr = tracker_for(data_dir);
    if tr.updating.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return false;
    }
    let updated = match download_verified(client, &sources.ytdlp, &yt_dst, &expected, |_| {}).await {
        Ok(sha) => {
            meta.ytdlp_sha256 = sha;
            let _ = save_meta(data_dir, &meta);
            true
        }
        Err(_) => false,
    };
    tr.updating.store(false, Ordering::SeqCst);
    updated
}

fn load_meta(data_dir: &Path) -> ToolMeta {
    std::fs::read(tools_dir(data_dir).join("meta.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_meta(data_dir: &Path, m: &ToolMeta) -> std::io::Result<()> {
    let dir = tools_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let bytes = serde_json::to_vec(m).map_err(std::io::Error::other)?;
    std::fs::write(dir.join("meta.json"), bytes)
}

pub fn parse_sha256_sum(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else { continue };
        let clean = name.trim_start_matches('*');
        if clean.eq_ignore_ascii_case(filename)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn file_sha256(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let digest = h.finalize();
    let mut s = String::with_capacity(64);
    for b in digest.as_slice() {
        s.push_str(&format!("{b:02x}"));
    }
    Ok(s)
}

async fn fetch_text_from_sources(client: &Client, urls: &[String]) -> Result<String, String> {
    let mut last_err = "no sources configured".to_string();
    for url in urls {
        let res = tokio::time::timeout(READ_TIMEOUT, async {
            let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            resp.text().await.map_err(|e| e.to_string())
        })
        .await;
        match res {
            Ok(Ok(txt)) if !txt.trim().is_empty() => return Ok(txt),
            Ok(Ok(_)) => last_err = "empty checksum response".into(),
            Ok(Err(e)) => last_err = e,
            Err(_) => last_err = "timed out".into(),
        }
    }
    Err(format!("could not fetch checksums: {last_err}"))
}

async fn download_verified(
    client: &Client,
    urls: &[String],
    dst: &Path,
    expected_sha256: &str,
    on_pct: impl Fn(u8),
) -> Result<String, String> {
    let part = dst.with_extension("exe.part");
    let mut last_err = "no download sources".to_string();
    let mut other_version = false;
    for url in urls {
        let res = tokio::time::timeout(
            SOURCE_TIMEOUT,
            download_one_resumable(client, url, &part, &on_pct),
        )
        .await;
        match res {
            Ok(Ok(())) => {
                let actual = file_sha256(&part).map_err(|e| format!("checksum read failed: {e}"))?;
                if !actual.eq_ignore_ascii_case(expected_sha256) {
                    let _ = std::fs::remove_file(&part);
                    other_version = true;
                    continue;
                }
                let backup = dst.with_extension("exe.old");
                let _ = std::fs::remove_file(&backup);
                if dst.exists() {
                    let _ = std::fs::rename(dst, &backup);
                }
                if let Err(e) = std::fs::rename(&part, dst) {
                    if !dst.exists() && backup.exists() {
                        let _ = std::fs::rename(&backup, dst);
                    }
                    return Err(format!("can't place tool file: {e}"));
                }
                let _ = std::fs::remove_file(&backup);
                return Ok(actual);
            }
            Ok(Err(e)) => last_err = e,
            Err(_) => last_err = "timed out downloading tool".into(),
        }
    }
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    if other_version {
        // a mirror that is behind, or a changed file: the tool we have stays
        return Err(format!("{name} does not match its checksum list; try again later"));
    }
    Err(format!("could not download {name}: {last_err}"))
}

async fn download_one_resumable(
    client: &Client,
    url: &str,
    part: &Path,
    on_pct: &impl Fn(u8),
) -> Result<(), String> {
    let existing = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    let mut req = client.get(url);
    if existing > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
    }
    let mut resp = tokio::time::timeout(READ_TIMEOUT, req.send())
        .await
        .map_err(|_| "connect timed out".to_string())?
        .map_err(|e| e.to_string())?;
    let code = resp.status().as_u16();
    if code == 416 && existing > 0 {
        // Already complete on disk!
        on_pct(100);
        return Ok(());
    }
    if !(code == 200 || code == 206) {
        return Err(format!("HTTP {code}"));
    }
    let resume = code == 206 && existing > 0;
    let total = if resume {
        resp.headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(crate::http::parse_content_range)
            .and_then(|(_, _, t)| t)
            .or_else(|| resp.content_length().map(|l| existing + l))
    } else {
        resp.content_length()
    };
    let mut f = if resume {
        OpenOptions::new().append(true).open(part).map_err(|e| e.to_string())?
    } else {
        File::create(part).map_err(|e| e.to_string())?
    };
    let mut done = if resume { existing } else { 0 };
    loop {
        match tokio::time::timeout(READ_TIMEOUT, resp.chunk()).await {
            Err(_) => return Err("read timed out".into()),
            Ok(Err(e)) => return Err(e.to_string()),
            Ok(Ok(None)) => break,
            Ok(Ok(Some(c))) => {
                f.write_all(&c).map_err(|e| e.to_string())?;
                done += c.len() as u64;
                if let Some(t) = total.filter(|&t| t > 0) {
                    on_pct(((done.min(t) * 100) / t) as u8);
                }
            }
        }
    }
    f.sync_all().map_err(|e| e.to_string())?;
    Ok(())
}

// ───── Hidden subprocess + Job Object child cleanup + temp cookies file ─────

struct TempCookieFile {
    path: PathBuf,
}

impl TempCookieFile {
    fn from_headers(data_dir: &Path, page_url: &str, headers: &[(String, String)]) -> Option<Self> {
        let cookie_val = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .map(|(_, v)| v.as_str())?
            .trim();
        if cookie_val.is_empty() {
            return None;
        }
        let parsed = reqwest::Url::parse(page_url).ok()?;
        let host = parsed.host_str()?;
        let secure = if parsed.scheme() == "https" { "TRUE" } else { "FALSE" };
        let mut lines = String::from("# Netscape HTTP Cookie File\n");
        let mut count = 0usize;
        for part in cookie_val.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else { continue };
            let k = k.trim();
            let v = v.trim();
            if k.is_empty() || k.contains('\t') || k.contains('\n') || v.contains('\t') || v.contains('\n') {
                continue;
            }
            lines.push_str(&format!("{host}\tFALSE\t/\t{secure}\t0\t{k}\t{v}\n"));
            count += 1;
        }
        if count == 0 {
            return None;
        }
        let dir = std::path::absolute(data_dir).ok()?.join("tmp");
        std::fs::create_dir_all(&dir).ok()?;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("ck-{}-{id}.txt", std::process::id()));
        std::fs::write(&path, lines.as_bytes()).ok()?;
        Some(TempCookieFile { path })
    }
}

impl Drop for TempCookieFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Cookie files of a run that was killed before it could delete them.
pub(crate) fn clear_cookie_files(data_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(data_dir.join("tmp")) else { return };
    for e in rd.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("ck-") && name.ends_with(".txt") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Keeps a Windows Job Object (`KILL_ON_JOB_CLOSE`) bound to the spawned child so
/// dropping it kills `yt-dlp.exe` AND all of its children (`python`, `qjs.exe`).
struct ChildJob {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for ChildJob {}
#[cfg(windows)]
unsafe impl Sync for ChildJob {}

impl ChildJob {
    #[cfg(windows)]
    fn attach(child: &tokio::process::Child) -> Option<Self> {
        use std::ptr::null;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        let raw_handle = child.raw_handle()? as windows_sys::Win32::Foundation::HANDLE;
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok1 = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            let ok2 = AssignProcessToJobObject(job, raw_handle);
            if ok1 == 0 || ok2 == 0 {
                CloseHandle(job);
                return None;
            }
            Some(ChildJob { handle: job })
        }
    }

    #[cfg(not(windows))]
    fn attach(_child: &tokio::process::Child) -> Option<Self> {
        Some(ChildJob {})
    }
}

impl Drop for ChildJob {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

fn spawn_hidden_ytdlp(
    data_dir: &Path,
    args: &[String],
    proxy_url: Option<&str>,
) -> std::io::Result<(tokio::process::Child, Option<ChildJob>)> {
    // Full paths: the child starts in the tools folder, not in ours.
    let data_dir = std::path::absolute(data_dir)?;
    let yt = ytdlp_path(&data_dir);
    let qjs = qjs_path(&data_dir);
    let mut cmd = tokio::process::Command::new(&yt);
    cmd.current_dir(tools_dir(&data_dir));
    // first: no configuration file of whoever put one nearby
    cmd.arg("--ignore-config")
        .arg("--no-playlist")
        .arg("--no-warnings")
        .arg("--no-js-runtimes")
        .arg("--js-runtimes")
        .arg(format!("quickjs:{}", qjs.display()))
        .arg("--socket-timeout")
        .arg("20");
    if let Some(p) = proxy_url.filter(|p| !p.is_empty()) {
        cmd.arg("--proxy").arg(p);
    }
    for a in args {
        cmd.arg(a);
    }
    // Propagate SSL_CERT_FILE into Python/requests/curl_cffi env vars so proxy CA bundles work cleanly.
    // Using `--impersonate chrome` routes yt-dlp through curl_cffi, which strictly validates against CURL_CA_BUNDLE.
    if let Ok(ca) = std::env::var("SSL_CERT_FILE")
        && !ca.is_empty()
    {
        cmd.arg("--impersonate").arg("chrome");
        cmd.env("SSL_CERT_FILE", &ca);
        cmd.env("REQUESTS_CA_BUNDLE", &ca);
        cmd.env("CURL_CA_BUNDLE", &ca);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // reading a page ahead must never be felt in the rest of the PC
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    let child = cmd.spawn()?;
    let job = ChildJob::attach(&child);
    Ok((child, job))
}

fn proxy_url_for(settings: &Settings, route_proxy: Option<&ProxyConfig>) -> Option<String> {
    let pick = |p: &ProxyConfig| -> Option<String> {
        match p {
            ProxyConfig::Http { url } | ProxyConfig::Socks5 { url } if !url.is_empty() => Some(url.clone()),
            _ => None,
        }
    };
    // RDM's own explicit proxy wins; else route proxy (from browser); else env proxy.
    pick(&settings.proxy)
        .or_else(|| route_proxy.and_then(pick))
        .or_else(|| std::env::var("HTTPS_PROXY").ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("HTTP_PROXY").ok().filter(|s| !s.is_empty()))
}

// ───── Format JSON parsing, caching, and row selection ─────

#[derive(Debug, Clone)]
pub struct ResolvedFormat {
    pub id: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub ext: String,
    pub protocol: String,
    pub vcodec: String,
    pub acodec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub tbr: f64,
    pub abr: f64,
    pub filesize: Option<u64>,
    pub filesize_approx: Option<u64>,
    pub has_drm: bool,
}

impl ResolvedFormat {
    fn has_video(&self) -> bool {
        !self.vcodec.is_empty() && self.vcodec != "none" && self.height > 0
    }
    fn has_audio(&self) -> bool {
        !self.acodec.is_empty() && self.acodec != "none"
    }
    fn is_direct_http(&self) -> bool {
        matches!(self.protocol.as_str(), "https" | "http")
            && (self.url.starts_with("http://") || self.url.starts_with("https://"))
    }
    fn is_hls(&self) -> bool {
        self.protocol.starts_with("m3u8")
    }
    fn eff_height(&self) -> u32 {
        if self.width > 0 && self.height > 0 {
            self.width.min(self.height)
        } else {
            self.height
        }
    }
    fn container_family(&self) -> &'static str {
        let e = self.ext.to_ascii_lowercase();
        if e == "mp4" || e == "m4a" || e == "m4v" || e == "mov" {
            "mp4"
        } else if e == "webm" || e == "opus" {
            "webm"
        } else {
            "other"
        }
    }
    fn size_est(&self, duration: Option<f64>) -> (Option<u64>, bool) {
        if let Some(s) = self.filesize.filter(|&s| s > 0) {
            return (Some(s), false);
        }
        if let Some(s) = self.filesize_approx.filter(|&s| s > 0) {
            return (Some(s), true);
        }
        if let Some(d) = duration.filter(|&d| d > 0.0) {
            let kbps = if self.tbr > 0.0 { self.tbr } else { self.abr };
            if kbps > 0.0 {
                return (Some((kbps * 1000.0 / 8.0 * d) as u64), true);
            }
        }
        (None, true)
    }
}

#[derive(Debug, Clone)]
pub struct ParsedInfo {
    pub title: String,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub formats: Vec<ResolvedFormat>,
    pub output: FormatsOutput,
    pub used_cookies: bool,
}

fn cache() -> &'static Mutex<HashMap<String, (Instant, ParsedInfo)>> {
    static C: OnceLock<Mutex<HashMap<String, (Instant, ParsedInfo)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_get(url: &str) -> Option<ParsedInfo> {
    let mut g = cache().lock().unwrap();
    g.retain(|_, (t, _)| t.elapsed() < CACHE_TTL);
    g.get(url).map(|(_, p)| p.clone())
}

fn cache_put(url: &str, info: &ParsedInfo) {
    let mut g = cache().lock().unwrap();
    if g.len() > 64 {
        g.clear();
    }
    g.insert(url.to_string(), (Instant::now(), info.clone()));
}

/// Converts raw `yt-dlp --dump-single-json` output into clean, deduplicated rows.
pub fn parse_ytdlp_json(raw: &str, used_cookies: bool) -> Result<ParsedInfo, SiteError> {
    let v: Value = serde_json::from_str(raw).map_err(|e| SiteError::Other(format!("invalid extractor JSON: {e}")))?;
    // If playlist wrapper, take first entry.
    let v = if v.get("formats").is_none()
        && let Some(first) = v.get("entries").and_then(Value::as_array).and_then(|a| a.first())
    {
        first
    } else {
        &v
    };
    if v.get("is_live").and_then(Value::as_bool) == Some(true)
        || v.get("live_status").and_then(Value::as_str) == Some("is_live")
    {
        return Err(SiteError::Unsupported(
            "This is a live stream; RDM can only download finished videos.".into(),
        ));
    }
    let title = v
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Video")
        .to_string();
    let duration = v.get("duration").and_then(Value::as_f64);
    let thumbnail = v.get("thumbnail").and_then(Value::as_str).map(str::to_string);

    let raw_formats = v.get("formats").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut formats = Vec::new();
    for f in raw_formats {
        let Some(id) = f.get("format_id").and_then(Value::as_str) else { continue };
        let url = f.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let ext = f.get("ext").and_then(Value::as_str).unwrap_or("").to_string();
        if ext == "mhtml" || url.is_empty() {
            continue;
        }
        let has_drm = f.get("has_drm").and_then(Value::as_bool).unwrap_or(false);
        if has_drm {
            continue;
        }
        let protocol = f.get("protocol").and_then(Value::as_str).unwrap_or("https").to_string();
        let vcodec = f.get("vcodec").and_then(Value::as_str).unwrap_or("none").to_string();
        let acodec = f.get("acodec").and_then(Value::as_str).unwrap_or("none").to_string();
        let width = f.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
        let height = f.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
        let fps = f.get("fps").and_then(Value::as_f64).map(|x| x.round() as u32).unwrap_or(0);
        let tbr = f.get("tbr").and_then(Value::as_f64).unwrap_or(0.0);
        let abr = f.get("abr").and_then(Value::as_f64).unwrap_or(0.0);
        let filesize = f.get("filesize").and_then(Value::as_u64);
        let filesize_approx = f.get("filesize_approx").and_then(Value::as_u64);
        let mut headers = Vec::new();
        if let Some(obj) = f.get("http_headers").and_then(Value::as_object) {
            for (k, val) in obj {
                if let Some(s) = val.as_str() {
                    headers.push((k.clone(), s.to_string()));
                }
            }
        }
        formats.push(ResolvedFormat {
            id: id.to_string(),
            url,
            headers,
            ext,
            protocol,
            vcodec,
            acodec,
            width,
            height,
            fps,
            tbr,
            abr,
            filesize,
            filesize_approx,
            has_drm,
        });
    }
    if formats.is_empty() {
        return Err(SiteError::NotFound("No downloadable video or audio formats found.".into()));
    }

    // Pick best companion audio per container family (prefer direct HTTP, then higher abr/tbr).
    let best_audio = |family: Option<&str>| -> Option<&ResolvedFormat> {
        formats
            .iter()
            .filter(|f| !f.has_video() && f.has_audio())
            .filter(|f| family.is_none_or(|fam| f.container_family() == fam))
            .max_by(|a, b| {
                (a.is_direct_http(), a.abr as u64, a.tbr as u64)
                    .cmp(&(b.is_direct_http(), b.abr as u64, b.tbr as u64))
            })
    };
    let best_m4a = best_audio(Some("mp4"));
    let best_webm_a = best_audio(Some("webm"));
    let best_any_a = best_m4a.or(best_webm_a).or_else(|| best_audio(None));

    // Codec playability ranking (higher = plays on more devices).
    let codec_rank = |f: &ResolvedFormat| -> u8 {
        let vc = f.vcodec.to_ascii_lowercase();
        let fam = f.container_family();
        if vc.starts_with("avc") || vc.starts_with("h264") {
            if fam == "mp4" { 5 } else { 4 }
        } else if vc.starts_with("vp9") || vc.starts_with("vp09") {
            3
        } else if vc.starts_with("hev") || vc.starts_with("hvc") || vc.starts_with("hevc") {
            2
        } else if vc.starts_with("av01") {
            1
        } else {
            0
        }
    };

    // Group video formats by effective height; keep the single best candidate per height.
    let mut by_height: HashMap<u32, (&ResolvedFormat, Option<&ResolvedFormat>)> = HashMap::new();
    for f in formats.iter().filter(|f| f.has_video()) {
        let h = f.eff_height();
        if h == 0 {
            continue;
        }
        let pair_audio: Option<&ResolvedFormat> = if f.has_audio() {
            None
        } else if f.container_family() == "mp4" {
            best_m4a
        } else if f.container_family() == "webm" {
            best_webm_a
        } else {
            best_any_a
        };
        let can_our_engine = (f.is_direct_http() && (f.has_audio() || pair_audio.is_some_and(|a| a.is_direct_http() && a.container_family() == f.container_family())))
            || f.is_hls();
        let has_sound = f.has_audio() || pair_audio.is_some();
        let key = (
            has_sound,
            can_our_engine,
            codec_rank(f),
            f.is_direct_http(),
            f.fps,
            f.tbr as u64,
        );
        let replace = match by_height.get(&h) {
            None => true,
            Some((cur, cur_a)) => {
                let cur_our = (cur.is_direct_http() && (cur.has_audio() || cur_a.is_some_and(|a| a.is_direct_http() && a.container_family() == cur.container_family())))
                    || cur.is_hls();
                let cur_key = (
                    cur.has_audio() || cur_a.is_some(),
                    cur_our,
                    codec_rank(cur),
                    cur.is_direct_http(),
                    cur.fps,
                    cur.tbr as u64,
                );
                key > cur_key
            }
        };
        if replace {
            by_height.insert(h, (f, pair_audio));
        }
    }

    let mut heights: Vec<u32> = by_height.keys().copied().collect();
    heights.sort_unstable_by(|a, b| b.cmp(a));

    let mut rows = Vec::new();
    for h in heights {
        let (v, a_opt) = by_height[&h];
        let id = match a_opt {
            Some(a) => format!("{}+{}", v.id, a.id),
            None => v.id.clone(),
        };
        let (vsz, vapprox) = v.size_est(duration);
        let (size, approx) = match a_opt {
            Some(a) => {
                let (asz, aapprox) = a.size_est(duration);
                let combined = match (vsz, asz) {
                    (Some(vs), Some(as_)) => Some(vs.saturating_add(as_)),
                    (Some(vs), None) => Some(vs),
                    _ => None,
                };
                (combined, vapprox || aapprox)
            }
            None => (vsz, vapprox),
        };
        let format = match v.container_family() {
            "mp4" => "MP4".to_string(),
            "webm" => "WEBM".to_string(),
            _ => {
                let u = v.ext.to_ascii_uppercase();
                if u.is_empty() { "MP4".into() } else { u }
            }
        };
        let vc = v.vcodec.to_ascii_lowercase();
        let codec_note = if vc.starts_with("avc") || vc.starts_with("h264") {
            "H.264"
        } else if vc.starts_with("vp9") || vc.starts_with("vp09") {
            "VP9"
        } else if vc.starts_with("av01") {
            "AV1"
        } else if vc.starts_with("hev") || vc.starts_with("hvc") {
            "HEVC"
        } else {
            ""
        };
        let note = if v.fps >= 50 && !codec_note.is_empty() {
            format!("{codec_note} {}fps", v.fps)
        } else {
            codec_note.to_string()
        };
        rows.push(FormatRow {
            id,
            height: h,
            fps: v.fps,
            format,
            size,
            approx,
            audio_only: false,
            note,
        });
    }

    // Add one clean Audio-only row.
    if let Some(a) = best_any_a {
        let (size, approx) = a.size_est(duration);
        let fmt = if a.container_family() == "mp4" {
            "M4A".to_string()
        } else if a.acodec.to_ascii_lowercase().starts_with("opus") {
            "OPUS".to_string()
        } else {
            let u = a.ext.to_ascii_uppercase();
            if u.is_empty() { "M4A".into() } else { u }
        };
        let note = if a.abr > 0.0 {
            format!("{} kbps", a.abr.round() as u32)
        } else {
            String::new()
        };
        rows.push(FormatRow {
            id: a.id.clone(),
            height: 0,
            fps: 0,
            format: fmt,
            size,
            approx,
            audio_only: true,
            note,
        });
    }

    let output = FormatsOutput {
        title: title.clone(),
        duration,
        thumbnail: thumbnail.clone(),
        rows,
        more_later: false,
    };
    Ok(ParsedInfo { title, duration, thumbnail, formats, output, used_cookies })
}

fn classify_ytdlp_stderr(stderr: &str) -> SiteError {
    let low = stderr.to_ascii_lowercase();
    if low.contains("sign in")
        || low.contains("login")
        || low.contains("age-restricted")
        || low.contains("members-only")
        || low.contains("private video")
        || low.contains("use --cookies")
        || low.contains("confirm you're not a bot")
        || low.contains("confirm you\u{2019}re not a bot")
    {
        return SiteError::Login("This video requires signing in (or browser cookies).".into());
    }
    if low.contains("geo")
        || low.contains("not available in your country")
        || low.contains("blocked")
        || low.contains("http error 403")
        || low.contains("proxy")
        || low.contains("connection refused")
        || low.contains("ssl")
    {
        return SiteError::Blocked(first_error_line(stderr));
    }
    if low.contains("unsupported url") || low.contains("drm") || low.contains("live event") {
        return SiteError::Unsupported(first_error_line(stderr));
    }
    if low.contains("unavailable") || low.contains("not found") || low.contains("404") || low.contains("removed") {
        return SiteError::NotFound(first_error_line(stderr));
    }
    if low.contains("timed out") {
        return SiteError::Timeout("Timed out while reading video formats.".into());
    }
    SiteError::Other(first_error_line(stderr))
}

fn first_error_line(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("ERROR:"))
        .map(|l| l.trim_start_matches("ERROR:").trim().to_string())
        .or_else(|| stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()).map(str::to_string))
        .unwrap_or_else(|| "Could not read video formats from this page.".into())
}

fn is_youtube(url: &str) -> bool {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).is_some_and(|h| {
        ["youtube.com", "youtu.be", "youtube-nocookie.com"].iter().any(|d| h == *d || h.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
    })
}

type Answer = Option<Result<ParsedInfo, SiteError>>;

/// One read under way.
struct Reading {
    answer: tokio::sync::watch::Receiver<Answer>,
    task: tokio::task::AbortHandle,
    /// Nobody waits for it: it was started ahead of a click.
    ahead: bool,
}

fn readings() -> &'static Mutex<HashMap<String, Reading>> {
    static R: OnceLock<Mutex<HashMap<String, Reading>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Joins the read of `url` that is under way, or starts it. A read ahead of a click gives way to any other read.
fn start_reading(
    data_dir: &Path,
    settings: &Settings,
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    route_proxy: Option<&ProxyConfig>,
    force_refresh: bool,
    ahead: bool,
) -> tokio::sync::watch::Receiver<Answer> {
    let mut g = readings().lock().unwrap();
    g.retain(|u, r| {
        let drop_it = r.ahead && u != url;
        if drop_it {
            r.task.abort(); // its yt-dlp ends with it
        }
        !drop_it
    });
    if let Some(r) = g.get_mut(url) {
        r.ahead &= ahead;
        return r.answer.clone();
    }
    let (tx, rx) = tokio::sync::watch::channel(None);
    let (data_dir, settings, client, url_, headers, proxy) =
        (data_dir.to_path_buf(), settings.clone(), client.clone(), url.to_string(), headers.to_vec(), route_proxy.cloned());
    let task = tokio::spawn(async move {
        let read = read_formats(&data_dir, &settings, &client, &url_, &headers, proxy.as_ref(), force_refresh);
        let r = match tokio::time::timeout(READ_LIMIT, read).await {
            Ok(r) => r,
            Err(_) => Err(SiteError::Timeout("The page took too long to answer.".into())),
        };
        readings().lock().unwrap().remove(&url_);
        let _ = tx.send(Some(r));
    });
    g.insert(url.to_string(), Reading { answer: rx.clone(), task: task.abort_handle(), ahead });
    rx
}

/// The qualities of a page. Callers of the same page share one read.
pub async fn probe_formats(
    data_dir: &Path,
    settings: &Settings,
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    route_proxy: Option<&ProxyConfig>,
    force_refresh: bool,
) -> Result<ParsedInfo, SiteError> {
    if !force_refresh
        && let Some(hit) = cache_get(url)
    {
        return Ok(hit);
    }
    let mut rx = start_reading(data_dir, settings, client, url, headers, route_proxy, force_refresh, false);
    match rx.wait_for(|v| v.is_some()).await {
        Ok(v) => v.clone().unwrap_or_else(|| Err(SiteError::Other("The page was not read.".into()))),
        Err(_) => Err(SiteError::Other("Reading the page was stopped.".into())),
    }
}

/// Reads a page before anyone asks, so that its qualities and links are there at the click. `None`: known already.
pub fn read_ahead(
    data_dir: &Path,
    settings: &Settings,
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    route_proxy: Option<&ProxyConfig>,
) -> Option<impl Future<Output = Result<ParsedInfo, SiteError>> + Send + 'static> {
    if cache_get(url).is_some() {
        return None;
    }
    let mut rx = start_reading(data_dir, settings, client, url, headers, route_proxy, false, true);
    Some(async move {
        match rx.wait_for(|v| v.is_some()).await {
            Ok(v) => v.clone().unwrap_or_else(|| Err(SiteError::Other("not read".into()))),
            Err(_) => Err(SiteError::Other("gave way to another page".into())),
        }
    })
}

/// Runs `yt-dlp --dump-single-json` (without cookies first; retrying with a temporary
/// cookie file ONLY if the video requires cookies and headers contain them).
async fn read_formats(
    data_dir: &Path,
    settings: &Settings,
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    route_proxy: Option<&ProxyConfig>,
    force_refresh: bool,
) -> Result<ParsedInfo, SiteError> {
    // Native fast path for Aparat (aparat.com/v/<uid>) via its public video API:
    // works directly without waiting on yt-dlp (and stays working even if yt-dlp's HTML scraper breaks).
    if let Some(uid) = aparat_uid(url) {
        if !force_refresh
            && let Some(hit) = cache_get(url)
        {
            return Ok(hit);
        }
        if let Ok(parsed) = probe_aparat_native(client, &uid).await {
            cache_put(url, &parsed);
            return Ok(parsed);
        }
    }

    let tr = tracker_for(data_dir);
    if tr.loading.load(Ordering::Relaxed) {
        return Err(SiteError::ComponentLoading { percent: tr.percent.load(Ordering::Relaxed) });
    }
    if !is_installed(data_dir) {
        return Err(SiteError::NeedsComponent { size: COMPONENT_SIZE_BYTES });
    }
    if !force_refresh
        && let Some(hit) = cache_get(url)
    {
        return Ok(hit);
    }

    // Background daily update check (at most once per 24h; never blocks this call).
    {
        let dd = data_dir.to_path_buf();
        let cl = client.clone();
        tokio::spawn(async move {
            let _ = maybe_check_update(&dd, &cl, &ToolSources::default(), false).await;
        });
    }

    let proxy = proxy_url_for(settings, route_proxy);
    let run_once = |cookie_file: Option<&Path>, client: Option<&str>| {
        let mut args = vec!["--dump-single-json".to_string()];
        if let Some(c) = client {
            args.push("--extractor-args".into());
            args.push(format!("youtube:player_client={c}"));
        }
        if let Some(cf) = cookie_file {
            args.push("--cookies".into());
            args.push(cf.display().to_string());
        }
        args.push(url.to_string());
        let data_dir = data_dir.to_path_buf();
        let proxy = proxy.clone();
        async move {
            let (mut child, _job) = spawn_hidden_ytdlp(&data_dir, &args, proxy.as_deref())
                .map_err(|e| SiteError::Other(format!("failed to start yt-dlp: {e}")))?;
            let mut stdout = child.stdout.take().unwrap();
            let mut stderr = child.stderr.take().unwrap();
            let read_all = async {
                let mut out_b = Vec::new();
                let mut err_b = Vec::new();
                let (r1, r2) = tokio::join!(
                    tokio::io::AsyncReadExt::read_to_end(&mut stdout, &mut out_b),
                    tokio::io::AsyncReadExt::read_to_end(&mut stderr, &mut err_b),
                );
                let _ = (r1, r2);
                let st = child.wait().await.map_err(|e| SiteError::Other(e.to_string()))?;
                Ok::<_, SiteError>((st, out_b, err_b))
            };
            let (status, out_b, err_b) = match tokio::time::timeout(FORMATS_TIMEOUT, read_all).await {
                Ok(r) => r?,
                Err(_) => {
                    drop(_job); // kills yt-dlp + children immediately
                    return Err(SiteError::Timeout("Timed out reading video formats from the page.".into()));
                }
            };
            if !status.success() {
                let err_txt = String::from_utf8_lossy(&err_b);
                return Err(classify_ytdlp_stderr(&err_txt));
            }
            Ok(String::from_utf8_lossy(&out_b).into_owned())
        }
    };

    // YouTube: this client hands out plain links. The usual ones need a script solved first, which takes QuickJS
    // more than ten seconds. Whatever it cannot answer (sign-in, live, age) goes the usual way below.
    if is_youtube(url)
        && let Ok(json_text) = run_once(None, Some("visionos")).await
        && let Ok(parsed) = parse_ytdlp_json(&json_text, false)
        && parsed.output.rows.iter().any(|r| !r.audio_only)
    {
        cache_put(url, &parsed);
        return Ok(parsed);
    }

    // 1) Try WITHOUT cookies first!
    match run_once(None, None).await {
        Ok(json_text) => {
            let parsed = parse_ytdlp_json(&json_text, false)?;
            cache_put(url, &parsed);
            Ok(parsed)
        }
        Err(SiteError::Login(msg)) => {
            // 2) Only pass browser cookies when the video actually needs them, via a temp file that is deleted on Drop!
            if let Some(temp_ck) = TempCookieFile::from_headers(data_dir, url, headers) {
                let json_text = run_once(Some(&temp_ck.path), None).await?;
                let parsed = parse_ytdlp_json(&json_text, true)?;
                cache_put(url, &parsed);
                Ok(parsed)
            } else {
                Err(SiteError::Login(msg))
            }
        }
        Err(e) => {
            // Trigger rate-limited update check when a site stops working.
            if matches!(e, SiteError::Other(_) | SiteError::Blocked(_)) {
                let dd = data_dir.to_path_buf();
                let cl = client.clone();
                tokio::spawn(async move {
                    let _ = maybe_check_update(&dd, &cl, &ToolSources::default(), true).await;
                });
            }
            Err(e)
        }
    }
}

/// Resolves a `kind: "page"` download into either:
/// - Direct single file / dual-file mux / HLS stream for OUR engine, OR
/// - Fallback hidden `yt-dlp` execution with live progress (only for formats our engine cannot fetch).
pub(crate) async fn run_page(job: &mut Job, data_dir: &Path) -> Result<bool, Failure> {
    let page_url = job.rec.url.clone();
    let orig_headers = job.rec.headers.clone();
    let spec = job.rec.media.clone().unwrap_or_default();
    let route_proxy = match &job.rec.route {
        crate::types::Route::Proxy { proxy } => Some(proxy.clone()),
        _ => None,
    };

    let info = probe_formats(
        data_dir,
        &job.settings,
        &job.client,
        &page_url,
        &orig_headers,
        route_proxy.as_ref(),
        false,
    )
    .await
    .map_err(site_err_to_failure)?;

    // Pick format id: explicit `media.video` / `media.audio` / `media.audio_only` / `media.height` / best row.
    let chosen_id = pick_format_id(&info, &spec);
    let (v_fmt, a_fmt) = resolve_pair(&info, &chosen_id);

    // Ensure a clean title is set on the download.
    if job.rec.file_name.is_none() {
        job.rec.file_name = Some(info.title.clone());
    }

    // Path A: Can OUR engine download this directly (single HTTP, dual HTTP MP4+M4A/WebM+Opus, or HLS)?
    match (v_fmt, a_fmt) {
        (Some(v), Some(a))
            if v.is_direct_http()
                && a.is_direct_http()
                && v.container_family() == a.container_family()
                && matches!(v.container_family(), "mp4" | "webm") =>
        {
            // Run via OUR multi-connection Item 3 dual-file muxer!
            // On expired link (LinkExpired), refresh from yt-dlp once and retry!
            let mut refreshed = false;
            let mut cur_v = v.clone();
            let mut cur_a = a.clone();
            loop {
                job.rec.url = cur_v.url.clone();
                job.rec.headers = cur_v.headers.clone();
                job.rec.media = Some(MediaSpec {
                    kind: MediaKind::Direct,
                    title: Some(info.title.clone()),
                    audio_url: Some(cur_a.url.clone()),
                    audio_headers: cur_a.headers.clone(),
                    ..Default::default()
                });
                match crate::mux::run(job).await {
                    Ok(done) => return Ok(done),
                    Err(f) if f.kind == ErrorKind::LinkExpired && !refreshed => {
                        refreshed = true;
                        let fresh = probe_formats(
                            data_dir,
                            &job.settings,
                            &job.client,
                            &page_url,
                            &orig_headers,
                            route_proxy.as_ref(),
                            true,
                        )
                        .await
                        .map_err(site_err_to_failure)?;
                        let (nv, na) = resolve_pair(&fresh, &chosen_id);
                        if let (Some(nv), Some(na)) = (nv, na) {
                            cur_v = nv.clone();
                            cur_a = na.clone();
                            // Update URLs in MuxState so resume continues with the fresh links!
                            if let Some(ref mut ms) = job.rec.mux {
                                ms.video.url = cur_v.url.clone();
                                ms.audio.url = cur_a.url.clone();
                            }
                            continue;
                        }
                        return Err(f);
                    }
                    Err(f) => return Err(f),
                }
            }
        }
        (Some(f), None) | (None, Some(f)) if f.is_hls() => {
            job.rec.url = f.url.clone();
            job.rec.headers = f.headers.clone();
            if let Some(ref mut st) = job.rec.stream {
                st.media_url = f.url.clone();
            }
            job.rec.media = Some(MediaSpec {
                kind: MediaKind::Hls,
                title: Some(info.title.clone()),
                ..Default::default()
            });
            return crate::hls::run(job, None).await;
        }
        (Some(f), None) | (None, Some(f)) if f.is_direct_http() => {
            // Single direct HTTP file (progressive MP4 or audio-only M4A/WebM) -> hand to our segmented downloader!
            let ext = if f.ext.is_empty() { "mp4" } else { f.ext.as_str() };
            let title = job.rec.file_name.clone().unwrap_or_else(|| info.title.clone());
            if !title.to_ascii_lowercase().ends_with(&format!(".{}", ext.to_ascii_lowercase())) {
                job.rec.file_name = Some(format!("{title}.{ext}"));
            }
            job.rec.url = f.url.clone();
            job.rec.headers = f.headers.clone();
            job.rec.media = None;
            // Signal caller to run standard segmented transfer (with automatic link refresh handled by direct download).
            return Err(Failure::new(ErrorKind::Other, "__RDM_DIRECT_READY__"));
        }
        _ => {}
    }

    // Path B: Format only yt-dlp can fetch (e.g. SABR/UMP/unsupported protocol) -> run hidden yt-dlp with progress!
    run_ytdlp_fallback(job, data_dir, &page_url, &orig_headers, &info.title, &chosen_id, info.used_cookies).await
}

fn pick_format_id(info: &ParsedInfo, spec: &MediaSpec) -> String {
    if spec.audio_only {
        if let Some(a) = &spec.audio {
            return a.clone();
        }
        if let Some(row) = info.output.rows.iter().find(|r| r.audio_only) {
            return row.id.clone();
        }
    }
    if let Some(v) = &spec.video {
        return v.clone();
    }
    if let Some(h) = spec.height.filter(|&h| h > 0)
        && let Some(row) = info
            .output
            .rows
            .iter()
            .filter(|r| !r.audio_only)
            .min_by_key(|r| r.height.abs_diff(h))
    {
        return row.id.clone();
    }
    info.output
        .rows
        .first()
        .map(|r| r.id.clone())
        .unwrap_or_else(|| "best".into())
}

fn resolve_pair<'a>(info: &'a ParsedInfo, id: &str) -> (Option<&'a ResolvedFormat>, Option<&'a ResolvedFormat>) {
    if let Some((v_id, a_id)) = id.split_once('+') {
        let v = info.formats.iter().find(|f| f.id == v_id);
        let a = info.formats.iter().find(|f| f.id == a_id);
        return (v, a);
    }
    let f = info.formats.iter().find(|f| f.id == id);
    match f {
        Some(x) if x.has_video() => (Some(x), None),
        Some(x) => (None, Some(x)),
        None => (None, None),
    }
}

async fn run_ytdlp_fallback(
    job: &mut Job,
    data_dir: &Path,
    page_url: &str,
    orig_headers: &[(String, String)],
    title: &str,
    format_id: &str,
    use_cookies: bool,
) -> Result<bool, Failure> {
    if job.rec.path.is_none() {
        let name = crate::filename::sanitize_file_name(&format!("{title}.mp4"));
        let dir = job.rec.dir.clone().unwrap_or_else(|| {
            let s = &job.settings;
            match crate::category::category_for(&s.categories, &name) {
                Some(c) if s.sort_by_type => s.download_dir.join(&c.folder),
                _ => s.download_dir.clone(),
            }
        });
        std::fs::create_dir_all(&dir).map_err(|e| Failure::new(ErrorKind::Disk, format!("can't create folder: {e}")))?;
        let id = job.rec.id;
        let sink = job.sink.clone();
        let path = crate::filename::unique_path(&dir, &name, |c| {
            c.exists() || crate::download::part_path(c).exists() || sink.path_taken(id, c)
        });
        job.rec.file_name = Some(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        job.rec.category = "video".into();
        job.rec.path = Some(path);
        job.rec.started = true;
        job.rec.resumable = true;
        job.sink.save(&job.rec, true);
    }
    let part = job.rec.part_file().expect("path set");
    let route_proxy = match &job.rec.route {
        crate::types::Route::Proxy { proxy } => Some(proxy),
        _ => None,
    };
    let proxy = proxy_url_for(&job.settings, route_proxy);
    let temp_ck = if use_cookies {
        TempCookieFile::from_headers(data_dir, page_url, orig_headers)
    } else {
        None
    };

    let mut args = vec![
        "-f".into(),
        format_id.to_string(),
        "--newline".into(),
        "--progress".into(),
        "--no-part".into(),
        "--progress-template".into(),
        "download:RDM_PROG %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s".into(),
        "-o".into(),
        std::path::absolute(&part).unwrap_or_else(|_| part.clone()).display().to_string(),
    ];
    if let Some(ref ck) = temp_ck {
        args.push("--cookies".into());
        args.push(ck.path.display().to_string());
    }
    args.push(page_url.to_string());

    let (mut child, _child_job) = spawn_hidden_ytdlp(data_dir, &args, proxy.as_deref())
        .map_err(|e| Failure::new(ErrorKind::Other, format!("failed to start yt-dlp: {e}")))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let err_task = tokio::spawn(async move {
        let mut buf = String::new();
        let _ = tokio::io::AsyncReadExt::read_to_string(&mut BufReader::new(stderr), &mut buf).await;
        buf
    });

    let cancel: CancellationToken = job.cancel.clone();
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => {
                drop(_child_job); // kills yt-dlp + all child processes immediately
                let _ = child.kill().await;
                return Ok(false);
            }
            l = lines.next_line() => l,
        };
        match next {
            Ok(Some(line)) => {
                if let Some(rest) = line.strip_prefix("RDM_PROG ") {
                    let mut p = rest.split_whitespace();
                    let dl = p.next().and_then(|s| s.parse::<u64>().ok());
                    let tot = p
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                        .or_else(|| p.next().and_then(|s| s.parse::<u64>().ok()));
                    if let Some(d) = dl {
                        job.live.downloaded.store(d, Ordering::Relaxed);
                        job.rec.downloaded = d;
                    }
                    if let Some(t) = tot.filter(|&t| t > 0) {
                        job.rec.total = Some(t);
                    }
                }
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }

    let status = tokio::select! {
        _ = cancel.cancelled() => {
            drop(_child_job);
            let _ = child.kill().await;
            return Ok(false);
        }
        s = child.wait() => s.map_err(|e| Failure::new(ErrorKind::Other, e.to_string()))?,
    };
    let err_text = err_task.await.unwrap_or_default();
    if !status.success() {
        return Err(site_err_to_failure(classify_ytdlp_stderr(&err_text)));
    }
    if !part.is_file() {
        // yt-dlp may append an extension (e.g. .mp4/.mkv) when merging formats.
        if let (Some(parent), Some(prefix)) = (part.parent(), part.file_name().and_then(|n| n.to_str()))
            && let Ok(rd) = std::fs::read_dir(parent)
        {
            let prefix_dot = format!("{prefix}.");
            if let Some(found) = rd
                .flatten()
                .map(|e| e.path())
                .find(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix_dot)))
            {
                let _ = std::fs::rename(&found, &part);
            }
        }
    }
    let final_size = std::fs::metadata(&part)
        .map_err(|_| Failure::new(ErrorKind::Other, "yt-dlp finished without writing the expected file"))?
        .len();
    job.rec.total = Some(final_size);
    job.rec.downloaded = final_size;
    job.rec.remaining.clear();
    job.live.downloaded.store(final_size, Ordering::Relaxed);
    Ok(true)
}

fn aparat_uid(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host != "aparat.com" && !host.ends_with(".aparat.com") {
        return None;
    }
    let mut segs = u.path_segments()?;
    let first = segs.next()?;
    let uid = if first.eq_ignore_ascii_case("v") || first.eq_ignore_ascii_case("embed") {
        segs.next()?
    } else {
        return None;
    };
    let clean = uid.trim();
    (!clean.is_empty() && clean.len() <= 32 && clean.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .then(|| clean.to_string())
}

async fn probe_aparat_native(client: &Client, uid: &str) -> Result<ParsedInfo, SiteError> {
    let api = format!("https://www.aparat.com/api/fa/v1/video/video/show/videohash/{uid}");
    let resp = tokio::time::timeout(
        Duration::from_secs(15),
        client
            .get(&api)
            .header("Accept", "application/json")
            .header("Referer", format!("https://www.aparat.com/v/{uid}"))
            .send(),
    )
    .await
    .map_err(|_| SiteError::Timeout("Timed out contacting Aparat.".into()))?
    .map_err(|e| SiteError::Other(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(SiteError::NotFound(format!("Aparat HTTP {}", resp.status().as_u16())));
    }
    let body = resp
        .bytes()
        .await
        .map_err(|e| SiteError::Other(format!("failed reading Aparat response: {e}")))?;
    let v: Value = serde_json::from_slice(&body)
        .map_err(|e| SiteError::Other(format!("invalid Aparat JSON: {e}")))?;
    let a = v
        .pointer("/data/attributes")
        .ok_or_else(|| SiteError::NotFound("Aparat video not found.".into()))?;
    let title = a
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Aparat Video")
        .to_string();
    let duration = a
        .get("duration")
        .and_then(|d| d.as_f64().or_else(|| d.as_str().and_then(|s| s.parse::<f64>().ok())));
    let thumbnail = a
        .get("big_poster")
        .or_else(|| a.get("small_poster"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut formats = Vec::new();
    let mut rows = Vec::new();
    let hdrs = vec![("Referer".to_string(), format!("https://www.aparat.com/v/{uid}"))];
    if let Some(list) = a.get("file_link_all").and_then(Value::as_array) {
        for item in list {
            let profile = item.get("profile").and_then(Value::as_str).unwrap_or("");
            let height: u32 = profile.trim_end_matches('p').parse().unwrap_or(0);
            let url = item
                .get("urls")
                .and_then(Value::as_array)
                .and_then(|u| u.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            if height == 0 || url.is_empty() {
                continue;
            }
            let id = format!("{height}p");
            formats.push(ResolvedFormat {
                id: id.clone(),
                url: url.to_string(),
                headers: hdrs.clone(),
                ext: "mp4".into(),
                protocol: "https".into(),
                vcodec: "avc1".into(),
                acodec: "mp4a".into(),
                width: 0,
                height,
                fps: 30,
                tbr: 0.0,
                abr: 0.0,
                filesize: None,
                filesize_approx: None,
                has_drm: false,
            });
            rows.push(FormatRow {
                id,
                height,
                fps: 0,
                format: "MP4".into(),
                size: None,
                approx: true,
                audio_only: false,
                note: "H.264".into(),
            });
        }
    }
    if formats.is_empty()
        && let Some(hls) = a.get("hls_link").and_then(Value::as_str).filter(|s| !s.is_empty())
    {
        formats.push(ResolvedFormat {
            id: "hls".into(),
            url: hls.to_string(),
            headers: hdrs,
            ext: "mp4".into(),
            protocol: "m3u8_native".into(),
            vcodec: "avc1".into(),
            acodec: "mp4a".into(),
            width: 0,
            height: 720,
            fps: 30,
            tbr: 0.0,
            abr: 0.0,
            filesize: None,
            filesize_approx: None,
            has_drm: false,
        });
        rows.push(FormatRow {
            id: "hls".into(),
            height: 720,
            fps: 0,
            format: "MP4".into(),
            size: None,
            approx: true,
            audio_only: false,
            note: "HLS".into(),
        });
    }
    if formats.is_empty() {
        return Err(SiteError::NotFound("No playable Aparat formats found.".into()));
    }
    rows.sort_by(|a, b| b.height.cmp(&a.height));
    let output = FormatsOutput {
        title: title.clone(),
        duration,
        thumbnail: thumbnail.clone(),
        rows,
        more_later: false,
    };
    Ok(ParsedInfo { title, duration, thumbnail, formats, output, used_cookies: false })
}

fn site_err_to_failure(e: SiteError) -> Failure {
    match e {
        SiteError::Login(s) => Failure::new(ErrorKind::Login, s),
        SiteError::NotFound(s) => Failure::new(ErrorKind::NotFound, s),
        SiteError::Timeout(s) => Failure::new(ErrorKind::Network, s),
        SiteError::Blocked(s) => Failure::new(ErrorKind::LinkExpired, s),
        other => Failure::new(ErrorKind::Other, other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sha256_sums_and_clean_format_rows() {
        let sums = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6  yt-dlp.exe\n";
        assert_eq!(
            parse_sha256_sum(sums, "yt-dlp.exe").as_deref(),
            Some("4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6")
        );

        let sample = serde_json::json!({
            "title": "Demo Video 1.5",
            "duration": 100.0,
            "thumbnail": "https://img/t.jpg",
            "formats": [
                {"format_id": "140", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128.0, "filesize": 1600000, "url": "https://cdn/140", "protocol": "https"},
                {"format_id": "251", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 160.0, "filesize": 1900000, "url": "https://cdn/251", "protocol": "https"},
                {"format_id": "137", "ext": "mp4", "vcodec": "avc1.640028", "acodec": "none", "width": 1920, "height": 1080, "fps": 30, "tbr": 3000.0, "filesize": 30000000, "url": "https://cdn/137", "protocol": "https"},
                {"format_id": "248", "ext": "webm", "vcodec": "vp9", "acodec": "none", "width": 1920, "height": 1080, "fps": 30, "tbr": 2500.0, "filesize": 25000000, "url": "https://cdn/248", "protocol": "https"},
                {"format_id": "18", "ext": "mp4", "vcodec": "avc1.42001E", "acodec": "mp4a.40.2", "width": 640, "height": 360, "fps": 30, "tbr": 500.0, "filesize": 6000000, "url": "https://cdn/18", "protocol": "https"}
            ]
        });
        let parsed = parse_ytdlp_json(&sample.to_string(), false).unwrap();
        assert_eq!(parsed.output.title, "Demo Video 1.5");
        // One row per height (1080p, 360p) + one audio-only row = 3 rows.
        assert_eq!(parsed.output.rows.len(), 3, "{:?}", parsed.output.rows);
        // 1080p prefers H.264 MP4 + M4A (`137+140`) over VP9 WebM, with audio size added!
        let r1080 = &parsed.output.rows[0];
        assert_eq!(r1080.id, "137+140");
        assert_eq!(r1080.height, 1080);
        assert_eq!(r1080.format, "MP4");
        assert_eq!(r1080.size, Some(31_600_000));
        assert!(!r1080.approx);
        // 360p progressive
        assert_eq!(parsed.output.rows[1].id, "18");
        assert_eq!(parsed.output.rows[1].size, Some(6_000_000));
        // Audio-only row
        assert!(parsed.output.rows[2].audio_only);
        assert_eq!(parsed.output.rows[2].id, "140");
        assert_eq!(parsed.output.rows[2].format, "M4A");
    }

    #[test]
    fn leftover_cookie_files_are_deleted_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("rdm-ck-left-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tmp")).unwrap();
        for n in ["ck-1-0.txt", "keep.txt"] {
            std::fs::write(dir.join("tmp").join(n), b"x").unwrap();
        }
        clear_cookie_files(&dir);
        assert!(!dir.join("tmp/ck-1-0.txt").exists() && dir.join("tmp/keep.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_cookie_file_is_created_and_deleted_on_drop() {
        let dir = std::env::temp_dir().join(format!("rdm-ck-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = {
            let ck = TempCookieFile::from_headers(
                &dir,
                "https://www.youtube.com/watch?v=abc",
                &[("Cookie".into(), "SID=123; PREF=tz=UTC".into())],
            )
            .unwrap();
            let txt = std::fs::read_to_string(&ck.path).unwrap();
            assert!(txt.contains("www.youtube.com\tFALSE\t/\tTRUE\t0\tSID\t123"), "{txt}");
            ck.path.clone()
        };
        assert!(!p.exists(), "temp cookie file must be deleted on drop");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
