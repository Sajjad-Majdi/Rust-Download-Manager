use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::checksum::Checksum;
use crate::config::QueueId;

/// Stable id of a download. Survives restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DownloadId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Waiting for a free slot (or, in the `Later` lane, for the schedule).
    Queued,
    /// Connecting or downloading.
    Running,
    Paused,
    /// Downloaded, checking the checksum.
    Verifying,
    Completed,
    Failed,
}

impl Status {
    pub fn is_active(self) -> bool {
        matches!(self, Status::Running | Status::Verifying)
    }
}

/// Which queue a download waits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// Starts as soon as a slot is free.
    #[default]
    Now,
    /// Starts when the schedule opens (or the user starts the Later list).
    Later,
}

/// What to do right after adding a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    /// Start now (waits only if all slots are busy).
    #[default]
    Now,
    /// Put it in the Later list.
    Later,
    /// Add it paused.
    Paused,
}

/// Why a download stopped with an error. The UI picks its fix from this:
/// network trouble gets "Retry", a dead link gets "New link".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No connection, timeouts, dropped connections.
    Network,
    /// The server had a temporary problem (5xx, 429).
    Server,
    /// 403 / 410: the link expired or access was refused.
    LinkExpired,
    /// 404: no such file.
    NotFound,
    /// 401 / 407: the site or proxy wants a login.
    Login,
    /// The disk refused a write (other than full).
    Disk,
    DiskFull,
    /// The file on the server changed while downloading.
    FileChanged,
    /// The finished file does not match the checksum.
    Checksum,
    /// The server sent a web page (a login, an error or a filter page)
    /// instead of the file. Never saved as the file.
    WebPage,
    #[default]
    Other,
}

impl ErrorKind {
    /// Worth trying again by itself later (the network may come back).
    pub fn retryable(self) -> bool {
        matches!(self, ErrorKind::Network | ErrorKind::Server | ErrorKind::FileChanged)
    }

    /// Only a fresh link (or a login) can fix it.
    pub fn needs_new_link(self) -> bool {
        matches!(self, ErrorKind::LinkExpired | ErrorKind::NotFound | ErrorKind::Login | ErrorKind::WebPage)
    }
}

/// A retry that is waiting, for "Try 3 of 8 in 8 s".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryInfo {
    /// This try (1-based).
    pub attempt: u32,
    /// Last try before giving up. 0 = never gives up.
    pub of: u32,
    /// Seconds until the try, 0 = trying now.
    pub in_secs: u64,
    /// The whole download is waiting (engine retry), not one connection.
    pub whole: bool,
}

/// Which network route one download takes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Route {
    /// The proxy from the settings.
    #[default]
    Default,
    /// No proxy for this download.
    Direct,
    /// Its own proxy.
    Proxy { proxy: crate::ProxyConfig },
}

/// Who added a download (shown in the UI, so the user sees what an agent did).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Added by hand in the app.
    #[default]
    User,
    /// Caught from the browser.
    Browser,
    /// The `rdm` command line.
    Cli,
    /// A program or AI agent (through the command line with `--by`).
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub kind: SourceKind,
    /// Name of the agent or program, when it gave one.
    pub by: Option<String>,
}

/// Kind of media item requested from the browser or CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    #[default]
    Direct,
    Hls,
    Dash,
    Page,
}

/// Optional media / stream / dual-file / page details attached to a download.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaSpec {
    pub kind: MediaKind,
    pub video: Option<String>,
    pub audio: Option<String>,
    pub audio_only: bool,
    pub height: Option<u32>,
    pub format: Option<String>,
    pub title: Option<String>,
    /// Inline manifest text (<= 512 KB) when the page had no fetchable URL.
    pub manifest: Option<String>,
    /// Second direct file URL (audio) to download and join with the video URL.
    pub audio_url: Option<String>,
    /// Headers for `audio_url` (sealed on disk; cleared on finish).
    #[serde(default, with = "crate::secret::headers")]
    pub audio_headers: Vec<(String, String)>,
}

