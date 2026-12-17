//! The local channel between RDM processes.
//!
//! The app listens on a named pipe (Windows) or a Unix socket. The browser
//! host, the command line and a second copy of the app connect, send one JSON
//! line, and read one JSON line back.
//!
//! Protocol version [`PROTOCOL`] (`"v"` in every message; a missing `v` is 0,
//! the first, versionless protocol). The number only goes up on a breaking
//! change; new optional fields do not change it. Unknown fields are ignored.
//! A server refuses a request whose `v` is higher than its own with
//! `outcome: "failed", reason: "protocol"`.
//!
//! Browser hand-over is two steps: the browser holds (pauses) its own copy
//! and sends an [`Request::Offer`]. Only an answer with
//! `outcome: "taken"` lets it drop that copy. `declined`, `failed`, a
//! timeout, or no RDM at all means: the browser keeps (resumes) its download.

#![allow(clippy::result_large_err)] // the error is the Reply to send; it is built once per request

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub mod host;
#[cfg(feature = "server")]
pub mod server;

/// Protocol version spoken by this build.
pub const PROTOCOL: u32 = 1;

/// Longest line either side accepts, in bytes.
pub const MAX_LINE: usize = 1024 * 1024;
/// Most links in one `add`.
pub const MAX_ITEMS: usize = 200;
/// Longest link.
pub const MAX_URL: usize = 32 * 1024;
/// Most request headers per link, and the longest value of one.
pub const MAX_HEADERS: usize = 64;
pub const MAX_HEADER_VALUE: usize = 64 * 1024;

/// How long the browser waits for an offer by default: long enough for the
/// user to answer the Add window.
pub const DEFAULT_OFFER_WAIT: Duration = Duration::from_secs(120);
const MIN_OFFER_WAIT: Duration = Duration::from_secs(5);
const MAX_OFFER_WAIT: Duration = Duration::from_secs(600);

/// Machine-readable reasons in [`Reply::reason`].
pub mod reason {
    /// The user said no (Cancel / "Use browser" in the Add window).
    pub const USER: &str = "user";
    /// Nobody answered in time.
    pub const TIMEOUT: &str = "timeout";
    /// RDM could not fetch the link (network, 4xx/5xx, needs a login).
    pub const PROBE_FAILED: &str = "probe_failed";
    /// The link gave a web page, not the file the browser got.
    pub const NOT_A_FILE: &str = "not_a_file";
    /// RDM got a different file (size or type) than the browser.
    pub const MISMATCH: &str = "mismatch";
    /// RDM can't do this one: POST, a body, a scheme or a stream it doesn't handle.
    pub const UNSUPPORTED: &str = "unsupported";
    /// The user turned browser catching off in RDM.
    pub const DISABLED: &str = "disabled";
    /// Too many requests waiting.
    pub const BUSY: &str = "busy";
    /// The message was malformed, too large, or not allowed.
    pub const INVALID: &str = "invalid";
    /// The sender speaks a newer protocol than this RDM: update RDM.
    pub const PROTOCOL: &str = "protocol";
    /// RDM is not running and could not be started.
    pub const NOT_RUNNING: &str = "not_running";
    /// RDM is shutting down.
    pub const CLOSING: &str = "closing";
    /// No download with that id.
    pub const NOT_FOUND: &str = "not_found";
    /// Anything else; see [`super::Reply::error`].
    pub const ERROR: &str = "error";
}

/// Event names in a watch stream ([`Reply::event`]); `data` is the download
/// record after the change unless noted.
pub mod event {
    pub const ADDED: &str = "added";
    /// Speed and bytes changed (at most a few per second per download).
    pub const PROGRESS: &str = "progress";
    /// State changed (paused, queued, later, downloading, retrying, ...).
    pub const STATE: &str = "state";
    pub const DONE: &str = "done";
    pub const FAILED: &str = "failed";
    /// `data`: `{"id": n}`.
    pub const REMOVED: &str = "removed";
    /// Sent by the server when nothing else happened for a while; no data.
    pub const HEARTBEAT: &str = "heartbeat";
}

/// One download handed over by the browser or the command line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Item {
    pub url: String,
    /// Where the browser ended up after redirects, when that differs from `url`.
    pub final_url: Option<String>,
    pub file_name: Option<String>,
    pub referrer: Option<String>,
    /// The browser's real request headers (Cookie, User-Agent, Authorization,
    /// Origin, ...), already free of the ones only the HTTP client may set
    /// (see [`is_replayable_header`]). The referrer travels in `referrer`.
    pub headers: Vec<(String, String)>,
    /// HTTP method of the browser's request. Only GET is taken over.
    pub method: String,
    /// The browser's request had a body (a form post).
    pub has_body: bool,
}

impl Default for Item {
    fn default() -> Self {
        Item {
            url: String::new(),
            final_url: None,
            file_name: None,
            referrer: None,
            headers: Vec::new(),
            method: "GET".into(),
            has_body: false,
        }
    }
}

