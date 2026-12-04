//! The local channel between RDM processes.
//!
//! The app listens on a named pipe (Windows) or a Unix socket. The browser
//! host and a second copy of the app connect, send one JSON line, and read
//! one JSON line back. Messages are small and the protocol is versionless:
//! unknown fields are ignored.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// One download handed over by the browser or the command line.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Item {
    pub url: String,
    pub file_name: Option<String>,
    pub referrer: Option<String>,
    /// Cookie, User-Agent, ... from the browser.
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Is the app there?
    Ping,
    /// Bring the window to the front.
    Show,
    /// Save and exit (the installer asks this before replacing files).
    Quit,
    /// Download these. `ask`: show the add card instead of starting.
    Add {
        items: Vec<Item>,
        #[serde(default)]
        ask: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Reply {
    pub ok: bool,
    pub error: Option<String>,
    pub version: Option<String>,
    /// Ids of added downloads.
    pub ids: Vec<u64>,
}

impl Reply {
    pub fn ok() -> Self {
        Reply { ok: true, version: Some(env!("CARGO_PKG_VERSION").into()), ..Default::default() }
    }
    pub fn err(e: impl Into<String>) -> Self {
        Reply { ok: false, error: Some(e.into()), ..Default::default() }
    }
}

fn user_tag() -> String {
    let raw = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "user".into());
    raw.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

/// Where the app listens. Per user, so users on one PC don't mix.
pub fn endpoint() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!(r"\\.\pipe\rdm-{}", user_tag()))
    } else {
        let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join(format!("rdm-{}.sock", user_tag()))
    }
}

/// Sends one request and waits for the reply.
pub fn send(req: &Request, timeout: Duration) -> std::io::Result<Reply> {
    let line = serde_json::to_string(req)?;
    let reply = exchange(&line, timeout)?;
    serde_json::from_str(reply.trim()).map_err(std::io::Error::other)
}

/// Sends a raw JSON line (already a valid [`Request`]) and returns the raw reply.
pub fn exchange(line: &str, timeout: Duration) -> std::io::Result<String> {
    let mut stream = connect(timeout)?;
    stream.write_all(line.trim_end().as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply)?;
    if reply.is_empty() {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(reply)
}

#[cfg(windows)]
fn connect(timeout: Duration) -> std::io::Result<std::fs::File> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(endpoint()) {
            Ok(f) => return Ok(f),
            // All pipe instances busy: the server makes a new one right away.
            Err(e) if e.raw_os_error() == Some(231) && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(unix)]
fn connect(timeout: Duration) -> std::io::Result<std::os::unix::net::UnixStream> {
    let s = std::os::unix::net::UnixStream::connect(endpoint())?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_json_shape() {
        let r = Request::Add {
            items: vec![Item { url: "https://x/a.zip".into(), ..Default::default() }],
            ask: false,
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"type\":\"add\""), "{s}");
        let back: Request = serde_json::from_str(r#"{"type":"add","items":[{"url":"u","extra":1}]}"#).unwrap();
        assert_eq!(back, Request::Add { items: vec![Item { url: "u".into(), ..Default::default() }], ask: false });
        let ping: Request = serde_json::from_str(r#"{"type":"ping"}"#).unwrap();
        assert_eq!(ping, Request::Ping);
    }
}
