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

#[cfg(windows)]
mod owner;
pub mod host;
#[cfg(feature = "server")]
pub mod server;

/// Protocol version spoken by this build.
pub const PROTOCOL: u32 = 1;

/// Longest incoming request line either side accepts, in bytes (enough for a
/// 2 MB base64-encoded POST body plus headers and metadata).
pub const MAX_LINE: usize = 4 * 1024 * 1024;
/// Chrome's hard limit on host-to-browser native messaging frames.
pub const MAX_OUTGOING: usize = 1024 * 1024;
/// Most links in one `add`.
pub const MAX_ITEMS: usize = 200;
/// Longest link.
pub const MAX_URL: usize = 32 * 1024;
/// Most request headers per link, and the longest value of one.
pub const MAX_HEADERS: usize = 64;
pub const MAX_HEADER_VALUE: usize = 64 * 1024;
/// Largest request body allowed on a POST download (decoded bytes).
pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Most form fields in a `form` POST body.
pub const MAX_FORM_FIELDS: usize = 4096;
/// Longest `content_type` header value for a POST body.
pub const MAX_CONTENT_TYPE: usize = 1024;
/// Largest inline manifest text allowed in `Item::media`.
pub const MAX_MANIFEST: usize = 512 * 1024;
/// Feature flags advertised in the `ping` reply.
pub const FEATURES: &[&str] = &["post", "media", "formats", "prefetch", "warm", "component", "catch_settings", "proxy", "queues"];

/// Lets RDM bring its question to the front. Only a program the browser in front has started may allow that, so the
/// host calls it before it passes a message on.
pub fn allow_foreground() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY);
    }
}

/// How long the browser waits for an offer by default: long enough for the
/// user to answer the Add window.
pub const DEFAULT_OFFER_WAIT: Duration = Duration::from_secs(120);
const MIN_OFFER_WAIT: Duration = Duration::from_secs(5);
const MAX_OFFER_WAIT: Duration = Duration::from_secs(600);

/// Machine-readable reasons in [`Reply::reason`].
pub mod reason {
    /// The user said no (Cancel / "Use browser" in the Add window).
    pub const USER: &str = "user";
    /// The user wants no download at all: the browser drops its copy too.
    pub const CANCELLED: &str = "cancelled";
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
    /// The site extractor component (yt-dlp + QuickJS) is not installed yet.
    pub const NEEDS_COMPONENT: &str = "needs_component";
    /// The site extractor component is currently downloading/installing.
    pub const COMPONENT_LOADING: &str = "component_loading";
    /// The site requires a login or cookies to access this video/file.
    pub const LOGIN: &str = "login";
    /// The site or video is blocked (network filter, geo-block, or anti-bot).
    pub const BLOCKED: &str = "blocked";
    /// The browser or OS refused access to the native host.
    pub const FORBIDDEN: &str = "forbidden";
    /// The native host or RDM executable is missing.
    pub const MISSING: &str = "missing";
    /// The installed RDM version is too old for this extension.
    pub const OLD_VERSION: &str = "old_version";
    /// RDM is still starting up; retry in a moment.
    pub const STARTING: &str = "starting";
    /// Anything else; see [`super::Reply::error`].
    pub const ERROR: &str = "error";

    /// Plain user-facing explanation for any reply reason code.
    pub fn message(code: &str) -> &'static str {
        match code {
            USER | CANCELLED => "Cancelled by user.",
            TIMEOUT => "RDM did not answer in time.",
            PROBE_FAILED => "RDM could not read the link from the server.",
            NOT_A_FILE => "The link returned a web page instead of a file.",
            MISMATCH => "The server returned a different file than the browser saw.",
            UNSUPPORTED => "RDM cannot handle this download; keeping it in the browser.",
            DISABLED => "Browser download catching is turned off in RDM.",
            BUSY => "RDM is busy handling other requests; try again.",
            INVALID => "The request was invalid or too large.",
            PROTOCOL | OLD_VERSION => "Your RDM version is too old for this extension; please update RDM.",
            NOT_RUNNING => "RDM is not running and could not be started.",
            STARTING => "RDM is starting up; please try again in a moment.",
            CLOSING => "RDM is closing.",
            NOT_FOUND => "The requested item or video was not found.",
            NEEDS_COMPONENT => "Install the site support component in RDM to download from this site.",
            COMPONENT_LOADING => "The site support component is being installed; please wait.",
            LOGIN => "This site requires signing in before RDM can access it.",
            BLOCKED => "This site is blocked or refused access on this network.",
            FORBIDDEN => "The browser refused access to the RDM bridge (extension ID not allowed).",
            MISSING => "RDM is not installed or its browser bridge is missing.",
            _ => "RDM could not complete the request.",
        }
    }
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

/// Body of a POST download handed over by the browser.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RequestBody {
    Form {
        #[serde(default)]
        fields: Vec<(String, String)>,
    },
    Raw {
        base64: String,
    },
}

