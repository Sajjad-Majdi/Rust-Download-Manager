//! RDM's desktop app: Win32 + Direct2D, drawn by hand, every element animated.

pub mod anim;
pub mod api;
pub mod app;
pub mod backend;
pub mod card;
pub mod dnd;
pub mod fake;
pub mod field;
pub mod fmt;
pub mod gfx;
pub mod i18n;
pub mod input;
pub mod marks;
pub mod model;
pub mod os;
pub mod over;
pub mod prefs;
pub mod settings_view;
#[cfg(windows)]
pub mod sigcheck;
pub mod theme;
pub mod tray_view;
pub mod trayicon;
pub mod ui;
pub mod update;
pub mod view;
pub mod win;
pub mod winsys;
