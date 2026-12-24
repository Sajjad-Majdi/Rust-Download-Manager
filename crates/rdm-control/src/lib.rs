//! Answers pipe requests with the one RDM engine.
//!
//! The app (and `rdm daemon` when the app is not installed) runs one
//! [`Engine`] and hands every call from [`rdm_ipc::server`] to [`answer`].
//! So the command line, agents and the browser all act on the same engine,
//! and everything they add shows in the app at once.
//!
//! Download records in replies are [`DownloadInfo`] as JSON plus `"state"`:
//! `queued`, `later`, `downloading`, `retrying`, `paused`, `verifying`,
//! `done`, `failed`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use rdm_core::{
    AddRequest, DEFAULT_QUEUE, DownloadId, DownloadInfo, Engine, Event, Lane, Queue, QueueId, Source, SourceKind,
    StartMode, Status,
};
use rdm_ipc::server::Call;
use rdm_ipc::{Action, Item, ListFilter, QueueAction, Reply, Request, event, reason};
use serde_json::{Value, json};

/// A question for the user: links handed over by the browser, the command
/// line or a second start of the app, shown in the Add window.
#[derive(Debug, Clone)]
pub struct Ask {
    pub items: Vec<Item>,
    pub source: rdm_ipc::Source,
    /// What the engine already found out about the first link (offers).
    pub probe: Option<rdm_core::FileProbe>,
    /// Options the sender gave (folder, later, ...).
    pub options: rdm_ipc::AddOptions,
    /// The agent or script name (`rdm add --by`).
    pub by: Option<String>,
}

/// The user's answer: the downloads to add, as the user set them up
/// (name, folder, Now or Later). Empty = declined.
pub type AskAnswer = tokio::sync::oneshot::Receiver<Answer>;

/// What the user said in the Add window.
#[derive(Debug)]
pub enum Answer {
    /// Download these.
    Take(Vec<AddRequest>),
    /// The browser shall do it.
    Browser,
    /// Nobody shall: the browser drops its copy too.
    Cancel,
}

impl Answer {
    fn no(&self) -> Reply {
        Reply::declined(if matches!(self, Answer::Cancel) { reason::CANCELLED } else { reason::USER })
    }
}

/// What the host of the engine can do besides the engine itself.
pub trait Host: Send + Sync + 'static {
    /// Bring the window to the front. The daemon has none.
    fn show(&self) {}
    /// Save and exit (asked by the installer or `rdm quit`).
    fn quit(&self);
    /// Ask the user in the Add window. The answer comes later on the
    /// receiver; dropping the receiver (the sender gave up) closes the
    /// window. `None`: no window to ask in, so the request is declined.
    fn ask(&self, _ask: Ask) -> Option<AskAnswer> {
        None
    }
    /// The app's own "ask before each browser download" setting.
    fn confirm_offers(&self) -> bool {
        false
    }
    /// True for the app (with a window), false for `rdm daemon`.
    fn is_app(&self) -> bool {
        false
    }
    /// The colour picked in the app, by its key ("blue"): the browser extension wears it too.
    fn accent(&self) -> Option<&'static str> {
        None
    }
}

/// Waits for the user's answer, or for the sender to give up.
async fn ask_user(host: &std::sync::Arc<dyn Host>, call: &mut Call, ask: Ask) -> Option<Answer> {
    let rx = host.ask(ask)?;
    tokio::select! {
        r = rx => r.ok(),
        _ = call.withdrawn() => None,
    }
}

/// The state name of a download, for `list` filters and records.
pub fn state(i: &DownloadInfo) -> &'static str {
    match i.status {
        Status::Queued if i.lane == Lane::Later => "later",
        Status::Queued => "queued",
        Status::Running if i.retry.is_some() => "retrying",
        Status::Running => "downloading",
        Status::Paused => "paused",
        Status::Verifying => "verifying",
        Status::Completed => "done",
        Status::Failed if i.retry.is_some() => "retrying",
        Status::Failed => "failed",
    }
}

/// One download as JSON (the engine's record plus `state`).
pub fn record(i: &DownloadInfo) -> Value {
    let mut v = serde_json::to_value(i).unwrap_or(Value::Null);
    if let Some(m) = v.as_object_mut() {
        m.insert("state".into(), state(i).into());
    }
    v
}

fn queue_names(engine: &Engine) -> HashMap<QueueId, String> {
    let name = |q: Queue| if q.id == DEFAULT_QUEUE && q.name.is_empty() { MAIN_QUEUE.to_string() } else { q.name };
    engine.queues().into_iter().map(|qs| (qs.queue.id, name(qs.queue))).collect()
}

/// What the app calls the queue every download goes to first, while it has no name of its own.
pub const MAIN_QUEUE: &str = "Main queue";

/// The names people and agents use for that queue.
fn is_main(raw: &str) -> bool {
    matches!(raw.trim().to_lowercase().as_str(), "main queue" | "main" | "default" | "(default)" | "صف اصلی")
}

fn record_with_queues(i: &DownloadInfo, names: &HashMap<QueueId, String>) -> Value {
    let mut v = record(i);
    if let Some(m) = v.as_object_mut() {
        let qname = i
            .queue
            .map(|qid| Value::String(names.get(&qid).cloned().unwrap_or_default()))
            .unwrap_or(Value::Null);
        m.insert("queue_name".into(), qname);
    }
    v
}