/// Who handed the link over. Lets the app pick its behaviour (for example its
/// own "ask before each browser download" setting applies to `Download`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    /// The browser started a download and paused it for RDM.
    Download,
    /// Right-click "Download with RDM" on a link, image, video.
    Link,
    /// The button on a video or audio player, or the popup's media list.
    Media,
    /// The command line (an agent or a script; see `by`).
    Cli,
    /// The user, in RDM's own window.
    User,
    #[default]
    Other,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Download => "download",
            Source::Link => "link",
            Source::Media => "media",
            Source::Cli => "cli",
            Source::User => "user",
            Source::Other => "other",
        }
    }
}

impl Serialize for Source {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Source {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "download" => Source::Download,
            "link" => Source::Link,
            "media" => Source::Media,
            "cli" => Source::Cli,
            "user" => Source::User,
            _ => Source::Other,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Is the app there?
    Ping,
    /// Bring the window to the front.
    Show,
    /// Save and exit (the installer asks this before replacing files).
    /// Never accepted from the browser host.
    Quit,
    /// Download these. `ask`: show the Add window instead of starting.
    /// The ids of the new downloads come back in [`Reply::ids`].
    Add {
        items: Vec<Item>,
        #[serde(default)]
        ask: bool,
        #[serde(default)]
        options: AddOptions,
        /// Who adds them (stored with each download, shown in the UI).
        #[serde(default)]
        source: Source,
        /// Free name of the agent or script with `source: cli` (`rdm add --by`).
        #[serde(default)]
        by: Option<String>,
    },
    /// Look at a link without downloading it. Reply `data`: what the engine
    /// found (name, size, type, resumable, final link).
    Probe { item: Item },
    /// Downloads. Reply `data`: an array of download records.
    List {
        #[serde(default)]
        filter: ListFilter,
    },
    /// One download. Reply `data`: its record; `reason: not_found` when unknown.
    Info { id: u64 },
    /// Do something to downloads.
    Control {
        ids: Vec<u64>,
        action: Action,
        /// With `remove`: delete the file too.
        #[serde(default)]
        delete_file: bool,
        /// With `remove` + `delete_file`: to the Recycle Bin, not for good.
        #[serde(default)]
        recycle: bool,
    },
    /// New link (and headers, referrer) for a download whose link expired.
    SetUrl { id: u64, item: Item },
    /// Speed limit in bytes per second; `id: null` = the global limit,
    /// `bytes_per_sec: null` = no limit.
    Limit {
        #[serde(default)]
        id: Option<u64>,
        #[serde(default)]
        bytes_per_sec: Option<u64>,
    },
    /// The Later schedule. `set: null` reads it; reply `data`: the schedule.
    Schedule {
        #[serde(default)]
        set: Option<serde_json::Value>,
    },
    /// Settings. `set: null` reads them; `set` holds only the keys to change.
    /// Reply `data`: all settings after the change.
    Settings {
        #[serde(default)]
        set: Option<serde_json::Value>,
    },
    /// Answer when these downloads (none = every unfinished one) are all
    /// finished or failed, or after `timeout_ms` (default: 30 days) with
    /// `reason: timeout`. Reply `data`: their records.
    Wait {
        #[serde(default)]
        ids: Vec<u64>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// A stream: the server sends one [`Reply`] line per event (`event` +
    /// `data`) until the client closes. See [`watch_at`].
    Watch {
        #[serde(default)]
        ids: Vec<u64>,
    },
    /// "Will you take this download?" Answer with `taken` only when RDM
    /// really has it (probe passed, user said yes); otherwise `declined` or
    /// `failed`, and the sender keeps its own copy.
    Offer {
        item: Item,
        /// Size the browser saw (bytes), when known.
        #[serde(default)]
        size: Option<u64>,
        /// Content type the browser saw.
        #[serde(default)]
        mime: Option<String>,
        /// The user must confirm in the Add window. When false the app's own
        /// "ask before each one" setting decides.
        #[serde(default)]
        ask: bool,
        #[serde(default)]
        source: Source,
        /// How long the sender waits for the answer (default 120 s,
        /// clamped to 5 s .. 10 min). See [`Request::answer_within`].
        #[serde(default)]
        wait_ms: Option<u64>,
    },
}

/// Options for [`Request::Add`]; every field may be left out.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AddOptions {
    /// Save into this folder instead of the folder for the file type.
    pub folder: Option<String>,
    /// Put on the Later list instead of starting.
    pub later: bool,
    /// Add paused.
    pub paused: bool,
    /// Connections for this download.
    pub connections: Option<u32>,
    /// Speed limit for this download, bytes per second.
    pub limit: Option<u64>,
    /// Expected checksum, `"sha256:<hex>"` (also md5, sha1, sha512).
    pub checksum: Option<String>,
}

/// What [`Request::List`] returns; empty fields match everything.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ListFilter {
    /// Engine state names, e.g. `["downloading", "failed"]`.
    pub states: Vec<String>,
    pub ids: Vec<u64>,
    /// Part of the name or link.
    pub search: Option<String>,
    /// Only downloads added by this source (`cli`, `download`, ...).
    pub source: Option<String>,
    /// Only downloads added with this `by` name.
    pub by: Option<String>,
}

