//! The real engine behind `api::Backend`, and the app's `rdm_control::Host` (show, quit, ask) for the pipe server.
//! Answers that take time (probes, proxy tests, questions for the user) cross to the UI thread through `Mail`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rdm_core::{AddRequest, DownloadId, DownloadInfo, Engine, FileProbe, Lane, ProxyConfig, Queue, QueueId, QueueState, Route, Settings};

use crate::api::Backend;
use crate::update;

/// Things for the UI thread; `wake` posts a message to the main window.
pub enum Letter {
    Probe(u64, Result<FileProbe, String>),
    ProxyTest(u64, Result<u64, String>),
    Moved(Result<(), String>),
    Update(crate::update::State),
    Ask(rdm_control::Ask, tokio::sync::oneshot::Sender<rdm_control::Answer>),
    Show,
    Quit,
    Event(rdm_core::Event),
}

#[derive(Clone)]
pub struct Mail {
    pub q: Arc<Mutex<Vec<Letter>>>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl Mail {
    pub fn send(&self, l: Letter) {
        if let Ok(mut q) = self.q.lock() {
            q.push(l);
        }
        (self.wake)();
    }
    pub fn take(&self) -> Vec<Letter> {
        self.q.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
    }
}

pub struct EngineBackend {
    pub engine: Engine,
    pub rt: tokio::runtime::Handle,
    pub mail: Mail,
}

fn e2s(e: rdm_core::Error) -> String {
    e.to_string()
}

impl Backend for EngineBackend {
    fn list(&self) -> Vec<DownloadInfo> {
        self.engine.list()
    }
    fn settings(&self) -> Settings {
        self.engine.settings()
    }
    fn queues(&self) -> Vec<QueueState> {
        self.engine.queues()
    }
    fn add_queue(&self, name: &str) -> Result<QueueId, String> {
        self.engine.add_queue(name).map_err(e2s)
    }
    fn update_queue(&self, q: Queue) -> Result<(), String> {
        self.engine.update_queue(q).map_err(e2s)
    }
    fn remove_queue(&self, id: QueueId) -> Result<(), String> {
        self.engine.remove_queue(id).map_err(e2s)
    }
    fn update_settings(&self, s: Settings) -> Result<(), String> {
        self.engine.update_settings(s).map_err(e2s)
    }
    fn pause(&self, id: DownloadId) -> Result<(), String> {
        self.engine.pause(id).map_err(e2s)
    }
    fn resume(&self, id: DownloadId) -> Result<(), String> {
        self.engine.resume(id).map_err(e2s)
    }
    fn start_now(&self, id: DownloadId) -> Result<(), String> {
        self.engine.start_now(id).map_err(e2s)
    }
    fn pause_all(&self) {
        self.engine.pause_all()
    }
    fn remove(&self, id: DownloadId, delete_file: bool) -> Result<(), String> {
        self.engine.remove(id, delete_file).map_err(e2s)
    }
    fn undo_remove(&self, id: DownloadId) -> Result<(), String> {
        self.engine.undo_remove(id).map_err(e2s)
    }
    fn set_queue(&self, id: DownloadId, queue: QueueId) -> Result<(), String> {
        self.engine.set_queue(id, Some(queue)).map_err(e2s)
    }
    fn set_lane(&self, id: DownloadId, lane: Lane) -> Result<(), String> {
        self.engine.set_lane(id, lane).map_err(e2s)
    }
    fn move_to(&self, id: DownloadId, index: usize) -> Result<(), String> {
        self.engine.move_to(id, index).map_err(e2s)
    }
    fn rename(&self, id: DownloadId, name: &str) -> Result<(), String> {
        self.engine.rename(id, name).map_err(e2s)
    }
    fn move_to_folder(&self, id: DownloadId, dir: PathBuf) {
        let (engine, mail) = (self.engine.clone(), self.mail.clone());
        self.rt.spawn_blocking(move || {
            let r = engine.move_to_folder(id, dir).map_err(e2s);
            mail.send(Letter::Moved(r));
        });
    }
    fn set_link(&self, id: DownloadId, url: &str) -> Result<(), String> {
        self.engine.set_url(id, url).map_err(e2s)
    }
    fn set_speed_limit(&self, id: DownloadId, bps: u64) -> Result<(), String> {
        self.engine.set_speed_limit(id, bps).map_err(e2s)
    }
    fn set_global_limit(&self, bps: u64) -> Result<(), String> {
        self.engine.set_global_speed_limit(bps).map_err(e2s)
    }
    fn start_queue(&self, id: QueueId) {
        self.engine.start_queue(id)
    }
    fn stop_queue(&self, id: QueueId) {
        self.engine.stop_queue(id)
    }
    fn verify(&self, id: DownloadId, checksum: &str) -> Result<(), String> {
        self.engine.verify(id, checksum).map_err(e2s)
    }
    fn add(&self, req: AddRequest) -> Result<DownloadId, String> {
        self.engine.add(req).map_err(e2s)
    }
    fn find_duplicates(&self, url: &str, name: Option<&str>) -> Vec<DownloadInfo> {
        self.engine.find_duplicates(url, name)
    }
    fn probe(&self, req: AddRequest, tag: u64) {
        let (engine, mail) = (self.engine.clone(), self.mail.clone());
        self.rt.spawn(async move {
            let r = tokio::time::timeout(std::time::Duration::from_secs(40), engine.inspect(&req)).await;
            let r = match r {
                Ok(Ok(p)) => Ok(p),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("no answer".into()),
            };
            mail.send(Letter::Probe(tag, r));
        });
    }
    fn test_proxy(&self, proxy: ProxyConfig, tag: u64) {
        let (engine, mail) = (self.engine.clone(), self.mail.clone());
        self.rt.spawn(async move {
            // a small file that answers everywhere a proxy works (Google is blocked without one in Iran)
            let route = match proxy {
                ProxyConfig::System => Route::Default,
                ProxyConfig::None => Route::Direct,
                p => Route::Proxy { proxy: p },
            };
            let req = AddRequest { route, ..AddRequest::new("https://www.google.com/favicon.ico") };
            let t0 = std::time::Instant::now();
            let r = tokio::time::timeout(std::time::Duration::from_secs(12), engine.inspect(&req)).await;
            let r = match r {
                Ok(Ok(_)) => Ok(t0.elapsed().as_millis() as u64),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("timeout".into()),
            };
            mail.send(Letter::ProxyTest(tag, r));
        });
    }
    fn check_update(&self) {
        let (engine, mail) = (self.engine.clone(), self.mail.clone());
        self.rt.spawn(async move {
            mail.send(Letter::Update(match update::check(&engine).await {
                Ok(Some(o)) => update::State::Ready(o),
                Ok(None) => update::State::Newest,
                Err(e) if e == update::UNVERIFIED => update::State::Unverified,
                Err(_) => update::State::CheckFailed,
            }));
        });
    }
    fn get_update(&self, o: update::Offer) {
        let (engine, mail) = (self.engine.clone(), self.mail.clone());
        self.rt.spawn(async move {
            let last = std::sync::atomic::AtomicU32::new(0);
            let r = update::download(&engine, &o, |p| {
                // a step of one percent is enough for the eye
                let n = (p * 100.0) as u32;
                if last.swap(n, std::sync::atomic::Ordering::Relaxed) != n {
                    mail.send(Letter::Update(update::State::Getting(o.clone(), p)));
                }
            })
            .await;
            mail.send(Letter::Update(match r.and_then(|setup| update::install(&setup, &o)) {
                Ok(()) => update::State::Installing(o),
                Err(_) => update::State::GetFailed(o),
            }));
        });
    }
    fn log_path(&self) -> PathBuf {
        self.engine.log_path()
    }
    fn check_files(&self) {
        self.engine.check_files()
    }
}

/// The app's side of the pipe server: everything goes to the UI thread.
pub struct AppHost {
    pub mail: Mail,
}

impl rdm_control::Host for AppHost {
    fn show(&self) {
        self.mail.send(Letter::Show);
    }
    fn quit(&self) {
        self.mail.send(Letter::Quit);
    }
    fn ask(&self, ask: rdm_control::Ask) -> Option<rdm_control::AskAnswer> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.mail.send(Letter::Ask(ask, tx));
        Some(rx)
    }
    /// The engine's own setting (`catch.ask_each`) decides.
    fn confirm_offers(&self) -> bool {
        false
    }
    fn is_app(&self) -> bool {
        true
    }
    fn accent(&self) -> Option<&'static str> {
        Some(crate::theme::accent_now())
    }
}

/// Forwards engine events to the UI thread (progress ticks only as a wake-up).
pub fn pump_events(engine: &Engine, rt: &tokio::runtime::Handle, mail: Mail) {
    let mut rx = engine.subscribe();
    rt.spawn(async move {
        loop {
            match rx.recv().await {
                Ok(e) => mail.send(Letter::Event(e)),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => mail.send(Letter::Event(rdm_core::Event::Progress)),
                Err(_) => break,
            }
        }
    });
}

/// Asks for a newer version a while after the start and once a day. Only a found one is shown, silence otherwise.
pub fn watch_updates(engine: &Engine, rt: &tokio::runtime::Handle, mail: Mail) {
    let engine = engine.clone();
    rt.spawn(async move {
        update::clean();
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        loop {
            if let Ok(Some(o)) = update::check(&engine).await {
                mail.send(Letter::Update(update::State::Ready(o)));
            }
            tokio::time::sleep(std::time::Duration::from_secs(24 * 3600)).await;
        }
    });
}