impl RequestBody {
    /// Decodes the body into raw bytes and a `Content-Type` header value.
    pub fn to_bytes(&self, content_type: Option<&str>) -> Result<(Vec<u8>, String), String> {
        match self {
            RequestBody::Raw { base64 } => {
                let bytes = decode_base64(base64).ok_or_else(|| "invalid base64 body".to_string())?;
                if bytes.len() > MAX_BODY_BYTES {
                    return Err("request body exceeds 2 MB limit".into());
                }
                let ct = content_type
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("application/octet-stream")
                    .to_string();
                Ok((bytes, ct))
            }
            RequestBody::Form { fields } => {
                if fields.len() > MAX_FORM_FIELDS {
                    return Err("too many form fields".into());
                }
                let ct_raw = content_type.map(str::trim).unwrap_or("");
                if ct_raw.to_ascii_lowercase().starts_with("multipart/form-data") {
                    let boundary = extract_boundary(ct_raw).unwrap_or_else(|| "----RdmFormBoundary7MA4YWxkTrZu0gW".to_string());
                    let mut out = Vec::new();
                    for (k, v) in fields {
                        if k.contains('\0') || k.contains('\r') || k.contains('\n') {
                            return Err("invalid form field name".into());
                        }
                        out.extend_from_slice(b"--");
                        out.extend_from_slice(boundary.as_bytes());
                        out.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
                        out.extend_from_slice(k.replace('"', "%22").as_bytes());
                        out.extend_from_slice(b"\"\r\n\r\n");
                        out.extend_from_slice(v.as_bytes());
                        out.extend_from_slice(b"\r\n");
                        if out.len() > MAX_BODY_BYTES {
                            return Err("form body exceeds 2 MB limit".into());
                        }
                    }
                    out.extend_from_slice(b"--");
                    out.extend_from_slice(boundary.as_bytes());
                    out.extend_from_slice(b"--\r\n");
                    if out.len() > MAX_BODY_BYTES {
                        return Err("form body exceeds 2 MB limit".into());
                    }
                    let ct = format!("multipart/form-data; boundary={boundary}");
                    Ok((out, ct))
                } else {
                    let mut out = String::new();
                    for (i, (k, v)) in fields.iter().enumerate() {
                        if k.contains('\0') {
                            return Err("invalid form field name".into());
                        }
                        if i > 0 {
                            out.push('&');
                        }
                        url_form_encode(k, &mut out);
                        out.push('=');
                        url_form_encode(v, &mut out);
                        if out.len() > MAX_BODY_BYTES {
                            return Err("form body exceeds 2 MB limit".into());
                        }
                    }
                    let ct = if ct_raw.is_empty() {
                        "application/x-www-form-urlencoded".to_string()
                    } else {
                        ct_raw.to_string()
                    };
                    Ok((out.into_bytes(), ct))
                }
            }
        }
    }
}

fn extract_boundary(ct: &str) -> Option<String> {
    for part in ct.split(';').skip(1) {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=')
            && k.trim().eq_ignore_ascii_case("boundary")
        {
            let b = v.trim().trim_matches('"').trim();
            if !b.is_empty() && b.len() <= 128 && b.bytes().all(|c| (0x21..=0x7e).contains(&c)) {
                return Some(b.to_string());
            }
        }
    }
    None
}

fn url_form_encode(s: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(b as char),
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
        }
    }
}

/// Pure-Rust standard Base64 decoder (ignores ASCII whitespace, rejects bad chars).
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(input.len());
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            if pad > 2 {
                return None;
            }
            vals.push(0u8);
            continue;
        }
        if pad > 0 {
            return None;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if vals.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len() / 4 * 3);
    for chunk in vals.chunks_exact(4) {
        let n = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((chunk[2] as u32) << 6)
            | (chunk[3] as u32);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
    }
    if pad > 0 {
        if out.len() < pad {
            return None;
        }
        out.truncate(out.len() - pad);
    }
    Some(out)
}

/// Proxy mode reported by the browser for this link.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    Direct,
    System,
    Http,
    Socks5,
    Pac,
}

/// Browser proxy setting for one request (RDM's own proxy setting wins when set).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyInfo {
    pub mode: ProxyMode,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
}

/// Kind of media stream or page.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Direct,
    Hls,
    Dash,
    Page,
}

/// Media selection & inline manifest details sent by the extension.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MediaSpec {
    pub kind: MediaKind,
    #[serde(default)]
    pub video: Option<String>,
    #[serde(default)]
    pub audio: Option<String>,
    #[serde(default)]
    pub audio_only: bool,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub manifest: Option<String>,
    #[serde(default)]
    pub audio_url: Option<String>,
    #[serde(default)]
    pub audio_headers: Vec<(String, String)>,
}

/// Action for [`Request::Component`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ComponentAction {
    Install,
    Status,
}

/// Action for [`Request::Queues`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueAction {
    #[default]
    List,
    Add,
    Set,
    Remove,
    Start,
    Stop,
}

