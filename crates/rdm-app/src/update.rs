//! Built-in updates, as in the sister apps (one small list on the web, key "rdm").
//! - The list: { "rdm": { "version": "1.1.0", "url": "https://...-Setup-1.1.0.exe", "size": 1964661, "sha256": "...",
//!   "notes": ["...", "..."] }, ... }. Only a newer version with a checksum is offered.
//! - RDM asks a while after its start and once a day; nothing is downloaded before the user presses Update.
//! - Update puts the setup into %TEMP%, checks size and SHA-256 and runs it with /S /UPDATE: the setup closes RDM (it
//!   saves its downloads), puts the new files in place and starts it again.
//! Tests: RDM_UPDATE_URL (another list, http allowed) and RDM_UPDATE_AS (pretend to be that version).

use std::path::{Path, PathBuf};

use rdm_core::{Checksum, ChecksumKind, Engine, compute_file_checksum};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LIST: &str = "https://sajjad-majdi.ource--ode.workers.dev/dl/wintools.json";
const MAX_LIST: u64 = 256 << 10;
const MAX_SETUP: u64 = 64 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub notes: Vec<String>,
}

/// What the settings page and the side bar show.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum State {
    #[default]
    Quiet,
    Checking,
    Newest,
    CheckFailed,
    Ready(Offer),
    /// How much of the setup is here (0..1).
    Getting(Offer, f32),
    Installing(Offer),
    GetFailed(Offer),
}

impl State {
    pub fn offer(&self) -> Option<&Offer> {
        match self {
            State::Ready(o) | State::Getting(o, _) | State::Installing(o) | State::GetFailed(o) => Some(o),
            _ => None,
        }
    }
    pub fn busy(&self) -> bool {
        matches!(self, State::Checking | State::Getting(..) | State::Installing(_))
    }
}

fn parse(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// `a` is a newer version than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    let (mut x, mut y) = (parse(a), parse(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x > y
}

/// RDM's entry of the list when it is newer than `current`.
pub fn offer_from(list: &[u8], current: &str, http: bool) -> Result<Option<Offer>, String> {
    let v: serde_json::Value = serde_json::from_slice(list).map_err(|_| "the update list is not readable".to_string())?;
    let e = &v["rdm"];
    let text = |k: &str| e[k].as_str().unwrap_or("").to_string();
    let o = Offer {
        version: text("version"),
        url: text("url"),
        size: e["size"].as_u64().unwrap_or(0),
        sha256: text("sha256").to_ascii_lowercase(),
        notes: e["notes"].as_array().map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).take(6).collect()).unwrap_or_default(),
    };
    let safe = o.url.starts_with("https://") || http && o.url.starts_with("http://127.0.0.1");
    let sum = Checksum::parse(&format!("sha256:{}", o.sha256)).is_some();
    Ok((safe && sum && newer(&o.version, current)).then_some(o))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub async fn check(engine: &Engine) -> Result<Option<Offer>, String> {
    let own = env("RDM_UPDATE_URL");
    let current = env("RDM_UPDATE_AS").unwrap_or_else(|| VERSION.to_string());
    let url = format!("{}?v={current}", own.as_deref().unwrap_or(LIST));
    let list = engine.fetch(&url, MAX_LIST, |_| {}).await?;
    offer_from(&list, &current, own.is_some())
}

