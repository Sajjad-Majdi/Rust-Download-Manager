//! Native messaging host. The browser starts it and talks over stdin/stdout:
//! each message is a 4-byte little-endian length and that many bytes of
//! JSON. Messages are passed to the RDM app over its local pipe; if the app
//! is not running yet, it is started in the tray first.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rdm_ipc::Reply;
use serde_json::Value;

/// Browsers refuse bigger messages from a host anyway.
const MAX_MESSAGE: usize = 1024 * 1024;

fn main() {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    while let Some(msg) = read_message(&mut stdin) {
        let reply = handle(&msg);
        if write_message(&mut stdout, &reply).is_err() {
            break;
        }
    }
}

fn read_message(r: &mut impl Read) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 64 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn write_message(w: &mut impl Write, value: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    if bytes.len() > MAX_MESSAGE {
        bytes = serde_json::to_vec(&Reply::err("reply too large")).unwrap_or_default();
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

fn reply_value(r: Reply) -> Value {
    serde_json::to_value(r).unwrap_or(Value::Null)
}

fn handle(msg: &[u8]) -> Value {
    let Ok(value) = serde_json::from_slice::<Value>(msg) else {
        return reply_value(Reply::err("bad message"));
    };
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    let line = match serde_json::to_string(&value) {
        Ok(l) => l,
        Err(_) => return reply_value(Reply::err("bad message")),
    };
    // A ping only asks whether RDM is there; it doesn't start it.
    let may_start = kind != "ping";
    match forward(&line, may_start) {
        Ok(v) => v,
        Err(e) => reply_value(Reply::err(e)),
    }
}

fn forward(line: &str, may_start: bool) -> Result<Value, String> {
    let send = || rdm_ipc::exchange(line, Duration::from_secs(10)).map_err(|e| e.to_string());
    let raw = match send() {
        Ok(r) => r,
        Err(_) if may_start => {
            start_app()?;
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                std::thread::sleep(Duration::from_millis(150));
                match send() {
                    Ok(r) => break r,
                    Err(e) if Instant::now() > deadline => return Err(format!("RDM did not start: {e}")),
                    Err(_) => {}
                }
            }
        }
        Err(_) => return Ok(serde_json::json!({ "ok": false, "error": "RDM is not running", "running": false })),
    };
    serde_json::from_str(raw.trim()).map_err(|e| format!("bad reply from RDM: {e}"))
}

fn app_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let names: &[&str] = if cfg!(windows) { &["RDM.exe", "rdm-app.exe"] } else { &["rdm-app", "RDM"] };
    names.iter().map(|n| dir.join(n)).find(|p| p.exists())
}

fn start_app() -> Result<(), String> {
    let path = app_path().ok_or("RDM is not installed next to the browser host")?;
    let mut cmd = Command::new(&path);
    cmd.arg("--background").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // Chrome runs hosts in a job that is killed with the host; leave it
        // so RDM keeps running. Not every job allows that, so try both.
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
        if cmd.spawn().is_ok() {
            return Ok(());
        }
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("could not start RDM: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_round_trip() {
        let mut buf = vec![];
        write_message(&mut buf, &serde_json::json!({"type": "ping"})).unwrap();
        assert_eq!(&buf[..4], &(15u32).to_le_bytes());
        let mut r = &buf[..];
        let msg = read_message(&mut r).unwrap();
        assert_eq!(msg, br#"{"type":"ping"}"#);
        assert!(read_message(&mut r).is_none());
    }

    #[test]
    fn bad_json_is_an_error_reply() {
        let v = handle(b"not json");
        assert_eq!(v["ok"], false);
    }
}