fn find_queue(engine: &Engine, raw: &str) -> Option<Queue> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let queues = engine.queues();
    if let Ok(id) = raw.parse::<QueueId>()
        && let Some(qs) = queues.iter().find(|qs| qs.queue.id == id)
    {
        return Some(qs.queue.clone());
    }
    let lower = raw.to_lowercase();
    let named = queues.iter().find(|qs| !qs.queue.name.is_empty() && qs.queue.name.to_lowercase() == lower);
    named.or_else(|| queues.iter().find(|qs| is_main(raw) && qs.queue.id == DEFAULT_QUEUE)).map(|qs| qs.queue.clone())
}

fn resolve_or_create_queue(engine: &Engine, raw: &str) -> Result<QueueId, Reply> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Reply::failed(reason::INVALID, "queue name is empty"));
    }
    if let Some(q) = find_queue(engine, raw) {
        return Ok(q.id);
    }
    if raw.parse::<QueueId>().is_ok() {
        return Err(Reply::failed(reason::NOT_FOUND, format!("no queue {raw}")));
    }
    engine.add_queue(raw).map_err(engine_error)
}

/// Finished for good: done, or failed with no retry waiting.
fn settled(i: &DownloadInfo) -> bool {
    i.status == Status::Completed || (i.status == Status::Failed && i.retry.is_none())
}

fn source_of(src: rdm_ipc::Source, by: Option<String>) -> Source {
    let kind = match src {
        rdm_ipc::Source::Download | rdm_ipc::Source::Link | rdm_ipc::Source::Media => SourceKind::Browser,
        rdm_ipc::Source::Cli if by.is_some() => SourceKind::Agent,
        rdm_ipc::Source::Cli => SourceKind::Cli,
        rdm_ipc::Source::User | rdm_ipc::Source::Other => SourceKind::User,
    };
    Source { kind, by }
}

fn media_of(m: &rdm_ipc::MediaSpec) -> rdm_core::MediaSpec {
    rdm_core::MediaSpec {
        kind: match m.kind {
            rdm_ipc::MediaKind::Direct => rdm_core::MediaKind::Direct,
            rdm_ipc::MediaKind::Hls => rdm_core::MediaKind::Hls,
            rdm_ipc::MediaKind::Dash => rdm_core::MediaKind::Dash,
            rdm_ipc::MediaKind::Page => rdm_core::MediaKind::Page,
        },
        video: m.video.clone(),
        audio: m.audio.clone(),
        audio_only: m.audio_only,
        height: m.height,
        format: m.format.clone(),
        title: m.title.clone(),
        manifest: m.manifest.clone(),
        audio_url: m.audio_url.clone(),
        audio_headers: m.audio_headers.clone(),
    }
}

fn route_from_item(item: &Item, settings: &rdm_core::Settings) -> rdm_core::Route {
    // RDM's own explicit proxy wins when the user set one.
    if matches!(settings.proxy, rdm_core::ProxyConfig::Http { .. } | rdm_core::ProxyConfig::Socks5 { .. }) {
        return rdm_core::Route::Default;
    }
    let Some(p) = &item.proxy else {
        return rdm_core::Route::Default;
    };
    match p.mode {
        rdm_ipc::ProxyMode::Direct => rdm_core::Route::Direct,
        rdm_ipc::ProxyMode::System | rdm_ipc::ProxyMode::Pac => rdm_core::Route::Default,
        rdm_ipc::ProxyMode::Http if !p.host.is_empty() && p.port > 0 => rdm_core::Route::Proxy {
            proxy: rdm_core::ProxyConfig::Http { url: format!("http://{}:{}", p.host, p.port) },
        },
        rdm_ipc::ProxyMode::Socks5 if !p.host.is_empty() && p.port > 0 => rdm_core::Route::Proxy {
            proxy: rdm_core::ProxyConfig::Socks5 { url: format!("socks5h://{}:{}", p.host, p.port) },
        },
        _ => rdm_core::Route::Default,
    }
}

/// The download a browser item stands for: address, headers, POST body, media choice and route.
pub fn request_of_with_settings(item: &Item, settings: &rdm_core::Settings) -> AddRequest {
    let url = item.final_url.as_deref().unwrap_or(&item.url).to_string();
    let first_url = item
        .first_url
        .clone()
        .or_else(|| item.final_url.as_ref().filter(|f| f.as_str() != item.url.as_str()).map(|_| item.url.clone()));
    let (body, content_type) = match &item.body {
        Some(b) => match b.to_bytes(item.content_type.as_deref()) {
            Ok((bytes, ct)) => (Some(bytes), Some(ct)),
            Err(_) => (None, item.content_type.clone()),
        },
        None => (None, item.content_type.clone()),
    };
    AddRequest {
        file_name: item.file_name.clone().or_else(|| item.media.as_ref().and_then(|m| m.title.clone())),
        referrer: item.referrer.clone(),
        headers: item.headers.clone(),
        final_url: item.final_url.clone(),
        first_url,
        first_headers: item.first_headers.clone(),
        method: item.method.clone(),
        body,
        content_type,
        is_attachment: item.disposition,
        media: item.media.as_ref().map(media_of),
        route: route_from_item(item, settings),
        ..AddRequest::new(url)
    }
}

