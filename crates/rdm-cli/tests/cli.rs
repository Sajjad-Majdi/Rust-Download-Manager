//! The command line against a real engine: the first command starts RDM
//! hidden (the app when a workspace build put it next to the CLI, else a
//! windowless `rdm daemon`), then add, wait,
//! list, info, the JSON shape and the exit codes. Each run has its own pipe
//! name and data folder, so it never touches a real RDM.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

struct Rdm {
    pipe: String,
    data: PathBuf,
}

impl Rdm {
    fn run(&self, args: &[&str]) -> (i32, Value) {
        let out = Command::new(env!("CARGO_BIN_EXE_rdm"))
            .args(args)
            .arg("--json")
            .env("RDM_PIPE", &self.pipe)
            .env("RDM_DATA", &self.data)
            // when the RDM app sits next to the CLI (a workspace build), it starts with no tray icon or
            // notifications on the tester's screen and never reads the clipboard
            .env("RDM_NO_TRAY", "1")
            .env("RDM_TEST_NO_CLIPBOARD", "1")
            .output()
            .expect("rdm runs");
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let v = serde_json::from_str(text.trim()).unwrap_or_else(|_| panic!("not JSON: {text:?} {:?}", out.stderr));
        (out.status.code().unwrap_or(-1), v)
    }
}

impl Drop for Rdm {
    fn drop(&mut self) {
        let _ = Command::new(env!("CARGO_BIN_EXE_rdm"))
            .args(["quit", "--json"])
            .env("RDM_PIPE", &self.pipe)
            .env("RDM_DATA", &self.data)
            .env("RDM_NO_TRAY", "1")
            .output();
    }
}

/// A one-file HTTP server on a thread (no ranges; enough for the CLI test).
fn serve(body: Vec<u8>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let body = body.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let mut req = vec![];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            });
        }
    });
    format!("http://{addr}")
}

fn rdm(name: &str) -> (Rdm, PathBuf) {
    let root = std::env::temp_dir().join(format!("rdm-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let r = Rdm { pipe: format!("rdm-test-{name}-{}", std::process::id()), data: root.join("data") };
    (r, root)
}

#[test]
fn agent_adds_waits_and_lists() {
    let (rdm, root) = rdm("flow");
    let body: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let base = serve(body.clone());

    // Nothing runs yet, and ping never starts RDM.
    let (code, v) = rdm.run(&["ping"]);
    assert_eq!(code, 5, "{v}");
    assert_eq!(v["reason"], "not_running");

    // The first real command starts a hidden daemon.
    let dl = root.join("dl");
    let set = serde_json::json!({ "download_dir": dl, "proxy": { "kind": "none" } }).to_string();
    let (code, v) = rdm.run(&["settings", "--set", &set]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["download_dir"], serde_json::json!(dl));

    let (code, v) = rdm.run(&["add", &format!("{base}/report.bin"), "--by", "tester"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"], "taken");
    let id = v["ids"][0].as_u64().expect("an id");

    let (code, v) = rdm.run(&["wait", &id.to_string(), "--timeout", "30"]);
    assert_eq!(code, 0, "{v}");
    let rec = &v["data"][0];
    assert_eq!(rec["state"], "done", "{rec}");
    let path = rec["path"].as_str().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);

    // Stable record shape for agents.
    for key in ["id", "url", "file_name", "path", "state", "status", "total", "downloaded", "speed", "error", "error_kind", "retry", "source", "added_at"] {
        assert!(rec.get(key).is_some(), "record has no {key}: {rec}");
    }
    assert_eq!(rec["source"]["kind"], "agent");
    assert_eq!(rec["source"]["by"], "tester");

    let (code, v) = rdm.run(&["list", "--by", "tester"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"].as_array().map(Vec::len), Some(1));
    let (_, v) = rdm.run(&["list", "--state", "failed"]);
    assert_eq!(v["data"].as_array().map(Vec::len), Some(0));

    // Exit codes.
    let (code, v) = rdm.run(&["info", "999999"]);
    assert_eq!(code, 3, "{v}");
    let (code, _) = rdm.run(&["frobnicate"]);
    assert_eq!(code, 2);
    let (code, v) = rdm.run(&["add", "ftp://x/y"]);
    assert_eq!(code, 6, "{v}");

    // Quit stops the daemon; then nothing answers.
    let (code, _) = rdm.run(&["quit"]);
    assert_eq!(code, 0);
    std::thread::sleep(std::time::Duration::from_millis(800));
    let (code, _) = rdm.run(&["ping"]);
    assert_eq!(code, 5);
}

#[test]
fn wait_times_out_with_its_own_code() {
    let (rdm, root) = rdm("timeout");
    let dl = root.join("dl");
    let set = serde_json::json!({ "download_dir": dl, "proxy": { "kind": "none" } }).to_string();
    assert_eq!(rdm.run(&["settings", "--set", &set]).0, 0);
    // Added paused: it never finishes.
    let (code, v) = rdm.run(&["add", "http://127.0.0.1:9/never.bin", "--paused"]);
    assert_eq!(code, 0, "{v}");
    let id = v["ids"][0].as_u64().unwrap().to_string();
    let (code, v) = rdm.run(&["wait", &id, "--timeout", "1"]);
    assert_eq!(code, 4, "{v}");
    assert_eq!(v["reason"], "timeout");
    let (code, _) = rdm.run(&["remove", &id]);
    assert_eq!(code, 0);
}
