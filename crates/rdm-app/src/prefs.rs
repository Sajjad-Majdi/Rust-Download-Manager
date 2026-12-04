//! App-only preferences (the engine keeps its own settings).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// "en" or "fa". Empty: guess from the system.
    pub language: String,
    pub theme: ThemeMode,
    pub autostart: bool,
    pub keep_in_tray: bool,
    pub show_on_browser_add: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            language: String::new(),
            theme: ThemeMode::System,
            autostart: false,
            keep_in_tray: true,
            show_on_browser_add: true,
        }
    }
}

fn path(dir: &Path) -> PathBuf {
    dir.join("app.json")
}

impl Prefs {
    pub fn load(dir: &Path) -> Prefs {
        let mut p: Prefs =
            std::fs::read(path(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if p.language.is_empty() {
            p.language = if system_is_persian() { "fa".into() } else { "en".into() };
        }
        p
    }

    pub fn save(&self, dir: &Path) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(path(dir), b);
        }
    }
}

fn system_is_persian() -> bool {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            return v.starts_with("fa");
        }
    }
    #[cfg(windows)]
    {
        // GetUserDefaultUILanguage: 0x29 is the primary id of Persian.
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        // SAFETY: no arguments, returns a LANGID.
        return unsafe { GetUserDefaultUILanguage() } & 0x3ff == 0x29;
    }
    #[allow(unreachable_code)]
    false
}
