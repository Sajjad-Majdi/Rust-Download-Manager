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
    /// `http://host:port`, optionally with `user:pass@`.
    Http { url: String },
    /// `socks5://host:port` (or `socks5h://` to resolve names on the proxy).
    Socks5 { url: String },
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
    /// Connections per download.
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
    /// Seconds without data before a connection is dropped and retried.
    pub read_timeout_secs: u64,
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
            connections: 8,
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
        }
    }
}

impl Settings {
    pub(crate) fn normalized(mut self) -> Self {
        self.max_concurrent = self.max_concurrent.clamp(1, 32);
        self.connections = self.connections.clamp(1, 32);
        self.min_segment_size = self.min_segment_size.max(64 * 1024);
        self.read_timeout_secs = self.read_timeout_secs.clamp(5, 600);
        self
    }
}
