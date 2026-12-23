//! RDM: a fast, small download manager.
//!
//! RDM.exe [links...]   open the window (links: a small window with the add form)
//!         --background start in the tray with no window (Windows sign-in, the CLI, the browser bridge)
//!         --register / --unregister   browser bridge entries (the installer)
//!         --quit       ask a running RDM to save and exit
//! Env: RDM_DATA (data folder), RDM_PIPE (pipe name) - tests use both. Test-only: RDM_NO_TRAY, RDM_TEST_ANSWER,
//! RDM_TEST_POWER_LOG, RDM_TEST_NO_CLIPBOARD.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rdm_app::app::App;
use rdm_app::backend::{AppHost, EngineBackend, Mail};
use rdm_app::os;
use rdm_ipc::{Item, Request};

fn data_dir() -> std::path::PathBuf {
    std::env::var_os("RDM_DATA").map(std::path::PathBuf::from).unwrap_or_else(rdm_core::default_data_dir)
}

/// Is an RDM listening, and is it the app (not the windowless `rdm daemon`)?
fn who_listens() -> Option<bool> {
    let r = rdm_ipc::send(&Request::Ping, Duration::from_millis(1500)).ok()?;
    r.ok.then(|| r.data.as_ref().and_then(|d| d.get("app")).and_then(|v| v.as_bool()).unwrap_or(false))
}

fn wait_gone(secs: u64) {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until && rdm_ipc::send(&Request::Ping, Duration::from_millis(500)).is_ok() {
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--register") => {
            if !os::register_browser_host(&data_dir()) {
                std::process::exit(1);
            }
            return;
        }
        Some("--unregister") => {
            os::unregister_browser_host();
            os::set_autostart(false);
            return;
        }
        Some("--quit") => {
            if rdm_ipc::send(&Request::Quit, Duration::from_secs(5)).is_ok() {
                wait_gone(10);
            }
            return;
        }
        _ => {}
    }
    let background = args.iter().any(|a| a == "--background");
    let urls: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).cloned().collect();
    let hello = if !urls.is_empty() {
        Request::Add { items: urls.iter().map(|u| Item { url: u.clone(), ..Default::default() }).collect(), ask: true, options: Default::default(), source: rdm_ipc::Source::User, by: None }
    } else if background {
        Request::Ping
    } else {
        Request::Show
    };

    // One RDM per user. The app hands over and leaves; the CLI's windowless daemon is asked to quit, so the app
    // owns the engine and its lock.
    match who_listens() {
        Some(true) => {
            let _ = rdm_ipc::send(&hello, Duration::from_secs(5));
            return;
        }
        Some(false) => {
            let _ = rdm_ipc::send(&Request::Quit, Duration::from_secs(5));
            wait_gone(12);
        }
        None => {}
    }

    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("rdm").enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return os::error_box(&format!("RDM could not start: {e}")),
    };
    let _enter = rt.enter();
    let data = data_dir();
    // the daemon may still be letting go of the data folder
    let started = Instant::now();
    let engine = loop {
        match rdm_core::Engine::start(&data) {
            Ok(e) => break e,
            Err(rdm_core::Error::Locked(_)) if started.elapsed() < Duration::from_secs(8) => {
                // another copy started at the same moment and won
                if who_listens() == Some(true) {
                    let _ = rdm_ipc::send(&hello, Duration::from_secs(5));
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(rdm_core::Error::Locked(_)) if background => return,
            Err(e) => return os::error_box(&format!("RDM could not open its data folder ({}): {e}", data.display())),
        }
    };

    let mail = Mail { q: Arc::new(Mutex::new(vec![])), wake: Arc::new(rdm_app::win::wake_ui) };
    let host: Arc<dyn rdm_control::Host> = Arc::new(AppHost { mail: mail.clone() });
    let endpoint = rdm_ipc::endpoint();
    // the pipe: the CLI, the browser bridge and agents act on this engine
    let bound = {
        let _guard = rt.enter();
        rdm_ipc::server::serve(&endpoint, rdm_ipc::server::Limits::default())
    };
    match bound {
        Ok(mut calls) => {
            let engine = engine.clone();
            rt.spawn(async move {
                while let Some(call) = calls.recv().await {
                    let (engine, host) = (engine.clone(), host.clone());
                    tokio::spawn(async move { rdm_control::answer(&engine, &host, call).await });
                }
            });
        }
        Err(_) => {
            if rdm_ipc::send(&hello, Duration::from_secs(5)).is_ok() {
                // another copy started at the same moment and won
                rt.block_on(async {
                    let _ = tokio::time::timeout(Duration::from_secs(5), engine.shutdown()).await;
                });
                return;
            }
        }
    }
    rdm_app::backend::pump_events(&engine, rt.handle(), mail.clone());

    // the browser bridge's entries point at this install (never from a test copy with its own data folder)
    if std::env::var_os("RDM_DATA").is_none() {
        os::repair_browser_host(&data);
        rdm_app::backend::watch_updates(&engine, rt.handle(), mail.clone());
    }
    let be = EngineBackend { engine: engine.clone(), rt: rt.handle().clone(), mail: mail.clone() };
    let sys = rdm_app::winsys::WinSys { data_dir: data.clone() };
    let mut app = App::new(Box::new(be), Box::new(sys), data.clone());
    if !urls.is_empty() {
        app.open_ask_local(urls);
    }
    let start = rdm_app::win::Start { app, mail, background: background && std::env::var_os("RDM_SHOW").is_none() };
    let opened_asks: Vec<u64> = start.app.asks.iter().map(|a| a.id).collect();
    let r = rdm_app::win::run_with(start, opened_asks);
    if let Err(e) = r {
        os::error_box(&format!("RDM could not open its window: {e}"));
    }
    // save progress so unfinished downloads continue next time
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(8), engine.shutdown()).await;
    });
}
