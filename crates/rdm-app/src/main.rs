//! RDM: a fast, small download manager.

// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod app;
mod fmt;
mod ipc;
mod os;
mod prefs;
#[cfg(feature = "screenshots")]
mod screenshot;
mod view;

use std::time::Duration;

use rdm_ipc::{Item, Request};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(feature = "screenshots")]
    if args.first().is_some_and(|a| a == "--screenshots") {
        screenshot::run(args.get(1).map(std::path::PathBuf::from));
        return;
    }

    // Used by the installer.
    match args.first().map(String::as_str) {
        Some("--register") => {
            os::register_browser_host(&rdm_core::default_data_dir());
            return;
        }
        Some("--unregister") => {
            os::unregister_browser_host();
            os::set_autostart(false);
            return;
        }
        Some("--quit") => {
            // Ask a running RDM to save and exit, and wait until it has.
            if rdm_ipc::send(&Request::Quit, Duration::from_secs(5)).is_ok() {
                let until = std::time::Instant::now() + Duration::from_secs(10);
                while std::time::Instant::now() < until
                    && rdm_ipc::send(&Request::Ping, Duration::from_millis(500)).is_ok()
                {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            return;
        }
        _ => {}
    }

    let background = args.iter().any(|a| a == "--background");
    let urls: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).cloned().collect();
    let hello = if !urls.is_empty() {
        Request::Add { items: urls.iter().map(|u| Item { url: u.clone(), ..Default::default() }).collect(), ask: true }
    } else if background {
        Request::Ping
    } else {
        Request::Show
    };

    // One RDM per user: if it is already running, hand over and leave.
    if rdm_ipc::send(&hello, Duration::from_secs(3)).is_ok() {
        return;
    }

    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("rdm").enable_all().build()
    {
        Ok(rt) => rt,
        Err(e) => return os::error_box(&format!("RDM could not start: {e}")),
    };
    let _enter = rt.enter();

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    if ipc::serve(tx).is_err() && rdm_ipc::send(&hello, Duration::from_secs(5)).is_ok() {
        // Another copy started at the same moment and won.
        return;
    }

    let data_dir = rdm_core::default_data_dir();
    let engine = match rdm_core::Engine::start(&data_dir) {
        Ok(e) => e,
        Err(e) => return os::error_box(&format!("RDM could not open its data folder ({}): {e}", data_dir.display())),
    };

    if let Err(e) = app::run(engine.clone(), rt.handle().clone(), data_dir, rx, background, urls) {
        os::error_box(&format!("RDM could not open its window: {e}"));
    }

    // Save progress so unfinished downloads continue next time.
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(5), engine.shutdown()).await;
    });
}
