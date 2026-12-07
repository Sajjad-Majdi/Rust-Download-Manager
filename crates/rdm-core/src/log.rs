//! A small log file (`engine.log` in the data folder), so a user problem can
//! be diagnosed. One line per event, no secrets (no headers, no cookies).
//! At 1 MB it moves to `engine.old.log` and starts again.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX: u64 = 1024 * 1024;

#[derive(Debug)]
pub(crate) struct Log {
    path: PathBuf,
    file: Mutex<Option<(File, u64)>>,
}

impl Log {
    pub fn new(dir: &std::path::Path) -> Log {
        Log { path: dir.join("engine.log"), file: Mutex::new(None) }
    }

    pub fn write(&self, line: impl AsRef<str>) {
        let mut g = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_none_or(|(_, n)| *n > MAX) {
            if g.is_some() {
                *g = None;
                let _ = std::fs::rename(&self.path, self.path.with_file_name("engine.old.log"));
            }
            let f = OpenOptions::new().create(true).append(true).open(&self.path);
            *g = f.ok().map(|f| {
                let n = f.metadata().map(|m| m.len()).unwrap_or(0);
                (f, n)
            });
        }
        if let Some((f, n)) = g.as_mut() {
            let text = format!("{} {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), line.as_ref());
            if f.write_all(text.as_bytes()).is_ok() {
                *n += text.len() as u64;
            }
        }
    }
}

/// A link without its query string and login, safe for the log.
pub(crate) fn short_url(u: &str) -> String {
    match reqwest::Url::parse(u) {
        Ok(p) => format!("{}://{}{}", p.scheme(), p.host_str().unwrap_or(""), p.path()),
        Err(_) => "(bad link)".into(),
    }
}