/// What [`Request::Control`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Pause,
    Resume,
    /// Start now, even if the queue is full or it is on the Later list.
    StartNow,
    /// Start a failed download again.
    Retry,
    /// Move to the Later list.
    Later,
    Remove,
}

/// Waits are clamped to this (and a `Wait` without a timeout uses it).
const MAX_WAIT: Duration = Duration::from_secs(30 * 24 * 3600);

impl Request {
    /// A plain [`Request::Add`] with default options.
    pub fn add(items: Vec<Item>, ask: bool) -> Request {
        Request::Add {
            items,
            ask,
            options: AddOptions::default(),
            source: Source::Other,
            by: None,
        }
    }

    /// How long a client waits for the answer. For [`Request::Watch`]: for
    /// the stream to start; then each event line may take [`WATCH_IDLE`].
    pub fn wait(&self) -> Duration {
        match self {
            Request::Ping => Duration::from_secs(3),
            Request::Show => Duration::from_secs(5),
            Request::Quit => Duration::from_secs(10),
            Request::Add { ask: false, .. } => Duration::from_secs(10),
            Request::Add { ask: true, .. } => DEFAULT_OFFER_WAIT,
            Request::Offer { wait_ms, .. } => wait_ms
                .map(Duration::from_millis)
                .unwrap_or(DEFAULT_OFFER_WAIT)
                .clamp(MIN_OFFER_WAIT, MAX_OFFER_WAIT),
            Request::Probe { .. } => Duration::from_secs(30),
            Request::Wait { timeout_ms, .. } => {
                timeout_ms
                    .map(Duration::from_millis)
                    .unwrap_or(MAX_WAIT)
                    .min(MAX_WAIT)
                    + Duration::from_secs(5)
            }
            _ => Duration::from_secs(10),
        }
    }

    /// The app must answer within this time (a little less than
    /// [`Request::wait`], so the answer arrives before the client gives up).
    /// The server answers `declined` / `timeout` by itself after it.
    pub fn answer_within(&self) -> Duration {
        let w = self.wait();
        w - (w / 10).clamp(Duration::from_millis(500), Duration::from_secs(3))
    }

    /// Cleans what came from outside (see [`Item::sanitize`]).
    pub fn sanitize(&mut self) {
        match self {
            Request::Add {
                items, by, options, ..
            } => {
                items.iter_mut().for_each(Item::sanitize);
                *by = by
                    .take()
                    .map(|b| {
                        b.chars()
                            .filter(|c| !c.is_control())
                            .take(64)
                            .collect::<String>()
                            .trim()
                            .to_string()
                    })
                    .filter(|b| !b.is_empty());
                options.folder = options
                    .folder
                    .take()
                    .map(|f| f.trim().to_string())
                    .filter(|f| !f.is_empty());
                options.checksum = options
                    .checksum
                    .take()
                    .map(|c| c.trim().to_string())
                    .filter(|c| !c.is_empty());
            }
            Request::Probe { item } | Request::SetUrl { item, .. } => item.sanitize(),
            Request::Offer { item, mime, .. } => {
                item.sanitize();
                if let Some(m) = mime {
                    *m = m.trim().to_ascii_lowercase();
                    if m.is_empty() || m.len() > 255 || m.chars().any(char::is_control) {
                        *mime = None;
                    }
                }
            }
            _ => {}
        }
    }

    /// Checks size limits and what RDM can take. The error is the reply to send.
    pub fn check(&self) -> Result<(), Reply> {
        match self {
            Request::Add { items, options, .. } => {
                if items.is_empty() || items.len() > MAX_ITEMS {
                    return Err(Reply::failed(
                        reason::INVALID,
                        format!("1 to {MAX_ITEMS} links per message"),
                    ));
                }
                if options
                    .folder
                    .as_ref()
                    .is_some_and(|f| f.len() > 4096 || f.contains('\0'))
                    || options.checksum.as_ref().is_some_and(|c| c.len() > 200)
                {
                    return Err(Reply::failed(reason::INVALID, "bad folder or checksum"));
                }
                for item in items {
                    item.check()?;
                }
                Ok(())
            }
            Request::Offer { item, .. }
            | Request::Probe { item }
            | Request::SetUrl { item, .. } => item.check(),
            Request::Control { ids, .. } if ids.is_empty() || ids.len() > 10_000 => {
                Err(Reply::failed(reason::INVALID, "1 to 10000 ids"))
            }
            _ => Ok(()),
        }
    }
}

