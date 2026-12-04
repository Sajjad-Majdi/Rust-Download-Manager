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
mod download;
mod engine;
mod filename;
mod http;
mod limiter;
mod schedule;
mod store;
mod types;

pub use category::{Category, category_for, default_categories};
pub use checksum::{Checksum, ChecksumKind, compute_file_checksum};
pub use config::{ProxyConfig, Settings, default_data_dir};
pub use engine::Engine;
pub use filename::sanitize_file_name;
pub use limiter::RateLimiter;
pub use schedule::{Schedule, Weekday};
pub use types::{
    AddRequest, DownloadId, DownloadInfo, Event, FileProbe, Lane, SegmentView, StartMode, Status,
};

/// Errors returned by the engine API.
#[derive(Debug)]
pub enum Error {
    NotFound(DownloadId),
    InvalidUrl(String),
    InvalidChecksum(String),
    Io(std::io::Error),
    Http(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotFound(id) => write!(f, "download {} not found", id.0),
            Error::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Error::InvalidChecksum(c) => write!(f, "invalid checksum: {c}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Http(e) => write!(f, "{e}"),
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
