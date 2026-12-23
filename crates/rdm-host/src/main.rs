//! Native messaging host. The browser starts it and talks over stdin/stdout:
//! each message is a 4-byte little-endian length and that many bytes of
//! JSON. Allowed messages (ping, show, add, offer; never quit) are checked,
//! cleaned and passed to the RDM app over its local pipe; if the app is not
//! running yet, it is started in the tray first (not for ping).
//!
//! Every message waits only as long as its type needs (ping 3 s, show 5 s,
//! offer up to its `wait_ms`, 120 s by default). When RDM does not answer in
//! time the reply is `declined` / `timeout`, so the browser keeps its copy.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rdm_ipc::{ComponentAction, Reply, Request, Source, reason};
use serde_json::Value;

/// Incoming messages from the browser can be up to 4 MB (e.g., 2 MB base64 POST body).
const MAX_MESSAGE: usize = rdm_ipc::MAX_LINE;
/// Browsers refuse bigger messages from a host (1 MB Chrome Native Messaging cap).
const MAX_OUTGOING: usize = rdm_ipc::MAX_OUTGOING;
/// Longer than this and the stream is broken: stop.
const MAX_FRAME: usize = 64 * 1024 * 1024;
/// How long a freshly started RDM may take to open its pipe.
const START_WAIT: Duration = Duration::from_secs(15);

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--register") => {
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("rdm-host: {e}");
                    std::process::exit(1);
                }
            };
            if let Err(e) = rdm_ipc::host::register(&rdm_ipc::host::data_dir(), &exe) {
                eprintln!("rdm-host: {e}");
                std::process::exit(1);
            }
            return;
        }
        Some("--unregister") => {
            rdm_ipc::host::unregister();
            return;
        }
        _ => {}
    }
    // Self-repair host.json, chrome-host.json, and browser registry entries at start
    // (never when running isolated tests with RDM_DATA / RDM_PIPE overrides).
    if std::env::var_os("RDM_DATA").is_none()
        && std::env::var_os("RDM_PIPE").is_none()
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = rdm_ipc::host::repair_registration(&rdm_ipc::host::data_dir(), &exe);
    }
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    while let Some(msg) = read_message(&mut stdin) {
        let reply = match msg {
            Ok(bytes) => {
                rdm_ipc::allow_foreground();
                handle(&bytes, &rdm_ipc::endpoint(), true)
            }
            Err(reply) => reply_value(reply),
        };
        if write_message(&mut stdout, &reply).is_err() {
            break;
        }
    }
}

/// `None`: the stream ended or broke. `Some(Err)`: one bad message, skipped.
fn read_message(r: &mut impl Read) -> Option<Result<Vec<u8>, Reply>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return None;
    }
    if len > MAX_MESSAGE {
        // Skip it, but keep the stream in step.
        std::io::copy(&mut r.take(len as u64), &mut std::io::sink()).ok()?;
        return Some(Err(Reply::failed(reason::INVALID, "message too large")));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).ok()?;
    Some(Ok(buf))
}

