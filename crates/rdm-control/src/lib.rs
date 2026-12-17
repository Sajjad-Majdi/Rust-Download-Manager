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

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use rdm_core::{
    AddRequest, DownloadId, DownloadInfo, Engine, Event, Lane, Source, SourceKind, StartMode, Status,
};
use rdm_ipc::server::Call;
use rdm_ipc::{Action, Item, ListFilter, Reply, Request, event, reason};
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
pub type AskAnswer = tokio::sync::oneshot::Receiver<Vec<AddRequest>>;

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
}

/// Waits for the user's answer, or for the sender to give up.
async fn ask_user(host: &std::sync::Arc<dyn Host>, call: &mut Call, ask: Ask) -> Option<Vec<AddRequest>> {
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

fn request_of(item: &Item) -> AddRequest {
    AddRequest {
        file_name: item.file_name.clone(),
        referrer: item.referrer.clone(),
        headers: item.headers.clone(),
        ..AddRequest::new(item.url.clone())
    }
}

fn engine_error(e: rdm_core::Error) -> Reply {
    match e {
        rdm_core::Error::NotFound(id) => Reply::failed(reason::NOT_FOUND, format!("no download {}", id.0)),
        rdm_core::Error::InvalidUrl(_) | rdm_core::Error::InvalidChecksum(_) => {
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
        Request::Ping => Reply { data: Some(json!({ "app": host.is_app() })), ..Reply::ok() },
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
                let Some(reqs) = ask_user(&host, &mut call, ask).await else {
                    let r = Reply::declined(reason::USER).with_error("nobody to ask: no RDM window");
                    call.answer(r).await;
                    return;
                };
                if reqs.is_empty() {
                    call.answer(Reply::declined(reason::USER)).await;
                    return;
                }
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
                    source: source_of(*source, by.clone()),
                    ..request_of(item)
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
        Request::Probe { item } => match engine.inspect(&request_of(item)).await {
            Ok(p) => Reply::data(serde_json::to_value(&p).unwrap_or(Value::Null)),
            Err(e) => Reply::failed(reason::PROBE_FAILED, e.to_string()),
        },
        Request::List { filter } => {
            let list: Vec<Value> = engine.list().iter().filter(|i| matches(i, filter)).map(record).collect();
            Reply::data(Value::Array(list))
        }
        Request::Info { id } => match engine.get(DownloadId(*id)) {
            Some(i) => Reply::data(record(&i)),
            None => Reply::failed(reason::NOT_FOUND, format!("no download {id}")),
        },
        Request::Control { ids, action, delete_file, .. } => {
            let mut done = vec![];
            let mut missing = vec![];
            for &id in ids {
                let id = DownloadId(id);
                let r = match action {
                    Action::Pause => engine.pause(id),
                    Action::Resume | Action::Retry => engine.resume(id),
                    Action::StartNow => engine.start_now(id),
                    Action::Later => engine.set_lane(id, Lane::Later),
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
            let mut s = engine.settings();
            if let Some(patch) = set {
                let mut cur = serde_json::to_value(&s.schedule).unwrap_or(Value::Null);
                merge(&mut cur, patch);
                match serde_json::from_value(cur) {
                    Ok(sched) => s.schedule = sched,
                    Err(e) => {
                        call.answer(Reply::failed(reason::INVALID, format!("bad schedule: {e}"))).await;
                        return;
                    }
                }
                if let Err(e) = engine.update_settings(s.clone()) {
                    call.answer(engine_error(e)).await;
                    return;
                }
            }
            Reply::data(serde_json::to_value(&s.schedule).unwrap_or(Value::Null))
        }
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
                if !call.answer(r).await
                    && let Some(id) = added
                {
                    // Not delivered: the browser keeps its copy, so ours goes.
                    let _ = engine.remove(id, false);
                }
            });
            return;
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
        let records = Value::Array(infos.iter().map(record).collect());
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
        let lines: Vec<Reply> = match e {
            Ok(Event::Added(id)) if pick(id) => engine.get(id).map(|i| Reply::event(event::ADDED, record(&i))).into_iter().collect(),
            Ok(Event::Changed(id)) if pick(id) => engine.get(id).map(|i| Reply::event(event::STATE, record(&i))).into_iter().collect(),
            Ok(Event::Completed(id)) if pick(id) => engine.get(id).map(|i| Reply::event(event::DONE, record(&i))).into_iter().collect(),
            Ok(Event::Failed(id, _)) if pick(id) => engine.get(id).map(|i| Reply::event(event::FAILED, record(&i))).into_iter().collect(),
            Ok(Event::Removed(id)) if pick(id) => vec![Reply::event(event::REMOVED, json!({ "id": id.0 }))],
            Ok(Event::Progress) => engine
                .list_active()
                .iter()
                .filter(|i| i.status == Status::Running && pick(i.id))
                .map(|i| Reply::event(event::PROGRESS, record(i)))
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
    if let Some(why) = item.stays_in_browser() {
        return (Reply::declined(reason::UNSUPPORTED).with_error(why), None);
    }
    let probe = match engine.inspect(&request_of(item)).await {
        Ok(p) => p,
        Err(e) => return (Reply::failed(reason::PROBE_FAILED, e.to_string()), None),
    };
    if let (Some(a), Some(b)) = (size, probe.size)
        && a != b
    {
        return (Reply::failed(reason::MISMATCH, format!("the browser got {a} bytes, RDM would get {b}")), None);
    }
    if probe.mime.as_deref().is_some_and(|m| m.starts_with("text/html")) && !item.url.to_lowercase().contains(".htm") {
        return (Reply::failed(reason::NOT_A_FILE, "the link gives a web page here"), None);
    }
    // A fresh link for a download that waits for one continues it (only for auto-caught downloads,
    // or when both sizes match, so picking a video from a page doesn't hijack an unrelated paused file).
    if (source == rdm_ipc::Source::Download || probe.size.is_some())
        && let Some(id) = engine.find_link_target(&probe.file_name, probe.size)
        && (source == rdm_ipc::Source::Download || engine.get(id).and_then(|i| i.total) == probe.size)
    {
        return match engine.refresh_link(id, request_of(item)) {
            Ok(()) => (Reply::taken(vec![id.0]), None),
            Err(e) => (engine_error(e), None),
        };
    }
    let base = AddRequest { source: source_of(source, None), ..request_of(item) };
    let req = if ask || host.confirm_offers() {
        let q = Ask {
            items: vec![item.clone()],
            source,
            probe: Some(probe),
            options: rdm_ipc::AddOptions::default(),
            by: None,
        };
        match ask_user(host, call, q).await {
            // The user's choices (name, folder, Later) on top of the browser's request.
            Some(mut reqs) if !reqs.is_empty() => {
                let chosen = reqs.remove(0);
                AddRequest {
                    file_name: chosen.file_name.or(base.file_name.clone()),
                    dir: chosen.dir,
                    start: chosen.start,
                    checksum: chosen.checksum,
                    connections: chosen.connections,
                    speed_limit: chosen.speed_limit,
                    route: chosen.route,
                    ..base
                }
            }
            _ => return (Reply::declined(reason::USER), None),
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