/// Downloads the setup and checks it.
pub async fn download(engine: &Engine, o: &Offer, progress: impl Fn(f32) + Send) -> Result<PathBuf, String> {
    let total = o.size.max(1) as f32;
    let data = engine.fetch(&o.url, MAX_SETUP, |n| progress((n as f32 / total).min(1.0))).await?;
    if o.size > 0 && data.len() as u64 != o.size {
        return Err("the setup has another size".into());
    }
    // a folder of its own, so that no file beside the setup is loaded with it
    let dir = std::env::temp_dir().join(format!("rdm-update-{}-{}", std::process::id(), chrono::Utc::now().timestamp()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("RDM-Setup.exe");
    std::fs::write(&path, &data).map_err(|e| e.to_string())?;
    match compute_file_checksum(&path, ChecksumKind::Sha256) {
        Ok(s) if s.eq_ignore_ascii_case(&o.sha256) => Ok(path),
        _ => {
            let _ = std::fs::remove_dir_all(&dir);
            Err("the setup does not match its checksum".into())
        }
    }
}

/// The setup closes this app, replaces it and starts it again.
pub fn install(setup: &Path) -> Result<(), String> {
    std::process::Command::new(setup).args(["/S", "/UPDATE"]).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// The setups of earlier updates are not needed any more.
pub fn clean() {
    let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().starts_with("rdm-update-") {
            let _ = std::fs::remove_file(e.path().join("RDM-Setup.exe"));
            let _ = std::fs::remove_dir(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("1.0.10", "1.0.9") && newer("1.1", "1.0.99") && newer("v2.0.0", "1.9.9"));
        assert!(!newer("1.0.0", "1.0.0") && !newer("0.9.9", "1.0.0") && !newer("", "1.0.0"));
    }

    #[test]
    fn only_a_newer_version_with_a_safe_link_and_a_checksum_is_offered() {
        let sum = "ab".repeat(32);
        let list = |v: &str, u: &str, s: &str| format!(r#"{{"fm":{{"version":"9.0"}},"rdm":{{"version":"{v}","url":"{u}","size":5,"sha256":"{s}","notes":["One"]}}}}"#).into_bytes();
        let (url, own) = ("https://x.dev/a.exe", "http://127.0.0.1:9/a.exe");
        let o = offer_from(&list("1.1.0", url, &sum), "1.0.0", false).unwrap().unwrap();
        assert_eq!((o.version.as_str(), o.size, o.notes.len()), ("1.1.0", 5, 1));
        assert_eq!(offer_from(&list("1.0.0", url, &sum), "1.0.0", false).unwrap(), None);
        assert_eq!(offer_from(&list("1.1.0", url, ""), "1.0.0", false).unwrap(), None);
        assert_eq!(offer_from(&list("1.1.0", own, &sum), "1.0.0", false).unwrap(), None);
        assert!(offer_from(&list("1.1.0", own, &sum), "1.0.0", true).unwrap().is_some());
        assert_eq!(offer_from(b"{}", "1.0.0", false).unwrap(), None);
        assert!(offer_from(b"no list", "1.0.0", false).is_err());
    }

    /// A little web server: the list and a "setup".
    async fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut b = vec![0u8; 4096];
                let n = c.read(&mut b).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&b[..n]).to_string();
                let body = files.iter().find(|f| head.starts_with(&format!("GET {}", f.0))).map(|f| f.1.clone());
                let (code, body) = body.map(|b| ("200 OK", b)).unwrap_or(("404 Not Found", vec![]));
                let _ = c.write_all(format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                let _ = c.write_all(&body).await;
            }
        });
        at
    }

    #[test]
    fn a_setup_is_kept_only_when_it_matches_the_list() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            let data = std::env::temp_dir().join(format!("rdm-uptest-{}", std::process::id()));
            let engine = Engine::start(&data).unwrap();
            let at = serve(vec![("/setup.exe", b"abc".to_vec())]).await;
            // SHA-256 of "abc"
            let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
            let o = Offer { version: "9.0.0".into(), url: format!("{at}/setup.exe"), size: 3, sha256: good.into(), notes: vec![] };
            let p = download(&engine, &o, |_| {}).await.unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), b"abc");
            std::fs::remove_dir_all(p.parent().unwrap()).unwrap();
            assert!(download(&engine, &Offer { sha256: "00".repeat(32), ..o.clone() }, |_| {}).await.is_err());
            assert!(download(&engine, &Offer { size: 4, ..o.clone() }, |_| {}).await.is_err());
            assert!(download(&engine, &Offer { url: format!("{at}/none.exe"), ..o }, |_| {}).await.is_err());
            engine.shutdown().await;
            let _ = std::fs::remove_dir_all(&data);
        });
    }
}