fn write_message(w: &mut impl Write, value: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    if bytes.len() > MAX_OUTGOING {
        bytes = serde_json::to_vec(&Reply::failed(reason::ERROR, "reply too large"))
            .unwrap_or_default();
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

fn reply_value(r: Reply) -> Value {
    serde_json::to_value(r).unwrap_or(Value::Null)
}

fn handle(msg: &[u8], endpoint: &Path, may_start: bool) -> Value {
    let mut req = match rdm_ipc::decode(msg) {
        Ok((_, req)) => req,
        Err(reply) => return reply_value(reply),
    };
    // Only what the browser needs. Never quit, list, control, or raw settings.
    if !matches!(
        req,
        Request::Ping
            | Request::Show
            | Request::Add { .. }
            | Request::Offer { .. }
            | Request::Formats { .. }
            | Request::Warm { .. }
            | Request::Component { .. }
            | Request::CatchSettings { .. }
    ) {
        return reply_value(Reply::failed(
            reason::INVALID,
            "not allowed from the browser",
        ));
    }
    req.sanitize();
    // The browser may not pick folders or pose as the CLI or the user.
    if let Request::Add {
        options,
        source,
        by,
        ..
    } = &mut req
    {
        *options = rdm_ipc::AddOptions::default();
        if !matches!(source, Source::Download | Source::Link | Source::Media) {
            *source = Source::Link;
        }
        *by = None;
    }
    if let Request::Offer { source, .. } = &mut req
        && !matches!(source, Source::Download | Source::Link | Source::Media)
    {
        *source = Source::Link;
    }
    if let Err(reply) = req.check() {
        return reply_value(reply);
    }
    // Re-encoded from the typed request: unknown fields don't pass.
    let line = rdm_ipc::encode(&req);
    // Passive checks (ping, status, reading catch settings) never wake a closed RDM.
    let may_start = may_start
        && !matches!(
            req,
            Request::Ping
                | Request::Component { action: ComponentAction::Status }
                | Request::CatchSettings { set: None }
        );
    forward(endpoint, &line, req.wait(), may_start)
}

fn forward(endpoint: &Path, line: &str, wait: Duration, may_start: bool) -> Value {
    forward_with_starter(endpoint, line, wait, may_start, start_app)
}

fn forward_with_starter(
    endpoint: &Path,
    line: &str,
    wait: Duration,
    may_start: bool,
    starter: impl FnOnce() -> Result<(), (String, &'static str)>,
) -> Value {
    use std::io::ErrorKind::{NotFound, PermissionDenied, TimedOut};
    let send = || rdm_ipc::exchange_at(endpoint, line, wait);
    let raw = match send() {
        Ok(r) => r,
        // Nothing listens: serialize startup across concurrent native ports (F-14)
        // so RDM is started at most once, even when many ports wake together.
        Err(e) if e.kind() == NotFound && may_start => {
            let mut starter = Some(starter);
            let started = rdm_ipc::with_start_lock(endpoint, || -> Result<bool, Reply> {
                if rdm_ipc::is_listening(endpoint) {
                    return Ok(false);
                }
                if let Err((msg, code)) = (starter.take().unwrap())() {
                    return Err(Reply::failed(code, msg));
                }
                // Wait inside the lock until the pipe accepts connections so peer ports
                // don't spawn a duplicate RDM instance.
                let deadline = Instant::now() + START_WAIT;
                while Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(120));
                    if rdm_ipc::is_listening(endpoint) {
                        return Ok(true);
                    }
                }
                Err(Reply::failed(
                    reason::STARTING,
                    reason::message(reason::STARTING),
                ))
            });
            match started {
                Ok(_) => {}
                Err(reply) => return reply_value(reply),
            }
            let deadline = Instant::now() + START_WAIT;
            loop {
                match send() {
                    Ok(r) => break r,
                    Err(e) if e.kind() == NotFound && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    Err(e) => return reply_value(failure(e, true)),
                }
            }
        }
        Err(e) if e.kind() == NotFound => {
            return reply_value(Reply::failed(
                reason::NOT_RUNNING,
                reason::message(reason::NOT_RUNNING),
            ));
        }
        Err(e) if e.kind() == PermissionDenied => {
            return reply_value(Reply::failed(
                reason::FORBIDDEN,
                reason::message(reason::FORBIDDEN),
            ));
        }
        Err(e) if e.kind() == TimedOut => return reply_value(failure(e, true)),
        Err(e) => return reply_value(failure(e, false)),
    };
    match serde_json::from_str::<Value>(raw.trim()) {
        Ok(v) if v.is_object() => v,
        _ => reply_value(Reply::failed(reason::ERROR, "bad reply from RDM")),
    }
}

fn failure(e: std::io::Error, started: bool) -> Reply {
    match e.kind() {
        std::io::ErrorKind::TimedOut => {
            Reply::declined(reason::TIMEOUT).with_error(reason::message(reason::TIMEOUT))
        }
        std::io::ErrorKind::PermissionDenied => {
            Reply::failed(reason::FORBIDDEN, reason::message(reason::FORBIDDEN))
        }
        std::io::ErrorKind::NotFound if started => {
            Reply::failed(reason::STARTING, reason::message(reason::STARTING))
        }
        _ => Reply::failed(reason::ERROR, e.to_string()),
    }
}

fn app_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    // Check `rdm-app.exe` before `RDM.exe`: on Windows' case-insensitive filesystem,
    // `RDM.exe` would otherwise match the CLI binary `rdm.exe` in dev/target folders.
    let names: &[&str] = if cfg!(windows) {
        &["rdm-app.exe", "RDM.exe"]
    } else {
        &["rdm-app", "RDM"]
    };
    names.iter().map(|n| dir.join(n)).find(|p| p.exists())
}

