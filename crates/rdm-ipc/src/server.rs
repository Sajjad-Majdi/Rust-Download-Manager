//! The app side of the channel (feature `server`, needs a tokio runtime).
//!
//! Each connection sends one line. The server caps its size, waits for it at
//! most [`Limits::read_timeout`], checks the version and the limits, and
//! hands a [`Call`] to the app. The app answers with [`Call::answer`]. If the
//! app does not answer within [`Request::answer_within`], the server answers
//! `declined` / `timeout` itself. If the client leaves first, the call is
//! withdrawn: [`Call::is_withdrawn`] turns true and [`Call::answer`] returns
//! false, so the app can close its Add window and must not keep the download.
//!
//! ```ignore
//! let mut calls = rdm_ipc::server::serve(&rdm_ipc::endpoint(), Limits::default())?;
//! while let Some(call) = calls.recv().await {
//!     match &call.request {
//!         Request::Ping => { call.answer(Reply::ok()).await; }
//!         Request::Offer { .. } => { /* probe, maybe ask; then */ call.answer(Reply::taken(ids)).await; }
//!         _ => { ... }
//!     }
//! }
//! ```

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time::Instant;

use crate::{PROTOCOL, Reply, Request, reason};

/// Server limits.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Longest request line in bytes.
    pub max_line: usize,
    /// How long a client may take to send its line after connecting.
    pub read_timeout: Duration,
    /// Calls waiting for the app; more are answered `busy`.
    pub queue: usize,
    /// Connections open at once; more are answered `busy`.
    pub connections: usize,
    /// A watch stream gets a heartbeat line after this much quiet.
    pub heartbeat: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_line: crate::MAX_LINE,
            read_timeout: Duration::from_secs(10),
            queue: 64,
            connections: 32,
            heartbeat: crate::WATCH_HEARTBEAT,
        }
    }
}

#[derive(Debug)]
enum Answer {
    Once(Reply, oneshot::Sender<bool>),
    Stream(mpsc::Receiver<Reply>),
}

/// One request waiting for the app's answer.
#[derive(Debug)]
pub struct Call {
    /// Protocol version of the sender (0 = before versioning).
    pub version: u32,
    /// Already sanitized and checked.
    pub request: Request,
    /// Answer before this, or the server answers `declined` / `timeout`.
    pub deadline: Instant,
    reply: oneshot::Sender<Answer>,
}

impl Call {
    /// Sends the answer. True when it reached the client. False when the
    /// client left or the deadline passed first: then the sender keeps its
    /// own copy, so a `taken` download must be dropped again.
    pub async fn answer(self, reply: Reply) -> bool {
        let (ack, delivered) = oneshot::channel();
        if self.reply.send(Answer::Once(reply, ack)).is_err() {
            return false;
        }
        delivered.await.unwrap_or(false)
    }

    /// Answers with a stream (for [`Request::Watch`]): send event lines with
    /// [`Events::send`] until it returns false (the client left) or drop it
    /// to end the stream. The server adds heartbeats while it is quiet.
    /// `None` when the client already left.
    pub fn stream(self) -> Option<Events> {
        let (tx, rx) = mpsc::channel(256);
        self.reply.send(Answer::Stream(rx)).ok()?;
        Some(Events { tx })
    }

    /// The client is gone or the deadline passed; nobody waits any more.
    pub fn is_withdrawn(&self) -> bool {
        self.reply.is_closed()
    }

    /// Resolves when the call is withdrawn (use in a `select!` next to the
    /// Add window, to close it).
    pub async fn withdrawn(&mut self) {
        self.reply.closed().await
    }

