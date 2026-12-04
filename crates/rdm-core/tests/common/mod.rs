//! A tiny HTTP/1.1 file server and SOCKS5 proxy for tests. Every knob a real
//! server can turn against a download manager is here: ranges on or off,
//! no length, slow connections, dropped connections, 503s, connection caps,
//! changing files.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rdm_core::{DownloadId, DownloadInfo, Engine, ProxyConfig, Settings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
pub struct Opts {
    pub ranges: bool,
    pub content_length: bool,
    pub disposition: Option<String>,
    /// Bytes per second per connection, 0 = full speed.
    pub throttle_bps: u64,
    /// Cut the connection after this many body bytes ...
    pub drop_after: u64,
    /// ... for this many responses.
    pub drops: usize,
    /// Answer 503 to this many first requests.
    pub fail_first: usize,
    /// More connections than this get 503. 0 = no cap.
    pub max_conns: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            ranges: true,
            content_length: true,
            disposition: None,
            throttle_bps: 0,
            drop_after: 0,
            drops: 0,
            fail_first: 0,
            max_conns: 0,
        }
    }
}

pub struct St {
    opts: Mutex<Opts>,
    body: Mutex<(Arc<Vec<u8>>, String)>,
    drops_left: AtomicUsize,
    fails_left: AtomicUsize,
    active: AtomicUsize,
    pub max_active: AtomicUsize,
    pub requests: AtomicUsize,
    pub bytes_sent: AtomicU64,
    pub absolute_requests: AtomicUsize,
    pub range_starts: Mutex<Vec<u64>>,
}

pub struct TestServer {
    pub addr: SocketAddr,
    pub st: Arc<St>,
}

/// Deterministic, non-repeating bytes, so a misplaced part is caught.
pub fn body(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

impl TestServer {
    pub async fn start(data: Vec<u8>, opts: Opts) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let st = Arc::new(St {
            drops_left: AtomicUsize::new(opts.drops),
            fails_left: AtomicUsize::new(opts.fail_first),
            opts: Mutex::new(opts),
            body: Mutex::new((Arc::new(data), "\"v1\"".into())),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            requests: AtomicUsize::new(0),
            bytes_sent: AtomicU64::new(0),
            absolute_requests: AtomicUsize::new(0),
            range_starts: Mutex::new(Vec::new()),
        });
        let st2 = st.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { break };
                tokio::spawn(handle(sock, st2.clone()));
            }
        });
        TestServer { addr, st }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    /// Replaces the file (new ETag), like a site updating it.
    pub fn set_body(&self, data: Vec<u8>, etag: &str) {
        *self.st.body.lock().unwrap() = (Arc::new(data), etag.to_string());
    }

    pub fn set_throttle(&self, bps: u64) {
        self.st.opts.lock().unwrap().throttle_bps = bps;
    }

    pub fn sent(&self) -> u64 {
        self.st.bytes_sent.load(Ordering::Relaxed)
    }

    pub fn active(&self) -> usize {
        self.st.active.load(Ordering::Relaxed)
    }

    pub fn max_active(&self) -> usize {
        self.st.max_active.load(Ordering::Relaxed)
    }
}