/// A request to download something. Also the payload the browser extension sends.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AddRequest {
    pub url: String,
    /// Final URL after redirects (when the browser already followed them).
    pub final_url: Option<String>,
    /// Original URL before redirects (fallback if `final_url` expires).
    pub first_url: Option<String>,
    /// Original request headers before redirects.
    pub first_headers: Vec<(String, String)>,
    /// File name to save as. Detected from the server when empty.
    pub file_name: Option<String>,
    /// Folder to save into. When empty, the folder comes from the file type.
    pub dir: Option<PathBuf>,
    pub referrer: Option<String>,
    /// Extra request headers (cookies, user agent, ...) from the browser.
    pub headers: Vec<(String, String)>,
    /// HTTP method ("GET" or "POST"). Empty means "GET".
    pub method: String,
    /// Raw request body bytes for POST downloads.
    pub body: Option<Vec<u8>>,
    /// Content-Type for POST request body.
    pub content_type: Option<String>,
    /// True when the browser confirmed `Content-Disposition: attachment`.
    pub is_attachment: bool,
    /// Media/stream/dual-file/watch-page instructions.
    pub media: Option<MediaSpec>,
    /// Expected checksum, e.g. `sha256:9f86d0...` or a bare hex digest.
    pub checksum: Option<String>,
    pub start: StartMode,
    /// Target queue when `start == StartMode::Later`. `None` uses `DEFAULT_QUEUE`.
    pub queue: Option<QueueId>,
    /// Connections for this download. Uses the setting when empty.
    pub connections: Option<usize>,
    /// Bytes per second for this download, 0 or empty = no own limit.
    pub speed_limit: Option<u64>,
    /// Network route for this download.
    pub route: Route,
    /// Who adds it.
    pub source: Source,
}

impl AddRequest {
    pub fn new(url: impl Into<String>) -> Self {
        AddRequest { url: url.into(), ..Default::default() }
    }
}

/// A byte range of the file, for drawing the segment strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentView {
    pub start: u64,
    /// Downloaded up to here.
    pub pos: u64,
    pub end: u64,
    /// A connection is working on it right now.
    pub active: bool,
}

/// Snapshot of one download, for the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadInfo {
    pub id: DownloadId,
    pub url: String,
    pub file_name: Option<String>,
    /// Where the finished file is (or will be).
    pub path: Option<PathBuf>,
    pub category: String,
    pub status: Status,
    pub lane: Lane,
    /// The queue it stands in (always `Some` from the engine), whatever its lane is.
    pub queue: Option<QueueId>,
    pub total: Option<u64>,
    pub downloaded: u64,
    /// Bytes per second, smoothed.
    pub speed: f64,
    /// Seconds left, when known.
    pub eta: Option<u64>,
    pub connections: usize,
    pub resumable: bool,
    /// Byte ranges still to download, plus active ones.
    pub segments: Vec<SegmentView>,
    pub error: Option<String>,
    /// What kind of error `error` is.
    pub error_kind: Option<ErrorKind>,
    /// A retry is waiting (a connection or the whole download).
    pub retry: Option<RetryInfo>,
    /// Finished, but the file is no longer where it was saved.
    pub file_missing: bool,
    pub route: Route,
    pub source: Source,
    pub referrer: Option<String>,
    pub checksum: Option<Checksum>,
    /// `Some(true)` once the checksum matched, `Some(false)` on mismatch.
    pub checksum_ok: Option<bool>,
    pub speed_limit: u64,
    pub added_at: i64,
    pub completed_at: Option<i64>,
    /// How long it has been downloading, in milliseconds, without waiting and pauses (0 = not known).
    #[serde(default)]
    pub active_ms: u64,
    /// Every byte is here; the file is being put together and gets its name.
    #[serde(default)]
    pub finishing: bool,
}

impl DownloadInfo {
    pub fn progress(&self) -> Option<f64> {
        self.total.map(|t| if t == 0 { 1.0 } else { self.downloaded as f64 / t as f64 })
    }

    /// Bytes per second over the whole download.
    pub fn average_speed(&self) -> Option<f64> {
        (self.active_ms > 0 && self.downloaded > 0).then(|| self.downloaded as f64 * 1000.0 / self.active_ms as f64)
    }
}

/// Things that happened. The UI re-reads [`crate::Engine::list`] when it gets one.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Added(DownloadId),
    /// Status, name, size or settings of a download changed.
    Changed(DownloadId),
    Removed(DownloadId),
    Completed(DownloadId),
    Failed(DownloadId, String),
    /// Periodic tick while something is downloading (speeds changed).
    Progress,
    SettingsChanged,
    /// A queue ran out (or its window closed). The app performs `action`
    /// (sleep, shut down, exit) if it is not `Nothing`.
    QueueFinished { queue: QueueId, finished: usize, failed: usize, action: crate::LaterEndAction },
    /// A finished file was moved or deleted outside RDM (or came back).
    FilesChecked,
}

/// What [`crate::Engine::inspect`] found out about a link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileProbe {
    pub file_name: String,
    pub size: Option<u64>,
    pub resumable: bool,
    pub category: String,
    /// Folder it would be saved in by default.
    pub folder: PathBuf,
    pub mime: Option<String>,
}
