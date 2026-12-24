//! RDM download engine.
//!
//! Everything the app needs to download files: multi-connection segmented
//! downloads with dynamic splitting, pause/resume that survives a restart,
//! retries, a queue, speed limits, a schedule, proxies, sorting into folders
//! by file type and checksum checks. The UI and the browser bridge only talk
//! to [`Engine`].

mod category;
mod checksum;
mod config;
mod dash;
mod download;
mod engine;
mod filename;
mod hls;
mod http;
mod limiter;
mod log;
mod mp4;
mod mux;
mod schedule;
mod secret;
pub mod site;
mod store;
mod sys;
mod ts_mp4;
mod types;
mod webm;

pub use category::{Category, category_for, default_categories, parse_extensions};
pub use checksum::{Checksum, ChecksumKind, compute_file_checksum};
pub use config::{
    CatchSettings, DEFAULT_QUEUE, LaterEndAction, ProxyConfig, Queue, QueueId, QueueState, Settings, Theme,
    default_data_dir,
};
pub use download::DetailedProbe;
pub use engine::Engine;
pub use filename::sanitize_file_name;
pub use limiter::RateLimiter;
pub use log::short_url;
pub use schedule::{Schedule, Weekday};
pub use sys::{power_off, sleep_now};
pub use types::{
    AddRequest, DownloadId, DownloadInfo, ErrorKind, Event, FileProbe, Lane, MediaKind, MediaSpec, RetryInfo, Route,
    SegmentView, Source, SourceKind, StartMode, Status,
};

/// Test helpers (not part of the API).
#[doc(hidden)]
pub mod testing {
    /// AES-128-CBC with PKCS#7, for building encrypted HLS test streams.
    #[cfg(windows)]
    pub fn aes128_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], pt: &[u8]) -> Vec<u8> {
        crate::hls::encrypt(key, iv, pt)
    }
    /// MP4 box builders for DASH test streams.
    pub use crate::mp4::build as mp4;
    /// A joined MP4's structure, e.g. `ftyp moov[trak1][trak2]... moof(1,t1) mdat`.
    pub fn mp4_describe(d: &[u8]) -> Result<String, String> {
        crate::mp4::describe(d)
    }
}

/// Errors returned by the engine API.
#[derive(Debug)]
pub enum Error {
    NotFound(DownloadId),
    InvalidUrl(String),
    InvalidChecksum(String),
    Io(std::io::Error),
    Http(String),
    /// Another RDM process already uses this data folder.
    Locked(std::path::PathBuf),
    /// The saved list could not be read; nothing was changed on disk.
    StateUnreadable(String),
    /// A file operation on a finished download failed.
    File(String),
    /// A queue operation failed (invalid name, duplicate, unknown or protected queue).
    Queue(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotFound(id) => write!(f, "download {} not found", id.0),
            Error::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Error::InvalidChecksum(c) => write!(f, "invalid checksum: {c}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Http(e) => write!(f, "{e}"),
            Error::Locked(p) => write!(f, "another RDM is already using {}", p.display()),
            Error::StateUnreadable(e) => write!(f, "can't read the download list: {e}"),
            Error::File(e) => write!(f, "{e}"),
            Error::Queue(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