impl Item {
    /// Why this download must stay in the browser, if it must.
    pub fn stays_in_browser(&self) -> Option<&'static str> {
        if !self.method.eq_ignore_ascii_case("GET") || self.has_body {
            return Some("form downloads (POST) stay in the browser");
        }
        if !is_http(&self.url) {
            return Some("only http and https links");
        }
        None
    }

    fn check(&self) -> Result<(), Reply> {
        let bad = |why: &str| Err(Reply::failed(reason::INVALID, why.to_string()));
        if self.url.len() > MAX_URL || self.final_url.as_ref().is_some_and(|u| u.len() > MAX_URL) {
            return bad("link too long");
        }
        if self.headers.len() > MAX_HEADERS
            || self.headers.iter().any(|(_, v)| v.len() > MAX_HEADER_VALUE)
        {
            return bad("too many or too large headers");
        }
        if self.method.is_empty() || self.method.len() > 16 || !self.method.bytes().all(is_token) {
            return bad("bad method");
        }
        if let Some(why) = self.stays_in_browser() {
            return Err(Reply::declined(reason::UNSUPPORTED).with_error(why));
        }
        Ok(())
    }

    /// Makes outside input safe to use: trims the link, keeps only the last
    /// part of a file name, drops headers with line breaks and those only the
    /// HTTP client may set, moves a Referer header into `referrer`.
    pub fn sanitize(&mut self) {
        self.url = self.url.trim().to_string();
        self.final_url = self
            .final_url
            .take()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty() && *u != self.url);
        self.file_name = self.file_name.take().and_then(|n| {
            let last = n.rsplit(['/', '\\']).next().unwrap_or("");
            let clean: String = last.chars().filter(|c| !c.is_control()).take(255).collect();
            let clean = clean.trim().trim_end_matches('.').trim().to_string();
            (!clean.is_empty() && clean != "..").then_some(clean)
        });
        self.referrer = self
            .referrer
            .take()
            .map(|r| r.trim().to_string())
            .filter(|r| is_http(r));
        let method = self.method.trim().to_ascii_uppercase();
        self.method = if method.is_empty() {
            "GET".into()
        } else {
            method
        };
        let mut seen: Vec<String> = Vec::new();
        let mut keep = Vec::new();
        for (name, value) in std::mem::take(&mut self.headers) {
            let name = name.trim().to_string();
            let lower = name.to_ascii_lowercase();
            if name.is_empty()
                || !name.bytes().all(is_token)
                || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                || seen.contains(&lower)
            {
                continue;
            }
            if lower == "referer" {
                if self.referrer.is_none() && is_http(value.trim()) {
                    self.referrer = Some(value.trim().to_string());
                }
                continue;
            }
            if !is_replayable_header(&lower) {
                continue;
            }
            seen.push(lower);
            keep.push((name, value));
            if keep.len() == MAX_HEADERS {
                break;
            }
        }
        self.headers = keep;
    }
}

/// False for headers that only the HTTP client may set (framing, ranges,
/// cache checks, compression, proxy), so they must not be replayed.
pub fn is_replayable_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    !(matches!(
        n.as_str(),
        "host"
            | "connection"
            | "keep-alive"
            | "content-length"
            | "content-type"
            | "transfer-encoding"
            | "te"
            | "trailer"
            | "upgrade"
            | "expect"
            | "range"
            | "if-range"
            | "if-match"
            | "if-none-match"
            | "if-modified-since"
            | "if-unmodified-since"
            | "accept-encoding"
            | "priority"
            | "proxy-authorization"
            | "proxy-connection"
            | "cache-control"
            | "pragma"
    ) || n.starts_with(':')
        || n.starts_with("proxy-"))
}

fn is_http(url: &str) -> bool {
    let u = url.as_bytes();
    let starts = |p: &[u8]| u.len() > p.len() && u[..p.len()].eq_ignore_ascii_case(p);
    starts(b"http://") || starts(b"https://")
}

fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// What happened to an `offer` (and an `add`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// RDM has the download. Only now may the browser drop its copy.
    Taken,
    /// RDM (or the user) said no. The browser keeps its copy.
    Declined,
    /// Something went wrong. The browser keeps its copy.
    Failed,
}

impl Serialize for Outcome {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            Outcome::Taken => "taken",
            Outcome::Declined => "declined",
            Outcome::Failed => "failed",
        })
    }
}

impl<'de> Deserialize<'de> for Outcome {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // An outcome this build doesn't know is never "taken".
        Ok(match String::deserialize(d)?.as_str() {
            "taken" => Outcome::Taken,
            "declined" => Outcome::Declined,
            _ => Outcome::Failed,
        })
    }
}

/// The answer. Every field has a default, so replies of older apps still read.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Reply {
    /// The request was done in full. False for declined and failed.
    pub ok: bool,
    /// Plain text for logs and tooltips.
    pub error: Option<String>,
    /// App version.
    pub version: Option<String>,
    /// Ids of added downloads.
    pub ids: Vec<u64>,
    /// Protocol of whoever answered; 0 for apps from before versioning.
    pub v: u32,
    /// For `offer` (and `add`): taken, declined or failed.
    pub outcome: Option<Outcome>,
    /// One of [`reason`] when not taken / not done.
    pub reason: Option<String>,
    /// What a command returns (records, settings, probe result, event body).
    pub data: Option<serde_json::Value>,
    /// In a watch stream: the event name, one of [`event`].
    pub event: Option<String>,
}