struct ActiveGuard(Arc<St>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn handle(mut sock: TcpStream, st: Arc<St>) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match sock.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
        if buf.len() > 65536 {
            return;
        }
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let mut lines = text.split("\r\n");
    let req_line = lines.next().unwrap_or_default();
    let mut parts = req_line.split(' ');
    let _method = parts.next();
    let target = parts.next().unwrap_or("/").to_string();
    let mut range = None;
    let mut if_range = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "range" => range = Some(v.trim().to_string()),
                "if-range" => if_range = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    let path = if let Some(rest) = target.strip_prefix("http://") {
        st.absolute_requests.fetch_add(1, Ordering::Relaxed);
        format!("/{}", rest.split_once('/').map(|x| x.1).unwrap_or(""))
    } else {
        target.clone()
    };

    st.requests.fetch_add(1, Ordering::Relaxed);
    let now = st.active.fetch_add(1, Ordering::Relaxed) + 1;
    let _g = ActiveGuard(st.clone());
    st.max_active.fetch_max(now, Ordering::Relaxed);
    let opts = st.opts.lock().unwrap().clone();

    let simple = |code: &str, extra: &str| {
        format!("HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n{extra}\r\n")
    };
    if st.fails_left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1)).is_ok() {
        let _ = sock.write_all(simple("503 Service Unavailable", "").as_bytes()).await;
        return;
    }
    if opts.max_conns > 0 && now > opts.max_conns {
        let _ = sock.write_all(simple("503 Service Unavailable", "").as_bytes()).await;
        return;
    }
    if path == "/missing" {
        let _ = sock.write_all(simple("404 Not Found", "").as_bytes()).await;
        return;
    }
    if path.starts_with("/redirect") {
        let _ = sock.write_all(simple("302 Found", "Location: /files/target.bin\r\n").as_bytes()).await;
        return;
    }

    let (data, etag) = st.body.lock().unwrap().clone();
    let len = data.len() as u64;
    let mut status = "200 OK";
    let (mut from, mut to) = (0u64, len);
    let mut headers = String::new();
    let range_ok = opts.ranges && if_range.as_deref().is_none_or(|v| v == etag);
    if let (true, Some(r)) = (range_ok, range.as_deref())
        && let Some(spec) = r.strip_prefix("bytes=") {
            let (a, b) = spec.split_once('-').unwrap_or((spec, ""));
            let a: u64 = a.parse().unwrap_or(0);
            st.range_starts.lock().unwrap().push(a);
            if a >= len {
                let msg = simple("416 Range Not Satisfiable", &format!("Content-Range: bytes */{len}\r\n"));
                let _ = sock.write_all(msg.as_bytes()).await;
                return;
            }
            let b: u64 = b.parse().map(|b: u64| (b + 1).min(len)).unwrap_or(len);
            status = "206 Partial Content";
            from = a;
            to = b;
            headers += &format!("Content-Range: bytes {a}-{}/{len}\r\n", b - 1);
        }
    if opts.ranges {
        headers += "Accept-Ranges: bytes\r\n";
    }
    if opts.content_length {
        headers += &format!("Content-Length: {}\r\n", to - from);
    }
    if let Some(d) = &opts.disposition {
        headers += &format!("Content-Disposition: {d}\r\n");
    }
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nETag: {etag}\r\nLast-Modified: Mon, 01 Dec 2026 10:00:00 GMT\r\nConnection: close\r\n{headers}\r\n"
    );
    if sock.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let will_drop = opts.drop_after > 0
        && st.drops_left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1)).is_ok();
    let mut pos = from;
    let mut sent_here = 0u64;
    const CHUNK: u64 = 16 * 1024;
    while pos < to {
        let n = CHUNK.min(to - pos);
        if will_drop && sent_here + n > opts.drop_after {
            return; // connection cut
        }
        if sock.write_all(&data[pos as usize..(pos + n) as usize]).await.is_err() {
            return;
        }
        st.bytes_sent.fetch_add(n, Ordering::Relaxed);
        pos += n;
        sent_here += n;
        let bps = st.opts.lock().unwrap().throttle_bps;
        if bps > 0 && pos < to {
            tokio::time::sleep(Duration::from_secs_f64(n as f64 / bps as f64)).await;
        }
    }
    let _ = sock.shutdown().await;
}

/// Minimal SOCKS5 proxy (no auth, CONNECT only). Counts tunnels.
pub async fn socks5_proxy() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let c2 = count.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { break };
            let count = c2.clone();
            tokio::spawn(async move {
                let mut h = [0u8; 2];
                s.read_exact(&mut h).await.ok()?;
                let mut methods = vec![0u8; h[1] as usize];
                s.read_exact(&mut methods).await.ok()?;
                s.write_all(&[5, 0]).await.ok()?;
                let mut req = [0u8; 4];
                s.read_exact(&mut req).await.ok()?;
                let host = match req[3] {
                    1 => {
                        let mut a = [0u8; 4];
                        s.read_exact(&mut a).await.ok()?;
                        std::net::Ipv4Addr::from(a).to_string()
                    }
                    3 => {
                        let mut l = [0u8; 1];
                        s.read_exact(&mut l).await.ok()?;
                        let mut name = vec![0u8; l[0] as usize];
                        s.read_exact(&mut name).await.ok()?;
                        String::from_utf8(name).ok()?
                    }
                    _ => return None,
                };
                let mut p = [0u8; 2];
                s.read_exact(&mut p).await.ok()?;
                let port = u16::from_be_bytes(p);
                let mut up = TcpStream::connect((host.as_str(), port)).await.ok()?;
                count.fetch_add(1, Ordering::Relaxed);
                s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.ok()?;
                let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
                Some(())
            });
        }
    });
    (addr, count)
}

/// A fresh temp folder per test.
pub fn temp_dir(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "rdm-test-{}-{}-{}",
        name,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn test_settings(root: &Path) -> Settings {
    Settings {
        download_dir: root.join("dl"),
        proxy: ProxyConfig::None,
        retry_delay_ms: 50,
        min_segment_size: 64 * 1024,
        ..Settings::default()
    }
}

pub fn engine(root: &Path, tweak: impl FnOnce(&mut Settings)) -> Engine {
    let e = Engine::start(root.join("data")).unwrap();
    let mut s = test_settings(root);
    tweak(&mut s);
    e.update_settings(s).unwrap();
    e
}

/// Polls until `pred` holds, or panics after `secs`.
pub async fn wait_for(e: &Engine, id: DownloadId, secs: u64, pred: impl Fn(&DownloadInfo) -> bool) -> DownloadInfo {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let info = e.get(id).expect("download exists");
        if pred(&info) {
            return info;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("timed out waiting; last state: {info:#?}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub fn done(i: &DownloadInfo) -> bool {
    matches!(i.status, rdm_core::Status::Completed | rdm_core::Status::Failed)
}
