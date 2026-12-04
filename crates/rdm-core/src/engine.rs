use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::category::{OTHER, category_for};
use crate::checksum::{Checksum, compute_file_checksum};
use crate::config::Settings;
use crate::download::{self, Job, Live, Outcome, Record, Sink, part_path};
use crate::filename;
use crate::http;
use crate::limiter::RateLimiter;
use crate::store::Store;
use crate::types::{AddRequest, DownloadId, DownloadInfo, Event, Lane, StartMode, Status};
use crate::{Error, Result};

const SETTINGS_FILE: &str = "settings.json";
const DOWNLOADS_FILE: &str = "downloads.json";
const TICK: Duration = Duration::from_millis(500);

/// The download manager. Cheap to clone; all clones share one engine.
///
/// Needs a running Tokio runtime. Call [`Engine::shutdown`] before exit so
/// running downloads save their progress and continue next time.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    /// One save at a time, so a newer snapshot is never overwritten by an
    /// older one that was slower to reach the disk.
    save_lock: Mutex<()>,
    state: Mutex<State>,
    events: broadcast::Sender<Event>,
    wake: Notify,
    global_limiter: Arc<RateLimiter>,
    shutdown: CancellationToken,
}

struct State {
    settings: Arc<Settings>,
    client: Client,
    order: Vec<DownloadId>,
    items: HashMap<DownloadId, Item>,
    next_id: u64,
    /// The Later list is running.
    later_open: bool,
    sched_in_window: bool,
    dirty: bool,
    closing: bool,
}

struct Item {
    rec: Record,
    run: Option<Running>,
    speed: f64,
    last_bytes: u64,
    last_at: Instant,
}