    /// Time left to answer.
    pub fn time_left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

/// The sending end of a watch stream.
#[derive(Debug, Clone)]
pub struct Events {
    tx: mpsc::Sender<Reply>,
}

impl Events {
    /// Queues one event line. False when the client left.
    pub async fn send(&self, reply: Reply) -> bool {
        self.tx.send(reply).await.is_ok()
    }
    /// Resolves when the client left.
    pub async fn closed(&self) {
        self.tx.closed().await
    }
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// Starts listening on `endpoint`. Fails with `AddrInUse` (Unix) or
/// `PermissionDenied` / access denied (Windows) when another RDM already
/// listens. The server runs until the returned receiver is dropped.
pub fn serve(endpoint: &Path, limits: Limits) -> std::io::Result<mpsc::Receiver<Call>> {
    let (tx, rx) = mpsc::channel(limits.queue.max(1));
    imp::serve(endpoint, tx, limits)?;
    Ok(rx)
}

async fn write_reply<W: AsyncWrite + Unpin>(w: &mut W, mut reply: Reply) -> bool {
    reply.v = PROTOCOL;
    let mut out = serde_json::to_string(&reply).unwrap_or_else(|_| "{}".into());
    out.push('\n');
    w.write_all(out.as_bytes()).await.is_ok() && w.flush().await.is_ok()
}

/// Reads one line of at most `max` bytes. `Ok(None)`: too long.
async fn read_line<R: AsyncBufReadExt + Unpin>(
    r: &mut R,
    max: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let n = (&mut *r)
        .take(max as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    if buf.last() != Some(&b'\n') {
        // No newline within the limit (or the client stopped mid-line).
        return Ok(if buf.len() > max { None } else { Some(buf) });
    }
    buf.pop();
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(buf))
}

async fn handle<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    tx: mpsc::Sender<Call>,
    limits: Limits,
    slots: Arc<Semaphore>,
) {
    let (r, mut w) = tokio::io::split(stream);
    let mut r = BufReader::new(r);
    let Ok(_slot) = slots.try_acquire() else {
        write_reply(&mut w, Reply::declined(reason::BUSY)).await;
        return;
    };
    let line =
        match tokio::time::timeout(limits.read_timeout, read_line(&mut r, limits.max_line)).await {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => {
                write_reply(&mut w, Reply::failed(reason::INVALID, "message too large")).await;
                return;
            }
            // Silent or gone client.
            _ => return,
        };
    let (version, mut request) = match crate::decode(&line) {
        Ok(x) => x,
        Err(reply) => {
            write_reply(&mut w, reply).await;
            return;
        }
    };
    request.sanitize();
    if let Err(reply) = request.check() {
        write_reply(&mut w, reply).await;
        return;
    }
    let deadline = Instant::now() + request.answer_within();
    let (reply_tx, mut reply_rx) = oneshot::channel::<Answer>();
    let call = Call {
        version,
        request,
        deadline,
        reply: reply_tx,
    };
    if let Err(e) = tx.try_send(call) {
        let reply = match e {
            mpsc::error::TrySendError::Full(_) => Reply::declined(reason::BUSY),
            mpsc::error::TrySendError::Closed(_) => {
                Reply::failed(reason::CLOSING, "RDM is closing")
            }
        };
        write_reply(&mut w, reply).await;
        return;
    }

    enum Next {
        Answer(Option<Answer>),
        Late,
        Gone,
    }
    let mut probe = [0u8; 64];
    let next = tokio::select! {
        a = &mut reply_rx => Next::Answer(a.ok()),
        _ = tokio::time::sleep_until(deadline) => Next::Late,
        // The client sends nothing more; any read result means it left.
        _ = r.read(&mut probe) => Next::Gone,
    };
    let answer = match next {
        Next::Answer(a) => a,
        Next::Gone => return, // dropping reply_rx withdraws the call
        Next::Late => {
            drop(reply_rx); // the app now sees the call withdrawn
            write_reply(
                &mut w,
                Reply::declined(reason::TIMEOUT).with_error("RDM did not answer in time"),
            )
            .await;
            return;
        }
    };
    match answer {
        Some(Answer::Once(reply, ack)) => {
            let ok = write_reply(&mut w, reply).await;
            let _ = ack.send(ok);
            // Let the client read the line and close first.
            let _ = tokio::time::timeout(Duration::from_secs(2), r.read(&mut probe)).await;
        }
        Some(Answer::Stream(mut events)) => loop {
            let line = tokio::select! {
                e = events.recv() => match e {
                    Some(e) => e,
                    None => break, // the app ended the stream
                },
                _ = tokio::time::sleep(limits.heartbeat) => Reply::event(crate::event::HEARTBEAT, serde_json::Value::Null),
                _ = r.read(&mut probe) => break, // the client left
            };
            if !write_reply(&mut w, line).await {
                break;
            }
        },
        None => {
            write_reply(
                &mut w,
                Reply::failed(reason::ERROR, "RDM dropped the request"),
            )
            .await;
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

    fn instance(name: &Path, first: bool) -> std::io::Result<NamedPipeServer> {
        let only_me = crate::owner::OnlyMe::new()?;
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: only_me.0,
            bInheritHandle: 0,
        };
        // SAFETY: the attributes and their descriptor live until the call returns.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, (&mut attrs as *mut SECURITY_ATTRIBUTES).cast())
        }
    }

    pub fn serve(endpoint: &Path, tx: mpsc::Sender<Call>, limits: Limits) -> std::io::Result<()> {
        let name = endpoint.to_path_buf();
        let mut server = instance(&name, true)?;
        let slots = Arc::new(Semaphore::new(limits.connections.max(1)));
        tokio::spawn(async move {
            loop {
                let connected = tokio::select! {
                    r = server.connect() => r,
                    _ = tx.closed() => break,
                };
                // Always keep one instance waiting, so the name stays ours.
                let next = loop {
                    match instance(&name, false) {
                        Ok(s) => break s,
                        Err(_) if tx.is_closed() => return,
                        Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    }
                };
                let conn = std::mem::replace(&mut server, next);
                if connected.is_ok() {
                    tokio::spawn(handle(conn, tx.clone(), limits, slots.clone()));
                }
            }
        });
        Ok(())
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use tokio::net::UnixListener;

    pub fn serve(endpoint: &Path, tx: mpsc::Sender<Call>, limits: Limits) -> std::io::Result<()> {
        if endpoint.exists() {
            if std::os::unix::net::UnixStream::connect(endpoint).is_ok() {
                return Err(std::io::ErrorKind::AddrInUse.into());
            }
            let _ = std::fs::remove_file(endpoint);
        }
        let listener = UnixListener::bind(endpoint)?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600))?;
        }
        let slots = Arc::new(Semaphore::new(limits.connections.max(1)));
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    r = listener.accept() => r,
                    _ = tx.closed() => break,
                };
                match accepted {
                    Ok((s, _)) => {
                        tokio::spawn(handle(s, tx.clone(), limits, slots.clone()));
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Item, Outcome, Source};
    use std::io::{Read, Write};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn endpoint() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let id = std::process::id();
        if cfg!(windows) {
            PathBuf::from(format!(r"\\.\pipe\rdm-test-{id}-{n}"))
        } else {
            std::env::temp_dir().join(format!("rdm-test-{id}-{n}.sock"))
        }
    }

    fn offer(wait_ms: u64) -> Request {
        Request::Offer {
            item: Item {
                url: "https://example.org/big.iso".into(),
                ..Default::default()
            },
            size: Some(1 << 30),
            mime: Some("application/x-iso9660-image".into()),
            ask: true,
            source: Source::Download,
            wait_ms: Some(wait_ms),
        }
    }

    /// Runs a blocking client call off the runtime.
    async fn client(ep: &Path, req: Request) -> std::io::Result<Reply> {
        let ep = ep.to_path_buf();
        tokio::task::spawn_blocking(move || crate::call_at(&ep, &req))
            .await
            .unwrap()
    }

    async fn raw(ep: &Path, line: String, timeout: Duration) -> std::io::Result<String> {
        let ep = ep.to_path_buf();
        tokio::task::spawn_blocking(move || crate::exchange_at(&ep, &line, timeout))
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ping_and_taken_offer_over_a_real_pipe() {
        let ep = endpoint();
        let mut calls = serve(&ep, Limits::default()).unwrap();
        let app = tokio::spawn(async move {
            let mut delivered = vec![];
            for _ in 0..2 {
                let call = calls.recv().await.unwrap();
                assert_eq!(call.version, PROTOCOL);
                let reply = match &call.request {
                    Request::Ping => Reply::ok(),
                    Request::Offer { item, size, .. } => {
                        assert_eq!(
                            (item.url.as_str(), *size),
                            ("https://example.org/big.iso", Some(1 << 30))
                        );
                        assert!(call.time_left() > Duration::from_secs(50));
                        Reply::taken(vec![42])
                    }
                    other => panic!("{other:?}"),
                };
                delivered.push(call.answer(reply).await);
            }
            delivered
        });
        let pong = client(&ep, Request::Ping).await.unwrap();
        assert!(pong.ok && pong.v == PROTOCOL);
        let taken = client(&ep, offer(60_000)).await.unwrap();
        assert!(taken.is_taken() && taken.ids == [42], "{taken:?}");
        assert_eq!(app.await.unwrap(), [true, true]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn client_gives_up_and_app_sees_withdrawn() {
        let ep = endpoint();
        let mut calls = serve(&ep, Limits::default()).unwrap();
        let started = std::time::Instant::now();
        let line = crate::encode(&offer(60_000));
        let client = tokio::spawn({
            let ep = ep.clone();
            async move { raw(&ep, line, Duration::from_millis(400)).await }
        });
        let mut call = calls.recv().await.unwrap();
        // The client's read times out; on Windows its blocked read is cancelled.
        let e = client.await.unwrap().unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "client hung: {:?}",
            started.elapsed()
        );
        tokio::time::timeout(Duration::from_secs(3), call.withdrawn())
            .await
            .expect("server noticed the client left");
        assert!(call.is_withdrawn());
        assert!(
            !call.answer(Reply::taken(vec![1])).await,
            "a taken answer to nobody must report not delivered"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn server_declines_when_the_app_is_slow() {
        let ep = endpoint();
        let mut calls = serve(&ep, Limits::default()).unwrap();
        let held = tokio::spawn(async move {
            let mut call = calls.recv().await.unwrap();
            call.withdrawn().await;
            call
        });
        let started = std::time::Instant::now();
        // 5 s is the shortest offer wait; the server answers at 4.5 s.
        let r = client(&ep, offer(5_000)).await.unwrap();
        assert_eq!(
            (r.outcome, r.reason.as_deref()),
            (Some(Outcome::Declined), Some(reason::TIMEOUT))
        );
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(4400) && took < Duration::from_millis(5000),
            "{took:?}"
        );
        let call = held.await.unwrap();
        assert!(!call.answer(Reply::taken(vec![])).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bad_input_is_answered_without_the_app() {
        let ep = endpoint();
        let limits = Limits {
            max_line: 1024,
            read_timeout: Duration::from_millis(300),
            ..Default::default()
        };
        let mut calls = serve(&ep, limits).unwrap();
        let t = Duration::from_secs(3);
        let reply = |s: String| serde_json::from_str::<Reply>(s.trim()).unwrap();

        let big = reply(
            raw(
                &ep,
                format!(r#"{{"type":"ping","pad":"{}"}}"#, "x".repeat(2000)),
                t,
            )
            .await
            .unwrap(),
        );
        assert_eq!(big.reason.as_deref(), Some(reason::INVALID));
        let newer = reply(
            raw(&ep, r#"{"v":2,"type":"ping"}"#.into(), t)
                .await
                .unwrap(),
        );
        assert_eq!(newer.reason.as_deref(), Some(reason::PROTOCOL));
        let junk = reply(raw(&ep, "not json".into(), t).await.unwrap());
        assert_eq!(junk.reason.as_deref(), Some(reason::INVALID));
        let mut put = offer(60_000);
        if let Request::Offer { item, .. } = &mut put {
            item.method = "PUT".into();
        }
        let put = reply(raw(&ep, crate::encode(&put), t).await.unwrap());
        assert_eq!(
            (put.outcome, put.reason.as_deref()),
            (Some(Outcome::Declined), Some(reason::UNSUPPORTED))
        );
        assert!(calls.try_recv().is_err(), "none of these reach the app");

        // A client that connects and says nothing is dropped after read_timeout.
        let ep2 = ep.clone();
        let silent = tokio::task::spawn_blocking(move || {
            let mut s = open(&ep2);
            let started = std::time::Instant::now();
            let mut buf = [0u8; 16];
            let n = s.read(&mut buf).unwrap_or(0);
            (n, started.elapsed())
        })
        .await
        .unwrap();
        assert_eq!(silent.0, 0);
        assert!(silent.1 < Duration::from_secs(2), "{:?}", silent.1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cli_commands_round_trip() {
        use crate::{Action, AddOptions, ListFilter};
        let ep = endpoint();
        let mut calls = serve(&ep, Limits::default()).unwrap();
        tokio::spawn(async move {
            while let Some(call) = calls.recv().await {
                let reply = match &call.request {
                    Request::Add {
                        items,
                        options,
                        source,
                        by,
                        ..
                    } => {
                        assert_eq!(
                            (
                                options.folder.as_deref(),
                                options.later,
                                options.connections
                            ),
                            (Some(r"D:\x"), true, Some(4))
                        );
                        assert_eq!((*source, by.as_deref()), (Source::Cli, Some("agent-7")));
                        Reply {
                            ids: (1..=items.len() as u64).collect(),
                            ..Reply::ok()
                        }
                    }
                    Request::List { filter } => {
                        Reply::data(serde_json::json!([{ "id": 1, "state": filter.states[0] }]))
                    }
                    Request::Info { id: 404 } => {
                        Reply::failed(reason::NOT_FOUND, "no download 404")
                    }
                    Request::Control {
                        ids,
                        action: Action::Pause,
                        ..
                    } => Reply {
                        ids: ids.clone(),
                        ..Reply::ok()
                    },
                    other => panic!("{other:?}"),
                };
                call.answer(reply).await;
            }
        });
        let add = Request::Add {
            items: vec![
                Item {
                    url: "https://x/a.iso".into(),
                    ..Default::default()
                };
                2
            ],
            ask: false,
            options: AddOptions {
                folder: Some(r" D:\x ".into()),
                later: true,
                connections: Some(4),
                ..Default::default()
            },
            source: Source::Cli,
            by: Some(" agent-7\n".into()),
        };
        assert_eq!(client(&ep, add).await.unwrap().ids, [1, 2]);
        let list = Request::List {
            filter: ListFilter {
                states: vec!["failed".into()],
                ..Default::default()
            },
        };
        assert_eq!(
            client(&ep, list).await.unwrap().data.unwrap()[0]["state"],
            "failed"
        );
        let missing = client(&ep, Request::Info { id: 404 }).await.unwrap();
        assert_eq!(
            (missing.ok, missing.reason.as_deref()),
            (false, Some(reason::NOT_FOUND))
        );
        let pause = Request::Control {
            ids: vec![3, 4],
            action: Action::Pause,
            delete_file: false,
            recycle: false,
            queue: None,
        };
        assert_eq!(client(&ep, pause).await.unwrap().ids, [3, 4]);
        let none = Request::Control {
            ids: vec![],
            action: Action::Remove,
            delete_file: true,
            recycle: true,
            queue: None,
        };
        assert_eq!(
            client(&ep, none).await.unwrap().reason.as_deref(),
            Some(reason::INVALID)
        );
        assert!(crate::decode(br#"{"type":"control","ids":[1],"action":"format"}"#).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn watch_streams_events_and_stops_when_client_leaves() {
        let ep = endpoint();
        let limits = Limits {
            heartbeat: Duration::from_millis(100),
            ..Default::default()
        };
        let mut calls = serve(&ep, limits).unwrap();
        let app = tokio::spawn(async move {
            let call = calls.recv().await.unwrap();
            assert!(matches!(call.request, Request::Watch { .. }));
            let events = call.stream().unwrap();
            let mut n = 0u64;
            // Slow events: heartbeats come in between.
            while events
                .send(Reply::event(
                    crate::event::PROGRESS,
                    serde_json::json!({ "id": 1, "done": n }),
                ))
                .await
            {
                n += 1;
                tokio::time::sleep(Duration::from_millis(250)).await;
                if n > 40 {
                    break;
                }
            }
            n < 40
        });
        let ep2 = ep.clone();
        let seen = tokio::task::spawn_blocking(move || {
            let mut seen = vec![];
            crate::watch_at(&ep2, &Request::Watch { ids: vec![] }, |r| {
                seen.push((r.event.clone(), r.data.clone()));
                seen.len() < 3
            })
            .unwrap();
            seen
        })
        .await
        .unwrap();
        assert_eq!(seen.len(), 3);
        assert!(
            seen.iter()
                .all(|(e, _)| e.as_deref() == Some(crate::event::PROGRESS)),
            "no heartbeats: {seen:?}"
        );
        assert_eq!(seen[2].1.as_ref().unwrap()["done"], 2);
        assert!(
            app.await.unwrap(),
            "the app saw the watcher leave and stopped"
        );
    }

    #[test]
    fn start_failure_is_reported() {
        let ep = endpoint();
        let missing_app = std::path::Path::new(r"Z:\no\such\RDM.exe");
        let e = crate::call_or_start(&ep, &Request::Ping, missing_app, Duration::from_secs(1))
            .unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn second_server_on_the_same_name_fails() {
        let ep = endpoint();
        let _calls = serve(&ep, Limits::default()).unwrap();
        assert!(serve(&ep, Limits::default()).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn old_client_without_version_still_works() {
        let ep = endpoint();
        let mut calls = serve(&ep, Limits::default()).unwrap();
        tokio::spawn(async move {
            let call = calls.recv().await.unwrap();
            assert_eq!(call.version, 0);
            call.answer(Reply::ok()).await;
        });
        let ep2 = ep.clone();
        let line = tokio::task::spawn_blocking(move || {
            let mut s = open(&ep2);
            s.write_all(b"{\"type\":\"show\"}\n").unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        })
        .await
        .unwrap();
        let r: Reply = serde_json::from_str(line.trim()).unwrap();
        assert!(r.ok, "{line}");
    }

    #[cfg(windows)]
    fn open(ep: &Path) -> std::fs::File {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(ep)
            .unwrap()
    }
    #[cfg(unix)]
    fn open(ep: &Path) -> std::os::unix::net::UnixStream {
        std::os::unix::net::UnixStream::connect(ep).unwrap()
    }
}