impl Reply {
    pub fn ok() -> Self {
        Reply {
            ok: true,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            v: PROTOCOL,
            ..Default::default()
        }
    }
    pub fn err(e: impl Into<String>) -> Self {
        Reply {
            ok: false,
            error: Some(e.into()),
            v: PROTOCOL,
            ..Default::default()
        }
    }
    /// RDM has it.
    pub fn taken(ids: Vec<u64>) -> Self {
        Reply {
            outcome: Some(Outcome::Taken),
            ids,
            ..Reply::ok()
        }
    }
    /// RDM or the user said no; the sender keeps its copy.
    pub fn declined(reason: &str) -> Self {
        Reply {
            ok: false,
            outcome: Some(Outcome::Declined),
            reason: Some(reason.into()),
            v: PROTOCOL,
            ..Default::default()
        }
    }
    /// It went wrong; the sender keeps its copy.
    pub fn failed(reason: &str, error: impl Into<String>) -> Self {
        Reply {
            ok: false,
            outcome: Some(Outcome::Failed),
            reason: Some(reason.into()),
            error: Some(error.into()),
            v: PROTOCOL,
            ..Default::default()
        }
    }
    /// A command's answer with data.
    pub fn data(data: serde_json::Value) -> Self {
        Reply {
            data: Some(data),
            ..Reply::ok()
        }
    }
    /// One event line of a watch stream.
    pub fn event(name: &str, data: serde_json::Value) -> Self {
        Reply {
            event: Some(name.into()),
            data: Some(data),
            ..Reply::ok()
        }
    }
    pub fn with_error(mut self, e: impl Into<String>) -> Self {
        self.error = Some(e.into());
        self
    }
    /// Only this lets a browser drop its own copy.
    pub fn is_taken(&self) -> bool {
        self.ok && self.outcome == Some(Outcome::Taken)
    }
}

/// One request as a JSON line (without the newline), with `"v"`.
pub fn encode(req: &Request) -> String {
    let mut v = serde_json::to_value(req).unwrap_or_default();
    if let Some(map) = v.as_object_mut() {
        map.insert("v".into(), PROTOCOL.into());
    }
    v.to_string()
}

/// Reads one request line. The error is the reply to send.
pub fn decode(line: &[u8]) -> Result<(u32, Request), Reply> {
    if line.len() > MAX_LINE {
        return Err(Reply::failed(reason::INVALID, "message too large"));
    }
    let value: serde_json::Value = serde_json::from_slice(line)
        .map_err(|e| Reply::failed(reason::INVALID, format!("bad message: {e}")))?;
    let v = match value.get("v") {
        None => 0,
        Some(val) => val
            .as_u64()
            .ok_or_else(|| Reply::failed(reason::INVALID, "bad protocol version"))?,
    };
    if v > PROTOCOL as u64 {
        return Err(Reply::failed(
            reason::PROTOCOL,
            format!("RDM speaks protocol {PROTOCOL}, the sender {v}: update RDM"),
        ));
    }
    let req = serde_json::from_value(value)
        .map_err(|e| Reply::failed(reason::INVALID, format!("bad request: {e}")))?;
    Ok((v as u32, req))
}

fn user_tag() -> String {
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "user".into());
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Where the app listens. Per user, so users on one PC don't mix.
/// `RDM_PIPE` overrides it (a test, or a second engine with its own data):
/// a bare name becomes a pipe (Windows) or a socket in the runtime folder.
pub fn endpoint() -> PathBuf {
    if let Some(name) = std::env::var_os("RDM_PIPE").filter(|n| !n.is_empty()) {
        let name = PathBuf::from(name);
        if name.components().count() > 1 {
            return name;
        }
        let tag = name.to_string_lossy().into_owned();
        return if cfg!(windows) {
            PathBuf::from(format!(r"\\.\pipe\{tag}"))
        } else {
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(format!("{tag}.sock"))
        };
    }
    if cfg!(windows) {
        PathBuf::from(format!(r"\\.\pipe\rdm-{}", user_tag()))
    } else {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join(format!("rdm-{}.sock", user_tag()))
    }
}

/// Sends one request and waits for the reply as long as the request type needs.
pub fn call(req: &Request) -> std::io::Result<Reply> {
    call_at(&endpoint(), req)
}

/// [`call`] on another endpoint (tests, a second data folder).
pub fn call_at(endpoint: &Path, req: &Request) -> std::io::Result<Reply> {
    parse_reply(&exchange_at(endpoint, &encode(req), req.wait())?)
}

/// Sends one request and waits at most `timeout` for the reply.
pub fn send(req: &Request, timeout: Duration) -> std::io::Result<Reply> {
    parse_reply(&exchange_at(&endpoint(), &encode(req), timeout)?)
}

fn parse_reply(raw: &str) -> std::io::Result<Reply> {
    serde_json::from_str(raw.trim()).map_err(std::io::Error::other)
}

/// Like [`call_at`], but when nothing listens it starts the app at `app`
/// hidden in the tray (`--background`, no window) and tries again for up to
/// `start_wait`. The request is only sent again when it was not sent at all,
/// so nothing is added twice. For the CLI and the browser host.
pub fn call_or_start(
    endpoint: &Path,
    req: &Request,
    app: &Path,
    start_wait: Duration,
) -> std::io::Result<Reply> {
    match call_at(endpoint, req) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        other => return other,
    }
    start_hidden(app)?;
    let deadline = std::time::Instant::now() + start_wait;
    loop {
        std::thread::sleep(Duration::from_millis(150));
        match call_at(endpoint, req) {
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && std::time::Instant::now() < deadline => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "RDM did not start",
                ));
            }
            other => return other,
        }
    }
}

