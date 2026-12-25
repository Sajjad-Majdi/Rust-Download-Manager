use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::category::{OTHER, category_for};
use crate::checksum::{Checksum, compute_file_checksum};
use crate::config::{DEFAULT_QUEUE, LaterEndAction, Queue, QueueId, QueueState, Settings};
use crate::download::{self, Failure, Job, Live, Outcome, Record, Sink, move_file, part_path};
use crate::filename;
use crate::http;
use crate::limiter::RateLimiter;
use crate::log::{Log, short_url};
use crate::store::{Read, Store};
use crate::sys;
use crate::types::{
    AddRequest, DownloadId, DownloadInfo, ErrorKind, Event, Lane, RetryInfo, Route, StartMode, Status,
};
use crate::{Error, Result};

const SETTINGS_FILE: &str = "settings.json";
/// Before version 2 everything was in one file.
const LEGACY_FILE: &str = "downloads.json";
/// Unfinished downloads: small, saved often.
const ACTIVE_FILE: &str = "active.json";
/// Finished downloads: saved only when they change.
const HISTORY_FILE: &str = "history.json";
const LOCK_FILE: &str = "rdm.lock";
/// Smart route memory: which sites need the proxy.
const HOSTS_FILE: &str = "hosts.json";
/// A download waiting for the network checks this often whether it is back.
const NET_CHECK_EVERY: Duration = Duration::from_secs(10);
const FORMAT_VERSION: u64 = 2;
const TICK: Duration = Duration::from_millis(500);
/// A removed download can be brought back this long; its file goes to the
/// Recycle Bin only after that.
const UNDO_TIME: Duration = Duration::from_secs(8);
const FILE_CHECK_EVERY: Duration = Duration::from_secs(30);
const PROXY_CHECK_EVERY: Duration = Duration::from_secs(10);
/// An open-ended Later schedule still starts this many minutes late.
const CATCH_UP_MINUTES: u16 = 6 * 60;

/// The download manager. Cheap to clone; all clones share one engine.
///
/// Needs a running Tokio runtime. Call [`Engine::shutdown`] before exit so
/// running downloads save their progress and continue next time. Only one
/// engine (in any process) can use a data folder at a time.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

/// The answer of a server about a link, asked before the form opens; later callers share it.
type Asked = Arc<tokio::sync::OnceCell<crate::download::DetailedProbe>>;
/// How long such an answer counts.
const ASKED_FOR: Duration = Duration::from_secs(300);

struct Inner {
    asked: Mutex<HashMap<String, (Instant, Asked)>>,
    asking: Mutex<Option<tokio::task::AbortHandle>>,
    store: Store,
    /// One save at a time, so a newer snapshot is never overwritten by an
    /// older one that was slower to reach the disk.
    save_lock: Mutex<()>,
    state: Mutex<State>,
    events: broadcast::Sender<Event>,
    wake: Notify,
    global_limiter: Arc<RateLimiter>,
    shutdown: CancellationToken,
    log: Log,
    /// Smart route memory: host -> needs the proxy.
    routes: Mutex<HashMap<String, bool>>,
    /// Held until shutdown: a second process gets `Error::Locked`.
    lock: Mutex<Option<File>>,
}

struct State {
    settings: Arc<Settings>,
    /// Client for the default route.
    client: Client,
    /// Clients for other routes (direct, own proxy), built on first use.
    route_clients: HashMap<String, Client>,
    proxy_fp: String,
    proxy_checked: Instant,
    order: Vec<DownloadId>,
    items: HashMap<DownloadId, Item>,
    next_id: u64,
    next_queue_id: QueueId,
    /// Per-queue runtime state (running, last_run, counts, had_work, window).
    queue_rt: HashMap<QueueId, QueueRuntime>,
    /// Deferred end action waiting until no other queue runs and nothing downloads.
    pending_end: Option<PendingEnd>,
    /// Unfinished list changed.
    dirty: bool,
    /// Finished list changed.
    history_dirty: bool,
    closing: bool,
    awake: Option<sys::KeepAwake>,
    /// Removed downloads that can still be undone.
    undo: Vec<Removed>,
    files_checked: Instant,
    /// One speed limiter per queue, shared by what runs in it.
    queue_limiters: HashMap<QueueId, Arc<RateLimiter>>,
}

impl State {
    fn queue_limiter(&mut self, id: QueueId) -> Arc<RateLimiter> {
        let rate = self.settings.queues.iter().find(|q| q.id == id).map_or(0, |q| q.speed_limit);
        let l = self.queue_limiters.entry(id).or_insert_with(|| Arc::new(RateLimiter::new(rate)));
        l.set_rate(rate);
        l.clone()
    }

    fn sync_queue_limits(&mut self) {
        let ids: Vec<QueueId> = self.settings.queues.iter().map(|q| q.id).collect();
        self.queue_limiters.retain(|id, _| ids.contains(id));
        for id in ids {
            let l = self.queue_limiter(id);
            for i in self.items.values().filter(|i| i.rec.queue.unwrap_or(DEFAULT_QUEUE) == id) {
                if let Some(run) = &i.run {
                    run.limiter.set_parent(&l);
                }
            }
        }
    }
}

#[derive(Default, Clone)]
struct QueueRuntime {
    running: bool,
    last_run: Option<chrono::NaiveDate>,
    counts: (usize, usize),
    had_work: bool,
    in_window: bool,
}

#[derive(Clone, Copy)]
struct PendingEnd {
    queue: QueueId,
    finished: usize,
    failed: usize,
    action: LaterEndAction,
}

/// How many of a queue run together. The default queue goes by the general setting, so one number rules it.
fn queue_limit(s: &Settings, id: QueueId) -> usize {
    if id == DEFAULT_QUEUE {
        return s.max_concurrent;
    }
    s.queues.iter().find(|q| q.id == id).map_or(1, |q| q.max_active as usize)
}

fn action_rank(a: LaterEndAction) -> u8 {
    match a {
        LaterEndAction::Nothing => 0,
        LaterEndAction::Exit => 1,
        LaterEndAction::Sleep => 2,
        LaterEndAction::Shutdown => 3,
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct SavedQueueState {
    running: bool,
    last_run: Option<chrono::NaiveDate>,
    finished: usize,
    failed: usize,
    had_work: bool,
    in_window: bool,
}

struct Removed {
    at: Instant,
    rec: Record,
    index: usize,
    delete_file: bool,
}

struct Item {
    rec: Record,
    run: Option<Running>,
    speed: f64,
    last_bytes: u64,
    last_at: Instant,
    /// Automatic retry of the whole download is due at this time.
    retry_at: Option<Instant>,
    /// Most automatic retries (0 = never gives up), for "try 3 of 30".
    retry_of: u32,
    /// Last check whether the network is back (while a retry waits).
    net_check_at: Instant,
    net_checking: bool,
    file_missing: bool,
    /// Target path while a file move/rename is running outside the state lock.
    moving_to: Option<PathBuf>,
}

struct Running {
    cancel: CancellationToken,
    live: Arc<Live>,
    limiter: Arc<RateLimiter>,
    /// Status to take once the task has stopped.
    after_stop: Status,
    remove: Option<bool>,
    handle: Option<JoinHandle<()>>,
    /// Up to here its time is in `Record::active_ms`.
    counted: Instant,
}

/// The time since `counted`. A longer step means that the PC slept meanwhile, that is no download time.
fn count_time(run: &mut Running, active_ms: &mut u64, now: Instant) {
    let step = now.saturating_duration_since(run.counted);
    let ms = step.as_millis() as u64;
    *active_ms += ms.min(5000);
    run.counted += Duration::from_millis(ms); // what is under a millisecond counts next time
}

#[derive(Serialize, Deserialize, Default)]
struct SavedActive {
    version: u64,
    next_id: u64,
    #[serde(default)]
    next_queue_id: QueueId,
    #[serde(default)]
    later_open: bool,
    #[serde(default)]
    later_last_run: Option<chrono::NaiveDate>,
    #[serde(default)]
    queues: HashMap<QueueId, SavedQueueState>,
    /// Queue order of every download (finished ones too).
    #[serde(default)]
    order: Vec<DownloadId>,
    downloads: Vec<Record>,
}

#[derive(Serialize, Deserialize, Default)]
struct SavedHistory {
    version: u64,
    downloads: Vec<Record>,
}

/// One saved list, read record by record.
struct Loaded {
    meta: Value,
    records: Vec<Record>,
    /// True when the primary file was corrupt and we fell back to `.bak` or empty.
    restored: bool,
}

fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Wait before the n-th automatic retry: 15 s, 30 s, 1, 2, 5, then 10 min
/// (scaled by the retry delay setting, 1 s by default).
fn auto_retry_wait(n: u32, retry_delay_ms: u64) -> Duration {
    const STEPS: [u64; 6] = [15, 30, 60, 120, 300, 600];
    Duration::from_millis(STEPS[(n as usize).min(STEPS.len() - 1)] * retry_delay_ms.max(1))
}

/// Reads a saved list. A read error stops the engine (the good file must not
/// be overwritten with an empty list). One bad record is skipped, not the
/// whole list, and a copy of the file is kept. A file that is not JSON at all
/// falls back to the backup copy.
fn load_list(store: &Store, log: &Log, name: &str) -> Result<Option<Loaded>> {
    let bytes = match store.read(name) {
        Ok(Read::Missing) => return Ok(None),
        Ok(Read::Bytes(b)) => b,
        Err(e) => return Err(Error::StateUnreadable(format!("{name}: {e}"))),
    };
    match parse_list(&bytes) {
        Ok((loaded, bad)) => {
            if bad > 0 {
                store.keep_broken(name, &bytes);
                log.write(format!("{name}: skipped {bad} unreadable record(s); a copy of the file was kept"));
            }
            Ok(Some(Loaded { meta: loaded.meta, records: loaded.records, restored: bad > 0 }))
        }
        Err(ParseErr::Newer(v)) => Err(Error::StateUnreadable(format!(
            "{name} was written by a newer RDM (format {v}); update RDM"
        ))),
        Err(ParseErr::Garbage(why)) => {
            store.keep_broken(name, &bytes);
            log.write(format!("{name} is damaged ({why}); a copy was kept"));
            if let Some(b) = store.read_backup(name)
                && let Ok((loaded, _)) = parse_list(&b)
            {
                log.write(format!("{name}: restored from the backup copy"));
                return Ok(Some(Loaded { meta: loaded.meta, records: loaded.records, restored: true }));
            }
            Ok(Some(Loaded { meta: Value::Null, records: vec![], restored: true }))
        }
    }
}

enum ParseErr {
    Newer(u64),
    Garbage(String),
}

fn parse_list(bytes: &[u8]) -> std::result::Result<(Loaded, usize), ParseErr> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| ParseErr::Garbage(e.to_string()))?;
    if !v.is_object() {
        return Err(ParseErr::Garbage("not a list".into()));
    }
    let version = v.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version > FORMAT_VERSION {
        return Err(ParseErr::Newer(version));
    }
    let mut records = vec![];
    let mut bad = 0;
    if let Some(list) = v.get("downloads").and_then(Value::as_array) {
        for x in list {
            match serde_json::from_value::<Record>(x.clone()) {
                Ok(r) => records.push(r),
                Err(_) => bad += 1,
            }
        }
    }
    Ok((Loaded { meta: v, records, restored: false }, bad))
}

