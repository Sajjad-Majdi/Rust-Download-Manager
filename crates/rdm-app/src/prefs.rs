//! App-only preferences (`app.json` in the data folder). The engine keeps its own settings, including the theme and
//! the language, so the command line sees the same ones.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// Accent key (theme::ACCENTS).
    pub accent: String,
    pub autostart: bool,
    /// The close button hides the window to the tray (else it quits).
    pub keep_in_tray: bool,
    /// The one-time "RDM keeps running in the tray" notice was shown.
    pub tray_noted: bool,
    pub notify_finished: bool,
    pub notify_failed: bool,
    pub notify_later: bool,
    /// A small window tells that a browser download was taken.
    pub notify_caught: bool,
    /// Older versions kept "ask before each download" here; `App::new` moves it to the engine's settings.
    pub ask_each: bool,
    /// Finished page order: newest, type, size, name.
    pub sort: String,
    /// The side bar shows names (else icons only).
    pub nav_open: bool,
    /// The queue whose tab is open.
    pub queue: u32,
    /// A queue is shown in sections (downloading, paused, later). Off: one list where every row keeps its place.
    pub sections: bool,
    /// Queues whose finished ones are folded away.
    pub done_folded: Vec<u32>,
    /// Window place in DIPs, and maximized.
    pub window: Option<(i32, i32, i32, i32, bool)>,
    /// Last time the browser handed something over (unix seconds).
    pub browser_seen: i64,
    /// Folders chosen in the Add card, newest first.
    pub recent_dirs: Vec<PathBuf>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            accent: "turquoise".into(),
            autostart: false,
            keep_in_tray: true,
            tray_noted: false,
            notify_finished: true,
            notify_failed: true,
            notify_later: true,
            notify_caught: true,
            ask_each: false,
            sort: "newest".into(),
            nav_open: true,
            queue: rdm_core::DEFAULT_QUEUE,
            sections: false,
            done_folded: vec![],
            window: None,
            browser_seen: 0,
            recent_dirs: vec![],
        }
    }
}

fn path(dir: &Path) -> PathBuf {
    dir.join("app.json")
}

impl Prefs {
    pub fn load(dir: &Path) -> Prefs {
        std::fs::read(path(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Saves next to the engine's files (written to a side file first, so a crash never leaves half a file).
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let b = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = dir.join("app.json.tmp");
        std::fs::write(&tmp, b)?;
        std::fs::rename(tmp, path(dir))
    }

    pub fn remember_dir(&mut self, d: &Path) {
        self.recent_dirs.retain(|x| x != d);
        self.recent_dirs.insert(0, d.to_path_buf());
        self.recent_dirs.truncate(5);
    }
}

/// The user's Windows display language is Persian.
pub fn system_is_persian() -> bool {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        // SAFETY: no arguments, returns a LANGID. 0x29 is the primary id of Persian.
        return unsafe { GetUserDefaultUILanguage() } & 0x3ff == 0x29;
    }
    #[allow(unreachable_code)]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_with_defaults_for_missing_keys() {
        let dir = std::env::temp_dir().join(format!("rdm-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = Prefs { accent: "rose".into(), ..Default::default() };
        p.remember_dir(Path::new("C:/a"));
        p.remember_dir(Path::new("C:/b"));
        p.remember_dir(Path::new("C:/a"));
        p.save(&dir).unwrap();
        let q = Prefs::load(&dir);
        assert_eq!(q, p);
        assert_eq!(q.recent_dirs, vec![PathBuf::from("C:/a"), PathBuf::from("C:/b")]);
        std::fs::write(dir.join("app.json"), br#"{"accent":"moss"}"#).unwrap();
        let r = Prefs::load(&dir);
        assert_eq!(r.accent, "moss");
        assert!(r.keep_in_tray && r.notify_finished);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