/// Starts the app in the tray with no window (`--background`), detached from
/// the caller, so it keeps running when the caller (a browser host, a CLI
/// run by an agent) exits.
pub fn start_hidden(app: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(app);
    cmd.arg("--background")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Our own standard handles (a browser's native-messaging pipes, a script's output pipe) must not be
        // inherited: the app would hold them open for as long as it runs, and the caller would wait for it.
        {
            use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
            use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
            for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                // SAFETY: plain calls on this process's own standard handles.
                unsafe {
                    let h = GetStdHandle(which);
                    if !h.is_null() && h as isize != -1 {
                        SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
                    }
                }
            }
        }
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // Chrome runs hosts in a job that is killed with the host; leave it.
        // Not every job allows that, so try both.
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
        if cmd.spawn().is_ok() {
            return Ok(());
        }
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map(|_| ())
}

/// Sends a raw JSON line (already a valid request) and returns the raw reply.
pub fn exchange(line: &str, timeout: Duration) -> std::io::Result<String> {
    exchange_at(&endpoint(), line, timeout)
}

/// [`exchange`] on a given endpoint. `timeout` covers everything: waiting for
/// a free pipe, writing and reading. Errors: `NotFound` when nothing listens
/// (the request was not sent), `TimedOut` when no answer came in time.
pub fn exchange_at(endpoint: &Path, line: &str, timeout: Duration) -> std::io::Result<String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut session = imp::Session::open(endpoint, checked(line)?, deadline, Some(1))?;
    session.next_line(deadline.saturating_duration_since(std::time::Instant::now()))
}

/// Gap between two lines of a watch stream before the client gives up. The
/// server sends a `heartbeat` event every [`WATCH_HEARTBEAT`].
pub const WATCH_IDLE: Duration = Duration::from_secs(45);
pub const WATCH_HEARTBEAT: Duration = Duration::from_secs(15);

/// Sends a [`Request::Watch`] (or any streaming request) and calls `on_event`
/// for each event line until `on_event` returns false or the app closes the
/// stream (then `Ok`). Heartbeats are not passed on. `TimedOut` when the app
/// goes silent for [`WATCH_IDLE`].
pub fn watch_at(
    endpoint: &Path,
    req: &Request,
    mut on_event: impl FnMut(Reply) -> bool,
) -> std::io::Result<()> {
    let first = std::time::Instant::now() + req.wait();
    let mut session = imp::Session::open(endpoint, checked(&encode(req))?, first, None)?;
    let mut wait = req.wait();
    loop {
        let line = match session.next_line(wait) {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        wait = WATCH_IDLE;
        let reply = parse_reply(&line)?;
        if reply.event.as_deref() == Some(event::HEARTBEAT) {
            continue;
        }
        let failed = !reply.ok && reply.event.is_none();
        if !on_event(reply) || failed {
            return Ok(());
        }
    }
}

fn checked(line: &str) -> std::io::Result<&str> {
    let line = line.trim_end();
    if line.len() > MAX_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "message too large",
        ));
    }
    Ok(line)
}