struct Running {
    cancel: CancellationToken,
    live: Arc<Live>,
    limiter: Arc<RateLimiter>,
    /// Status to take once the task has stopped.
    after_stop: Status,
    remove: Option<bool>,
    handle: Option<JoinHandle<()>>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SavedDownloads {
    next_id: u64,
    later_open: bool,
    downloads: Vec<Record>,
}

fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

impl Engine {
    /// Opens the engine with its data folder (settings and download list).
    pub fn start(data_dir: impl Into<PathBuf>) -> Result<Engine> {
        let store = Store::new(data_dir)?;
        let settings: Settings = store.load::<Settings>(SETTINGS_FILE).unwrap_or_default().normalized();
        let saved: SavedDownloads = store.load(DOWNLOADS_FILE).unwrap_or_default();
        let client = http::build_client(&settings).or_else(|_| {
            // A broken proxy setting must not lock the user out.
            http::build_client(&Settings { proxy: crate::ProxyConfig::None, ..settings.clone() })
        });
        let client = client.map_err(Error::Http)?;

        let mut items = HashMap::new();
        let mut order = Vec::new();
        let mut next_id = saved.next_id;
        for mut rec in saved.downloads {
            rec.status = match rec.status {
                Status::Running | Status::Queued if settings.resume_on_start => Status::Queued,
                Status::Running | Status::Queued => Status::Paused,
                Status::Verifying => Status::Completed,
                s => s,
            };
            next_id = next_id.max(rec.id.0 + 1);
            order.push(rec.id);
            items.insert(rec.id, Item::new(rec));
        }

        let (events, _) = broadcast::channel(1024);
        let inner = Arc::new(Inner {
            store,
            save_lock: Mutex::new(()),
            global_limiter: Arc::new(RateLimiter::new(settings.speed_limit)),
            state: Mutex::new(State {
                settings: Arc::new(settings),
                client,
                order,
                items,
                next_id: next_id.max(1),
                later_open: saved.later_open,
                sched_in_window: false,
                dirty: false,
                closing: false,
            }),
            events,
            wake: Notify::new(),
            shutdown: CancellationToken::new(),
        });
        tokio::spawn(pump(inner.clone()));
        Ok(Engine { inner })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    pub fn settings(&self) -> Settings {
        (*self.inner.state.lock().unwrap().settings).clone()
    }

    /// Applies and saves new settings. A new proxy applies to downloads
    /// started after this call.
    pub fn update_settings(&self, settings: Settings) -> Result<()> {
        let settings = settings.normalized();
        let client = http::build_client(&settings).map_err(Error::Http)?;
        self.inner.store.save(SETTINGS_FILE, &settings)?;
        self.inner.global_limiter.set_rate(settings.speed_limit);
        {
            let mut st = self.inner.state.lock().unwrap();
            st.settings = Arc::new(settings);
            st.client = client;
        }
        self.inner.emit(Event::SettingsChanged);
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Total speed limit in bytes per second, 0 = unlimited.
    pub fn set_global_speed_limit(&self, bytes_per_sec: u64) -> Result<()> {
        let mut s = self.settings();
        s.speed_limit = bytes_per_sec;
        self.update_settings(s)
    }

    pub fn add(&self, req: AddRequest) -> Result<DownloadId> {
        let url = reqwest::Url::parse(req.url.trim()).map_err(|_| Error::InvalidUrl(req.url.clone()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::InvalidUrl(req.url.clone()));
        }
        let checksum = match req.checksum.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) => Some(Checksum::parse(c).ok_or_else(|| Error::InvalidChecksum(c.into()))?),
            None => None,
        };
        let file_name = req
            .file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(filename::sanitize_file_name);
        let mut st = self.inner.state.lock().unwrap();
        let guess = file_name.clone().or_else(|| filename::from_url(url.as_str())).unwrap_or_default();
        let category =
            category_for(&st.settings.categories, &guess).map(|c| c.key.clone()).unwrap_or_else(|| OTHER.into());
        let id = DownloadId(st.next_id);
        st.next_id += 1;
        let rec = Record {
            id,
            url: url.to_string(),
            referrer: req.referrer.filter(|r| !r.is_empty()),
            headers: req.headers,
            name_from_user: file_name.is_some(),
            file_name,
            dir: req.dir,
            path: None,
            category,
            total: None,
            resumable: false,
            etag: None,
            last_modified: None,
            started: false,
            remaining: vec![],
            downloaded: 0,
            status: if req.start == StartMode::Paused { Status::Paused } else { Status::Queued },
            lane: if req.start == StartMode::Later { Lane::Later } else { Lane::Now },
            error: None,
            checksum,
            checksum_ok: None,
            connections: req.connections.map(|c| c.clamp(1, 32)),
            speed_limit: req.speed_limit.unwrap_or(0),
            added_at: now_ts(),
            completed_at: None,
        };
        st.order.push(id);
        st.items.insert(id, Item::new(rec));
        st.dirty = true;
        drop(st);
        self.inner.emit(Event::Added(id));
        self.inner.wake.notify_one();
        Ok(id)
    }

    /// All downloads, in queue order.
    pub fn list(&self) -> Vec<DownloadInfo> {
        let st = self.inner.state.lock().unwrap();
        st.order.iter().filter_map(|id| st.items.get(id)).map(Item::info).collect()
    }

    pub fn get(&self, id: DownloadId) -> Option<DownloadInfo> {
        self.inner.state.lock().unwrap().items.get(&id).map(Item::info)
    }

    pub fn pause(&self, id: DownloadId) -> Result<()> {
        self.inner.with_item(id, |st, item| {
            match (&mut item.run, item.rec.status) {
                (Some(run), _) => {
                    run.after_stop = Status::Paused;
                    run.cancel.cancel();
                }
                (None, Status::Queued | Status::Failed) => {
                    item.rec.status = Status::Paused;
                }
                _ => return,
            }
            st.dirty = true;
        })
    }

