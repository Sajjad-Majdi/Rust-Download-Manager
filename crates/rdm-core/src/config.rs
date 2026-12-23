use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::category::{Category, default_categories};
use crate::schedule::Schedule;

/// Where RDM keeps its settings and download list
/// (`%LOCALAPPDATA%\RDM` on Windows).
pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("RDM")
}

/// How to reach the internet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProxyConfig {
    /// Use the Windows (or environment) proxy settings.
    #[default]
    System,
    /// Connect directly.
    None,
    /// `http://host:port`, optionally with `user:pass@` (saved sealed).
    Http {
        #[serde(with = "crate::secret::text")]
        url: String,
    },
    /// `socks5://host:port` (or `socks5h://` to resolve names on the proxy).
    Socks5 {
        #[serde(with = "crate::secret::text")]
        url: String,
    },
}

/// App colours. The engine only stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow Windows.
    #[default]
    System,
    Light,
    Dark,
}

/// What happens when the Later list has finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaterEndAction {
    #[default]
    Nothing,
    Sleep,
    Shutdown,
    /// Close RDM.
    Exit,
}

/// Browser download-catching settings synced with the browser extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CatchSettings {
    pub on: bool,
    pub min_size_mb: f64,
    pub types: String,
    pub exclude_sites: String,
    pub ask_each: bool,
}

impl Default for CatchSettings {
    fn default() -> Self {
        CatchSettings {
            on: true,
            min_size_mb: 1.0,
            types: concat!(
                "3gp 7z aac apk appimage arj avi bin bz2 cab deb dmg exe flac flv gz img iso jar lz lzh m4a m4v mkv mov ",
                "mp3 mp4 mpeg mpg msi msix msu ogg ogv opus pdf pkg rar rpm tar tgz vob wav webm wma wmv xz zip zst"
            )
            .to_string(),
            exclude_sites: String::new(),
            ask_each: false,
        }
    }
}

/// Engine settings. Saved as `settings.json` in the data folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Base folder for downloads.
    pub download_dir: PathBuf,
    /// Put files into a sub folder by type (Video, Music, ...).
    pub sort_by_type: bool,
    pub categories: Vec<Category>,
    /// How many downloads run at the same time.
    pub max_concurrent: usize,
    /// Most connections per download. A download starts with a few and adds
    /// more while the speed still rises.
    pub connections: usize,
    /// Never split a part smaller than this (bytes).
    pub min_segment_size: u64,
    /// Total speed limit in bytes per second. 0 = unlimited.
    pub speed_limit: u64,
    /// Tries per connection before giving up on a network error.
    pub max_retries: u32,
    /// First wait between tries (doubles each time, up to 30 s).
    pub retry_delay_ms: u64,
    pub proxy: ProxyConfig,
    pub user_agent: String,
    pub schedule: Schedule,
    /// Continue downloads that were running when the app closed.
    pub resume_on_start: bool,
    /// Seconds without data (or without an answer) before a connection is
    /// dropped and retried.
    pub read_timeout_secs: u64,
    /// Try failed downloads again by themselves when the error may pass
    /// (network down, server busy).
    pub auto_retry: bool,
    /// How many times. 0 = never give up.
    pub auto_retry_max: u32,
    /// Keep the PC from sleeping while something downloads.
    pub keep_awake: bool,
    pub later_end_action: LaterEndAction,
    pub theme: Theme,
    /// App language code ("en", "fa"). The engine only stores it.
    pub language: String,
    /// Seconds between durable progress saves (a crash loses at most this
    /// much). Also after every 256 MB.
    pub checkpoint_secs: u64,
    /// With a proxy set: try each site directly first, and use the proxy
    /// only for sites that are filtered (remembered per site).
    pub smart_route: bool,
    /// Browser download-catching settings (source of truth for the extension).
    pub catch: CatchSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            download_dir: dirs::download_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                .unwrap_or_else(|| PathBuf::from("Downloads")),
            sort_by_type: true,
            categories: default_categories(),
            max_concurrent: 3,
            connections: 16,
            min_segment_size: 1024 * 1024,
            speed_limit: 0,
            max_retries: 8,
            retry_delay_ms: 1000,
            proxy: ProxyConfig::System,
            user_agent: concat!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 ",
                "(KHTML, like Gecko) Chrome/131.0 Safari/537.36 RDM/",
                env!("CARGO_PKG_VERSION")
            )
            .to_string(),
            schedule: Schedule::default(),
            resume_on_start: true,
            read_timeout_secs: 30,
            auto_retry: true,
            auto_retry_max: 30,
            keep_awake: true,
            later_end_action: LaterEndAction::Nothing,
            theme: Theme::System,
            language: String::new(),
            checkpoint_secs: 15,
            smart_route: true,
            catch: CatchSettings::default(),
        }
    }
}

impl Settings {
    pub(crate) fn normalized(mut self) -> Self {
        self.max_concurrent = self.max_concurrent.clamp(1, 32);
        self.connections = self.connections.clamp(1, 32);
        self.min_segment_size = self.min_segment_size.max(64 * 1024);
        self.read_timeout_secs = self.read_timeout_secs.clamp(5, 600);
        self.checkpoint_secs = self.checkpoint_secs.clamp(1, 300);
        if !self.catch.min_size_mb.is_finite() || self.catch.min_size_mb < 0.0 {
            self.catch.min_size_mb = 1.0;
        } else if self.catch.min_size_mb > 100_000.0 {
            self.catch.min_size_mb = 100_000.0;
        }
        self
    }
}