fn start_app() -> Result<(), (String, &'static str)> {
    let path = app_path().ok_or_else(|| {
        (
            "RDM is not installed next to the browser host".to_string(),
            reason::MISSING,
        )
    })?;
    rdm_ipc::start_hidden(&path).map_err(|e| (format!("could not start RDM: {e}"), reason::NOT_RUNNING))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdm_ipc::server::{Limits, serve};

    fn endpoint(tag: &str) -> PathBuf {
        let id = std::process::id();
        if cfg!(windows) {
            PathBuf::from(format!(r"\\.\pipe\rdm-host-test-{id}-{tag}"))
        } else {
            std::env::temp_dir().join(format!("rdm-host-test-{id}-{tag}.sock"))
        }
    }

    fn frame(v: &Value) -> Vec<u8> {
        let mut buf = vec![];
        write_message(&mut buf, v).unwrap();
        buf
    }

    #[test]
    fn framing_round_trip() {
        let buf = frame(&serde_json::json!({"type": "ping"}));
        assert_eq!(&buf[..4], &(15u32).to_le_bytes());
        let mut r = &buf[..];
        assert_eq!(
            read_message(&mut r).unwrap().unwrap(),
            br#"{"type":"ping"}"#
        );
        assert!(read_message(&mut r).is_none());
    }

    #[test]
    fn oversize_message_is_skipped_and_stream_stays_in_step() {
        let big = serde_json::to_vec(
            &serde_json::json!({"type": "ping", "pad": "x".repeat(MAX_MESSAGE)}),
        )
        .unwrap();
        let mut buf = (big.len() as u32).to_le_bytes().to_vec();
        buf.extend(big);
        buf.extend(frame(&serde_json::json!({"type": "show"})));
        let mut r = &buf[..];
        let first = read_message(&mut r).unwrap().unwrap_err();
        assert_eq!(first.reason.as_deref(), Some(reason::INVALID));
        assert_eq!(
            read_message(&mut r).unwrap().unwrap(),
            br#"{"type":"show"}"#
        );
    }

    #[test]
    fn browser_cannot_use_cli_commands_or_fields() {
        let ep = endpoint("cli");
        for cmd in [
            r#"{"type":"list"}"#,
            r#"{"type":"control","ids":[1],"action":"remove","delete_file":true}"#,
            r#"{"type":"settings","set":{"folder":"C:\\"}}"#,
            r#"{"type":"watch"}"#,
            r#"{"type":"wait"}"#,
        ] {
            let r = handle(cmd.as_bytes(), &ep, false);
            assert_eq!(r["reason"], reason::INVALID, "{cmd}: {r}");
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let mut calls = rt
            .block_on(async { serve(&ep, Limits::default()) })
            .unwrap();
        rt.spawn(async move {
            while let Some(call) = calls.recv().await {
                let Request::Add {
                    options,
                    source,
                    by,
                    ..
                } = &call.request
                else {
                    panic!()
                };
                assert_eq!(
                    (options.folder.as_deref(), *source, by.as_deref()),
                    (None, Source::Link, None)
                );
                call.answer(Reply::ok()).await;
            }
        });
        let add = br#"{"type":"add","items":[{"url":"https://x/a.zip"}],"source":"cli","by":"evil","options":{"folder":"C:/Windows"}}"#;
        let r = handle(add, &ep, false);
        assert_eq!(r["ok"], true, "{r}");
    }

    #[test]
    fn bad_json_and_quit_never_reach_rdm() {
        let ep = endpoint("none");
        assert_eq!(handle(b"not json", &ep, false)["ok"], false);
        let quit = handle(br#"{"type":"quit"}"#, &ep, false);
        assert_eq!(quit["reason"], reason::INVALID, "{quit}");
        let post = handle(
            br#"{"v":1,"type":"offer","item":{"url":"https://a/b","method":"POST","has_body":true}}"#,
            &ep,
            false,
        );
        assert_eq!(
            (post["outcome"].as_str(), post["reason"].as_str()),
            (Some("declined"), Some(reason::UNSUPPORTED))
        );
        let put = handle(
            br#"{"v":1,"type":"offer","item":{"url":"https://a/b","method":"PUT"}}"#,
            &ep,
            false,
        );
        assert_eq!(
            (put["outcome"].as_str(), put["reason"].as_str()),
            (Some("declined"), Some(reason::UNSUPPORTED))
        );
        // Formats, component, catch_settings are allowed from browser (and return not_running when no server).
        for msg in [
            r#"{"v":1,"type":"formats","item":{"url":"https://www.youtube.com/watch?v=1"}}"#,
            r#"{"v":1,"type":"component","action":"status"}"#,
            r#"{"v":1,"type":"catch_settings"}"#,
            r#"{"v":1,"type":"catch_settings","set":{"on":false,"min_size_mb":5}}"#,
        ] {
            let r = handle(msg.as_bytes(), &ep, false);
            assert_eq!(r["reason"], reason::NOT_RUNNING, "{msg}: {r}");
        }
        let missing = handle(br#"{"type":"ping"}"#, &ep, false);
        assert_eq!(missing["reason"], reason::NOT_RUNNING, "{missing}");
    }

    #[test]
    fn offer_goes_through_cleaned_and_answer_comes_back() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let ep = endpoint("offer");
        let mut calls = rt
            .block_on(async { serve(&ep, Limits::default()) })
            .unwrap();
        rt.spawn(async move {
            while let Some(call) = calls.recv().await {
                let reply = match &call.request {
                    Request::Offer { item, .. } => {
                        // The host dropped what must not be replayed.
                        assert!(
                            item.headers.iter().all(|(n, _)| n != "Range"),
                            "{:?}",
                            item.headers
                        );
                        assert_eq!(item.referrer.as_deref(), Some("https://page/"));
                        if item.url.ends_with("no") {
                            Reply::declined(reason::USER)
                        } else {
                            Reply::taken(vec![9])
                        }
                    }
                    _ => Reply::ok(),
                };
                call.answer(reply).await;
            }
        });
        let offer = |url: &str| {
            serde_json::json!({"v": 1, "type": "offer", "source": "download", "wait_ms": 10000, "item": {
                "url": url, "headers": [["Range", "bytes=0-"], ["Cookie", "a=1"], ["Referer", "https://page/"]]}})
        };
        let yes = handle(
            offer("https://x/file.zip").to_string().as_bytes(),
            &ep,
            false,
        );
        assert_eq!(
            (yes["outcome"].as_str(), yes["ids"][0].as_u64()),
            (Some("taken"), Some(9)),
            "{yes}"
        );
        let no = handle(offer("https://x/no").to_string().as_bytes(), &ep, false);
        assert_eq!(
            (
                no["ok"].as_bool(),
                no["outcome"].as_str(),
                no["reason"].as_str()
            ),
            (Some(false), Some("declined"), Some("user"))
        );
        assert_eq!(handle(br#"{"type":"ping"}"#, &ep, false)["ok"], true);
    }

    #[test]
    fn silent_rdm_means_declined_timeout() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let ep = endpoint("silent");
        let mut calls = rt
            .block_on(async { serve(&ep, Limits::default()) })
            .unwrap();
        // Takes calls and never answers.
        rt.spawn(async move {
            let mut held = vec![];
            while let Some(c) = calls.recv().await {
                held.push(c);
            }
        });
        let started = Instant::now();
        let r = handle(br#"{"type":"show"}"#, &ep, false);
        assert_eq!(
            (r["outcome"].as_str(), r["reason"].as_str()),
            (Some("declined"), Some(reason::TIMEOUT)),
            "{r}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn concurrent_ports_start_rdm_exactly_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap(),
        );
        let ep = Arc::new(endpoint("concurrent"));
        let starts = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(8));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let rt = rt.clone();
            let ep = ep.clone();
            let starts = starts.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                forward_with_starter(
                    &ep,
                    r#"{"v":1,"type":"show"}"#,
                    Duration::from_secs(5),
                    true,
                    || {
                        starts.fetch_add(1, Ordering::SeqCst);
                        let ep2 = ep.clone();
                        let rt2 = rt.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(200));
                            let mut calls = rt2
                                .block_on(async { serve(&ep2, Limits::default()) })
                                .unwrap();
                            rt2.spawn(async move {
                                while let Some(c) = calls.recv().await {
                                    c.answer(Reply::ok()).await;
                                }
                            });
                        });
                        Ok(())
                    },
                )
            }));
        }
        for h in handles {
            let v = h.join().unwrap();
            assert_eq!(v["ok"], true, "{v}");
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1, "RDM must be started exactly once");
    }

    #[test]
    fn missing_and_old_reasons_are_clear() {
        let ep = endpoint("missing-app");
        let r = forward_with_starter(
            &ep,
            r#"{"v":1,"type":"show"}"#,
            Duration::from_secs(3),
            true,
            || Err(("RDM is not installed".into(), reason::MISSING)),
        );
        assert_eq!(r["reason"], reason::MISSING, "{r}");
        assert!(r["error"].as_str().unwrap_or("").contains("not installed"));

        let proto = handle(br#"{"v":99,"type":"ping"}"#, &ep, false);
        assert_eq!(proto["reason"], reason::PROTOCOL, "{proto}");
        assert!(proto["error"].as_str().unwrap_or("").contains("update RDM"));
    }
}