/// Writes the line, then reads reply lines of at most [`MAX_LINE`] bytes,
/// handing each to `out`, until EOF, an error, `max` lines, or `out` says stop.
fn talk<S: Read + Write>(
    mut stream: S,
    line: &str,
    max: Option<usize>,
    mut out: impl FnMut(std::io::Result<String>) -> bool,
) {
    let wrote = stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush());
    if let Err(e) = wrote {
        out(Err(e));
        return;
    }
    let mut reader = BufReader::new(stream);
    let mut n = 0;
    loop {
        let mut buf = Vec::new();
        let r = (&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf);
        let item = match r {
            Ok(0) => Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(_) if buf.len() > MAX_LINE => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "reply too large",
            )),
            Ok(_) => String::from_utf8(buf).map_err(std::io::Error::other),
            Err(e) => Err(e),
        };
        let end = item.is_err();
        if !out(item) || end {
            return;
        }
        n += 1;
        if max.is_some_and(|m| n >= m) {
            return;
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::io::{Error, ErrorKind, Result};
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CancelSynchronousIo(thread: *mut core::ffi::c_void) -> i32;
    }

    const ERROR_PIPE_BUSY: i32 = 231;

    fn connect(endpoint: &Path, deadline: Instant) -> Result<std::fs::File> {
        loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(endpoint)
            {
                Ok(f) => return Ok(f),
                // All pipe instances busy: the server makes a new one right away.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    if Instant::now() >= deadline {
                        return Err(Error::new(ErrorKind::TimedOut, "RDM is busy"));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Pipe reads on Windows have no timeout. A helper thread talks; when
    /// time is up its blocked read or write is cancelled, so the pipe closes
    /// and the app sees that this client is gone.
    pub struct Session {
        lines: mpsc::Receiver<Result<String>>,
        worker: Option<JoinHandle<()>>,
    }

    impl Session {
        pub fn open(
            endpoint: &Path,
            line: &str,
            deadline: Instant,
            max: Option<usize>,
        ) -> Result<Session> {
            let pipe = connect(endpoint, deadline)?;
            let line = line.to_owned();
            let (tx, lines) = mpsc::channel();
            let worker = std::thread::Builder::new()
                .name("rdm-ipc".into())
                .spawn(move || super::talk(&pipe, &line, max, |l| tx.send(l).is_ok()))?;
            Ok(Session {
                lines,
                worker: Some(worker),
            })
        }

        pub fn next_line(&mut self, timeout: Duration) -> Result<String> {
            match self.lines.recv_timeout(timeout) {
                Ok(r) => r,
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(ErrorKind::UnexpectedEof.into()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.stop();
                    Err(Error::new(
                        ErrorKind::TimedOut,
                        "RDM did not answer in time",
                    ))
                }
            }
        }

        fn stop(&mut self) {
            let Some(worker) = self.worker.take() else {
                return;
            };
            let handle = worker.as_raw_handle();
            let give_up = Instant::now() + Duration::from_secs(2);
            while !worker.is_finished() && Instant::now() < give_up {
                // SAFETY: the JoinHandle keeps the thread handle open.
                unsafe { CancelSynchronousIo(handle) };
                std::thread::sleep(Duration::from_millis(20));
                // Unblock a worker that waits to hand over a line nobody reads.
                while self.lines.try_recv().is_ok() {}
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::time::{Duration, Instant};

    pub struct Session {
        reader: BufReader<UnixStream>,
        left: Option<usize>,
    }

    impl Session {
        pub fn open(
            endpoint: &Path,
            line: &str,
            deadline: Instant,
            max: Option<usize>,
        ) -> Result<Session> {
            let mut s = UnixStream::connect(endpoint).map_err(|e| match e.kind() {
                ErrorKind::ConnectionRefused => Error::new(ErrorKind::NotFound, e),
                _ => e,
            })?;
            let left = deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1));
            s.set_write_timeout(Some(left))?;
            s.write_all(line.as_bytes())?;
            s.write_all(b"\n")?;
            Ok(Session {
                reader: BufReader::new(s),
                left: max,
            })
        }

        pub fn next_line(&mut self, timeout: Duration) -> Result<String> {
            if self.left == Some(0) {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            self.reader
                .get_ref()
                .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))?;
            let mut buf = Vec::new();
            let n = (&mut self.reader)
                .take(super::MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut buf)
                .map_err(|e| match e.kind() {
                    ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                        Error::new(ErrorKind::TimedOut, "RDM did not answer in time")
                    }
                    _ => e,
                })?;
            if n == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            if buf.len() > super::MAX_LINE {
                return Err(Error::new(ErrorKind::InvalidData, "reply too large"));
            }
            if let Some(l) = &mut self.left {
                *l -= 1;
            }
            String::from_utf8(buf).map_err(Error::other)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_json_shape() {
        let r = Request::add(
            vec![Item {
                url: "https://x/a.zip".into(),
                ..Default::default()
            }],
            false,
        );
        let s = encode(&r);
        assert!(s.contains("\"type\":\"add\""), "{s}");
        assert!(s.contains("\"v\":1"), "{s}");
        let (v, back) = decode(br#"{"type":"add","items":[{"url":"u","extra":1}]}"#).unwrap();
        assert_eq!(v, 0, "a missing v is the old protocol");
        assert_eq!(
            back,
            Request::add(
                vec![Item {
                    url: "u".into(),
                    ..Default::default()
                }],
                false
            )
        );
        assert_eq!(decode(br#"{"type":"ping"}"#).unwrap().1, Request::Ping);
    }

    #[test]
    fn offer_round_trip_and_defaults() {
        let (_, r) = decode(br#"{"v":1,"type":"offer","item":{"url":"https://a/b.iso"}}"#).unwrap();
        let Request::Offer {
            item,
            size,
            mime,
            ask,
            source,
            wait_ms,
        } = &r
        else {
            panic!("{r:?}")
        };
        assert_eq!(item.method, "GET");
        assert_eq!(
            (*size, mime.as_deref(), *ask, *source, *wait_ms),
            (None, None, false, Source::Other, None)
        );
        assert_eq!(r.wait(), DEFAULT_OFFER_WAIT);
        let full = Request::Offer {
            item: Item {
                url: "https://a/b".into(),
                method: "GET".into(),
                ..Default::default()
            },
            size: Some(5),
            mime: Some("application/zip".into()),
            ask: true,
            source: Source::Download,
            wait_ms: Some(60_000),
        };
        assert_eq!(decode(encode(&full).as_bytes()).unwrap().1, full);
        let unknown: Request =
            serde_json::from_str(r#"{"type":"offer","item":{"url":"u"},"source":"tv"}"#).unwrap();
        assert!(matches!(
            unknown,
            Request::Offer {
                source: Source::Other,
                ..
            }
        ));
    }

    #[test]
    fn old_and_new_replies_read() {
        let old: Reply =
            serde_json::from_str(r#"{"ok":true,"error":null,"version":"0.1.0","ids":[3]}"#)
                .unwrap();
        assert!(old.ok && old.outcome.is_none() && old.v == 0);
        assert!(!old.is_taken(), "an old ok is not a taken offer");
        let t = serde_json::to_string(&Reply::taken(vec![7])).unwrap();
        assert!(
            t.contains(r#""outcome":"taken""#) && t.contains(r#""v":1"#),
            "{t}"
        );
        assert!(serde_json::from_str::<Reply>(&t).unwrap().is_taken());
        let d: Reply =
            serde_json::from_str(r#"{"ok":false,"outcome":"declined","reason":"user"}"#).unwrap();
        assert_eq!(
            (d.outcome, d.reason.as_deref()),
            (Some(Outcome::Declined), Some("user"))
        );
        let future: Reply =
            serde_json::from_str(r#"{"ok":true,"outcome":"queued_elsewhere"}"#).unwrap();
        assert_eq!(future.outcome, Some(Outcome::Failed));
        assert!(!future.is_taken());
    }

    #[test]
    fn newer_protocol_is_refused() {
        let r = decode(br#"{"v":99,"type":"ping"}"#).unwrap_err();
        assert_eq!(r.reason.as_deref(), Some(reason::PROTOCOL));
        let bad = decode(br#"{"type":"format_disk"}"#).unwrap_err();
        assert_eq!(bad.reason.as_deref(), Some(reason::INVALID));
        assert!(decode(&vec![b' '; MAX_LINE + 1]).is_err());
    }

    #[test]
    fn waits_per_type() {
        assert_eq!(Request::Ping.wait(), Duration::from_secs(3));
        assert_eq!(Request::Show.wait(), Duration::from_secs(5));
        assert_eq!(Request::add(vec![], true).wait(), Duration::from_secs(120));
        let offer = |ms| Request::Offer {
            item: Item::default(),
            size: None,
            mime: None,
            ask: false,
            source: Source::Other,
            wait_ms: Some(ms),
        };
        assert_eq!(offer(1).wait(), Duration::from_secs(5));
        assert_eq!(offer(u64::MAX).wait(), Duration::from_secs(600));
        assert_eq!(offer(120_000).answer_within(), Duration::from_secs(117));
        assert_eq!(Request::Ping.answer_within(), Duration::from_millis(2500));
    }

    #[test]
    fn sanitize_headers_and_names() {
        let mut item = Item {
            url: "  https://x/y.zip ".into(),
            final_url: Some("https://x/y.zip".into()),
            file_name: Some(r"..\..\Windows\evil.exe".into()),
            method: "get".into(),
            headers: vec![
                ("Cookie".into(), "a=1".into()),
                ("cookie".into(), "dup=2".into()),
                ("Range".into(), "bytes=0-".into()),
                ("Accept-Encoding".into(), "gzip".into()),
                ("Authorization".into(), "Bearer t".into()),
                ("X-Bad".into(), "a\r\nHost: evil".into()),
                ("Bad Name".into(), "x".into()),
                ("Referer".into(), "https://page/".into()),
                (":authority".into(), "x".into()),
            ],
            ..Default::default()
        };
        item.sanitize();
        assert_eq!(item.url, "https://x/y.zip");
        assert_eq!(item.final_url, None);
        assert_eq!(item.file_name.as_deref(), Some("evil.exe"));
        assert_eq!(item.method, "GET");
        assert_eq!(item.referrer.as_deref(), Some("https://page/"));
        let names: Vec<_> = item.headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Cookie", "Authorization"]);
        assert_eq!(item.headers[0].1, "a=1");
    }

    #[test]
    fn post_and_limits_are_refused() {
        let post = Request::Offer {
            item: Item {
                url: "https://x/f".into(),
                method: "POST".into(),
                has_body: true,
                ..Default::default()
            },
            size: None,
            mime: None,
            ask: false,
            source: Source::Download,
            wait_ms: None,
        };
        let r = post.check().unwrap_err();
        assert_eq!(
            (r.outcome, r.reason.as_deref()),
            (Some(Outcome::Declined), Some(reason::UNSUPPORTED))
        );
        let ftp = Request::add(
            vec![Item {
                url: "file:///c:/x".into(),
                ..Default::default()
            }],
            false,
        );
        assert!(ftp.check().is_err());
        let many = Request::add(
            vec![
                Item {
                    url: "https://x/a".into(),
                    ..Default::default()
                };
                MAX_ITEMS + 1
            ],
            false,
        );
        assert_eq!(
            many.check().unwrap_err().reason.as_deref(),
            Some(reason::INVALID)
        );
        let long = Request::add(
            vec![Item {
                url: format!("https://x/{}", "a".repeat(MAX_URL)),
                ..Default::default()
            }],
            false,
        );
        assert!(long.check().is_err());
        let ok = Request::add(
            vec![Item {
                url: "https://x/a".into(),
                ..Default::default()
            }],
            true,
        );
        assert!(ok.check().is_ok());
    }

    #[test]
    fn nothing_listening_is_not_found() {
        let ep = if cfg!(windows) {
            PathBuf::from(format!(r"\\.\pipe\rdm-test-none-{}", std::process::id()))
        } else {
            std::env::temp_dir().join(format!("rdm-test-none-{}.sock", std::process::id()))
        };
        let e = exchange_at(&ep, r#"{"type":"ping"}"#, Duration::from_millis(300)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}");
    }
}
