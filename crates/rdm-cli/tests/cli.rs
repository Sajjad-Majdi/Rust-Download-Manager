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
            // the end action of a queue is written here, never done (it put the real laptop to sleep, 2026-12-23)
            .env("RDM_TEST_POWER_LOG", self.data.with_extension("power.log"))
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

#[test]
fn queues_cli_and_move_and_schedule_work() {
    let (rdm, root) = rdm("queues");
    let body: Vec<u8> = (0..120_000u32).map(|i| (i * 11 % 251) as u8).collect();
    let base = serve(body.clone());

    let dl = root.join("dl");
    let set = serde_json::json!({ "download_dir": dl, "proxy": { "kind": "none" } }).to_string();
    assert_eq!(rdm.run(&["settings", "--set", &set]).0, 0);

    // Initially only the default queue (id 1) exists.
    let (code, v) = rdm.run(&["queue"]);
    assert_eq!(code, 0, "{v}");
    let qs = v["data"].as_array().unwrap();
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0]["queue"]["id"], 1);
    assert_eq!(qs[0]["running"], false);

    // `rdm add --queue Night` creates missing queue "Night" and puts download in it.
    let (code, v) = rdm.run(&["add", &format!("{base}/n1.bin"), "--queue", "Night", "--later"]);
    assert_eq!(code, 0, "{v}");
    let id1 = v["ids"][0].as_u64().unwrap();

    // Listed download carries queue id and queue_name.
    let (code, v) = rdm.run(&["list"]);
    assert_eq!(code, 0, "{v}");
    let rec = &v["data"][0];
    assert_eq!(rec["id"], id1);
    assert_eq!(rec["state"], "later");
    assert_eq!(rec["queue"], 2);
    assert_eq!(rec["queue_name"], "Night");

    // `rdm queue add` + `rdm queue set` (partial keys).
    let (code, v) = rdm.run(&["queue", "add", "Movies"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["queue"]["name"], "Movies");
    let movies_id = v["data"]["queue"]["id"].as_u64().unwrap();

    let (code, v) = rdm.run(&["queue", "set", "Movies", r#"{"max_active":3,"end_action":"exit"}"#]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["queue"]["max_active"], 3);
    assert_eq!(v["data"]["queue"]["end_action"], "exit");
    assert_eq!(v["data"]["queue"]["name"], "Movies");

    // `rdm schedule` keeps working on queue 1.
    let (code, v) = rdm.run(&["schedule", "--set", r#"{"enabled":false,"start_minute":180}"#]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["start_minute"], 180);
    let (_, v) = rdm.run(&["queue"]);
    assert_eq!(v["data"][0]["queue"]["schedule"]["start_minute"], 180);

    // `rdm move <id> --queue Movies` moves download to Movies.
    let (code, v) = rdm.run(&["move", &id1.to_string(), "--queue", "Movies"]);
    assert_eq!(code, 0, "{v}");
    let (_, v) = rdm.run(&["info", &id1.to_string()]);
    assert_eq!(v["data"]["queue"], movies_id);
    assert_eq!(v["data"]["queue_name"], "Movies");

    // `rdm queue start Movies` runs it to completion.
    let (code, v) = rdm.run(&["queue", "start", "Movies"]);
    assert_eq!(code, 0, "{v}");
    let (code, v) = rdm.run(&["wait", &id1.to_string(), "--timeout", "20"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"][0]["state"], "done");

    // `rdm queue stop` & `rdm queue remove`.
    let (code, _) = rdm.run(&["queue", "stop", "Night"]);
    assert_eq!(code, 0);
    let (code, _) = rdm.run(&["queue", "remove", "Night"]);
    assert_eq!(code, 0);
    // Cannot remove default queue (id 1).
    let (code, _) = rdm.run(&["queue", "remove", "1"]);
    assert_eq!(code, 6);

    // `rdm move <id> --queue none` moves a waiting download to the main queue and starts it.
    let (code, v) = rdm.run(&["add", &format!("{base}/n2.bin"), "--queue", "Movies", "--later"]);
    assert_eq!(code, 0, "{v}");
    let id2 = v["ids"][0].as_u64().unwrap();
    let (code, v) = rdm.run(&["move", &id2.to_string(), "--queue", "none"]);
    assert_eq!(code, 0, "{v}");
    let (code, v) = rdm.run(&["wait", &id2.to_string(), "--timeout", "20"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"][0]["state"], "done");
    assert_eq!(v["data"][0]["queue"], 1);

    // The main queue goes by the name the app shows; no second one is made.
    let (code, v) = rdm.run(&["add", &format!("{base}/n3.bin"), "--queue", "main queue", "--wait", "--timeout", "20"]);
    assert_eq!(code, 0, "{v}");
    let id3 = v["ids"][0].as_u64().expect("the new id, also with --wait");
    assert_eq!((v["data"][0]["queue"].as_u64(), v["data"][0]["queue_name"].as_str()), (Some(1), Some("Main queue")));
    assert_eq!(rdm.run(&["queue", "add", "Main queue"]).0, 6);
    let (_, v) = rdm.run(&["list", "--queue", "Main queue"]);
    assert_eq!(v["data"].as_array().unwrap().iter().map(|d| d["id"].as_u64().unwrap()).collect::<Vec<_>>(), [id2, id3]);
    assert_eq!(rdm.run(&["list", "--queue", "nosuch"]).0, 3);
}