fn engine_error(e: rdm_core::Error) -> Reply {
    match e {
        rdm_core::Error::NotFound(id) => Reply::failed(reason::NOT_FOUND, format!("no download {}", id.0)),
        rdm_core::Error::InvalidUrl(_) | rdm_core::Error::InvalidChecksum(_) | rdm_core::Error::Queue(_) => {
            Reply::failed(reason::INVALID, e.to_string())
        }
        other => Reply::failed(reason::ERROR, other.to_string()),
    }
}

fn matches(i: &DownloadInfo, f: &ListFilter) -> bool {
    (f.ids.is_empty() || f.ids.contains(&i.id.0))
        && (f.states.is_empty() || f.states.iter().any(|s| s == state(i)))
        && f.search.as_deref().is_none_or(|q| {
            let q = q.to_lowercase();
            i.url.to_lowercase().contains(&q) || i.file_name.as_deref().is_some_and(|n| n.to_lowercase().contains(&q))
        })
        && f.source.as_deref().is_none_or(|s| {
            let k = serde_json::to_value(i.source.kind).ok();
            k.as_ref().and_then(Value::as_str) == Some(s)
        })
        && f.by.as_deref().is_none_or(|b| i.source.by.as_deref() == Some(b))
}

/// Answers one call. Long calls (`wait`, `watch`, `offer`) run in their own
/// task, so the loop never blocks.
pub async fn answer(engine: &Engine, host: &std::sync::Arc<dyn Host>, call: Call) {
    let reply = match &call.request {
        Request::Ping => Reply {
            data: Some(json!({
                "app": host.is_app(),
                "version": env!("CARGO_PKG_VERSION"),
                "protocol": rdm_ipc::PROTOCOL,
                "features": rdm_ipc::FEATURES,
                "accent": host.accent(),
            })),
            ..Reply::ok()
        },
        Request::Show => {
            host.show();
            Reply::ok()
        }
        Request::Quit => {
            call.answer(Reply::ok()).await;
            host.quit();
            return;
        }
        Request::Add { items, ask: true, options, source, by } => {
            // The Add window decides; the daemon has none, so it declines.
            let ask = Ask { items: items.clone(), source: *source, probe: None, options: options.clone(), by: by.clone() };
            let (engine, host) = (engine.clone(), host.clone());
            let src = source_of(*source, by.clone());
            tokio::spawn(async move {
                let mut call = call;
                let Some(answer) = ask_user(&host, &mut call, ask).await else {
                    let r = Reply::declined(reason::USER).with_error("nobody to ask: no RDM window");
                    call.answer(r).await;
                    return;
                };
                let reqs = match answer {
                    Answer::Take(reqs) if !reqs.is_empty() => reqs,
                    no => {
                        call.answer(no.no()).await;
                        return;
                    }
                };
                let mut ids = vec![];
                let mut errors = vec![];
                for req in reqs {
                    match engine.add(AddRequest { source: src.clone(), ..req }) {
                        Ok(id) => ids.push(id),
                        Err(e) => errors.push(e.to_string()),
                    }
                }
                let reply = if ids.is_empty() {
                    Reply::failed(reason::INVALID, errors.join("; "))
                } else {
                    let mut r = Reply::taken(ids.iter().map(|i| i.0).collect());
                    if !errors.is_empty() {
                        r.error = Some(errors.join("; "));
                    }
                    r
                };
                if !call.answer(reply).await {
                    // The sender gave up meanwhile and keeps its own copy.
                    for id in ids {
                        let _ = engine.remove(id, false);
                    }
                }
            });
            return;
        }
        Request::Add { items, ask: false, options, source, by } => {
            let target_queue = match options.queue.as_deref() {
                Some(raw) => match resolve_or_create_queue(engine, raw) {
                    Ok(qid) => Some(qid),
                    Err(reply) => {
                        call.answer(reply).await;
                        return;
                    }
                },
                None => None,
            };
            let settings = engine.settings();
            let mut ids = vec![];
            let mut errors = vec![];
            for item in items {
                if let Some(why) = item.stays_in_browser() {
                    errors.push(format!("{}: {why}", item.url));
                    continue;
                }
                let req = AddRequest {
                    dir: options.folder.as_ref().map(PathBuf::from),
                    checksum: options.checksum.clone(),
                    connections: options.connections.map(|c| c as usize),
                    speed_limit: options.limit,
                    start: if options.paused {
                        StartMode::Paused
                    } else if options.later {
                        StartMode::Later
                    } else {
                        StartMode::Now
                    },
                    queue: target_queue,
                    source: source_of(*source, by.clone()),
                    ..request_of_with_settings(item, &settings)
                };
                match engine.add(req) {
                    Ok(id) => ids.push(id.0),
                    Err(e) => errors.push(e.to_string()),
                }
            }
            if ids.is_empty() {
                Reply::failed(reason::INVALID, errors.join("; "))
            } else {
                let mut r = Reply::taken(ids);
                if !errors.is_empty() {
                    r.error = Some(errors.join("; "));
                }
                r
            }
        }
        Request::Warm { items } => {
            let settings = engine.settings();
            engine.ask_ahead(items.iter().filter(|i| i.stays_in_browser().is_none()).map(|i| request_of_with_settings(i, &settings)).collect());
            Reply::data(json!({ "started": true }))
        }
        Request::Probe { item } => match engine.inspect(&request_of_with_settings(item, &engine.settings())).await {
            Ok(p) => Reply::data(serde_json::to_value(&p).unwrap_or(Value::Null)),
            Err(e) => Reply::failed(reason::PROBE_FAILED, e.to_string()),
        },
        Request::List { filter } => {
            let names = queue_names(engine);
            let queue = match filter.queue.as_deref() {
                None => None,
                Some(raw) => match find_queue(engine, raw) {
                    Some(q) => Some(q.id),
                    None => {
                        let r = Reply::failed(reason::NOT_FOUND, format!("no queue {raw}"));
                        call.answer(r).await;
                        return;
                    }
                },
            };
            let list: Vec<Value> =
                engine.list().iter().filter(|i| matches(i, filter) && (queue.is_none() || i.queue == queue)).map(|i| record_with_queues(i, &names)).collect();
            Reply::data(Value::Array(list))
        }
        Request::Info { id } => match engine.get(DownloadId(*id)) {
            Some(i) => {
                let names = queue_names(engine);
                Reply::data(record_with_queues(&i, &names))
            }
            None => Reply::failed(reason::NOT_FOUND, format!("no download {id}")),
        },
        Request::Control { ids, action, delete_file, queue, .. } => {
            let move_target = if *action == Action::Move {
                match queue.as_deref() {
                    None => Some(None),
                    Some(raw) => match find_queue(engine, raw) {
                        Some(q) => Some(Some(q.id)),
                        None => {
                            let r = Reply::failed(reason::NOT_FOUND, format!("no queue {raw}"));
                            call.answer(r).await;
                            return;
                        }
                    },
                }
            } else {
                None
            };
            let mut done = vec![];
            let mut missing = vec![];
            for &id in ids {
                let id = DownloadId(id);
                let r = match action {
                    Action::Pause => engine.pause(id),
                    Action::Resume | Action::Retry => engine.resume(id),
                    Action::StartNow => engine.start_now(id),
                    Action::Later => engine.set_lane(id, Lane::Later),
                    Action::Move => engine.set_queue(id, move_target.unwrap_or(None)),
                    // Files always go to the Recycle Bin (never deleted for good).
                    Action::Remove => engine.remove(id, *delete_file),
                };
                match r {
                    Ok(()) => done.push(id.0),
                    Err(_) => missing.push(id.0),
                }
            }
            if done.is_empty() {
                Reply::failed(reason::NOT_FOUND, format!("no download {missing:?}"))
            } else {
                let mut r = Reply { ids: done, ..Reply::ok() };
                if !missing.is_empty() {
                    r.error = Some(format!("not found: {missing:?}"));
                }
                r
            }
        }
        Request::SetUrl { id, item } => {
            match engine.set_link(DownloadId(*id), &item.url, item.referrer.clone(), Some(item.headers.clone())) {
                Ok(()) => Reply::ok(),
                Err(e) => engine_error(e),
            }
        }
        Request::Limit { id, bytes_per_sec } => {
            let bps = bytes_per_sec.unwrap_or(0);
            let r = match id {
                Some(id) => engine.set_speed_limit(DownloadId(*id), bps),
                None => engine.set_global_speed_limit(bps),
            };
            match r {
                Ok(()) => Reply::ok(),
                Err(e) => engine_error(e),
            }
        }
        Request::Schedule { set } => {
            let mut q1 = engine
                .queues()
                .into_iter()
                .find(|qs| qs.queue.id == DEFAULT_QUEUE)
                .map(|qs| qs.queue)
                .unwrap_or_default();
            if let Some(patch) = set {
                let mut cur = serde_json::to_value(&q1.schedule).unwrap_or(Value::Null);
                merge(&mut cur, patch);
                match serde_json::from_value(cur) {
                    Ok(sched) => q1.schedule = sched,
                    Err(e) => {
                        call.answer(Reply::failed(reason::INVALID, format!("bad schedule: {e}"))).await;
                        return;
                    }
                }
                if let Err(e) = engine.update_queue(q1.clone()) {
                    call.answer(engine_error(e)).await;
                    return;
                }
            }
            Reply::data(serde_json::to_value(&q1.schedule).unwrap_or(Value::Null))
        }
        Request::Queues { action, queue, set } => match action {
            QueueAction::List => Reply::data(serde_json::to_value(engine.queues()).unwrap_or(Value::Null)),
            QueueAction::Add => {
                let name = queue.as_deref().unwrap_or("");
                if is_main(name) {
                    call.answer(Reply::failed(reason::INVALID, "that is the main queue; it is always there")).await;
                    return;
                }
                match engine.add_queue(name) {
                    Ok(id) => {
                        let qs = engine.queues().into_iter().find(|q| q.queue.id == id);
                        Reply::data(serde_json::to_value(&qs).unwrap_or(Value::Null))
                    }
                    Err(e) => engine_error(e),
                }
            }
            QueueAction::Set => {
                let raw = queue.as_deref().unwrap_or("");
                let Some(q) = find_queue(engine, raw) else {
                    let r = Reply::failed(reason::NOT_FOUND, format!("no queue {raw}"));
                    call.answer(r).await;
                    return;
                };
                let Some(patch @ Value::Object(map)) = set else {
                    call.answer(Reply::failed(reason::INVALID, "set must be a JSON object")).await;
                    return;
                };
                for key in map.keys() {
                    if !matches!(key.as_str(), "name" | "schedule" | "end_action" | "max_active" | "speed_limit") {
                        let r = Reply::failed(reason::INVALID, format!("unknown queue key: {key}"));
                        call.answer(r).await;
                        return;
                    }
                }
                let mut cur = serde_json::to_value(&q).unwrap_or(Value::Null);
                merge(&mut cur, patch);
                let mut updated: Queue = match serde_json::from_value(cur) {
                    Ok(u) => u,
                    Err(e) => {
                        call.answer(Reply::failed(reason::INVALID, format!("bad queue settings: {e}"))).await;
                        return;
                    }
                };
                updated.id = q.id;
                match engine.update_queue(updated) {
                    Ok(()) => {
                        let qs = engine.queues().into_iter().find(|x| x.queue.id == q.id);
                        Reply::data(serde_json::to_value(&qs).unwrap_or(Value::Null))
                    }
                    Err(e) => engine_error(e),
                }
            }
            QueueAction::Remove => {
                let raw = queue.as_deref().unwrap_or("");
                let Some(q) = find_queue(engine, raw) else {
                    let r = Reply::failed(reason::NOT_FOUND, format!("no queue {raw}"));
                    call.answer(r).await;
                    return;
                };
                match engine.remove_queue(q.id) {
                    Ok(()) => Reply::ok(),
                    Err(e) => engine_error(e),
                }
            }
            QueueAction::Start => {
                let raw = queue.as_deref().unwrap_or("");
                let Some(q) = find_queue(engine, raw) else {
                    let r = Reply::failed(reason::NOT_FOUND, format!("no queue {raw}"));
                    call.answer(r).await;
                    return;
                };
                engine.start_queue(q.id);
                let qs = engine.queues().into_iter().find(|x| x.queue.id == q.id);
                Reply::data(serde_json::to_value(&qs).unwrap_or(Value::Null))
            }
            QueueAction::Stop => {
                let raw = queue.as_deref().unwrap_or("");
                let Some(q) = find_queue(engine, raw) else {
                    let r = Reply::failed(reason::NOT_FOUND, format!("no queue {raw}"));
                    call.answer(r).await;
                    return;
                };
                engine.stop_queue(q.id);
                let qs = engine.queues().into_iter().find(|x| x.queue.id == q.id);
                Reply::data(serde_json::to_value(&qs).unwrap_or(Value::Null))
            }
        },
        Request::Settings { set } => {
            let s = engine.settings();
            let mut cur = serde_json::to_value(&s).unwrap_or(Value::Null);
            if let Some(patch) = set {
                merge(&mut cur, patch);
                match serde_json::from_value::<rdm_core::Settings>(cur.clone()) {
                    Ok(new) => {
                        if let Err(e) = engine.update_settings(new) {
                            call.answer(engine_error(e)).await;
                            return;
                        }
                    }
                    Err(e) => {
                        call.answer(Reply::failed(reason::INVALID, format!("bad settings: {e}"))).await;
                        return;
                    }
                }
            }
            Reply::data(serde_json::to_value(engine.settings()).unwrap_or(Value::Null))
        }
        Request::Wait { ids, timeout_ms } => {
            let (engine, ids, timeout) = (engine.clone(), ids.clone(), *timeout_ms);
            tokio::spawn(async move {
                let r = wait(&engine, ids, timeout).await;
                call.answer(r).await;
            });
            return;
        }
        Request::Watch { ids } => {
            let (engine, ids) = (engine.clone(), ids.clone());
            tokio::spawn(async move { watch(&engine, call, ids).await });
            return;
        }
        Request::Offer { item, size, ask, source, .. } => {
            let (engine, host, item, size, ask, source) =
                (engine.clone(), host.clone(), item.clone(), *size, *ask, *source);
            tokio::spawn(async move {
                let mut call = call;
                let (r, added) = offer(&engine, &host, &mut call, &item, size, ask, source).await;
                if r.outcome == Some(rdm_ipc::Outcome::Failed) || (!r.ok && !matches!(r.reason.as_deref(), Some(reason::USER | reason::CANCELLED))) {
                    let kind = item.media.as_ref().map_or("file".into(), |m| format!("{:?}", m.kind).to_lowercase());
                    let sent: Vec<&str> = item.headers.iter().map(|h| h.0.as_str()).collect();
                    let why = r.error.clone().unwrap_or_default();
                    engine.note(&format!(
                        "offer refused: {kind} {} {}: {} [{}]",
                        rdm_core::short_url(&item.url),
                        r.reason.as_deref().unwrap_or("?"),
                        why.chars().take(120).collect::<String>(),
                        sent.join(",")
                    ));
                }
                if !call.answer(r).await
                    && let Some(id) = added
                {
                    // Not delivered: the browser keeps its copy, so ours goes.
                    let _ = engine.remove(id, false);
                }
            });
            return;
        }
        Request::CatchSettings { set } => {
            let mut s = engine.settings();
            if let Some(patch) = set {
                if let Some(v) = patch.on {
                    s.catch.on = v;
                }
                if let Some(v) = patch.min_size_mb {
                    s.catch.min_size_mb = v;
                }
                if let Some(v) = &patch.types {
                    s.catch.types = v.clone();
                }
                if let Some(v) = &patch.exclude_sites {
                    s.catch.exclude_sites = v.clone();
                }
                if let Some(v) = patch.ask_each {
                    s.catch.ask_each = v;
                }
                if let Err(e) = engine.update_settings(s.clone()) {
                    call.answer(engine_error(e)).await;
                    return;
                }
            }
            let c = engine.settings().catch;
            Reply::data(json!({
                "on": c.on,
                "min_size_mb": c.min_size_mb,
                "types": c.types,
                "exclude_sites": c.exclude_sites,
                "ask_each": c.ask_each || host.confirm_offers(),
            }))
        }
        Request::Formats { item, prefetch } => {
            let engine = engine.clone();
            let item = item.clone();
            let prefetch = *prefetch;
            tokio::spawn(async move {
                let req = request_of_with_settings(&item, &engine.settings());
                let found = if prefetch {
                    engine.read_ahead(&req).map(|()| json!({ "started": true }))
                } else {
                    engine.formats(&req).await.map(|out| serde_json::to_value(&out).unwrap_or(Value::Null))
                };
                let r = match found {
                    Ok(out) => Reply::data(out),
                    Err(rdm_core::site::SiteError::NeedsComponent { size }) => {
                        let mut rep = Reply::failed(reason::NEEDS_COMPONENT, reason::message(reason::NEEDS_COMPONENT));
                        rep.data = Some(json!({ "component": "yt-dlp", "size": size }));
                        rep
                    }
                    Err(rdm_core::site::SiteError::ComponentLoading { percent }) => {
                        let mut rep = Reply::failed(reason::COMPONENT_LOADING, reason::message(reason::COMPONENT_LOADING));
                        rep.data = Some(json!({ "percent": percent }));
                        rep
                    }
                    Err(rdm_core::site::SiteError::Login(msg)) => Reply::failed(reason::LOGIN, msg),
                    Err(rdm_core::site::SiteError::Blocked(msg)) => Reply::failed(reason::BLOCKED, msg),
                    Err(rdm_core::site::SiteError::Unsupported(msg)) => Reply::failed(reason::UNSUPPORTED, msg),
                    Err(rdm_core::site::SiteError::NotFound(msg)) => Reply::failed(reason::NOT_FOUND, msg),
                    Err(rdm_core::site::SiteError::Timeout(msg)) => Reply::failed(reason::TIMEOUT, msg),
                    Err(rdm_core::site::SiteError::Other(msg)) => Reply::failed(reason::ERROR, msg),
                };
                call.answer(r).await;
            });
            return;
        }
        Request::Component { action } => {
            let st = match action {
                rdm_ipc::ComponentAction::Status => engine.component_status(),
                rdm_ipc::ComponentAction::Install => engine.install_component(),
            };
            Reply::data(serde_json::to_value(&st).unwrap_or(Value::Null))
        }
    };
    call.answer(reply).await;
}