impl Engine {
    /// Opens the engine with its data folder (settings and download list).
    ///
    /// Fails with [`Error::Locked`] when another RDM uses the folder, and
    /// with [`Error::StateUnreadable`] when the saved list exists but cannot
    /// be read (nothing is overwritten then).
    pub fn start(data_dir: impl Into<PathBuf>) -> Result<Engine> {
        let store = Store::new(data_dir)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(store.path(LOCK_FILE))?;
        if lock.try_lock().is_err() {
            return Err(Error::Locked(store.dir().to_path_buf()));
        }
        let log = Log::new(store.dir());
        // only now, with the lock: no other engine is using them
        crate::site::clear_cookie_files(store.dir());

        let migrated_settings = store
            .read(SETTINGS_FILE)
            .ok()
            .and_then(|r| match r {
                Read::Bytes(b) => serde_json::from_slice::<Value>(&b).ok(),
                Read::Missing => None,
            })
            .is_some_and(|v| v.is_object() && v.get("queues").is_none());
        let settings: Settings = store.load::<Settings>(SETTINGS_FILE).unwrap_or_default().normalized();
        if migrated_settings {
            store.backup(SETTINGS_FILE);
            let _ = store.save(SETTINGS_FILE, &settings);
        }

        // The download list: two files since format 2, one before.
        let active = load_list(&store, &log, ACTIVE_FILE)?;
        let history = load_list(&store, &log, HISTORY_FILE)?;
        let active_restored = active.as_ref().is_some_and(|l| l.restored);
        let history_restored = history.as_ref().is_some_and(|l| l.restored);
        let active_clean = active.as_ref().is_some_and(|l| !l.restored);
        let history_clean = history.as_ref().is_some_and(|l| !l.restored);
        let migrating = active.is_none() && history.is_none();
        let (meta, mut records) = match (active, history) {
            (None, None) => match load_list(&store, &log, LEGACY_FILE)? {
                Some(l) => (l.meta, l.records),
                None => (Value::Null, vec![]),
            },
            (a, h) => {
                let mut recs = vec![];
                let mut meta = Value::Null;
                if let Some(a) = a {
                    meta = a.meta;
                    recs.extend(a.records);
                }
                if let Some(h) = h {
                    recs.extend(h.records);
                }
                (meta, recs)
            }
        };
        if !migrating {
            if active_clean {
                store.backup(ACTIVE_FILE);
            }
            if history_clean {
                store.backup(HISTORY_FILE);
            }
        }
        let saved_order: Vec<DownloadId> =
            meta.get("order").and_then(|o| serde_json::from_value(o.clone()).ok()).unwrap_or_default();
        let later_open = meta.get("later_open").and_then(Value::as_bool).unwrap_or(false);
        let later_last_run = meta.get("later_last_run").and_then(|v| serde_json::from_value(v.clone()).ok());
        let saved_next_queue_id = meta.get("next_queue_id").and_then(Value::as_u64).unwrap_or(0) as QueueId;
        let max_existing_q = settings.queues.iter().map(|q| q.id).max().unwrap_or(DEFAULT_QUEUE);
        let next_queue_id: QueueId = saved_next_queue_id
            .max(max_existing_q.saturating_add(1))
            .max(DEFAULT_QUEUE + 1);
        let valid_queues: std::collections::HashSet<QueueId> = settings.queues.iter().map(|q| q.id).collect();
        let mut queue_rt = HashMap::new();
        let mut migrated_queue_rt = false;
        if let Some(saved_qs) = meta
            .get("queues")
            .and_then(|v| serde_json::from_value::<HashMap<QueueId, SavedQueueState>>(v.clone()).ok())
        {
            for (qid, s) in saved_qs {
                if valid_queues.contains(&qid) {
                    queue_rt.insert(
                        qid,
                        QueueRuntime {
                            running: if settings.resume_on_start { s.running } else { false },
                            last_run: s.last_run,
                            counts: if settings.resume_on_start { (s.finished, s.failed) } else { (0, 0) },
                            had_work: if settings.resume_on_start { s.had_work } else { false },
                            in_window: s.in_window,
                        },
                    );
                }
            }
        } else if later_open || later_last_run.is_some() {
            migrated_queue_rt = true;
            queue_rt.insert(
                DEFAULT_QUEUE,
                QueueRuntime {
                    running: if settings.resume_on_start { later_open } else { false },
                    last_run: later_last_run,
                    ..Default::default()
                },
            );
        }

        let mut next_id = meta.get("next_id").and_then(Value::as_u64).unwrap_or(1);
        let client = http::build_client(&settings).or_else(|_| {
            // A broken proxy setting must not lock the user out.
            http::build_client(&Settings { proxy: crate::ProxyConfig::None, ..settings.clone() })
        });
        let client = client.map_err(Error::Http)?;

        // Queue order: the saved order first, then anything it missed.
        let pos: HashMap<DownloadId, usize> = saved_order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        records.sort_by_key(|r| (pos.get(&r.id).copied().unwrap_or(usize::MAX), r.added_at, r.id.0));
        let mut items = HashMap::new();
        let mut order = Vec::new();
        let mut reverify = vec![];
        let mut retry_ids = vec![];
        for mut rec in records {
            if items.contains_key(&rec.id) {
                continue;
            }
            rec.status = match rec.status {
                Status::Running | Status::Queued if settings.resume_on_start => Status::Queued,
                Status::Running | Status::Queued => Status::Paused,
                Status::Verifying => {
                    reverify.push(rec.id);
                    Status::Completed
                }
                s => s,
            };
            if rec.status == Status::Failed && rec.error_kind.is_some_and(|k| k.retryable()) && settings.auto_retry {
                retry_ids.push(rec.id);
            }
            rec.queue = Some(rec.queue.filter(|q| valid_queues.contains(q)).unwrap_or(DEFAULT_QUEUE));
            next_id = next_id.max(rec.id.0 + 1);
            order.push(rec.id);
            items.insert(rec.id, Item::new(rec));
        }
        for id in retry_ids {
            if let Some(i) = items.get_mut(&id) {
                i.retry_at = Some(Instant::now() + auto_retry_wait(0, settings.retry_delay_ms));
                i.retry_of = settings.auto_retry_max;
            }
        }
        log.write(format!("engine started, {} download(s)", order.len()));

        let routes = store.load::<HashMap<String, bool>>(HOSTS_FILE).unwrap_or_default();
        let (events, _) = broadcast::channel(1024);
        let inner = Arc::new(Inner {
            store,
            save_lock: Mutex::new(()),
            global_limiter: Arc::new(RateLimiter::new(settings.speed_limit)),
            state: Mutex::new(State {
                settings: Arc::new(settings),
                client,
                route_clients: HashMap::new(),
                proxy_fp: sys::proxy_fingerprint(),
                proxy_checked: Instant::now(),
                order,
                items,
                next_id: next_id.max(1),
                next_queue_id,
                queue_rt,
                queue_limiters: HashMap::new(),
                pending_end: None,
                dirty: migrating || active_restored || migrated_queue_rt,
                history_dirty: migrating || history_restored,
                closing: false,
                awake: None,
                undo: vec![],
                files_checked: Instant::now() - FILE_CHECK_EVERY,
            }),
            events,
            wake: Notify::new(),
            shutdown: CancellationToken::new(),
            asked: Mutex::new(HashMap::new()),
            asking: Mutex::new(None),
            routes: Mutex::new(routes),
            log,
            lock: Mutex::new(Some(lock)),
        });
        if migrating {
            inner.persist(true);
        }
        {
            let mut st = inner.state.lock().unwrap();
            for id in reverify {
                inner.clone().verify_item(&mut st, id);
            }
        }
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
        let _save = self.inner.save_lock.lock().unwrap();
        self.inner.store.save(SETTINGS_FILE, &settings)?;
        self.inner.global_limiter.set_rate(settings.speed_limit);
        let mut reassigned = Vec::new();
        {
            let mut st = self.inner.state.lock().unwrap();
            if !settings.keep_awake {
                st.awake = None;
            }
            let valid: std::collections::HashSet<QueueId> = settings.queues.iter().map(|q| q.id).collect();
            let max_qid = settings.queues.iter().map(|q| q.id).max().unwrap_or(DEFAULT_QUEUE);
            st.next_queue_id = st.next_queue_id.max(max_qid.saturating_add(1)).max(DEFAULT_QUEUE + 1);
            st.queue_rt.retain(|qid, _| valid.contains(qid));
            if st.pending_end.as_ref().is_some_and(|p| !valid.contains(&p.queue)) {
                st.pending_end = None;
            }
            let default_running = st.queue_rt.get(&DEFAULT_QUEUE).is_some_and(|r| r.running);
            let default_max = st.settings.max_concurrent;
            let mut cur_default_running = st
                .items
                .values()
                .filter(|i| i.run.is_some() && i.rec.queue == Some(DEFAULT_QUEUE))
                .count();
            let mut any_reassigned = false;
            let mut any_reassigned_done = false;
            for item in st.items.values_mut() {
                if item.rec.queue.is_none_or(|q| !valid.contains(&q))
                {
                    item.rec.queue = Some(DEFAULT_QUEUE);
                    if let Some(run) = &mut item.run {
                        if (item.rec.lane == Lane::Now || default_running) && cur_default_running < default_max {
                            cur_default_running += 1;
                        } else {
                            run.after_stop = Status::Queued;
                            run.cancel.cancel();
                        }
                    }
                    reassigned.push(item.rec.id);
                    any_reassigned = true;
                    if item.rec.status == Status::Completed {
                        any_reassigned_done = true;
                    }
                }
            }
            st.dirty |= any_reassigned;
            st.history_dirty |= any_reassigned_done;
            st.settings = Arc::new(settings);
            st.client = client;
            st.route_clients.clear();
        }
        drop(_save);
        for id in reassigned {
            self.inner.emit(Event::Changed(id));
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
        let url = parse_link(&req.url)?;
        let checksum = match req.checksum.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) => Some(Checksum::parse(c).ok_or_else(|| Error::InvalidChecksum(c.into()))?),
            None => None,
        };
        let file_name = req
            .file_name
            .as_deref()
            .or_else(|| req.media.as_ref().and_then(|m| m.title.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(filename::sanitize_file_name);
        let mut st = self.inner.state.lock().unwrap();
        let guess = file_name.clone().or_else(|| filename::from_url(url.as_str())).unwrap_or_default();
        let category =
            category_for(&st.settings.categories, &guess).map(|c| c.key.clone()).unwrap_or_else(|| OTHER.into());
        let id = DownloadId(st.next_id);
        st.next_id += 1;
        // every download stands in a queue; Later ones wait there until the queue itself is started
        let queue = Some(req.queue.filter(|q| st.settings.queues.iter().any(|x| x.id == *q)).unwrap_or(DEFAULT_QUEUE));
        let lane = if req.start == StartMode::Later { Lane::Later } else { Lane::Now };
        let rec = Record {
            id,
            url: url.to_string(),
            referrer: req.referrer.filter(|r| !r.is_empty()),
            headers: req.headers,
            final_url: req.final_url.filter(|u| !u.is_empty() && u != url.as_str()),
            first_url: req.first_url.filter(|u| !u.is_empty() && u != url.as_str()),
            first_headers: req.first_headers,
            method: if req.method.trim().is_empty() { "GET".into() } else { req.method.trim().to_ascii_uppercase() },
            body: req.body,
            content_type: req.content_type,
            is_attachment: req.is_attachment,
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
            lane,
            queue,
            error: None,
            error_kind: None,
            checksum,
            checksum_ok: None,
            connections: req.connections.map(|c| c.clamp(1, 32)),
            speed_limit: req.speed_limit.unwrap_or(0),
            route: req.route,
            part_dir: None,
            auto_retries: 0,
            source: req.source,
            stream: None,
            mux: None,
            media: req.media,
            added_at: now_ts(),
            completed_at: None,
            active_ms: 0,
        };
        self.inner.log.write(format!("#{} added {}", id.0, short_url(&rec.url)));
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

    /// Unfinished downloads only (cheap to call on every UI tick; the
    /// finished list changes only on events).
    pub fn list_active(&self) -> Vec<DownloadInfo> {
        let st = self.inner.state.lock().unwrap();
        st.order
            .iter()
            .filter_map(|id| st.items.get(id))
            .filter(|i| i.rec.status != Status::Completed)
            .map(Item::info)
            .collect()
    }

    pub fn get(&self, id: DownloadId) -> Option<DownloadInfo> {
        self.inner.state.lock().unwrap().items.get(&id).map(Item::info)
    }

    pub fn pause(&self, id: DownloadId) -> Result<()> {
        self.inner.with_item(id, |st, item| {
            item.retry_at = None;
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
                item.rec.error_kind = None;
                item.rec.auto_retries = 0;
                item.retry_at = None;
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
        if item.moving_to.is_some() {
            return Err(Error::File("the file is being moved".into()));
        }
        if item.run.is_some() || matches!(item.rec.status, Status::Completed | Status::Verifying) {
            return Ok(());
        }
        item.rec.lane = Lane::Now;
        item.rec.auto_retries = 0;
        item.retry_at = None;
        inner.start_item(&mut st, id);
        Ok(())
    }

    /// Everything stops: the queues, and what was started alone.
    pub fn pause_all(&self) {
        let ids: Vec<_> = {
            let mut st = self.inner.state.lock().unwrap();
            let open: Vec<_> = st.queue_rt.iter().filter(|(_, r)| r.running).map(|(q, _)| *q).collect();
            for q in open {
                // stopped by hand, not finished: no end action and no "queue finished"
                let _ = self.inner.close_queue(&mut st, q);
            }
            st.order.clone()
        };
        for id in ids {
            let _ = self.pause(id);
        }
        self.inner.emit(Event::SettingsChanged);
    }

    /// Removes a download from the list. With `delete_file`, its file goes to
    /// the Recycle Bin (never deleted for good). For a few seconds
    /// [`Engine::undo_remove`] brings it back; the file is touched only after.
    pub fn remove(&self, id: DownloadId, delete_file: bool) -> Result<()> {
        let mut st = self.inner.state.lock().unwrap();
        let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
        if item.moving_to.is_some() {
            return Err(Error::File("the file is being moved".into()));
        }
        if let Some(run) = &mut item.run {
            // Finished off in `finish` once the task lets go of the file.
            run.remove = Some(delete_file);
            run.cancel.cancel();
            return Ok(());
        }
        self.inner.take_out(&mut st, id, delete_file);
        drop(st);
        self.inner.emit(Event::Removed(id));
        Ok(())
    }

    /// Brings back a download removed in the last few seconds.
    pub fn undo_remove(&self, id: DownloadId) -> Result<()> {
        let mut st = self.inner.state.lock().unwrap();
        let i = st.undo.iter().position(|r| r.rec.id == id).ok_or(Error::NotFound(id))?;
        let r = st.undo.remove(i);
        let mut rec = r.rec;
        if matches!(rec.status, Status::Running | Status::Verifying) {
            rec.status = Status::Paused;
        }
        let at = r.index.min(st.order.len());
        st.order.insert(at, id);
        let done = rec.status == Status::Completed;
        st.items.insert(id, Item::new(rec));
        st.dirty = true;
        st.history_dirty |= done;
        drop(st);
        self.inner.emit(Event::Added(id));
        Ok(())
    }

    /// Gives a download a new address and keeps what is already downloaded
    /// (for links that expired). New cookies or referrer from the browser
    /// replace the old ones when given.
    pub fn set_link(
        &self,
        id: DownloadId,
        url: &str,
        referrer: Option<String>,
        headers: Option<Vec<(String, String)>>,
    ) -> Result<()> {
        let parsed = parse_link(url)?;
        {
            let st = self.inner.state.lock().unwrap();
            let item = st.items.get(&id).ok_or(Error::NotFound(id))?;
            if item.run.is_some() || item.moving_to.is_some() {
                return Err(Error::File("pause the download first".into()));
            }
        }
        self.inner.with_item(id, |st, item| {
            if item.run.is_none() {
                item.rec.url = parsed.to_string();
                item.rec.final_url = None;
                if let Some(ref mut s) = item.rec.stream {
                    s.media_url = parsed.to_string();
                }
                if let Some(r) = referrer.filter(|r| !r.is_empty()) {
                    item.rec.referrer = Some(r);
                }
                if let Some(h) = headers {
                    item.rec.headers = h;
                }
                st.dirty = true;
            }
        })
    }

    /// Same as [`Engine::set_link`] with the old cookies and referrer.
    pub fn set_url(&self, id: DownloadId, url: &str) -> Result<()> {
        self.set_link(id, url, None, None)
    }

    /// An unfinished download that a fresh link from the browser can
    /// continue (strict check, F-23): requires matching file name AND known
    /// equal positive size; never matches when either size is unknown.
    pub fn find_link_target(&self, file_name: &str, size: Option<u64>) -> Option<DownloadId> {
        self.find_link_target_inner(None, file_name, size, None)
    }

    /// Stricter variant with URL and ETag: paused downloads also require the
    /// same host (or matching strong ETag), and expired downloads require the
    /// same host/site or matching ETag, so unrelated downloads are never hijacked.
    pub fn find_link_target_for(
        &self,
        url: &str,
        file_name: &str,
        size: Option<u64>,
        etag: Option<&str>,
    ) -> Option<DownloadId> {
        self.find_link_target_inner(Some(url), file_name, size, etag)
    }

    fn find_link_target_inner(
        &self,
        url: Option<&str>,
        file_name: &str,
        size: Option<u64>,
        etag: Option<&str>,
    ) -> Option<DownloadId> {
        let name = filename::sanitize_file_name(file_name.trim()).to_lowercase();
        if name.is_empty() {
            return None;
        }
        let strong_etag = etag.filter(|e| !e.is_empty() && !e.starts_with("W/"));
        let new_host = url.and_then(host_of);
        let st = self.inner.state.lock().unwrap();
        st.order.iter().filter_map(|id| st.items.get(id)).find_map(|i| {
            let r = &i.rec;
            if i.run.is_some() || !r.started || r.is_post() || r.stream.is_some() || r.mux.is_some() {
                return None;
            }
            let needs_refresh = r.status == Status::Failed && r.error_kind.is_some_and(|k| k.needs_new_link());
            let waiting = r.status == Status::Paused || needs_refresh;
            if !waiting {
                return None;
            }
            let same_name = r.file_name.as_deref().map(str::to_lowercase).as_deref() == Some(name.as_str());
            if !same_name {
                return None;
            }
            let same_etag = strong_etag.is_some() && r.etag.as_deref() == strong_etag;
            let same_size = matches!((size, r.total), (Some(a), Some(b)) if a > 0 && a == b);
            if !same_size && !same_etag {
                return None;
            }
            if let Some(nh) = new_host.as_deref() {
                let old_host = host_of(&r.url);
                let same_host = old_host.as_deref() == Some(nh);
                let same_site = old_host.as_deref().is_some_and(|oh| same_registrable_domain(oh, nh));
                if r.status == Status::Paused && !same_host && !same_etag {
                    return None;
                }
                if needs_refresh && !same_site && !same_etag {
                    return None;
                }
            }
            Some(r.id)
        })
    }

    /// Continues a download with a fresh link (new cookies and referrer
    /// from the browser) and keeps what is already downloaded.
    pub fn refresh_link(&self, id: DownloadId, req: AddRequest) -> Result<()> {
        self.set_link(id, &req.url, req.referrer, Some(req.headers))?;
        self.resume(id)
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

    /// Network route of one download (applies from its next start).
    pub fn set_route(&self, id: DownloadId, route: Route) -> Result<()> {
        self.inner.with_item(id, |st, item| {
            item.rec.route = route;
            st.dirty = true;
        })
    }

    /// Now: it runs as soon as its queue has a free slot. Later: it waits until its queue is started.
    pub fn set_lane(&self, id: DownloadId, lane: Lane) -> Result<()> {
        self.place(id, None, Some(lane))
    }

    /// Moves a download into another queue; it stays Now or Later. `None`: into the default queue, as Now.
    pub fn set_queue(&self, id: DownloadId, queue: Option<QueueId>) -> Result<()> {
        match queue {
            Some(q) => self.place(id, Some(q), None),
            None => self.place(id, Some(DEFAULT_QUEUE), Some(Lane::Now)),
        }
    }

    fn place(&self, id: DownloadId, queue: Option<QueueId>, lane: Option<Lane>) -> Result<()> {
        let mut st = self.inner.state.lock().unwrap();
        let Some(rec) = st.items.get(&id).map(|i| &i.rec) else { return Err(Error::NotFound(id)) };
        let qid = queue.or(rec.queue).unwrap_or(DEFAULT_QUEUE);
        let lane = lane.unwrap_or(rec.lane);
        if !st.settings.queues.iter().any(|q| q.id == qid) {
            return Err(Error::Queue(format!("queue {qid} not found")));
        }
        let others = st.items.values().filter(|o| o.rec.id != id && o.run.is_some() && o.rec.queue == Some(qid)).count();
        let full = others >= queue_limit(&st.settings, qid);
        let open = st.queue_rt.get(&qid).is_some_and(|r| r.running);
        let item = st.items.get_mut(&id).unwrap();
        let moved = item.rec.queue != Some(qid);
        item.rec.queue = Some(qid);
        item.rec.lane = lane;
        let mut joined = false;
        if let Some(run) = item.run.as_mut() {
            if (lane == Lane::Later && !open) || (moved && full) {
                run.after_stop = Status::Queued;
                run.cancel.cancel();
            } else {
                joined = lane == Lane::Later;
            }
        }
        let done = item.rec.status == Status::Completed;
        if joined {
            st.queue_rt.entry(qid).or_default().had_work = true;
        }
        st.dirty = true;
        st.history_dirty |= done;
        drop(st);
        self.inner.emit(Event::Changed(id));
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

    /// Renames a download. A finished file is renamed on disk; an unfinished
    /// one keeps the new name for the end. Not while it runs.
    pub fn rename(&self, id: DownloadId, new_name: &str) -> Result<()> {
        let name = filename::sanitize_file_name(new_name.trim());
        if name.is_empty() {
            return Err(Error::File("the name is empty".into()));
        }
        self.relocate(id, None, Some(name))
    }

    /// Moves a download to another folder. A finished file is moved on disk
    /// (also to another drive); an unfinished one moves its part file. Not
    /// while it runs.
    pub fn move_to_folder(&self, id: DownloadId, dir: impl Into<PathBuf>) -> Result<()> {
        self.relocate(id, Some(dir.into()), None)
    }

    fn relocate(&self, id: DownloadId, dir: Option<PathBuf>, name: Option<String>) -> Result<()> {
        struct MoveGuard<'a> {
            inner: &'a Inner,
            id: DownloadId,
            armed: bool,
        }
        impl Drop for MoveGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    if let Ok(mut st) = self.inner.state.lock()
                        && let Some(it) = st.items.get_mut(&self.id)
                    {
                        it.moving_to = None;
                    }
                    self.inner.wake.notify_one();
                }
            }
        }

        let same_path = |a: &Path, b: &Path| {
            if cfg!(windows) {
                a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
            } else {
                a == b
            }
        };

        let (new_dir, new_name, target, done, from, to, is_mux) = {
            let mut st = self.inner.state.lock().unwrap();
            let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
            if item.run.is_some() || item.rec.status == Status::Verifying {
                return Err(Error::File("pause the download first".into()));
            }
            if item.moving_to.is_some() {
                return Err(Error::File("the file is already being moved".into()));
            }
            let Some(old) = item.rec.path.clone() else {
                // Not started yet: just remember the wishes.
                if let Some(d) = dir {
                    item.rec.dir = Some(d);
                }
                if let Some(n) = name {
                    item.rec.file_name = Some(n);
                    item.rec.name_from_user = true;
                }
                st.dirty = true;
                drop(st);
                self.inner.emit(Event::Changed(id));
                return Ok(());
            };
            let new_dir = dir.clone().unwrap_or_else(|| old.parent().unwrap_or(Path::new(".")).to_path_buf());
            let new_name = name.clone().unwrap_or_else(|| old.file_name().unwrap_or_default().to_string_lossy().into());
            let target = new_dir.join(&new_name);
            if target == old {
                return Ok(());
            }
            let same_file_ci = cfg!(windows)
                && old.parent() == Some(new_dir.as_path())
                && old.file_name().is_some_and(|o| o.to_string_lossy().to_lowercase() == new_name.to_lowercase());
            if !same_file_ci && (target.exists() || part_path(&target).exists()) {
                return Err(Error::File(format!("{} already exists", target.display())));
            }
            let target_taken = st.items.values().any(|other| {
                other.rec.id != id
                    && ((other.rec.status != Status::Completed
                        && other.rec.path.as_deref().is_some_and(|p| same_path(p, &target)))
                        || other.moving_to.as_deref().is_some_and(|p| same_path(p, &target)))
            });
            if !same_file_ci && target_taken {
                return Err(Error::File(format!("{} is already used by another download", target.display())));
            }
            let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
            let done = item.rec.status == Status::Completed;
            let from = if done { old.clone() } else { item.rec.part_file().expect("has a path") };
            let moved = Record { path: Some(target.clone()), ..item.rec.clone() };
            let to = if done { target.clone() } else { moved.part_file().expect("has a path") };
            let is_mux = !done && item.rec.mux.is_some();
            item.moving_to = Some(target.clone());
            (new_dir, new_name, target, done, from, to, is_mux)
        };

        // File I/O (including cross-drive copy) runs with no lock held.
        let mut guard = MoveGuard { inner: &self.inner, id, armed: true };
        std::fs::create_dir_all(&new_dir).map_err(|e| Error::File(format!("can't create {}: {e}", new_dir.display())))?;
        if from != to {
            if from.exists() {
                move_file(&from, &to).map_err(|e| Error::File(format!("can't move the file: {e}")))?;
            } else if done {
                return Err(Error::File("the file is no longer there".into()));
            }
            if is_mux {
                for (src, dst) in [
                    (crate::mux::video_part(&from), crate::mux::video_part(&to)),
                    (crate::mux::audio_part(&from), crate::mux::audio_part(&to)),
                ] {
                    if src.exists() {
                        move_file(&src, &dst).map_err(|e| Error::File(format!("can't move the file: {e}")))?;
                    }
                }
            }
        }

        let mut st = self.inner.state.lock().unwrap();
        guard.armed = false;
        let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
        item.moving_to = None;
        item.rec.path = Some(target);
        item.rec.file_name = Some(new_name);
        if name.is_some() {
            item.rec.name_from_user = true;
        }
        if dir.is_some() {
            item.rec.dir = Some(new_dir);
        }
        item.file_missing = false;
        st.dirty = true;
        st.history_dirty |= done;
        drop(st);
        self.inner.log.write(format!("#{} moved or renamed", id.0));
        self.inner.emit(Event::Changed(id));
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Downloads with the same link, or a finished file with the same name.
    /// For "Already downloaded on ... Open / Download again".
    pub fn find_duplicates(&self, url: &str, file_name: Option<&str>) -> Vec<DownloadInfo> {
        let key = link_key(url);
        let name = file_name.map(|n| filename::sanitize_file_name(n.trim()).to_lowercase());
        let st = self.inner.state.lock().unwrap();
        st.order
            .iter()
            .filter_map(|id| st.items.get(id))
            .filter(|i| {
                let r = &i.rec;
                link_key(&r.url) == key
                    || r.final_url.as_deref().map(link_key).as_deref() == Some(key.as_str())
                    || (name.is_some()
                        && r.status == Status::Completed
                        && r.file_name.as_deref().map(str::to_lowercase) == name)
            })
            .map(Item::info)
            .collect()
    }

    /// Checks now whether finished files are still where they were saved.
    /// (It also runs by itself every 30 s.)
    pub fn check_files(&self) {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || inner.check_files());
    }

    /// Asks the server about a link (name, size, resume support) without
    /// downloading it. For showing details before the user commits.
    pub async fn inspect(&self, req: &AddRequest) -> Result<crate::types::FileProbe> {
        self.inspect_detailed(req).await.map(|d| d.probe)
    }

    /// Like [`Engine::inspect`], also returning attachment flag, final URL, and ETag.
    pub async fn inspect_detailed(&self, req: &AddRequest) -> Result<crate::download::DetailedProbe> {
        let asked = {
            let mut g = self.inner.asked.lock().unwrap();
            g.retain(|_, (t, _)| t.elapsed() < ASKED_FOR);
            g.get(&req.url).map(|x| x.1.clone())
        };
        match asked.filter(|_| req.file_name.is_none()) {
            Some(a) => a.get_or_try_init(|| self.ask_server(req)).await.cloned(),
            None => self.ask_server(req).await,
        }
    }

    /// A small file of the web in memory (RDM's own update), at most `max` bytes, through the app's proxy setting.
    pub async fn fetch(&self, url: &str, max: u64, progress: impl Fn(u64)) -> std::result::Result<Vec<u8>, String> {
        let client = self.inner.state.lock().unwrap().client_for(&Route::Default);
        let limit = Duration::from_secs(30);
        let late = |_| "no answer".to_string();
        let mut r = tokio::time::timeout(limit, client.get(url).send()).await.map_err(late)?.map_err(|e| http::error_text(&e))?;
        if !r.status().is_success() {
            return Err(format!("the server answered {}", r.status().as_u16()));
        }
        let mut data = Vec::new();
        while let Some(part) = tokio::time::timeout(limit, r.chunk()).await.map_err(late)?.map_err(|e| e.to_string())? {
            if (data.len() + part.len()) as u64 > max {
                return Err("the answer is too large".into());
            }
            data.extend_from_slice(&part);
            progress(data.len() as u64);
        }
        Ok(data)
    }

    /// Asks the servers about these links in the background, a few at a time. A newer call replaces the older one.
    pub fn ask_ahead(&self, reqs: Vec<AddRequest>) {
        {
            let mut g = self.inner.asked.lock().unwrap();
            g.retain(|_, (t, a)| t.elapsed() < ASKED_FOR && a.initialized());
            for r in &reqs {
                g.entry(r.url.clone()).or_insert_with(|| (Instant::now(), Asked::default()));
            }
        }
        let me = self.clone();
        let task = tokio::spawn(async move {
            let t0 = Instant::now();
            let n = reqs.len();
            let slots = Arc::new(tokio::sync::Semaphore::new(12));
            let mut set = tokio::task::JoinSet::new();
            for r in reqs {
                let (me, slots) = (me.clone(), slots.clone());
                set.spawn(async move {
                    let _slot = slots.acquire_owned().await;
                    me.inspect_detailed(&r).await.is_ok()
                });
            }
            let mut ok = 0;
            while let Some(r) = set.join_next().await {
                ok += usize::from(r.unwrap_or(false));
            }
            me.inner.log.write(format!("asked ahead about {n} links: {ok} answered, {:.1} s", t0.elapsed().as_secs_f32()));
        });
        if let Some(old) = self.inner.asking.lock().unwrap().replace(task.abort_handle()) {
            old.abort();
        }
    }

    async fn ask_server(&self, req: &AddRequest) -> Result<crate::download::DetailedProbe> {
        let url = parse_link(&req.url)?;
        let (client, alt_client, settings) = {
            let mut st = self.inner.state.lock().unwrap();
            let host = url.host_str().map(str::to_ascii_lowercase).unwrap_or_default();
            let proxy_set = match &st.settings.proxy {
                crate::ProxyConfig::None => false,
                crate::ProxyConfig::System => sys::system_proxy_on(),
                _ => true,
            };
            if req.route == Route::Default && st.settings.smart_route && proxy_set {
                let needs_proxy = self.inner.routes.lock().unwrap().get(&host).copied();
                if needs_proxy == Some(true) {
                    (st.client.clone(), None, st.settings.clone())
                } else {
                    (st.client_for(&Route::Direct), Some(st.client.clone()), st.settings.clone())
                }
            } else {
                (st.client_for(&req.route), None, st.settings.clone())
            }
        };
        let name = req.file_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if let Some(proxy) = alt_client {
            let direct_timeout = Duration::from_secs(settings.read_timeout_secs.min(8));
            match download::inspect_detailed_with_timeout(&client, &settings, url.as_str(), &req.headers, req.referrer.as_deref(), name, direct_timeout).await {
                Ok(p) => return Ok(p),
                Err(_) => {
                    return download::inspect_detailed_with_timeout(&proxy, &settings, url.as_str(), &req.headers, req.referrer.as_deref(), name, Duration::from_secs(20))
                        .await
                        .map_err(Error::Http);
                }
            }
        }
        download::inspect_detailed_with_timeout(&client, &settings, url.as_str(), &req.headers, req.referrer.as_deref(), name, Duration::from_secs(20))
            .await
            .map_err(Error::Http)
    }

    /// All configured queues in display order, with their current running state.
    pub fn queues(&self) -> Vec<QueueState> {
        let st = self.inner.state.lock().unwrap();
        st.settings
            .queues
            .iter()
            .map(|q| QueueState {
                queue: q.clone(),
                running: st.queue_rt.get(&q.id).is_some_and(|r| r.running),
            })
            .collect()
    }

    /// Creates a new named queue and saves settings.
    pub fn add_queue(&self, name: &str) -> Result<QueueId> {
        let trimmed = name.trim();
        let len = trimmed.chars().count();
        if len == 0 || len > 60 {
            return Err(Error::Queue("queue name must be 1 to 60 characters".into()));
        }
        let lower = trimmed.to_lowercase();
        let _save = self.inner.save_lock.lock().unwrap();
        let (id, new_settings) = {
            let st = self.inner.state.lock().unwrap();
            if st.settings.queues.iter().any(|q| !q.name.is_empty() && q.name.to_lowercase() == lower) {
                return Err(Error::Queue("a queue with that name already exists".into()));
            }
            let id = st.next_queue_id.max(DEFAULT_QUEUE + 1);
            let mut new_settings = (*st.settings).clone();
            new_settings.queues.push(Queue {
                id,
                name: trimmed.to_string(),
                schedule: crate::Schedule::default(),
                end_action: LaterEndAction::Nothing,
                max_active: (st.settings.max_concurrent as u32).clamp(1, 16),
                speed_limit: 0,
            });
            (id, new_settings)
        };
        self.inner.store.save(SETTINGS_FILE, &new_settings)?;
        {
            let mut st = self.inner.state.lock().unwrap();
            st.next_queue_id = id.saturating_add(1);
            st.settings = Arc::new(new_settings);
            st.dirty = true;
        }
        drop(_save);
        self.inner.emit(Event::SettingsChanged);
        Ok(id)
    }

    /// Updates an existing queue's settings (name, schedule, end_action, max_active).
    pub fn update_queue(&self, q: Queue) -> Result<()> {
        let mut q = q.normalized();
        let trimmed = q.name.trim().to_string();
        if q.id != DEFAULT_QUEUE {
            let len = trimmed.chars().count();
            if len == 0 || len > 60 {
                return Err(Error::Queue("queue name must be 1 to 60 characters".into()));
            }
        } else if trimmed.chars().count() > 60 {
            return Err(Error::Queue("queue name must be at most 60 characters".into()));
        }
        q.name = trimmed;
        let lower = q.name.to_lowercase();
        let _save = self.inner.save_lock.lock().unwrap();
        let new_settings = {
            let st = self.inner.state.lock().unwrap();
            if !q.name.is_empty()
                && st
                    .settings
                    .queues
                    .iter()
                    .any(|x| x.id != q.id && !x.name.is_empty() && x.name.to_lowercase() == lower)
            {
                return Err(Error::Queue("a queue with that name already exists".into()));
            }
            let mut new_settings = (*st.settings).clone();
            let Some(slot) = new_settings.queues.iter_mut().find(|x| x.id == q.id) else {
                return Err(Error::Queue(format!("queue {} not found", q.id)));
            };
            *slot = q;
            new_settings
        };
        self.inner.store.save(SETTINGS_FILE, &new_settings)?;
        {
            let mut st = self.inner.state.lock().unwrap();
            st.settings = Arc::new(new_settings);
        }
        drop(_save);
        self.inner.emit(Event::SettingsChanged);
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Removes a queue. Its downloads move to the end of `DEFAULT_QUEUE`.
    pub fn remove_queue(&self, id: QueueId) -> Result<()> {
        if id == DEFAULT_QUEUE {
            return Err(Error::Queue("the default queue cannot be removed".into()));
        }
        let _save = self.inner.save_lock.lock().unwrap();
        let new_settings = {
            let st = self.inner.state.lock().unwrap();
            if !st.settings.queues.iter().any(|q| q.id == id) {
                return Err(Error::Queue(format!("queue {id} not found")));
            }
            let mut new_settings = (*st.settings).clone();
            new_settings.queues.retain(|q| q.id != id);
            new_settings
        };
        self.inner.store.save(SETTINGS_FILE, &new_settings)?;
        let moved = {
            let mut st = self.inner.state.lock().unwrap();
            let default_max = new_settings.max_concurrent;
            st.settings = Arc::new(new_settings);
            st.queue_rt.remove(&id);
            if st.pending_end.as_ref().is_some_and(|p| p.queue == id) {
                st.pending_end = None;
            }
            let default_running = st.queue_rt.get(&DEFAULT_QUEUE).is_some_and(|r| r.running);
            let mut cur_default_running = st
                .items
                .values()
                .filter(|i| i.run.is_some() && i.rec.queue == Some(DEFAULT_QUEUE))
                .count();
            let mut moved = Vec::new();
            for &dl_id in &st.order {
                if let Some(it) = st.items.get(&dl_id)
                    && it.rec.queue == Some(id)
                {
                    moved.push(dl_id);
                }
            }
            let mut default_took_running = false;
            let mut moved_done = false;
            for &dl_id in &moved {
                st.order.retain(|x| *x != dl_id);
                st.order.push(dl_id);
                if let Some(it) = st.items.get_mut(&dl_id) {
                    it.rec.queue = Some(DEFAULT_QUEUE);
                    if it.rec.status == Status::Completed {
                        moved_done = true;
                    }
                    if let Some(run) = it.run.as_mut() {
                        if (it.rec.lane == Lane::Now || default_running) && cur_default_running < default_max {
                            cur_default_running += 1;
                            default_took_running |= it.rec.lane == Lane::Later;
                        } else {
                            run.after_stop = Status::Queued;
                            run.cancel.cancel();
                        }
                    }
                }
            }
            st.history_dirty |= moved_done;
            if default_took_running {
                st.queue_rt.entry(DEFAULT_QUEUE).or_default().had_work = true;
            }
            st.dirty = true;
            moved
        };
        drop(_save);
        for dl_id in moved {
            self.inner.emit(Event::Changed(dl_id));
        }
        self.inner.emit(Event::SettingsChanged);
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Starts running a queue now, from its top: everything unfinished in it, paused and failed ones too.
    pub fn start_queue(&self, id: QueueId) {
        let mut st = self.inner.state.lock().unwrap();
        if !st.settings.queues.iter().any(|q| q.id == id) {
            return;
        }
        let mut changed = vec![];
        let mut runs = false;
        for item in st.items.values_mut().filter(|i| i.rec.queue.unwrap_or(DEFAULT_QUEUE) == id) {
            if let Some(run) = &mut item.run {
                // on its way to a pause: it goes on after all
                if run.after_stop == Status::Paused {
                    run.after_stop = Status::Queued;
                }
                runs = true;
            } else if matches!(item.rec.status, Status::Paused | Status::Failed | Status::Queued) {
                item.rec.status = Status::Queued;
                item.rec.error = None;
                item.rec.error_kind = None;
                item.rec.auto_retries = 0;
                item.retry_at = None;
            } else {
                continue;
            }
            item.rec.lane = Lane::Later;
            changed.push(item.rec.id);
        }
        let rt = st.queue_rt.entry(id).or_default();
        if !rt.running {
            rt.counts = (0, 0);
            rt.had_work = runs;
        }
        rt.running = true;
        st.dirty = true;
        drop(st);
        for dl in changed {
            self.inner.emit(Event::Changed(dl));
        }
        self.inner.emit(Event::SettingsChanged);
        self.inner.wake.notify_one();
    }

    /// Stops a queue; its running downloads go back to waiting, also those started alone meanwhile.
    pub fn stop_queue(&self, id: QueueId) {
        let mut st = self.inner.state.lock().unwrap();
        if !st.settings.queues.iter().any(|q| q.id == id) {
            return;
        }
        for item in st.items.values_mut().filter(|i| i.rec.queue.unwrap_or(DEFAULT_QUEUE) == id) {
            if item.run.is_some() || item.rec.status == Status::Queued || item.retry_at.is_some() {
                item.rec.lane = Lane::Later;
                if item.retry_at.take().is_some() {
                    item.rec.status = Status::Queued;
                    item.rec.error = None;
                    item.rec.error_kind = None;
                }
            }
        }
        let event = self.inner.close_queue(&mut st, id);
        drop(st);
        if let Some(e) = event {
            self.inner.emit(e);
        }
        self.inner.emit(Event::SettingsChanged);
        self.inner.wake.notify_one();
    }

    /// Checks a finished file against a checksum (sets it on the download).
    pub fn verify(&self, id: DownloadId, checksum: &str) -> Result<()> {
        let ck = Checksum::parse(checksum).ok_or_else(|| Error::InvalidChecksum(checksum.into()))?;
        let mut st = self.inner.state.lock().unwrap();
        let item = st.items.get_mut(&id).ok_or(Error::NotFound(id))?;
        if item.moving_to.is_some() {
            return Err(Error::File("the file is being moved".into()));
        }
        item.rec.checksum = Some(ck);
        item.rec.checksum_ok = None;
        let done = item.rec.status == Status::Completed;
        st.dirty = true;
        st.history_dirty |= done;
        if done {
            self.inner.clone().verify_item(&mut st, id);
        } else {
            drop(st);
            self.inner.emit(Event::Changed(id));
        }
        Ok(())
    }

    /// The engine's log file (for "send a report").
    pub fn log_path(&self) -> PathBuf {
        self.inner.store.path("engine.log")
    }

    /// Data directory owned by this engine (`<data_dir>/tools`, settings, etc.).
    pub fn data_dir(&self) -> PathBuf {
        self.inner.store.dir().to_path_buf()
    }

    /// Status of the optional site extractor component (`yt-dlp` + `QuickJS-ng`).
    pub fn component_status(&self) -> crate::site::ComponentStatus {
        crate::site::status(self.inner.store.dir())
    }

    /// Starts downloading `yt-dlp` + `QuickJS-ng` into `<data_dir>/tools` in the background.
    pub fn install_component(&self) -> crate::site::ComponentStatus {
        let client = self.inner.state.lock().unwrap().client.clone();
        crate::site::start_install(self.inner.store.dir().to_path_buf(), client)
    }

    /// Extracts clean downloadable video/audio quality rows for a watch page (YouTube, ...).
    pub async fn formats(
        &self,
        req: &AddRequest,
    ) -> std::result::Result<crate::site::FormatsOutput, crate::site::SiteError> {
        let (settings, client) = {
            let mut st = self.inner.state.lock().unwrap();
            (st.settings.clone(), st.client_for(&req.route))
        };
        let route_proxy = match &req.route {
            Route::Proxy { proxy } => Some(proxy),
            _ => None,
        };
        let t0 = Instant::now();
        let r = crate::site::probe_formats(self.inner.store.dir(), &settings, &client, &req.url, &req.headers, route_proxy, false).await;
        self.inner.log.write(formats_line(&req.url, t0, &r, ""));
        Ok(r?.output)
    }

    /// Reads the qualities of a page before the user asks for them. An error: the component is not there yet.
    pub fn read_ahead(&self, req: &AddRequest) -> std::result::Result<(), crate::site::SiteError> {
        let st = self.component_status();
        if st.loading {
            return Err(crate::site::SiteError::ComponentLoading { percent: st.percent });
        }
        if !st.installed {
            return Err(crate::site::SiteError::NeedsComponent { size: crate::site::COMPONENT_SIZE_BYTES });
        }
        let (settings, client) = {
            let mut st = self.inner.state.lock().unwrap();
            (st.settings.clone(), st.client_for(&req.route))
        };
        let route_proxy = match &req.route {
            Route::Proxy { proxy } => Some(proxy),
            _ => None,
        };
        let t0 = Instant::now();
        if let Some(read) = crate::site::read_ahead(self.inner.store.dir(), &settings, &client, &req.url, &req.headers, route_proxy) {
            let (inner, url) = (self.inner.clone(), req.url.clone());
            tokio::spawn(async move {
                let r = read.await;
                inner.log.write(formats_line(&url, t0, &r, " ahead"));
            });
        }
        Ok(())
    }

    /// A line in the engine's log from the outside (the browser bridge). Never links with their query, never cookies.
    pub fn note(&self, line: &str) {
        self.inner.log.write(line);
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        for h in handles {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if tokio::time::timeout(left, h).await.is_err() {
                break;
            }
        }
        self.inner.shutdown.cancel();
        let undo: Vec<Removed> = {
            let mut st = self.inner.state.lock().unwrap();
            st.awake = None;
            std::mem::take(&mut st.undo)
        };
        for r in undo {
            delete_files(&r.rec, r.delete_file);
        }
        self.inner.persist(true);
        self.inner.log.write("engine stopped");
        // The folder is free for the next engine as soon as this one is done.
        self.inner.lock.lock().unwrap().take();
    }
}

fn parse_link(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| Error::InvalidUrl(raw.into()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(Error::InvalidUrl(raw.into()));
    }
    Ok(url)
}

fn host_of(raw: &str) -> Option<String> {
    reqwest::Url::parse(raw.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
}

fn same_registrable_domain(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let tail = |h: &str| -> Option<String> {
        let parts: Vec<&str> = h.split('.').collect();
        if parts.len() < 2 {
            return None;
        }
        Some(format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]))
    };
    tail(a).is_some() && tail(a) == tail(b)
}

/// A link without its fragment, for comparing.
fn link_key(u: &str) -> String {
    match reqwest::Url::parse(u.trim()) {
        Ok(mut p) => {
            p.set_fragment(None);
            p.to_string()
        }
        Err(_) => u.trim().to_string(),
    }
}

/// Deletes the part file, and with `delete_file` moves a finished file to
/// the Recycle Bin.
fn delete_files(rec: &Record, delete_file: bool) {
    if let Some(p) = rec.part_file() {
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(crate::mux::video_part(&p));
        let _ = std::fs::remove_file(crate::mux::audio_part(&p));
    }
    if delete_file
        && rec.status == Status::Completed
        && let Some(p) = rec.path.as_deref().filter(|p| p.exists())
    {
        let _ = sys::recycle(p);
    }
}

impl Item {
    fn new(rec: Record) -> Item {
        Item {
            last_bytes: rec.downloaded,
            rec,
            run: None,
            speed: 0.0,
            last_at: Instant::now(),
            retry_at: None,
            retry_of: 0,
            net_check_at: Instant::now(),
            net_checking: false,
            file_missing: false,
            moving_to: None,
        }
    }

    fn downloaded(&self) -> u64 {
        let d = match &self.run {
            Some(r) => r.live.downloaded.load(Ordering::Relaxed),
            None => self.rec.downloaded,
        };
        // An endgame race counts the same bytes twice for a moment.
        self.rec.total.map_or(d, |t| d.min(t))
    }

    fn info(&self) -> DownloadInfo {
        let r = &self.rec;
        // The counter of a race holds bytes twice; the parts know what is really there.
        let downloaded = match (&self.run, r.total) {
            (Some(run), Some(t)) if r.resumable && r.stream.is_none() && r.mux.is_none() && !run.live.finishing.load(Ordering::Relaxed) => {
                run.live.missing().map_or_else(|| self.downloaded(), |m| t.saturating_sub(m))
            }
            _ => self.downloaded(),
        };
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
        let retry = match (&self.run, self.retry_at) {
            // A connection waiting to retry matters only while nothing flows.
            (Some(run), _) if self.speed < 1024.0 => run.live.retry_info(),
            (Some(_), _) => None,
            (None, Some(at)) => Some(RetryInfo {
                attempt: r.auto_retries + 1,
                of: self.retry_of,
                in_secs: at.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64,
                whole: true,
            }),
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
            queue: Some(r.queue.unwrap_or(DEFAULT_QUEUE)),
            total: r.total,
            downloaded,
            speed,
            eta,
            connections,
            resumable: r.resumable || !r.started,
            segments,
            error: r.error.clone(),
            error_kind: r.error_kind,
            retry,
            file_missing: self.file_missing,
            route: r.route.clone(),
            source: r.source.clone(),
            referrer: r.referrer.clone(),
            checksum: r.checksum.clone(),
            checksum_ok: r.checksum_ok,
            speed_limit: r.speed_limit,
            added_at: r.added_at,
            completed_at: r.completed_at,
            active_ms: r.active_ms,
            finishing: self.run.as_ref().is_some_and(|x| x.live.finishing.load(Ordering::Relaxed)),
        }
    }
}

impl State {
    fn client_for(&mut self, route: &Route) -> Client {
        let proxy = match route {
            Route::Default => return self.client.clone(),
            Route::Direct => crate::ProxyConfig::None,
            Route::Proxy { proxy } => proxy.clone(),
        };
        let key = serde_json::to_string(route).unwrap_or_default();
        if let Some(c) = self.route_clients.get(&key) {
            return c.clone();
        }
        match http::build_client(&Settings { proxy, ..(*self.settings).clone() }) {
            Ok(c) => {
                self.route_clients.insert(key, c.clone());
                c
            }
            Err(_) => self.client.clone(),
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
        let done = item.rec.status == Status::Completed;
        st.items.insert(id, item);
        st.history_dirty |= done && st.dirty;
        drop(st);
        self.emit(Event::Changed(id));
        Ok(())
    }

    /// Takes a stopped download out of the list and keeps it for Undo.
    fn take_out(&self, st: &mut State, id: DownloadId, delete_file: bool) {
        let Some(item) = st.items.remove(&id) else { return };
        let index = st.order.iter().position(|x| *x == id).unwrap_or(st.order.len());
        st.order.retain(|x| *x != id);
        st.dirty = true;
        st.history_dirty |= item.rec.status == Status::Completed;
        self.log.write(format!("#{} removed{}", id.0, if delete_file { " with its file" } else { "" }));
        st.undo.push(Removed { at: Instant::now(), rec: item.rec, index, delete_file });
    }

    fn close_queue(self: &Arc<Self>, st: &mut State, qid: QueueId) -> Option<Event> {
        let rt = st.queue_rt.entry(qid).or_default();
        let was_open = rt.running;
        rt.running = false;
        let had_work = std::mem::take(&mut rt.had_work);
        let (finished, failed) = std::mem::take(&mut rt.counts);
        for item in st.items.values_mut() {
            if item.rec.lane == Lane::Later
                && item.rec.queue.unwrap_or(DEFAULT_QUEUE) == qid
                && let Some(run) = &mut item.run
            {
                run.after_stop = Status::Queued;
                run.cancel.cancel();
            }
        }
        st.dirty = true;
        if was_open && had_work {
            Some(Event::QueueFinished { queue: qid, finished, failed, action: LaterEndAction::Nothing })
        } else {
            None
        }
    }

    fn start_item(self: &Arc<Self>, st: &mut State, id: DownloadId) {
        let qid = st.items.get(&id).and_then(|i| i.rec.queue).unwrap_or(DEFAULT_QUEUE);
        let above = st.queue_limiter(qid);
        let (client, alt_client, host) = {
            let Some(item) = st.items.get(&id) else { return };
            let route = item.rec.route.clone();
            let host = reqwest::Url::parse(&item.rec.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                .unwrap_or_default();
            // Smart route: with a proxy set, try a site directly first;
            // a site known to be filtered goes straight to the proxy.
            let proxy_set = match &st.settings.proxy {
                crate::ProxyConfig::None => false,
                crate::ProxyConfig::System => sys::system_proxy_on(),
                _ => true,
            };
            if route == Route::Default && st.settings.smart_route && proxy_set {
                let needs_proxy = self.routes.lock().unwrap().get(&host).copied();
                if needs_proxy == Some(true) {
                    (st.client.clone(), None, host)
                } else {
                    (st.client_for(&Route::Direct), Some(st.client.clone()), host)
                }
            } else {
                (st.client_for(&route), None, host)
            }
        };
        let settings = st.settings.clone();
        let staging_dir = Some(self.store.path("parts"));
        let Some(item) = st.items.get_mut(&id) else { return };
        item.rec.status = Status::Running;
        item.rec.error = None;
        item.rec.error_kind = None;
        item.rec.checksum_ok = None;
        item.retry_at = None;
        let cancel = CancellationToken::new();
        let live = Arc::new(Live::default());
        live.downloaded.store(item.rec.downloaded, Ordering::Relaxed);
        let limiter = Arc::new(RateLimiter::new(item.rec.speed_limit));
        limiter.set_parent(&above);
        let job = Job {
            rec: item.rec.clone(),
            client,
            settings,
            dl_limiter: limiter.clone(),
            global_limiter: self.global_limiter.clone(),
            cancel: cancel.clone(),
            live: live.clone(),
            sink: self.clone(),
            staging_dir,
            data_dir: self.store.dir().to_path_buf(),
            alt_client,
            host,
        };
        item.speed = 0.0;
        item.last_bytes = item.rec.downloaded;
        item.last_at = Instant::now();
        self.log.write(format!("#{} started", id.0));
        let inner = self.clone();
        let handle = tokio::spawn(async move {
            let outcome = download::run(job).await;
            inner.finish(id, outcome);
        });
        item.run = Some(Running { cancel, live, limiter, after_stop: Status::Paused, remove: None, handle: Some(handle), counted: Instant::now() });
        st.dirty = true;
        self.emit(Event::Changed(id));
    }

    fn finish(self: &Arc<Self>, id: DownloadId, outcome: Outcome) {
        let mut st = self.state.lock().unwrap();
        let settings = st.settings.clone();
        let Some(item) = st.items.get_mut(&id) else { return };
        let Some(mut run) = item.run.take() else { return };
        count_time(&mut run, &mut item.rec.active_ms, Instant::now());
        item.speed = 0.0;
        if let Some(delete_file) = run.remove {
            self.take_out(&mut st, id, delete_file);
            drop(st);
            self.emit(Event::Removed(id));
            self.wake.notify_one();
            return;
        }
        let dl_queue = (item.rec.lane == Lane::Later).then(|| item.rec.queue.unwrap_or(DEFAULT_QUEUE));
        let mut count = (0, 0);
        let event = match outcome {
            Outcome::Completed if item.rec.checksum.is_some() => {
                item.rec.headers.clear();
                item.rec.first_headers.clear();
                item.rec.body = None;
                if let Some(m) = &mut item.rec.media {
                    m.audio_headers.clear();
                }
                item.rec.auto_retries = 0;
                self.log.write(format!("#{} downloaded, checking", id.0));
                self.clone().verify_item(&mut st, id);
                None
            }
            Outcome::Completed => {
                item.rec.status = Status::Completed;
                item.rec.completed_at = Some(now_ts());
                // Login cookies and POST bodies are not kept once no longer needed.
                item.rec.headers.clear();
                item.rec.first_headers.clear();
                item.rec.body = None;
                if let Some(m) = &mut item.rec.media {
                    m.audio_headers.clear();
                }
                item.rec.auto_retries = 0;
                count.0 = 1;
                self.log.write(format!("#{} finished", id.0));
                Some(Event::Completed(id))
            }
            Outcome::Stopped => {
                item.rec.status = run.after_stop;
                Some(Event::Changed(id))
            }
            Outcome::Failed(f) => {
                if run.cancel.is_cancelled() {
                    // Stopped by the user while failing: honor the stop.
                    item.rec.status = run.after_stop;
                    Some(Event::Changed(id))
                } else {
                    self.fail_item(item, &settings, f, &mut count)
                }
            }
        };
        if let Some(qid) = dl_queue
            && let Some(rt) = st.queue_rt.get_mut(&qid)
            && rt.running
        {
            rt.counts.0 += count.0;
            rt.counts.1 += count.1;
        }
        st.dirty = true;
        if st.items.get(&id).is_some_and(|i| i.rec.status == Status::Completed) {
            st.history_dirty = true;
        }
        drop(st);
        if let Some(e) = event {
            self.emit(e);
        }
        self.wake.notify_one();
    }

    /// Marks a failure; schedules an automatic retry when the error may pass.
    fn fail_item(&self, item: &mut Item, settings: &Settings, f: Failure, count: &mut (usize, usize)) -> Option<Event> {
        let id = item.rec.id;
        item.rec.status = Status::Failed;
        item.rec.error = Some(f.msg.clone());
        item.rec.error_kind = Some(f.kind);
        let max = settings.auto_retry_max;
        if settings.auto_retry && f.kind.retryable() && (max == 0 || item.rec.auto_retries < max) {
            let wait = auto_retry_wait(item.rec.auto_retries, settings.retry_delay_ms);
            item.retry_at = Some(Instant::now() + wait);
            item.retry_of = max;
            self.log.write(format!("#{} failed ({}), retry {} in {} s", id.0, f.msg, item.rec.auto_retries + 1, wait.as_secs()));
            Some(Event::Changed(id))
        } else {
            count.1 = 1;
            self.log.write(format!("#{} failed: {}", id.0, f.msg));
            Some(Event::Failed(id, f.msg))
        }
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
            let dl_queue = (item.rec.lane == Lane::Later).then(|| item.rec.queue.unwrap_or(DEFAULT_QUEUE));
            item.rec.status = Status::Completed;
            item.rec.completed_at.get_or_insert_with(now_ts);
            let event = match res {
                Ok(Ok(hex)) if hex == ck.hex => {
                    item.rec.checksum_ok = Some(true);
                    item.rec.error = None;
                    item.rec.error_kind = None;
                    Event::Completed(id)
                }
                Ok(Ok(_)) => {
                    item.rec.checksum_ok = Some(false);
                    let msg = format!("{} checksum does not match: the file may be damaged", ck.kind.name());
                    item.rec.error = Some(msg.clone());
                    item.rec.error_kind = Some(ErrorKind::Checksum);
                    Event::Failed(id, msg)
                }
                Ok(Err(e)) => {
                    item.rec.error = Some(format!("can't read the file to check it: {e}"));
                    item.rec.error_kind = Some(ErrorKind::Disk);
                    Event::Changed(id)
                }
                Err(e) => {
                    item.rec.error = Some(e.to_string());
                    item.rec.error_kind = Some(ErrorKind::Other);
                    Event::Changed(id)
                }
            };
            self.log.write(format!("#{} checked: {}", id.0, if item.rec.checksum_ok == Some(true) { "ok" } else { "not ok" }));
            let failed_ck = item.rec.checksum_ok == Some(false);
            if let Some(qid) = dl_queue
                && let Some(rt) = st.queue_rt.get_mut(&qid)
                && rt.running
            {
                if failed_ck {
                    rt.counts.1 += 1;
                } else {
                    rt.counts.0 += 1;
                }
            }
            st.dirty = true;
            st.history_dirty = true;
            drop(st);
            self.emit(event);
            self.wake.notify_one();
        });
    }

    /// One round of housekeeping: speeds, retries, schedule, queue, power.
    fn step(self: &Arc<Self>, tick: bool) {
        let mut st = self.state.lock().unwrap();
        if st.closing {
            return;
        }
        let mut any_running = false;
        let mut queues_changed = false;
        let mut queue_events: Vec<Event> = Vec::new();
        if tick {
            let now = Instant::now();
            for item in st.items.values_mut() {
                let Some(run) = &mut item.run else { continue };
                any_running = true;
                count_time(run, &mut item.rec.active_ms, now);
                let bytes = run.live.downloaded.load(Ordering::Relaxed);
                let dt = now.duration_since(item.last_at).as_secs_f64();
                if dt > 0.05 {
                    let inst = bytes.saturating_sub(item.last_bytes) as f64 / dt;
                    item.speed = if item.speed == 0.0 { inst } else { item.speed * 0.6 + inst * 0.4 };
                    item.last_bytes = bytes;
                    item.last_at = now;
                }
            }

            // Automatic retries that are due.
            let mut retried = false;
            for item in st.items.values_mut() {
                if item.run.is_none()
                    && item.rec.status == Status::Failed
                    && item.retry_at.is_some_and(|t| t <= now)
                {
                    item.retry_at = None;
                    item.rec.auto_retries += 1;
                    item.rec.status = Status::Queued;
                    retried = true;
                }
            }
            st.dirty |= retried;

            // Never give up: a download waiting after a network error checks
            // every few seconds whether the network is back (also after an
            // IP change) and then continues at once.
            let mut checks = vec![];
            for item in st.items.values_mut() {
                if item.run.is_none()
                    && item.retry_at.is_some()
                    && item.rec.error_kind == Some(ErrorKind::Network)
                    && !item.net_checking
                    && item.net_check_at.elapsed() >= NET_CHECK_EVERY
                {
                    item.net_checking = true;
                    item.net_check_at = now;
                    checks.push((item.rec.id, item.rec.url.clone(), item.rec.route.clone()));
                }
            }
            for (id, url, route) in checks {
                let client = st.client_for(&route);
                let inner = self.clone();
                tokio::spawn(async move {
                    let req = client.get(&url).header(reqwest::header::RANGE, "bytes=0-0");
                    let back = matches!(tokio::time::timeout(Duration::from_secs(6), req.send()).await, Ok(Ok(_)));
                    let mut st = inner.state.lock().unwrap();
                    if let Some(i) = st.items.get_mut(&id) {
                        i.net_checking = false;
                        if back && i.retry_at.is_some() {
                            i.retry_at = Some(Instant::now());
                        }
                    }
                    drop(st);
                    if back {
                        inner.wake.notify_one();
                    }
                });
            }

            // Queue schedules.
            let local = chrono::Local::now().naive_local();
            let queues = st.settings.queues.clone();
            for q in queues {
                let schedule = &q.schedule;
                if schedule.stop_minute.is_none() {
                    let last_run = st.queue_rt.get(&q.id).and_then(|r| r.last_run);
                    if schedule.due_today(local, last_run, CATCH_UP_MINUTES) {
                        let rt = st.queue_rt.entry(q.id).or_default();
                        rt.last_run = Some(local.date());
                        if !rt.running {
                            rt.counts = (0, 0);
                            rt.had_work = false;
                            queues_changed = true;
                        }
                        rt.running = true;
                        st.dirty = true;
                    }
                    if let Some(rt) = st.queue_rt.get_mut(&q.id) {
                        rt.in_window = false;
                    }
                } else {
                    let prev = st.queue_rt.get(&q.id).is_some_and(|r| r.in_window);
                    let (inside, change) = schedule.transition(prev, local);
                    st.queue_rt.entry(q.id).or_default().in_window = inside;
                    match change {
                        Some(true) => {
                            let rt = st.queue_rt.entry(q.id).or_default();
                            if !rt.running {
                                rt.counts = (0, 0);
                                rt.had_work = false;
                                queues_changed = true;
                            }
                            rt.running = true;
                            st.dirty = true;
                        }
                        Some(false) => {
                            if st.queue_rt.get(&q.id).is_some_and(|r| r.running) {
                                queues_changed = true;
                            }
                            if let Some(ev) = self.close_queue(&mut st, q.id) {
                                queue_events.push(ev);
                            }
                        }
                        None => {}
                    }
                }
            }

            // Live system proxy: rebuild the clients when Windows' changes.
            if st.proxy_checked.elapsed() >= PROXY_CHECK_EVERY {
                st.proxy_checked = now;
                if st.settings.proxy == crate::ProxyConfig::System {
                    let fp = sys::proxy_fingerprint();
                    if fp != st.proxy_fp {
                        st.proxy_fp = fp;
                        if let Ok(c) = http::build_client(&st.settings) {
                            st.client = c;
                            st.route_clients.clear();
                            self.log.write("system proxy changed; new connections use it");
                        }
                    }
                }
            }

            // Removals past their Undo time: now the files go.
            let due: Vec<Removed> = {
                let (keep, go): (Vec<_>, Vec<_>) = std::mem::take(&mut st.undo).into_iter().partition(|r| r.at.elapsed() < UNDO_TIME);
                st.undo = keep;
                go
            };
            if !due.is_empty() {
                tokio::task::spawn_blocking(move || {
                    for r in due {
                        delete_files(&r.rec, r.delete_file);
                    }
                });
            }
        }

        // Check running queues that ran out.
        let queues_snap = st.settings.queues.clone();
        for q in &queues_snap {
            let is_running = st.queue_rt.get(&q.id).is_some_and(|r| r.running);
            if !is_running {
                continue;
            }
            let has_work = st.items.values().any(|i| {
                i.rec.lane == Lane::Later
                    && i.rec.queue.unwrap_or(DEFAULT_QUEUE) == q.id
                    && (i.run.is_some()
                        || i.rec.status == Status::Queued
                        || i.rec.status == Status::Verifying
                        || i.retry_at.is_some())
            });
            if !has_work {
                let (had_work, counts) = {
                    let rt = st.queue_rt.entry(q.id).or_default();
                    let had = std::mem::take(&mut rt.had_work);
                    let counts = if had { std::mem::take(&mut rt.counts) } else { (0, 0) };
                    if !rt.in_window {
                        rt.running = false;
                        st.dirty = true;
                        queues_changed = true;
                    }
                    (had, counts)
                };
                if had_work {
                    let (finished, failed) = counts;
                    if q.end_action != LaterEndAction::Nothing || st.pending_end.is_some() {
                        match &mut st.pending_end {
                            Some(p) => {
                                p.finished += finished;
                                p.failed += failed;
                                if action_rank(q.end_action) > action_rank(p.action) {
                                    p.action = q.end_action;
                                    p.queue = q.id;
                                }
                            }
                            None => {
                                st.pending_end = Some(PendingEnd {
                                    queue: q.id,
                                    finished,
                                    failed,
                                    action: q.end_action,
                                });
                            }
                        }
                    } else {
                        queue_events.push(Event::QueueFinished {
                            queue: q.id,
                            finished,
                            failed,
                            action: LaterEndAction::Nothing,
                        });
                    }
                }
            }
        }

        // The speed limit of every queue, for what runs in it now.
        st.sync_queue_limits();

        // Fill free slots in queue order, respecting per-queue and global max_active.
        let max = st.settings.max_concurrent;
        let mut running = st.items.values().filter(|i| i.run.is_some()).count();
        let mut q_running: HashMap<QueueId, usize> = HashMap::new();
        for i in st.items.values().filter(|i| i.run.is_some()) {
            *q_running.entry(i.rec.queue.unwrap_or(DEFAULT_QUEUE)).or_default() += 1;
        }
        let q_limits: HashMap<QueueId, usize> =
            st.settings.queues.iter().map(|q| (q.id, queue_limit(&st.settings, q.id))).collect();
        let order_snap = st.order.clone();
        for id in order_snap {
            if running >= max {
                break;
            }
            let Some(i) = st.items.get(&id) else { continue };
            if i.run.is_some() || i.moving_to.is_some() || i.rec.status != Status::Queued {
                continue;
            }
            let later = i.rec.lane == Lane::Later;
            let qid = i.rec.queue.unwrap_or(DEFAULT_QUEUE);
            if later && !st.queue_rt.get(&qid).is_some_and(|r| r.running) {
                continue;
            }
            if q_running.get(&qid).copied().unwrap_or(0) >= q_limits.get(&qid).copied().unwrap_or(1) {
                continue;
            }
            *q_running.entry(qid).or_default() += 1;
            if later {
                st.queue_rt.entry(qid).or_default().had_work = true;
            }
            running += 1;
            self.start_item(&mut st, id);
        }

        // Deferred end action fires only when no other queue is running with work and nothing else downloads.
        if st.pending_end.is_some() {
            let something_busy = st.items.values().any(|i| {
                i.run.is_some()
                    || i.rec.status == Status::Verifying
                    || (i.rec.lane == Lane::Now && (i.rec.status == Status::Queued || i.retry_at.is_some()))
                    || (i.rec.lane == Lane::Later
                        && st.queue_rt.get(&i.rec.queue.unwrap_or(DEFAULT_QUEUE)).is_some_and(|r| r.running)
                        && (i.rec.status == Status::Queued || i.retry_at.is_some()))
            });
            if !something_busy
                && let Some(p) = st.pending_end.take()
            {
                queue_events.push(Event::QueueFinished {
                    queue: p.queue,
                    finished: p.finished,
                    failed: p.failed,
                    action: p.action,
                });
            }
        }

        // Keep the PC awake while something downloads.
        let busy = st.items.values().any(|i| i.run.is_some());
        if busy && st.settings.keep_awake {
            if st.awake.is_none() {
                st.awake = sys::KeepAwake::new();
            }
        } else {
            st.awake = None;
        }
        let check_files = tick && st.files_checked.elapsed() >= FILE_CHECK_EVERY;
        if check_files {
            st.files_checked = Instant::now();
        }
        drop(st);
        if any_running {
            self.emit(Event::Progress);
        }
        if queues_changed {
            self.emit(Event::SettingsChanged);
        }
        for e in queue_events {
            self.log.write("queue finished");
            self.emit(e);
        }
        if check_files {
            let inner = self.clone();
            tokio::task::spawn_blocking(move || inner.check_files());
        }
    }

    /// Notes finished downloads whose file was moved or deleted outside RDM.
    fn check_files(&self) {
        let paths: Vec<(DownloadId, PathBuf)> = {
            let st = self.state.lock().unwrap();
            st.items
                .values()
                .filter(|i| i.rec.status == Status::Completed)
                .filter_map(|i| Some((i.rec.id, i.rec.path.clone()?)))
                .collect()
        };
        let missing: Vec<(DownloadId, bool)> = paths.into_iter().map(|(id, p)| (id, !p.exists())).collect();
        let mut changed = false;
        let mut st = self.state.lock().unwrap();
        for (id, gone) in missing {
            if let Some(i) = st.items.get_mut(&id)
                && i.file_missing != gone
            {
                i.file_missing = gone;
                changed = true;
            }
        }
        drop(st);
        if changed {
            self.emit(Event::FilesChecked);
        }
    }

    /// Writes the lists that changed (or both, with `force`).
    fn persist(&self, force: bool) {
        let _one_at_a_time = self.save_lock.lock().unwrap();
        let (active, history) = {
            let mut st = self.state.lock().unwrap();
            if force {
                st.dirty = true;
                st.history_dirty = true;
            }
            let active = st.dirty.then(|| SavedActive {
                version: FORMAT_VERSION,
                next_id: st.next_id,
                next_queue_id: st.next_queue_id,
                later_open: st.queue_rt.get(&DEFAULT_QUEUE).is_some_and(|r| r.running),
                later_last_run: st.queue_rt.get(&DEFAULT_QUEUE).and_then(|r| r.last_run),
                queues: st
                    .queue_rt
                    .iter()
                    .map(|(&qid, r)| {
                        (
                            qid,
                            SavedQueueState {
                                running: r.running,
                                last_run: r.last_run,
                                finished: r.counts.0,
                                failed: r.counts.1,
                                had_work: r.had_work,
                                in_window: r.in_window,
                            },
                        )
                    })
                    .collect(),
                order: st.order.clone(),
                downloads: st
                    .order
                    .iter()
                    .filter_map(|id| st.items.get(id))
                    .filter(|i| i.rec.status != Status::Completed)
                    .map(|i| i.rec.clone())
                    .collect(),
            });
            let history = st.history_dirty.then(|| SavedHistory {
                version: FORMAT_VERSION,
                downloads: st
                    .order
                    .iter()
                    .filter_map(|id| st.items.get(id))
                    .filter(|i| i.rec.status == Status::Completed)
                    .map(|i| i.rec.clone())
                    .collect(),
            });
            st.dirty = false;
            st.history_dirty = false;
            (active, history)
        };
        // History first: a finished download must never vanish from both.
        if let Some(h) = history
            && let Err(e) = self.store.save(HISTORY_FILE, &h)
        {
            self.log.write(format!("can't save {HISTORY_FILE}: {e}"));
            self.state.lock().unwrap().history_dirty = true;
        }
        if let Some(a) = active
            && let Err(e) = self.store.save(ACTIVE_FILE, &a)
        {
            self.log.write(format!("can't save {ACTIVE_FILE}: {e}"));
            self.state.lock().unwrap().dirty = true;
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

    fn log(&self, line: String) {
        self.log.write(line);
    }

    fn learned_route(&self, host: &str, proxy: bool) {
        if host.is_empty() {
            return;
        }
        let mut r = self.routes.lock().unwrap();
        // A site learned as filtered stays on the proxy; a direct success
        // only fills an unknown site.
        let changed = match r.get(host) {
            Some(&p) => !p && proxy,
            None => true,
        };
        if changed {
            r.insert(host.to_string(), proxy);
            let snapshot = r.clone();
            drop(r);
            let _ = self.store.save(HOSTS_FILE, &snapshot);
            if proxy {
                self.log.write(format!("{host} is filtered: it uses the proxy from now on"));
            }
        }
    }

    fn path_taken(&self, id: DownloadId, path: &Path) -> bool {
        let st = self.state.lock().unwrap();
        st.items.values().any(|i| {
            i.rec.id != id
                && ((i.rec.status != Status::Completed && i.rec.path.as_deref() == Some(path))
                    || i.moving_to.as_deref() == Some(path))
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

/// "formats youtube.com/watch 6.2 s: 9 rows"
fn formats_line(url: &str, t0: Instant, r: &std::result::Result<crate::site::ParsedInfo, crate::site::SiteError>, how: &str) -> String {
    let end = match r {
        Ok(i) => format!("{} rows", i.output.rows.len()),
        Err(e) => e.to_string().chars().take(160).collect(),
    };
    format!("formats{how} {} {:.1} s: {end}", short_url(url), t0.elapsed().as_secs_f32())
}