/// Browser download-catching settings patch (allowed keys from the extension).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CatchSettingsPatch {
    pub on: Option<bool>,
    pub min_size_mb: Option<f64>,
    pub types: Option<String>,
    pub exclude_sites: Option<String>,
    pub ask_each: Option<bool>,
}

/// One quality row returned by [`Request::Formats`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FormatRow {
    pub id: String,
    pub height: u32,
    pub fps: u32,
    pub format: String,
    pub size: Option<u64>,
    pub approx: bool,
    pub audio_only: bool,
    pub note: String,
}

/// Data payload returned by [`Request::Formats`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FormatsReply {
    pub title: String,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub rows: Vec<FormatRow>,
    pub more_later: bool,
}

/// One download handed over by the browser or the command line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Item {
    pub url: String,
    /// Where the browser ended up after redirects, when that differs from `url`.
    pub final_url: Option<String>,
    /// The original request URL before redirects, when different.
    pub first_url: Option<String>,
    /// Request headers sent on `first_url` before redirects.
    pub first_headers: Vec<(String, String)>,
    pub file_name: Option<String>,
    pub referrer: Option<String>,
    /// The browser's real request headers (Cookie, User-Agent, Authorization,
    /// Origin, ...), already free of the ones only the HTTP client may set
    /// (see [`is_replayable_header`]). The referrer travels in `referrer`.
    pub headers: Vec<(String, String)>,
    /// HTTP method of the browser's request ("GET" or "POST").
    pub method: String,
    /// The browser's request had a body (a form post).
    pub has_body: bool,
    /// Captured request body for POST downloads (<= 2 MB, never a file upload).
    pub body: Option<RequestBody>,
    /// Content-Type of the POST request body (including boundary for multipart).
    pub content_type: Option<String>,
    /// Response MIME type observed by the browser, if known.
    pub mime: Option<String>,
    /// Response size observed by the browser, if known.
    pub size: Option<u64>,
    /// True when the browser's response had a `Content-Encoding`.
    pub compressed: bool,
    /// True when the browser's response was a `Content-Disposition: attachment`.
    pub disposition: bool,
    /// Proxy the browser uses for this link (RDM's own proxy wins when set).
    pub proxy: Option<ProxyInfo>,
    /// Media / stream / watch-page metadata.
    pub media: Option<MediaSpec>,
}

