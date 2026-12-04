use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::checksum::Checksum;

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

/// A request to download something. Also the payload the browser extension sends.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AddRequest {
    pub url: String,
    /// File name to save as. Detected from the server when empty.
    pub file_name: Option<String>,
    /// Folder to save into. When empty, the folder comes from the file type.
    pub dir: Option<PathBuf>,
    pub referrer: Option<String>,
    /// Extra request headers (cookies, user agent, ...) from the browser.
    pub headers: Vec<(String, String)>,
    /// Expected checksum, e.g. `sha256:9f86d0...` or a bare hex digest.
    pub checksum: Option<String>,
    pub start: StartMode,
    /// Connections for this download. Uses the setting when empty.
    pub connections: Option<usize>,
    /// Bytes per second for this download, 0 or empty = no own limit.
    pub speed_limit: Option<u64>,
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
    pub checksum: Option<Checksum>,
    /// `Some(true)` once the checksum matched, `Some(false)` on mismatch.
    pub checksum_ok: Option<bool>,
    pub speed_limit: u64,
    pub added_at: i64,
    pub completed_at: Option<i64>,
}

impl DownloadInfo {
    pub fn progress(&self) -> Option<f64> {
        self.total.map(|t| if t == 0 { 1.0 } else { self.downloaded as f64 / t as f64 })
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
