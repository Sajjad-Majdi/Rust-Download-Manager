//! The border between the screens and the rest: the engine is reached through `Backend`, the system (files, clipboard,
//! dialogs) through `Sys`, so tests and the pictures tool can drive the same screens with fakes (fake.rs).

use std::path::{Path, PathBuf};

use rdm_core::{AddRequest, DownloadId, DownloadInfo, Lane, ProxyConfig, Queue, QueueId, QueueState, Settings};

/// The engine, as the UI uses it.
pub trait Backend {
    fn list(&self) -> Vec<DownloadInfo>;
    fn settings(&self) -> Settings;
    fn queues(&self) -> Vec<QueueState>;
    fn add_queue(&self, name: &str) -> Result<QueueId, String>;
    fn update_queue(&self, q: Queue) -> Result<(), String>;
    /// Its downloads go to the main queue.
    fn remove_queue(&self, id: QueueId) -> Result<(), String>;
    fn update_settings(&self, s: Settings) -> Result<(), String>;
    fn pause(&self, id: DownloadId) -> Result<(), String>;
    fn resume(&self, id: DownloadId) -> Result<(), String>;
    fn start_now(&self, id: DownloadId) -> Result<(), String>;
    fn pause_all(&self);
    fn resume_all(&self);
    fn remove(&self, id: DownloadId, delete_file: bool) -> Result<(), String>;
    fn undo_remove(&self, id: DownloadId) -> Result<(), String>;
    fn set_queue(&self, id: DownloadId, queue: QueueId) -> Result<(), String>;
    /// Now: when its queue has a free slot. Later: when its queue is started.
    fn set_lane(&self, id: DownloadId, lane: Lane) -> Result<(), String>;
    fn move_to(&self, id: DownloadId, index: usize) -> Result<(), String>;
    fn rename(&self, id: DownloadId, name: &str) -> Result<(), String>;
    /// Move a stopped download to another folder (runs off the UI thread; errors return via `Letter::Moved`).
    fn move_to_folder(&self, id: DownloadId, dir: PathBuf);
    fn set_link(&self, id: DownloadId, url: &str) -> Result<(), String>;
    fn set_speed_limit(&self, id: DownloadId, bps: u64) -> Result<(), String>;
    fn set_global_limit(&self, bps: u64) -> Result<(), String>;
    fn start_queue(&self, id: QueueId);
    fn stop_queue(&self, id: QueueId);
    fn verify(&self, id: DownloadId, checksum: &str) -> Result<(), String>;
    fn add(&self, req: AddRequest) -> Result<DownloadId, String>;
    fn find_duplicates(&self, url: &str, name: Option<&str>) -> Vec<DownloadInfo>;
    /// Ask the server about a link; the answer comes back through a `Letter` (backend.rs).
    fn probe(&self, req: AddRequest, tag: u64);
    /// Reach a known page through `proxy`; the answer comes back through a `Letter` (backend.rs).
    fn test_proxy(&self, proxy: ProxyConfig, tag: u64);
    /// Ask for a newer version; the answer comes back through a `Letter`.
    fn check_update(&self);
    /// Download that version and start its setup; progress and errors come back through a `Letter`.
    fn get_update(&self, offer: crate::update::Offer);
    fn log_path(&self) -> PathBuf;
    fn check_files(&self);
}

/// What the app asks of the system.
pub trait Sys {
    fn open(&self, path: &Path);
    fn show_in_folder(&self, path: &Path);
    fn open_url(&self, url: &str);
    fn clipboard(&self) -> Option<String>;
    fn set_clipboard(&self, text: &str);
    fn pick_folder(&self, start: &Path) -> Option<PathBuf>;
    fn set_autostart(&self, on: bool);
    fn free_space(&self, dir: &Path) -> Option<u64>;
    fn bridge_state(&self) -> [bool; 2];
    fn register_bridge(&self) -> bool;
    fn extension_dir(&self) -> Option<PathBuf>;
    /// The command line tool that was installed with the app.
    fn cli_path(&self) -> Option<PathBuf>;
    fn system_dark(&self) -> bool;
}