impl Default for Item {
    fn default() -> Self {
        Item {
            url: String::new(),
            final_url: None,
            first_url: None,
            first_headers: Vec::new(),
            file_name: None,
            referrer: None,
            headers: Vec::new(),
            method: "GET".into(),
            has_body: false,
            body: None,
            content_type: None,
            mime: None,
            size: None,
            compressed: false,
            disposition: false,
            proxy: None,
            media: None,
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
        /// With `move`: target queue name or id as text (`None` = out of queues, Now lane).
        #[serde(default)]
        queue: Option<String>,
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
    /// Links the user has marked on a page: ask the servers for name and size now, so that the form has them at once.
    /// Adds nothing; answers at once.
    Warm { items: Vec<Item> },
    /// Ask the engine for downloadable qualities of a watch page (YouTube, ...).
    Formats {
        item: Item,
        /// Only start reading, ahead of the click; answers at once.
        #[serde(default)]
        prefetch: bool,
    },
    /// Install or check status of the site extractor component (yt-dlp + QuickJS).
    Component { action: ComponentAction },
    /// Read or update browser download-catching settings (allowed keys only).
    CatchSettings {
        #[serde(default)]
        set: Option<CatchSettingsPatch>,
    },
    /// Manage named download queues: list, add, set, remove, start, stop.
    Queues {
        #[serde(default)]
        action: QueueAction,
        /// Queue name or numeric id as text (required except for `list`).
        #[serde(default)]
        queue: Option<String>,
        /// For `set`: JSON object with only the changed keys (`name`, `schedule`, `end_action`, `max_active`).
        #[serde(default)]
        set: Option<serde_json::Value>,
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
    /// Target queue name or id as text (puts the download in that queue; creates missing named queue).
    pub queue: Option<String>,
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
    /// Only downloads of this queue (name or number).
    pub queue: Option<String>,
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
    /// Move to a queue (or out of all queues when `queue` is `None`).
    Move,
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
            Request::Formats { .. } => Duration::from_secs(60),
            Request::Component { action: ComponentAction::Install } => Duration::from_secs(30),
            Request::Component { action: ComponentAction::Status } => Duration::from_secs(5),
            Request::CatchSettings { .. } => Duration::from_secs(5),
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
                options.queue = options
                    .queue
                    .take()
                    .map(|q| q.trim().to_string())
                    .filter(|q| !q.is_empty());
            }
            Request::Control { queue, .. } => {
                *queue = queue
                    .take()
                    .map(|q| q.trim().to_string())
                    .filter(|q| !q.is_empty());
            }
            Request::Queues { queue, .. } => {
                *queue = queue
                    .take()
                    .map(|q| q.trim().to_string())
                    .filter(|q| !q.is_empty());
            }
            Request::Probe { item } | Request::SetUrl { item, .. } | Request::Formats { item, .. } => item.sanitize(),
            Request::Warm { items } => items.iter_mut().for_each(Item::sanitize),
            Request::Offer { item, mime, .. } => {
                item.sanitize();
                if let Some(m) = mime {
                    *m = m.trim().to_ascii_lowercase();
                    if m.is_empty() || m.len() > 255 || m.chars().any(char::is_control) {
                        *mime = None;
                    }
                }
            }
            Request::CatchSettings { set: Some(p) } => {
                if let Some(t) = &mut p.types {
                    *t = t.trim().to_string();
                }
                if let Some(s) = &mut p.exclude_sites {
                    *s = s.trim().to_string();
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
                    || options.queue.as_ref().is_some_and(|q| q.len() > 256 || q.chars().any(char::is_control))
                {
                    return Err(Reply::failed(reason::INVALID, "bad folder, checksum or queue"));
                }
                for item in items {
                    item.check()?;
                }
                Ok(())
            }
            Request::Warm { items } => {
                if items.is_empty() || items.len() > MAX_ITEMS {
                    return Err(Reply::failed(reason::INVALID, format!("1 to {MAX_ITEMS} links per message")));
                }
                items.iter().try_for_each(Item::check)
            }
            Request::Offer { item, .. }
            | Request::Probe { item }
            | Request::SetUrl { item, .. } => item.check(),
            Request::Formats { item, .. } => {
                item.check()?;
                if !item.method.eq_ignore_ascii_case("GET") || item.body.is_some() {
                    return Err(Reply::failed(reason::INVALID, "formats only accepts GET"));
                }
                Ok(())
            }
            Request::CatchSettings { set: Some(p) } => {
                if let Some(mb) = p.min_size_mb
                    && (!mb.is_finite() || !(0.0..=100_000.0).contains(&mb))
                {
                    return Err(Reply::failed(reason::INVALID, "bad min_size_mb"));
                }
                if let Some(t) = &p.types
                    && (t.len() > 4096 || t.chars().any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t'))
                {
                    return Err(Reply::failed(reason::INVALID, "bad types"));
                }
                if let Some(s) = &p.exclude_sites
                    && (s.len() > 16 * 1024 || s.contains('\0'))
                {
                    return Err(Reply::failed(reason::INVALID, "bad exclude_sites"));
                }
                Ok(())
            }
            Request::Control { ids, queue, .. } => {
                if ids.is_empty() || ids.len() > 10_000 {
                    return Err(Reply::failed(reason::INVALID, "1 to 10000 ids"));
                }
                if queue.as_ref().is_some_and(|q| q.len() > 256 || q.chars().any(char::is_control)) {
                    return Err(Reply::failed(reason::INVALID, "bad queue"));
                }
                Ok(())
            }
            Request::Queues { action, queue, set } => {
                if queue.as_ref().is_some_and(|q| q.len() > 256 || q.chars().any(char::is_control)) {
                    return Err(Reply::failed(reason::INVALID, "bad queue"));
                }
                if *action != QueueAction::List && queue.is_none() {
                    return Err(Reply::failed(reason::INVALID, "queue name or id is required"));
                }
                if *action == QueueAction::Set && !matches!(set, Some(serde_json::Value::Object(_))) {
                    return Err(Reply::failed(reason::INVALID, "set must be a JSON object"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl Item {
    /// Why this download must stay in the browser, if it must.
    pub fn stays_in_browser(&self) -> Option<&'static str> {
        let m = self.method.as_str();
        if !m.eq_ignore_ascii_case("GET") && !m.eq_ignore_ascii_case("POST") {
            return Some("only GET and POST downloads are supported");
        }
        if self.has_body && self.body.is_none() {
            return Some("form download without captured body stays in the browser");
        }
        if !is_http(&self.url) {
            return Some("only http and https links");
        }
        None
    }

    fn check(&self) -> Result<(), Reply> {
        let bad = |why: &str| Err(Reply::failed(reason::INVALID, why.to_string()));
        if self.url.len() > MAX_URL
            || self.final_url.as_ref().is_some_and(|u| u.len() > MAX_URL)
            || self.first_url.as_ref().is_some_and(|u| u.len() > MAX_URL)
        {
            return bad("link too long");
        }
        if self.final_url.as_deref().is_some_and(|u| !is_http(u))
            || self.first_url.as_deref().is_some_and(|u| !is_http(u))
        {
            return bad("only http and https links");
        }
        if self.headers.len() > MAX_HEADERS
            || self.headers.iter().any(|(_, v)| v.len() > MAX_HEADER_VALUE)
            || self.first_headers.len() > MAX_HEADERS
            || self.first_headers.iter().any(|(_, v)| v.len() > MAX_HEADER_VALUE)
        {
            return bad("too many or too large headers");
        }
        if self.method.is_empty() || self.method.len() > 16 || !self.method.bytes().all(is_token) {
            return bad("bad method");
        }
        if let Some(ct) = &self.content_type
            && (ct.len() > MAX_CONTENT_TYPE || ct.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0))
        {
            return bad("bad content_type");
        }
        if let Some(body) = &self.body {
            if !self.method.eq_ignore_ascii_case("POST") {
                return bad("body is only allowed on POST requests");
            }
            if let Err(e) = body.to_bytes(self.content_type.as_deref()) {
                return bad(&e);
            }
        }
        if let Some(proxy) = &self.proxy {
            match proxy.mode {
                ProxyMode::Http | ProxyMode::Socks5 => {
                    if proxy.host.is_empty()
                        || proxy.host.len() > 255
                        || proxy.port == 0
                        || proxy.host.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'@' || b == b'/')
                    {
                        return bad("bad proxy host or port");
                    }
                }
                ProxyMode::Pac => {
                    if proxy.host.len() > 2048 || proxy.host.bytes().any(|b| b.is_ascii_control()) {
                        return bad("bad proxy pac");
                    }
                }
                ProxyMode::Direct | ProxyMode::System => {}
            }
        }
        if let Some(media) = &self.media {
            if let Some(m) = &media.manifest
                && (m.len() > MAX_MANIFEST || m.contains('\0'))
            {
                return bad("manifest too large or invalid");
            }
            for track in [&media.video, &media.audio].into_iter().flatten() {
                if track.len() > MAX_URL || track.chars().any(char::is_control) {
                    return bad("bad media track selector");
                }
                if track.contains("://") && !is_http(track) {
                    return bad("bad media track url");
                }
            }
            if let Some(au) = &media.audio_url
                && (au.len() > MAX_URL || !is_http(au))
            {
                return bad("bad media audio_url");
            }
            if media.audio_headers.len() > MAX_HEADERS
                || media.audio_headers.iter().any(|(_, v)| v.len() > MAX_HEADER_VALUE)
            {
                return bad("too many or too large audio headers");
            }
            if let Some(h) = media.height
                && h > 16_384
            {
                return bad("bad media height");
            }
            if let Some(f) = &media.format
                && (f.len() > 32 || !f.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
            {
                return bad("bad media format");
            }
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
        self.first_url = self
            .first_url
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
        if self.body.is_some() {
            self.has_body = true;
        }
        self.content_type = self
            .content_type
            .take()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        self.mime = self
            .mime
            .take()
            .map(|m| m.trim().to_ascii_lowercase())
            .filter(|m| !m.is_empty() && m.len() <= 255 && !m.chars().any(char::is_control));
        let mut extra_ref = None;
        self.headers = sanitize_headers(std::mem::take(&mut self.headers), &mut extra_ref);
        if self.referrer.is_none() {
            self.referrer = extra_ref;
        }
        let mut ignored_ref = None;
        self.first_headers = sanitize_headers(std::mem::take(&mut self.first_headers), &mut ignored_ref);
        if let Some(proxy) = &mut self.proxy {
            proxy.host = proxy.host.trim().to_string();
            if matches!(proxy.mode, ProxyMode::Direct | ProxyMode::System) {
                proxy.host.clear();
                proxy.port = 0;
            }
        }
        if let Some(media) = &mut self.media {
            media.video = media.video.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            media.audio = media.audio.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            media.format = media.format.take().map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty());
            media.title = media.title.take().map(|s| {
                s.chars()
                    .filter(|c| !c.is_control())
                    .take(512)
                    .collect::<String>()
                    .trim()
                    .to_string()
            }).filter(|s| !s.is_empty());
            media.manifest = media.manifest.take().filter(|s| !s.trim().is_empty());
            media.audio_url = media.audio_url.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let mut audio_ref = None;
            media.audio_headers = sanitize_headers(std::mem::take(&mut media.audio_headers), &mut audio_ref);
        }
    }
}

fn sanitize_headers(raw: Vec<(String, String)>, out_referrer: &mut Option<String>) -> Vec<(String, String)> {
    let mut seen: Vec<String> = Vec::new();
    let mut keep = Vec::new();
    for (name, value) in raw {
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
            if out_referrer.is_none() && is_http(value.trim()) {
                *out_referrer = Some(value.trim().to_string());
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
    keep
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

/// Runs `f` while holding a per-endpoint cross-process startup lock so
/// concurrent native ports or CLI calls start RDM at most once (F-14).
pub fn with_start_lock<T>(endpoint: &Path, f: impl FnOnce() -> T) -> T {
    let _guard = start_lock::acquire(endpoint);
    f()
}

/// Fast check whether an RDM instance is already listening on `endpoint`.
pub fn is_listening(endpoint: &Path) -> bool {
    match exchange_at(endpoint, &encode(&Request::Ping), Duration::from_millis(800)) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Like [`call_at`], but when nothing listens it starts the app at `app`
/// hidden in the tray (`--background`, no window) and tries again for up to
/// `start_wait`. Serialized across processes so RDM starts exactly once.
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
    let started = with_start_lock(endpoint, || -> std::io::Result<bool> {
        if is_listening(endpoint) {
            return Ok(false);
        }
        start_hidden(app)?;
        let deadline = std::time::Instant::now() + start_wait;
        while std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            if is_listening(endpoint) {
                return Ok(true);
            }
        }
        Ok(true)
    })?;
    let deadline = std::time::Instant::now() + start_wait;
    loop {
        match call_at(endpoint, req) {
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && started => {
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
/// the caller and outside any restrictive browser Job Object, so it keeps
/// running when the browser host exits.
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
        // 1) Fast path: break away from Chrome's Job Object directly.
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
        if cmd.spawn().is_ok() {
            return Ok(());
        }
        // 2) Restrictive browser Job Object (BREAKAWAY_OK denied): reparent under
        //    Explorer (GetShellWindow) via PROC_THREAD_ATTRIBUTE_PARENT_PROCESS so
        //    RDM.exe is created completely outside the browser's Job Object (F-14).
        if spawn_via_shell_parent(app, "--background").is_ok() {
            return Ok(());
        }
        // 3) Headless / Session-0 fallback (no desktop shell window).
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map(|_| ())
}

#[cfg(windows)]
fn spawn_via_shell_parent(app: &Path, arg: &str) -> std::io::Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CreateProcessW, DeleteProcThreadAttributeList, DETACHED_PROCESS,
        EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        OpenProcess, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, STARTUPINFOEXW, UpdateProcThreadAttribute,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

    const PROC_THREAD_ATTRIBUTE_PARENT_PROCESS: usize = 0x0002_0000;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    // SAFETY: Win32 handles and attribute list buffers are properly sized, checked, and released.
    unsafe {
        let hwnd = GetShellWindow();
        if hwnd.is_null() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no shell window"));
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no shell pid"));
        }
        let parent = OpenProcess(PROCESS_CREATE_PROCESS, 0, pid);
        if parent.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut size: usize = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        let mut attr_buf = vec![0u64; size.div_ceil(8).max(8)];
        let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        if InitializeProcThreadAttributeList(attr_list, 1, 0, &mut size) == 0 {
            CloseHandle(parent);
            return Err(std::io::Error::last_os_error());
        }
        let mut parent_val = parent;
        if UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
            &mut parent_val as *mut _ as *const _,
            std::mem::size_of_val(&parent_val),
            null_mut(),
            null(),
        ) == 0
        {
            let err = std::io::Error::last_os_error();
            DeleteProcThreadAttributeList(attr_list);
            CloseHandle(parent);
            return Err(err);
        }

        let mut si: STARTUPINFOEXW = std::mem::zeroed();
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = attr_list;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();

        const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
        let mut env_pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
        env_pairs.sort_by(|a, b| {
            a.0.to_string_lossy()
                .to_ascii_lowercase()
                .cmp(&b.0.to_string_lossy().to_ascii_lowercase())
        });
        let mut env_block: Vec<u16> = Vec::new();
        for (k, v) in env_pairs {
            env_block.extend(k.encode_wide());
            env_block.push(b'=' as u16);
            env_block.extend(v.encode_wide());
            env_block.push(0);
        }
        env_block.push(0);

        let app_w = wide(app.as_os_str());
        let cmdline_str = format!("\"{}\" {}", app.display(), arg);
        let mut cmdline_w = wide(OsStr::new(&cmdline_str));
        let ok = CreateProcessW(
            app_w.as_ptr(),
            cmdline_w.as_mut_ptr(),
            null(),
            null(),
            0, // bInheritHandles = FALSE
            EXTENDED_STARTUPINFO_PRESENT
                | DETACHED_PROCESS
                | CREATE_NEW_PROCESS_GROUP
                | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr() as *const _,
            null(),
            &si.StartupInfo,
            &mut pi,
        );
        let err = if ok == 0 { Some(std::io::Error::last_os_error()) } else { None };
        DeleteProcThreadAttributeList(attr_list);
        CloseHandle(parent);
        if let Some(e) = err {
            return Err(e);
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        Ok(())
    }
}

mod start_lock {
    use std::path::Path;

    fn tag(endpoint: &Path) -> String {
        endpoint
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .take(96)
            .collect()
    }

    #[cfg(windows)]
    pub struct Guard(windows_sys::Win32::Foundation::HANDLE);

    #[cfg(windows)]
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    windows_sys::Win32::System::Threading::ReleaseMutex(self.0);
                    windows_sys::Win32::Foundation::CloseHandle(self.0);
                }
            }
        }
    }

    #[cfg(windows)]
    pub fn acquire(endpoint: &Path) -> Guard {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
        let name: Vec<u16> = OsStr::new(&format!("Local\\RDM-Start-{}", tag(endpoint)))
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: null-terminated mutex name, handle closed in Drop.
        let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if !h.is_null() {
            unsafe {
                WaitForSingleObject(h, 20_000);
            }
        }
        Guard(h)
    }

    #[cfg(not(windows))]
    pub struct Guard(Option<std::fs::File>);

    #[cfg(not(windows))]
    pub fn acquire(endpoint: &Path) -> Guard {
        let p = std::env::temp_dir().join(format!("rdm-start-{}.lock", tag(endpoint)));
        if let Ok(f) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(p) {
            let _ = f.lock();
            return Guard(Some(f));
        }
        Guard(None)
    }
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
    use std::os::windows::fs::OpenOptionsExt;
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
    /// The other end may learn who we are, not act as us.
    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;

    fn connect(endpoint: &Path, deadline: Instant) -> Result<std::fs::File> {
        loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                // std adds SECURITY_SQOS_PRESENT itself
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(endpoint)
            {
                // Another user made a pipe of this name: that is not RDM, and it gets nothing.
                Ok(f) if !crate::owner::mine(f.as_raw_handle().cast()) => {
                    return Err(Error::new(ErrorKind::NotFound, "the pipe belongs to another user"));
                }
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
    fn contract_fields_and_strict_checks() {
        // Valid POST with raw base64 body, proxy, media, first_url/headers, flags.
        let raw_json = serde_json::json!({
            "v": 1,
            "type": "offer",
            "item": {
                "url": "https://cdn.example/dl",
                "final_url": "https://cdn2.example/dl",
                "first_url": "https://origin.example/go",
                "first_headers": [["X-Token", "abc"], ["Range", "bytes=0-"]],
                "method": "POST",
                "has_body": true,
                "body": {"type": "raw", "base64": "aGVsbG8="},
                "content_type": "application/json",
                "mime": "text/html",
                "size": 1234,
                "compressed": true,
                "disposition": true,
                "proxy": {"mode": "http", "host": "127.0.0.1", "port": 10820},
                "media": {
                    "kind": "hls",
                    "video": "https://cdn.example/v.m3u8",
                    "audio": "https://cdn.example/a.m3u8",
                    "audio_only": false,
                    "height": 1080,
                    "format": "MP4",
                    "title": "My Video 1.5",
                    "manifest": "#EXTM3U\n",
                    "audio_url": "https://cdn.example/a.m4a",
                    "audio_headers": [["Authorization", "Bearer t"], ["Range", "bytes=0-"]]
                },
                "unknown_future_field": 42
            }
        });
        let (v, mut req) = decode(raw_json.to_string().as_bytes()).unwrap();
        assert_eq!(v, 1);
        req.sanitize();
        assert!(req.check().is_ok(), "{:?}", req.check());
        let Request::Offer { item, .. } = req else { panic!() };
        assert_eq!(item.first_headers, vec![("X-Token".into(), "abc".into())]);
        let (bytes, ct) = item.body.as_ref().unwrap().to_bytes(item.content_type.as_deref()).unwrap();
        assert_eq!(bytes, b"hello");
        assert_eq!(ct, "application/json");
        let media = item.media.as_ref().unwrap();
        assert_eq!(media.audio_headers, vec![("Authorization".into(), "Bearer t".into())]);

        // Form POST body encoding (urlencoded + multipart).
        let form = RequestBody::Form { fields: vec![("a b".into(), "1&2".into()), ("k".into(), "v".into())] };
        let (fb, fct) = form.to_bytes(None).unwrap();
        assert_eq!(String::from_utf8(fb).unwrap(), "a+b=1%262&k=v");
        assert_eq!(fct, "application/x-www-form-urlencoded");
        let (mb, mct) = form.to_bytes(Some("multipart/form-data; boundary=BOUND")).unwrap();
        assert!(String::from_utf8(mb).unwrap().contains("--BOUND\r\nContent-Disposition: form-data; name=\"a b\"\r\n\r\n1&2\r\n"));
        assert_eq!(mct, "multipart/form-data; boundary=BOUND");

        // Strict rejections: PUT method, GET with body, bad base64, oversize body, oversize manifest, bad proxy, bad audio_url.
        let put = Request::Offer {
            item: Item { url: "https://x/f".into(), method: "PUT".into(), ..Default::default() },
            size: None, mime: None, ask: false, source: Source::Download, wait_ms: None,
        };
        assert_eq!(put.check().unwrap_err().reason.as_deref(), Some(reason::UNSUPPORTED));

        let get_body = Request::Offer {
            item: Item {
                url: "https://x/f".into(),
                method: "GET".into(),
                body: Some(RequestBody::Raw { base64: "aGVsbG8=".into() }),
                ..Default::default()
            },
            size: None, mime: None, ask: false, source: Source::Download, wait_ms: None,
        };
        assert_eq!(get_body.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));

        let bad_b64 = Request::Offer {
            item: Item {
                url: "https://x/f".into(),
                method: "POST".into(),
                has_body: true,
                body: Some(RequestBody::Raw { base64: "not*base64!".into() }),
                ..Default::default()
            },
            size: None, mime: None, ask: false, source: Source::Download, wait_ms: None,
        };
        assert_eq!(bad_b64.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));

        let big_manifest = Request::Offer {
            item: Item {
                url: "https://x/f".into(),
                media: Some(MediaSpec {
                    kind: MediaKind::Hls,
                    video: None, audio: None, audio_only: false, height: None,
                    format: None, title: None,
                    manifest: Some("a".repeat(MAX_MANIFEST + 1)),
                    audio_url: None, audio_headers: vec![],
                }),
                ..Default::default()
            },
            size: None, mime: None, ask: false, source: Source::Media, wait_ms: None,
        };
        assert_eq!(big_manifest.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));

        let bad_proxy = Request::Offer {
            item: Item {
                url: "https://x/f".into(),
                proxy: Some(ProxyInfo { mode: ProxyMode::Http, host: "127.0.0.1".into(), port: 0 }),
                ..Default::default()
            },
            size: None, mime: None, ask: false, source: Source::Download, wait_ms: None,
        };
        assert_eq!(bad_proxy.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));

        let bad_audio_url = Request::Offer {
            item: Item {
                url: "https://x/f".into(),
                media: Some(MediaSpec {
                    kind: MediaKind::Direct,
                    video: None, audio: None, audio_only: false, height: None,
                    format: None, title: None, manifest: None,
                    audio_url: Some("file:///C:/Windows/win.ini".into()),
                    audio_headers: vec![],
                }),
                ..Default::default()
            },
            size: None, mime: None, ask: false, source: Source::Media, wait_ms: None,
        };
        assert_eq!(bad_audio_url.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));

        // New requests: formats, component, catch_settings, queues, add with queue, control move.
        let (_, fmt) = decode(br#"{"v":1,"type":"formats","item":{"url":"https://www.youtube.com/watch?v=abc"}}"#).unwrap();
        assert!(fmt.check().is_ok());
        let (_, cmp) = decode(br#"{"v":1,"type":"component","action":"install"}"#).unwrap();
        assert!(matches!(cmp, Request::Component { action: ComponentAction::Install }));
        let (_, cs) = decode(br#"{"v":1,"type":"catch_settings","set":{"on":true,"min_size_mb":2.5,"ask_each":true,"extra":1}}"#).unwrap();
        assert!(cs.check().is_ok());
        let (_, cs_bad) = decode(br#"{"v":1,"type":"catch_settings","set":{"min_size_mb":-1}}"#).unwrap();
        assert_eq!(cs_bad.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));

        // Queues request and backward-compatible add/control.
        let (_, ql) = decode(br#"{"v":1,"type":"queues"}"#).unwrap();
        assert!(matches!(ql, Request::Queues { action: QueueAction::List, queue: None, set: None }));
        assert!(ql.check().is_ok());
        let (_, qa) = decode(br#"{"v":1,"type":"queues","action":"add","queue":"Night"}"#).unwrap();
        assert!(qa.check().is_ok());
        let (_, qa_missing) = decode(br#"{"v":1,"type":"queues","action":"add"}"#).unwrap();
        assert_eq!(qa_missing.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));
        let (_, qs) = decode(br#"{"v":1,"type":"queues","action":"set","queue":"Night","set":{"max_active":3}}"#).unwrap();
        assert!(qs.check().is_ok());
        let (_, qs_bad) = decode(br#"{"v":1,"type":"queues","action":"set","queue":"Night"}"#).unwrap();
        assert_eq!(qs_bad.check().unwrap_err().reason.as_deref(), Some(reason::INVALID));
        let (_, add_old) = decode(br#"{"v":1,"type":"add","items":[{"url":"https://x/a.bin"}]}"#).unwrap();
        assert!(add_old.check().is_ok());
        let (_, mut add_q) = decode(br#"{"v":1,"type":"add","items":[{"url":"https://x/a.bin"}],"options":{"queue":"  Night  "}}"#).unwrap();
        add_q.sanitize();
        assert!(add_q.check().is_ok());
        if let Request::Add { options, .. } = add_q {
            assert_eq!(options.queue.as_deref(), Some("Night"));
        }
        let (_, ctrl_old) = decode(br#"{"v":1,"type":"control","ids":[1],"action":"pause"}"#).unwrap();
        assert!(ctrl_old.check().is_ok());
        let (_, ctrl_mv) = decode(br#"{"v":1,"type":"control","ids":[1,2],"action":"move","queue":"Night"}"#).unwrap();
        assert!(ctrl_mv.check().is_ok());
        let (_, ctrl_mv_none) = decode(br#"{"v":1,"type":"control","ids":[1],"action":"move"}"#).unwrap();
        assert!(ctrl_mv_none.check().is_ok());

        // Every reason has a non-empty user message.
        for r in [
            reason::FORBIDDEN, reason::MISSING, reason::OLD_VERSION, reason::NOT_RUNNING,
            reason::STARTING, reason::LOGIN, reason::BLOCKED, reason::NEEDS_COMPONENT,
            reason::COMPONENT_LOADING, reason::USER, reason::TIMEOUT, reason::PROBE_FAILED,
            reason::NOT_A_FILE, reason::MISMATCH, reason::UNSUPPORTED, reason::DISABLED,
            reason::BUSY, reason::INVALID, reason::PROTOCOL, reason::CLOSING, reason::NOT_FOUND,
        ] {
            assert!(!reason::message(r).is_empty(), "empty message for {r}");
        }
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