/// Puts the keys of `patch` into `cur` (objects merge, other values replace).
fn merge(cur: &mut Value, patch: &Value) {
    match (cur, patch) {
        (Value::Object(c), Value::Object(p)) => {
            for (k, v) in p {
                merge(c.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (c, p) => *c = p.clone(),
    }
}

/// Answers when every id is done or failed for good.
async fn wait(engine: &Engine, ids: Vec<u64>, timeout_ms: Option<u64>) -> Reply {
    let mut events = engine.subscribe();
    let ids: Vec<DownloadId> = if ids.is_empty() {
        engine.list_active().iter().map(|i| i.id).collect()
    } else {
        ids.into_iter().map(DownloadId).collect()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms.unwrap_or(30 * 24 * 3600 * 1000));
    loop {
        let infos: Vec<Option<DownloadInfo>> = ids.iter().map(|id| engine.get(*id)).collect();
        if let Some(pos) = infos.iter().position(Option::is_none) {
            return Reply::failed(reason::NOT_FOUND, format!("no download {}", ids[pos].0));
        }
        let infos: Vec<DownloadInfo> = infos.into_iter().flatten().collect();
        let names = queue_names(engine);
        let records = Value::Array(infos.iter().map(|i| record_with_queues(i, &names)).collect());
        if infos.iter().all(settled) {
            let failed = infos.iter().any(|i| i.status == Status::Failed);
            let mut r = Reply::data(records);
            if failed {
                r.ok = false;
                r.reason = Some(reason::ERROR.into());
                r.error = Some("a download failed".into());
            }
            return r;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                let mut r = Reply::failed(reason::TIMEOUT, "still running");
                r.data = Some(records);
                return r;
            }
            e = events.recv() => {
                if let Err(tokio::sync::broadcast::error::RecvError::Closed) = e {
                    return Reply::failed(reason::CLOSING, "RDM is closing");
                }
            }
            // Also look now and then (a retry timer has no event).
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

/// Streams events until the client leaves.
async fn watch(engine: &Engine, call: Call, ids: Vec<u64>) {
    let Some(out) = call.stream() else { return };
    let wanted: HashSet<u64> = ids.into_iter().collect();
    let pick = |id: DownloadId| wanted.is_empty() || wanted.contains(&id.0);
    let mut events = engine.subscribe();
    loop {
        let e = tokio::select! {
            _ = out.closed() => return,
            e = events.recv() => e,
        };
        let names = queue_names(engine);
        let lines: Vec<Reply> = match e {
            Ok(Event::Added(id)) if pick(id) => engine.get(id).map(|i| Reply::event(event::ADDED, record_with_queues(&i, &names))).into_iter().collect(),
            Ok(Event::Changed(id)) if pick(id) => engine.get(id).map(|i| Reply::event(event::STATE, record_with_queues(&i, &names))).into_iter().collect(),
            Ok(Event::Completed(id)) if pick(id) => engine.get(id).map(|i| Reply::event(event::DONE, record_with_queues(&i, &names))).into_iter().collect(),
            Ok(Event::Failed(id, _)) if pick(id) => engine.get(id).map(|i| Reply::event(event::FAILED, record_with_queues(&i, &names))).into_iter().collect(),
            Ok(Event::Removed(id)) if pick(id) => vec![Reply::event(event::REMOVED, json!({ "id": id.0 }))],
            Ok(Event::Progress) => engine
                .list_active()
                .iter()
                .filter(|i| i.status == Status::Running && pick(i.id))
                .map(|i| Reply::event(event::PROGRESS, record_with_queues(i, &names)))
                .collect(),
            Ok(_) => vec![],
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => vec![],
            Err(_) => return,
        };
        for l in lines {
            if !out.send(l).await {
                return;
            }
        }
    }
}

fn url_origin(u: &str) -> Option<(String, String, u16)> {
    let (scheme, rest) = u.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = authority.rsplit_once('@').map(|(_, hp)| hp).unwrap_or(authority);
    let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
        let (addr, tail) = h.split_once(']')?;
        let port = tail.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        (addr.to_ascii_lowercase(), port)
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        (h.to_ascii_lowercase(), p.parse::<u16>().ok())
    } else {
        (hostport.to_ascii_lowercase(), None)
    };
    let port = port.unwrap_or(if scheme == "https" { 443 } else { 80 });
    Some((scheme, host, port))
}

/// What is known about an item that must not be asked for again (a POST, a page, tracks to join).
pub fn known_without_asking(item: &Item, settings: &rdm_core::Settings) -> Option<rdm_core::FileProbe> {
    (item.method.eq_ignore_ascii_case("POST") || item.media.is_some()).then(|| probe_from_browser(item, None, settings))
}

/// Builds a synthetic `FileProbe` from what the browser already observed (avoids
/// double-hitting single-use links, POST endpoints, inline manifests, or page downloads).
fn probe_from_browser(item: &Item, size: Option<u64>, settings: &rdm_core::Settings) -> rdm_core::FileProbe {
    let raw = item
        .file_name
        .clone()
        .or_else(|| item.media.as_ref().and_then(|m| m.title.clone()))
        .unwrap_or_else(|| "download".into());
    let raw = if raw.trim().is_empty() { "video".into() } else { raw };
    let name = rdm_core::sanitize_file_name(&raw);
    // a video from a page has no ending yet, but it is known what it will be
    let kind = item.media.as_ref().filter(|m| m.kind != rdm_ipc::MediaKind::Direct).map(|m| if m.audio_only { "m4a" } else { "mp4" });
    let cat = rdm_core::category_for(&settings.categories, &name).or_else(|| rdm_core::category_for(&settings.categories, &format!("x.{}", kind?)));
    let folder = match cat {
        Some(c) if settings.sort_by_type => settings.download_dir.join(&c.folder),
        _ => settings.download_dir.clone(),
    };
    rdm_core::FileProbe {
        file_name: name,
        size: size.or(item.size),
        resumable: !item.method.eq_ignore_ascii_case("POST"),
        category: cat.map(|c| c.key.clone()).unwrap_or_else(|| "other".into()),
        folder,
        mime: item.mime.clone(),
    }
}

/// A browser download: take it only when RDM really gets the same file.
/// Returns the reply and the id of a download it added (not of one it
/// continued with the fresh link).
async fn offer(
    engine: &Engine,
    host: &std::sync::Arc<dyn Host>,
    call: &mut Call,
    item: &Item,
    size: Option<u64>,
    ask: bool,
    source: rdm_ipc::Source,
) -> (Reply, Option<DownloadId>) {
    let settings = engine.settings();
    if source == rdm_ipc::Source::Download && !settings.catch.on {
        return (Reply::declined(reason::DISABLED).with_error(reason::message(reason::DISABLED)), None);
    }
    if let Some(why) = item.stays_in_browser() {
        return (Reply::declined(reason::UNSUPPORTED).with_error(why), None);
    }
    let browser_size = size.or(item.size);
    let must_ask = ask || host.confirm_offers() || settings.catch.ask_each;
    let req_base = request_of_with_settings(item, &settings);

    // Avoid needless extra HTTP requests (F-11, F-29):
    // - Never probe POST (would execute a form submission twice).
    // - Never HTTP-probe inline manifests, dual-file media, or watch pages (`kind: "page"`).
    // - For browser-caught downloads where the browser already validated the response
    //   (`disposition`, `size`, `file_name`, or `final_url` present), skip the duplicate probe
    //   so single-use signed download URLs are not consumed before the real download starts.
    let skip_probe = item.method.eq_ignore_ascii_case("POST")
        || item.media.as_ref().is_some_and(|m| {
            m.manifest.is_some()
                || m.audio_url.is_some()
                || matches!(m.kind, rdm_ipc::MediaKind::Page | rdm_ipc::MediaKind::Hls | rdm_ipc::MediaKind::Dash)
        })
        || (source == rdm_ipc::Source::Download
            && (item.disposition || browser_size.is_some() || item.file_name.is_some() || item.final_url.is_some()));

    let (probe, etag, target_url) = if skip_probe {
        let html_file = item.mime.as_deref().is_some_and(|m| m.starts_with("text/html"));
        let wants_htm = item.disposition
            || item.file_name.as_deref().is_some_and(|n| {
                let l = n.to_ascii_lowercase();
                l.ends_with(".htm") || l.ends_with(".html")
            })
            || item.url.to_ascii_lowercase().contains(".htm");
        if html_file && !wants_htm && item.media.is_none() {
            return (Reply::failed(reason::NOT_A_FILE, "the link gives a web page here"), None);
        }
        (probe_from_browser(item, browser_size, &settings), None, req_base.url.clone())
    } else {
        // Probe final_url first; if distinct and probe fails, try first_url/url once.
        let detailed = match engine.inspect_detailed(&req_base).await {
            Ok(d) => d,
            Err(e) => {
                if let Some(fb_url) = req_base.first_url.as_deref().filter(|u| *u != req_base.url.as_str()) {
                    let fb_headers = if !req_base.first_headers.is_empty() {
                        req_base.first_headers.clone()
                    } else {
                        let same = match (url_origin(&req_base.url), url_origin(fb_url)) {
                            (Some(a), Some(b)) => a == b,
                            _ => false,
                        };
                        if same {
                            req_base.headers.clone()
                        } else {
                            req_base
                                .headers
                                .iter()
                                .filter(|(k, _)| !matches!(k.to_ascii_lowercase().as_str(), "cookie" | "authorization" | "proxy-authorization"))
                                .cloned()
                                .collect()
                        }
                    };
                    let fb_req = AddRequest {
                        headers: fb_headers,
                        ..AddRequest { url: fb_url.to_string(), ..req_base.clone() }
                    };
                    match engine.inspect_detailed(&fb_req).await {
                        Ok(d) => d,
                        Err(_) => return (Reply::failed(reason::PROBE_FAILED, e.to_string()), None),
                    }
                } else {
                    return (Reply::failed(reason::PROBE_FAILED, e.to_string()), None);
                }
            }
        };
        // F-11: Compressed responses (gzip/br/zstd) have smaller browser size than identity probe size.
        if !item.compressed
            && let (Some(a), Some(b)) = (browser_size, detailed.probe.size)
            && b < a
        {
            return (
                Reply::failed(reason::MISMATCH, format!("the browser got {a} bytes, RDM would get {b}")),
                None,
            );
        }
        // F-29: Allow text/html when it is a real Content-Disposition attachment or .html file.
        let probe_html = detailed.probe.mime.as_deref().is_some_and(|m| m.starts_with("text/html"));
        let name_is_html = {
            let l = detailed.probe.file_name.to_ascii_lowercase();
            l.ends_with(".html") || l.ends_with(".htm")
        };
        if probe_html && !item.disposition && !detailed.is_attachment && !name_is_html && !item.url.to_ascii_lowercase().contains(".htm") {
            return (Reply::failed(reason::NOT_A_FILE, "the link gives a web page here"), None);
        }
        (detailed.probe, detailed.etag, detailed.final_url)
    };

    // F-23: A fresh link continues an existing waiting download ONLY when name + positive size
    // (or strong ETag) AND host/site match. Never hijacks unrelated paused files or POSTs.
    if !item.method.eq_ignore_ascii_case("POST")
        && item.media.is_none()
        && let Some(id) = engine.find_link_target_for(&target_url, &probe.file_name, probe.size, etag.as_deref())
    {
        return match engine.refresh_link(id, req_base) {
            Ok(()) => (Reply::taken(vec![id.0]), None),
            Err(e) => (engine_error(e), None),
        };
    }

    let base = AddRequest { source: source_of(source, None), ..req_base };
    let req = if must_ask {
        let q = Ask {
            items: vec![item.clone()],
            source,
            probe: Some(probe),
            options: rdm_ipc::AddOptions::default(),
            by: None,
        };
        match ask_user(host, call, q).await {
            // The user's choices (name, folder, Later) on top of the browser's request.
            Some(Answer::Take(mut reqs)) if !reqs.is_empty() => {
                let chosen = reqs.remove(0);
                AddRequest {
                    file_name: chosen.file_name.or(base.file_name.clone()),
                    dir: chosen.dir,
                    start: chosen.start,
                    queue: chosen.queue,
                    checksum: chosen.checksum,
                    connections: chosen.connections,
                    speed_limit: chosen.speed_limit,
                    route: chosen.route,
                    ..base
                }
            }
            Some(no) => return (no.no(), None),
            None => return (Reply::declined(reason::USER), None),
        }
    } else {
        base
    };
    match engine.add(req) {
        Ok(id) => (Reply::taken(vec![id.0]), Some(id)),
        Err(e) => (engine_error(e), None),
    }
}

/// Serves the pipe with this engine until `host.quit()` is called or the
/// server stops. For the app and `rdm daemon`.
pub async fn serve(engine: Engine, host: std::sync::Arc<dyn Host>, endpoint: &std::path::Path) -> std::io::Result<()> {
    let mut calls = rdm_ipc::server::serve(endpoint, rdm_ipc::server::Limits::default())?;
    while let Some(call) = calls.recv().await {
        let (engine, host) = (engine.clone(), host.clone());
        tokio::spawn(async move { answer(&engine, &host, call).await });
    }
    Ok(())
}