    /// Continues a paused or failed download (in the Now lane).
    pub fn resume(&self, id: DownloadId) -> Result<()> {
        self.inner.with_item(id, |st, item| {
            if let Some(run) = &mut item.run {
                // Paused but not stopped yet: keep it going.
                if run.after_stop == Status::Paused {
                    run.after_stop = Status::Queued;
                }
                return;
            }
            if matches!(item.rec.status, Status::Paused | Status::Failed | Status::Queued) {
                item.rec.status = Status::Queued;
                item.rec.lane = Lane::Now;
                item.rec.error = None;
                st.dirty = true;
            }
        })?;
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Starts right away, even if all slots are busy.
    pub fn start_now(&self, id: DownloadId) -> Result<()> {
        let inner = self.inner.clone();
        let mut st = inner.state.lock().unwrap();
        let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
        if item.run.is_some() || matches!(item.rec.status, Status::Completed | Status::Verifying) {
            return Ok(());
        }
        item.rec.lane = Lane::Now;
        inner.start_item(&mut st, id);
        Ok(())
    }

    pub fn pause_all(&self) {
        let ids: Vec<_> = self.inner.state.lock().unwrap().order.clone();
        for id in ids {
            let _ = self.pause(id);
        }
    }

    pub fn resume_all(&self) {
        let ids: Vec<_> = self.inner.state.lock().unwrap().order.clone();
        for id in ids {
            let _ = self.inner.with_item(id, |st, item| {
                if item.run.is_none() && matches!(item.rec.status, Status::Paused | Status::Failed) {
                    item.rec.status = Status::Queued;
                    item.rec.error = None;
                    st.dirty = true;
                }
            });
        }
        self.inner.wake.notify_one();
    }

    /// Removes a download from the list, optionally deleting its file.
    pub fn remove(&self, id: DownloadId, delete_file: bool) -> Result<()> {
        let mut st = self.inner.state.lock().unwrap();
        let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
        if let Some(run) = &mut item.run {
            // Finished off in `finish` once the task lets go of the file.
            run.remove = Some(delete_file);
            run.cancel.cancel();
            return Ok(());
        }
        let item = st.items.remove(&id).unwrap();
        st.order.retain(|x| *x != id);
        st.dirty = true;
        drop(st);
        delete_files(&item.rec, delete_file);
        self.inner.emit(Event::Removed(id));
        Ok(())
    }

    /// Gives a download a new address and keeps what is already downloaded
    /// (for links that expired).
    pub fn set_url(&self, id: DownloadId, url: &str) -> Result<()> {
        let parsed = reqwest::Url::parse(url.trim()).map_err(|_| Error::InvalidUrl(url.into()))?;
        self.inner.with_item(id, |st, item| {
            if item.run.is_none() {
                item.rec.url = parsed.to_string();
                st.dirty = true;
            }
        })
    }

    /// Speed limit of one download in bytes per second, 0 = none.
    pub fn set_speed_limit(&self, id: DownloadId, bytes_per_sec: u64) -> Result<()> {
        self.inner.with_item(id, |st, item| {
            item.rec.speed_limit = bytes_per_sec;
            if let Some(run) = &item.run {
                run.limiter.set_rate(bytes_per_sec);
            }
            st.dirty = true;
        })
    }

    pub fn set_lane(&self, id: DownloadId, lane: Lane) -> Result<()> {
        self.inner.with_item(id, |st, item| {
            item.rec.lane = lane;
            if let Some(run) = item.run.as_mut().filter(|_| lane == Lane::Later && !st.later_open) {
                run.after_stop = Status::Queued;
                run.cancel.cancel();
            }
            st.dirty = true;
        })?;
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Moves a download to `index` in the queue.
    pub fn move_to(&self, id: DownloadId, index: usize) -> Result<()> {
        let mut st = self.inner.state.lock().unwrap();
        let from = st.order.iter().position(|x| *x == id).ok_or(Error::NotFound(id))?;
        st.order.remove(from);
        let to = index.min(st.order.len());
        st.order.insert(to, id);
        st.dirty = true;
        drop(st);
        self.inner.emit(Event::Changed(id));
        Ok(())
    }

    /// Asks the server about a link (name, size, resume support) without
    /// downloading it. For showing details before the user commits.
    pub async fn inspect(&self, req: &AddRequest) -> Result<crate::types::FileProbe> {
        let url = reqwest::Url::parse(req.url.trim()).map_err(|_| Error::InvalidUrl(req.url.clone()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::InvalidUrl(req.url.clone()));
        }
        let (client, settings) = {
            let st = self.inner.state.lock().unwrap();
            (st.client.clone(), st.settings.clone())
        };
        let name = req.file_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
        download::inspect(&client, &settings, url.as_str(), &req.headers, req.referrer.as_deref(), name)
            .await
            .map_err(Error::Http)
    }

    /// Runs the Later list now.
    pub fn start_later(&self) {
        self.inner.state.lock().unwrap().later_open = true;
        self.inner.wake.notify_one();
    }

    /// Stops the Later list; its running downloads go back to waiting.
    pub fn stop_later(&self) {
        let mut st = self.inner.state.lock().unwrap();
        self.inner.close_later(&mut st);
    }

    pub fn later_running(&self) -> bool {
        self.inner.state.lock().unwrap().later_open
    }

    /// Checks a finished file against a checksum (sets it on the download).
    pub fn verify(&self, id: DownloadId, checksum: &str) -> Result<()> {
        let ck = Checksum::parse(checksum).ok_or_else(|| Error::InvalidChecksum(checksum.into()))?;
        let mut st = self.inner.state.lock().unwrap();
        let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
        item.rec.checksum = Some(ck);
        item.rec.checksum_ok = None;
        if item.rec.status == Status::Completed {
            self.inner.clone().verify_item(&mut st, id);
        }
        Ok(())
    }

    /// Stops everything, saving progress so it continues on the next start.
    pub async fn shutdown(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut st = self.inner.state.lock().unwrap();
            st.closing = true;
            st.items
                .values_mut()
                .filter_map(|it| it.run.as_mut())
                .filter_map(|run| {
                    run.after_stop = Status::Queued;
                    run.cancel.cancel();
                    run.handle.take()
                })
                .collect()
        };
        for h in handles {
            let _ = tokio::time::timeout(Duration::from_secs(10), h).await;
        }
        self.inner.shutdown.cancel();
        self.inner.persist(true);
    }
}

fn delete_files(rec: &Record, delete_file: bool) {
    if let Some(p) = &rec.path {
        let _ = std::fs::remove_file(part_path(p));
        if delete_file && rec.status == Status::Completed {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Item {
    fn new(rec: Record) -> Item {
        Item { last_bytes: rec.downloaded, rec, run: None, speed: 0.0, last_at: Instant::now() }
    }

    fn downloaded(&self) -> u64 {
        match &self.run {
            Some(r) => r.live.downloaded.load(Ordering::Relaxed),
            None => self.rec.downloaded,
        }
    }

    fn info(&self) -> DownloadInfo {
        let r = &self.rec;
        let downloaded = self.downloaded();
        let (segments, connections) = match &self.run {
            Some(run) if r.total.is_some() => {
                (run.live.segment_views(), run.live.conns.load(Ordering::Relaxed))
            }
            Some(run) => (vec![], run.live.conns.load(Ordering::Relaxed)),
            None if r.total.is_some() => (r.segment_views(), 0),
            None => (vec![], 0),
        };
        let speed = if self.run.is_some() { self.speed } else { 0.0 };
        let eta = match r.total {
            Some(t) if speed > 1.0 => Some(((t.saturating_sub(downloaded)) as f64 / speed).ceil() as u64),
            _ => None,
        };
        DownloadInfo {
            id: r.id,
            url: r.url.clone(),
            file_name: r.file_name.clone(),
            path: r.path.clone(),
            category: r.category.clone(),
            status: r.status,
            lane: r.lane,
            total: r.total,
            downloaded,
            speed,
            eta,
            connections,
            resumable: r.resumable || !r.started,
            segments,
            error: r.error.clone(),
            checksum: r.checksum.clone(),
            checksum_ok: r.checksum_ok,
            speed_limit: r.speed_limit,
            added_at: r.added_at,
            completed_at: r.completed_at,
        }
    }
}

impl Inner {
    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn with_item(&self, id: DownloadId, f: impl FnOnce(&mut State, &mut Item)) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        let mut item = st.items.remove(&id).ok_or(Error::NotFound(id))?;
        f(&mut st, &mut item);
        st.items.insert(id, item);
        drop(st);
        self.emit(Event::Changed(id));
        Ok(())
    }

    fn close_later(self: &Arc<Self>, st: &mut State) {
        st.later_open = false;
        for item in st.items.values_mut() {
            if item.rec.lane == Lane::Later
                && let Some(run) = &mut item.run {
                    run.after_stop = Status::Queued;
                    run.cancel.cancel();
                }
        }
        st.dirty = true;
    }

    fn start_item(self: &Arc<Self>, st: &mut State, id: DownloadId) {
        let client = st.client.clone();
        let settings = st.settings.clone();
        let Some(item) = st.items.get_mut(&id) else { return };
        item.rec.status = Status::Running;
        item.rec.error = None;
        item.rec.checksum_ok = None;
        let cancel = CancellationToken::new();
        let live = Arc::new(Live::default());
        live.downloaded.store(item.rec.downloaded, Ordering::Relaxed);
        let limiter = Arc::new(RateLimiter::new(item.rec.speed_limit));
        let job = Job {
            rec: item.rec.clone(),
            client,
            settings,
            dl_limiter: limiter.clone(),
            global_limiter: self.global_limiter.clone(),
            cancel: cancel.clone(),
            live: live.clone(),
            sink: self.clone(),
        };
        item.speed = 0.0;
        item.last_bytes = item.rec.downloaded;
        item.last_at = Instant::now();
        let inner = self.clone();
        let handle = tokio::spawn(async move {
            let outcome = download::run(job).await;
            inner.finish(id, outcome);
        });
        item.run = Some(Running { cancel, live, limiter, after_stop: Status::Paused, remove: None, handle: Some(handle) });
        st.dirty = true;
        self.emit(Event::Changed(id));
    }

    fn finish(self: &Arc<Self>, id: DownloadId, outcome: Outcome) {
        let mut st = self.state.lock().unwrap();
        let Some(item) = st.items.get_mut(&id) else { return };
        let Some(run) = item.run.take() else { return };
        item.speed = 0.0;
        if let Some(delete_file) = run.remove {
            let item = st.items.remove(&id).unwrap();
            st.order.retain(|x| *x != id);
            st.dirty = true;
            drop(st);
            delete_files(&item.rec, delete_file);
            self.emit(Event::Removed(id));
            self.wake.notify_one();
            return;
        }
        let event = match outcome {
            Outcome::Completed if item.rec.checksum.is_some() => {
                self.clone().verify_item(&mut st, id);
                None
            }
            Outcome::Completed => {
                item.rec.status = Status::Completed;
                item.rec.completed_at = Some(now_ts());
                Some(Event::Completed(id))
            }
            Outcome::Stopped => {
                item.rec.status = run.after_stop;
                Some(Event::Changed(id))
            }
            Outcome::Failed(e) => {
                if run.cancel.is_cancelled() {
                    // Stopped by the user while failing: honor the stop.
                    item.rec.status = run.after_stop;
                    Some(Event::Changed(id))
                } else {
                    item.rec.status = Status::Failed;
                    item.rec.error = Some(e.clone());
                    Some(Event::Failed(id, e))
                }
            }
        };
        st.dirty = true;
        drop(st);
        if let Some(e) = event {
            self.emit(e);
        }
        self.wake.notify_one();
    }

    fn verify_item(self: Arc<Self>, st: &mut State, id: DownloadId) {
        let Some(item) = st.items.get_mut(&id) else { return };
        let (Some(path), Some(ck)) = (item.rec.path.clone(), item.rec.checksum.clone()) else { return };
        item.rec.status = Status::Verifying;
        self.emit(Event::Changed(id));
        tokio::spawn(async move {
            let kind = ck.kind;
            let res = tokio::task::spawn_blocking(move || compute_file_checksum(&path, kind)).await;
            let mut st = self.state.lock().unwrap();
            let Some(item) = st.items.get_mut(&id) else { return };
            item.rec.status = Status::Completed;
            item.rec.completed_at.get_or_insert_with(now_ts);
            let event = match res {
                Ok(Ok(hex)) if hex == ck.hex => {
                    item.rec.checksum_ok = Some(true);
                    item.rec.error = None;
                    Event::Completed(id)
                }
                Ok(Ok(_)) => {
                    item.rec.checksum_ok = Some(false);
                    let msg = format!("{} checksum does not match: the file may be damaged", ck.kind.name());
                    item.rec.error = Some(msg.clone());
                    Event::Failed(id, msg)
                }
                Ok(Err(e)) => {
                    item.rec.error = Some(format!("can't read the file to check it: {e}"));
                    Event::Changed(id)
                }
                Err(e) => {
                    item.rec.error = Some(e.to_string());
                    Event::Changed(id)
                }
            };
            st.dirty = true;
            drop(st);
            self.emit(event);
        });
    }

    /// One round of housekeeping: speeds, schedule, queue, saving.
    fn step(self: &Arc<Self>, tick: bool) {
        let mut st = self.state.lock().unwrap();
        if st.closing {
            return;
        }
        let mut any_running = false;
        if tick {
            let now = Instant::now();
            for item in st.items.values_mut() {
                let Some(run) = &item.run else { continue };
                any_running = true;
                let bytes = run.live.downloaded.load(Ordering::Relaxed);
                let dt = now.duration_since(item.last_at).as_secs_f64();
                if dt > 0.05 {
                    let inst = bytes.saturating_sub(item.last_bytes) as f64 / dt;
                    item.speed = if item.speed == 0.0 { inst } else { item.speed * 0.6 + inst * 0.4 };
                    item.last_bytes = bytes;
                    item.last_at = now;
                }
            }

            let local = chrono::Local::now().naive_local();
            let schedule = st.settings.schedule.clone();
            let (inside, change) = schedule.transition(st.sched_in_window, local);
            st.sched_in_window = inside;
            match change {
                Some(true) => st.later_open = true,
                Some(false) => self.close_later(&mut st),
                None => {}
            }
        }

        // The Later list closes itself once it has nothing left.
        if st.later_open {
            let has_later = st.items.values().any(|i| {
                i.rec.lane == Lane::Later && (i.run.is_some() || i.rec.status == Status::Queued)
            });
            if !has_later {
                st.later_open = false;
                st.dirty = true;
            }
        }

        // Fill free slots in queue order.
        let max = st.settings.max_concurrent;
        let running = st.items.values().filter(|i| i.run.is_some()).count();
        let candidates: Vec<DownloadId> = st
            .order
            .iter()
            .copied()
            .filter(|id| {
                let i = &st.items[id];
                i.run.is_none()
                    && i.rec.status == Status::Queued
                    && (i.rec.lane == Lane::Now || st.later_open)
            })
            .collect();
        for id in candidates.into_iter().take(max.saturating_sub(running)) {
            self.start_item(&mut st, id);
        }
        drop(st);
        if any_running {
            self.emit(Event::Progress);
        }
    }

    fn snapshot(&self) -> Option<SavedDownloads> {
        let mut st = self.state.lock().unwrap();
        if !st.dirty {
            return None;
        }
        st.dirty = false;
        Some(SavedDownloads {
            next_id: st.next_id,
            later_open: st.later_open,
            downloads: st.order.iter().filter_map(|id| st.items.get(id)).map(|i| i.rec.clone()).collect(),
        })
    }

    /// Writes the download list if it changed (or always, with `force`).
    fn persist(&self, force: bool) {
        let _one_at_a_time = self.save_lock.lock().unwrap();
        if force {
            self.state.lock().unwrap().dirty = true;
        }
        if let Some(s) = self.snapshot() {
            let _ = self.store.save(DOWNLOADS_FILE, &s);
        }
    }
}

impl Sink for Inner {
    fn save(&self, rec: &Record, notify: bool) {
        let mut st = self.state.lock().unwrap();
        if let Some(item) = st.items.get_mut(&rec.id) {
            item.rec.copy_job_fields(rec);
            st.dirty = true;
        }
        drop(st);
        if notify {
            self.emit(Event::Changed(rec.id));
        }
    }

    fn path_taken(&self, id: DownloadId, path: &Path) -> bool {
        let st = self.state.lock().unwrap();
        st.items.values().any(|i| {
            i.rec.id != id && i.rec.status != Status::Completed && i.rec.path.as_deref() == Some(path)
        })
    }
}

async fn pump(inner: Arc<Inner>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_save = Instant::now();
    loop {
        let is_tick = tokio::select! {
            _ = inner.shutdown.cancelled() => break,
            _ = tick.tick() => true,
            _ = inner.wake.notified() => false,
        };
        inner.step(is_tick);
        if last_save.elapsed() >= Duration::from_secs(1) {
            let inner = inner.clone();
            let _ = tokio::task::spawn_blocking(move || inner.persist(false)).await;
            last_save = Instant::now();
        }
    }
}
