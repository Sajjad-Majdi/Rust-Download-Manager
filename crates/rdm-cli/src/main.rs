//! `rdm`: RDM from a terminal, for people, scripts and AI agents.
//!
//! The command line never runs its own engine: it talks to the one engine in
//! the RDM app over the local pipe, so everything it adds shows in the app.
//! When the app is not running it is started hidden in the tray (or, when
//! the app is not installed, a windowless `rdm daemon`).

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rdm_ipc::{Action, AddOptions, Item, ListFilter, QueueAction, Reply, Request, reason};
use serde_json::{Value, json};

const USAGE: &str = "\
rdm - Rust Download Manager (command line). Talks to the RDM app; starts it
hidden when needed. Add --json to any command for one JSON reply on stdout.

  rdm add <url>... [options]      download links (prints the new ids)
      -o, --dir DIR                 save into DIR
      -n, --name NAME               save as NAME (one link)
      -c, --connections N           at most N connections
      -l, --limit SPEED             speed limit, e.g. 500K or 2M (bytes/s)
      -k, --checksum SUM            check the file, e.g. sha256:9f86d0...
      -H, --header 'Name: value'    request header (cookie, authorization, ...)
      -r, --referrer URL            page the link came from
          --later | --paused        waits for the start of its queue / add paused
          --queue NAME              put into queue NAME (creates it when missing);
                                    'Main queue' is the one links go to anyway
          --by NAME                 who adds it (an agent name); shown in RDM
          --wait [--timeout SECS]   wait until done or failed
  rdm probe <url>                 name, size and resume support, no download
  rdm list [--state S]... [--search TEXT] [--by NAME] [--queue NAME]
                                  states: queued later downloading retrying
                                  paused verifying done failed
  rdm info <id>                   one download
  rdm pause|resume|start|retry|later <id>...
  rdm move <id>... --queue NAME|none   move downloads to a queue (none = the main one, started)
  rdm remove <id>... [--delete-file]   the file goes to the Recycle Bin
  rdm queue                       list queues
  rdm queue add NAME              create a named queue
  rdm queue start|stop|remove NAME   start, stop or remove a queue
  rdm queue set NAME JSON         update a queue (name, schedule, end_action, max_active, speed_limit)
  rdm set-url <id> <url>          new link for an expired one (keeps the data)
  rdm limit <SPEED|0> [--id ID]   speed limit for all (or one) downloads
  rdm schedule [--set JSON]       read or change the main queue's schedule
  rdm settings [--set JSON]       read or change settings (only the given keys)
  rdm wait [<id>...] [--timeout SECS]  block until done or failed
  rdm watch [<id>...]             one JSON event per line until Ctrl+C
  rdm ping | rdm quit | rdm version

exit codes: 0 ok, 1 a download failed or an error, 2 bad command line,
3 no such download, 4 timed out, 5 RDM unreachable, 6 refused (declined or
invalid request)
env: RDM_PIPE (pipe name), RDM_DATA (data folder for `rdm daemon`)";

const EXIT_FAILED: i32 = 1;
const EXIT_USAGE: i32 = 2;
const EXIT_NOT_FOUND: i32 = 3;
const EXIT_TIMEOUT: i32 = 4;
const EXIT_UNREACHABLE: i32 = 5;
const EXIT_REFUSED: i32 = 6;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = if args.first().map(String::as_str) == Some("daemon") { daemon() } else { run(args) };
    std::process::exit(code);
}

struct Out {
    json: bool,
}

impl Out {
    /// Prints a reply and returns its exit code.
    fn reply(&self, r: &Reply, human: impl FnOnce(&Reply)) -> i32 {
        let code = exit_code(r);
        if self.json {
            println!("{}", serde_json::to_string(r).unwrap_or_default());
        } else if code == 0 {
            human(r);
        } else {
            eprintln!("rdm: {}", r.error.clone().or_else(|| r.reason.clone()).unwrap_or_else(|| "failed".into()));
        }
        code
    }

    fn fail(&self, code: i32, reason: &str, msg: &str) -> i32 {
        if self.json {
            println!("{}", serde_json::to_string(&Reply::failed(reason, msg)).unwrap_or_default());
        } else {
            eprintln!("rdm: {msg}");
        }
        code
    }
}

fn exit_code(r: &Reply) -> i32 {
    if r.ok {
        return 0;
    }
    match r.reason.as_deref() {
        Some(reason::NOT_FOUND) => EXIT_NOT_FOUND,
        Some(reason::TIMEOUT) => EXIT_TIMEOUT,
        Some(reason::NOT_RUNNING) | Some(reason::CLOSING) => EXIT_UNREACHABLE,
        Some(reason::INVALID) | Some(reason::PROTOCOL) | Some(reason::USER) | Some(reason::CANCELLED) | Some(reason::UNSUPPORTED)
        | Some(reason::DISABLED) | Some(reason::BUSY) => EXIT_REFUSED,
        _ => EXIT_FAILED,
    }
}

fn run(args: Vec<String>) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let out = Out { json };
    let mut args: Vec<String> = args.into_iter().filter(|a| a != "--json").collect();
    if args.is_empty() {
        println!("{USAGE}");
        return EXIT_USAGE;
    }
    let cmd = args.remove(0);
    if matches!(cmd.as_str(), "version" | "--version" | "-V") {
        let v = env!("CARGO_PKG_VERSION");
        if json {
            println!("{}", serde_json::json!({ "ok": true, "version": v }));
        } else {
            println!("rdm {v}");
        }
        return 0;
    }
    let parsed = match parse(&cmd, &args) {
        Ok(p) => p,
        Err(Some(msg)) => return out.fail(EXIT_USAGE, reason::INVALID, &format!("{msg}\n\n{USAGE}")),
        Err(None) => {
            println!("{USAGE}");
            return 0;
        }
    };
    match parsed {
        Cmd::Watch(req) => watch(&out, &req),
        Cmd::Call { req, start, then_wait } => {
            let reply = match call(&req, start) {
                Ok(r) => r,
                Err(e) => return unreachable(&out, &e),
            };
            if let Some(timeout) = then_wait {
                if !reply.ok {
                    return out.reply(&reply, |_| {});
                }
                if !json {
                    eprintln!("added {}", ids_text(&reply.ids));
                }
                let w = Request::Wait { ids: reply.ids.clone(), timeout_ms: timeout };
                return match call(&w, false) {
                    Ok(mut r) => {
                        // the new ids too, as without --wait
                        r.ids = reply.ids;
                        out.reply(&r, print_records)
                    }
                    Err(e) => unreachable(&out, &e),
                };
            }
            out.reply(&reply, |r| human(&cmd, r))
        }
    }
}

fn unreachable(out: &Out, e: &std::io::Error) -> i32 {
    let code = if e.kind() == std::io::ErrorKind::TimedOut { EXIT_TIMEOUT } else { EXIT_UNREACHABLE };
    let why = if code == EXIT_TIMEOUT { reason::TIMEOUT } else { reason::NOT_RUNNING };
    out.fail(code, why, &format!("RDM did not answer: {e}"))
}

enum Cmd {
    Call { req: Request, start: bool, then_wait: Option<Option<u64>> },
    Watch(Request),
}

/// `Err(None)`: help was asked for.
fn parse(cmd: &str, args: &[String]) -> Result<Cmd, Option<String>> {
    let mut it = args.iter().peekable();
    let mut pos: Vec<String> = vec![];
    let mut opts = AddOptions::default();
    let mut item = Item::default();
    let mut by = None;
    let mut wait = false;
    let mut timeout = None;
    let mut states = vec![];
    let mut search = None;
    let mut delete_file = false;
    let mut set = None;
    let mut id_opt = None;
    let mut queue_opt = None;
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or_else(|| Some(format!("{name} needs a value")));
        match a.as_str() {
            "-h" | "--help" => return Err(None),
            "-o" | "--dir" => opts.folder = Some(val(a)?),
            "-n" | "--name" => item.file_name = Some(val(a)?),
            "-c" | "--connections" => opts.connections = Some(val(a)?.parse().map_err(|_| Some("bad number".to_string()))?),
            "-l" | "--limit" => opts.limit = Some(parse_size(&val(a)?).ok_or(Some("bad speed".to_string()))?),
            "-k" | "--checksum" => opts.checksum = Some(val(a)?),
            "-H" | "--header" => {
                let h = val(a)?;
                let (k, v) = h.split_once(':').ok_or(Some(format!("bad header {h:?}")))?;
                item.headers.push((k.trim().to_string(), v.trim().to_string()));
            }
            "--cookie" => item.headers.push(("Cookie".into(), val(a)?)),
            "-r" | "--referrer" => item.referrer = Some(val(a)?),
            "--later" => opts.later = true,
            "--paused" => opts.paused = true,
            "--queue" => queue_opt = Some(val(a)?),
            "--by" => by = Some(val(a)?),
            "--wait" => wait = true,
            "--timeout" => {
                let s: f64 = val(a)?.parse().map_err(|_| Some("bad timeout".to_string()))?;
                if !s.is_finite() || s < 0.0 {
                    return Err(Some("bad timeout".to_string()));
                }
                timeout = Some((s * 1000.0) as u64);
            }
            "--state" => states.push(val(a)?),
            "--search" => search = Some(val(a)?),
            "--delete-file" => delete_file = true,
            "--set" => {
                let raw = val(a)?;
                set = Some(serde_json::from_str::<Value>(&raw).map_err(|e| Some(format!("--set is not JSON: {e}")))?);
            }
            "--id" => id_opt = Some(val(a)?.parse::<u64>().map_err(|_| Some("bad id".to_string()))?),
            s if s.starts_with('-') && s.len() > 1 => return Err(Some(format!("unknown option {s}"))),
            s => pos.push(s.to_string()),
        }
    }
    let ids = |pos: &[String]| -> Result<Vec<u64>, Option<String>> {
        pos.iter().map(|p| p.parse::<u64>().map_err(|_| Some(format!("not an id: {p}")))).collect()
    };
    let call = |req: Request| Ok(Cmd::Call { req, start: true, then_wait: None });
    let control = |action: Action, pos: &[String], delete_file: bool, queue: Option<String>| -> Result<Cmd, Option<String>> {
        let ids = ids(pos)?;
        if ids.is_empty() {
            return Err(Some("give at least one id".into()));
        }
        Ok(Cmd::Call {
            req: Request::Control { ids, action, delete_file, recycle: true, queue },
            start: true,
            then_wait: None,
        })
    };
    match cmd {
        "help" | "-h" | "--help" => Err(None),
        "add" | "get" => {
            if pos.is_empty() {
                return Err(Some("give at least one link".into()));
            }
            if pos.len() > 1 && item.file_name.is_some() {
                return Err(Some("--name works with one link".into()));
            }
            opts.queue = queue_opt;
            let items = pos.into_iter().map(|url| Item { url, ..item.clone() }).collect();
            let req = Request::Add { items, ask: false, options: opts, source: rdm_ipc::Source::Cli, by };
            Ok(Cmd::Call { req, start: true, then_wait: wait.then_some(timeout) })
        }
        "probe" => match pos.as_slice() {
            [url] => call(Request::Probe { item: Item { url: url.clone(), ..item } }),
            _ => Err(Some("usage: rdm probe <url>".into())),
        },
        "list" | "ls" | "status" => call(Request::List { filter: ListFilter { states, ids: ids(&pos)?, search, source: None, by, queue: queue_opt } }),
        "info" => match ids(&pos)?.as_slice() {
            [id] => call(Request::Info { id: *id }),
            _ => Err(Some("usage: rdm info <id>".into())),
        },
        "pause" => control(Action::Pause, &pos, false, None),
        "resume" => control(Action::Resume, &pos, false, None),
        "start" | "start-now" => control(Action::StartNow, &pos, false, None),
        "retry" => control(Action::Retry, &pos, false, None),
        "later" => control(Action::Later, &pos, false, None),
        "move" => {
            let Some(q) = queue_opt else {
                return Err(Some("usage: rdm move <id>... --queue NAME|none".into()));
            };
            let target = if q.trim().eq_ignore_ascii_case("none") { None } else { Some(q) };
            control(Action::Move, &pos, false, target)
        }
        "remove" | "rm" => control(Action::Remove, &pos, delete_file, None),
        "queue" | "queues" => match pos.as_slice() {
            [] | [..] if pos.is_empty() || (pos.len() == 1 && pos[0] == "list") => {
                call(Request::Queues { action: QueueAction::List, queue: None, set: None })
            }
            [sub, name] if sub == "add" => {
                call(Request::Queues { action: QueueAction::Add, queue: Some(name.clone()), set: None })
            }
            [sub, name] if sub == "start" => {
                call(Request::Queues { action: QueueAction::Start, queue: Some(name.clone()), set: None })
            }
            [sub, name] if sub == "stop" => {
                call(Request::Queues { action: QueueAction::Stop, queue: Some(name.clone()), set: None })
            }
            [sub, name] if sub == "remove" || sub == "rm" => {
                call(Request::Queues { action: QueueAction::Remove, queue: Some(name.clone()), set: None })
            }
            [sub, name, raw] if sub == "set" => {
                let val = serde_json::from_str::<Value>(raw)
                    .map_err(|e| Some(format!("queue set JSON is invalid: {e}")))?;
                call(Request::Queues { action: QueueAction::Set, queue: Some(name.clone()), set: Some(val) })
            }
            [sub, name] if sub == "set" && set.is_some() => {
                call(Request::Queues { action: QueueAction::Set, queue: Some(name.clone()), set })
            }
            _ => Err(Some(
                "usage: rdm queue [list | add NAME | start|stop|remove NAME | set NAME JSON]".into(),
            )),
        },
        "set-url" => match pos.as_slice() {
            [id, url] => {
                let id = id.parse().map_err(|_| Some(format!("not an id: {id}")))?;
                call(Request::SetUrl { id, item: Item { url: url.clone(), ..item } })
            }
            _ => Err(Some("usage: rdm set-url <id> <url>".into())),
        },
        "limit" => match pos.as_slice() {
            [speed] => {
                let bps = parse_size(speed).ok_or(Some("bad speed".to_string()))?;
                call(Request::Limit { id: id_opt, bytes_per_sec: (bps > 0).then_some(bps) })
            }
            _ => Err(Some("usage: rdm limit <SPEED|0> [--id ID]".into())),
        },
        "schedule" => call(Request::Schedule { set }),
        "settings" => call(Request::Settings { set }),
        "wait" => Ok(Cmd::Call { req: Request::Wait { ids: ids(&pos)?, timeout_ms: timeout }, start: false, then_wait: None }),
        "watch" => Ok(Cmd::Watch(Request::Watch { ids: ids(&pos)? })),
        "ping" => Ok(Cmd::Call { req: Request::Ping, start: false, then_wait: None }),
        "quit" => Ok(Cmd::Call { req: Request::Quit, start: false, then_wait: None }),
        other => Err(Some(format!("unknown command {other:?}"))),
    }
}

/// Sends a request; when nothing listens and `start`, starts RDM hidden first
/// (serialized across concurrent callers via `with_start_lock`).
fn call(req: &Request, start: bool) -> std::io::Result<Reply> {
    let ep = rdm_ipc::endpoint();
    match rdm_ipc::call_at(&ep, req) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && start => {}
        other => return other,
    }
    rdm_ipc::with_start_lock(&ep, || -> std::io::Result<()> {
        if rdm_ipc::is_listening(&ep) {
            return Ok(());
        }
        start_rdm()?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(120));
            if rdm_ipc::is_listening(&ep) {
                return Ok(());
            }
        }
        Ok(())
    })?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match rdm_ipc::call_at(&ep, req) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(120));
            }
            other => return other,
        }
    }
}

/// The app next to this exe, hidden in the tray; else a windowless daemon.
fn start_rdm() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let me = std::fs::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
    // The installer puts this tool in `<RDM folder>\cli`; look there and next to it.
    // On Windows "RDM.exe" and "rdm.exe" are the same name: never start ourselves.
    let dir = exe.parent().unwrap_or(Path::new("."));
    let dirs = [Some(dir), dir.parent()];
    let names: &[&str] = if cfg!(windows) { &["RDM.exe", "rdm-app.exe"] } else { &["rdm-app", "RDM"] };
    let app = dirs
        .into_iter()
        .flatten()
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| p.exists() && std::fs::canonicalize(p).map(|c| c != me).unwrap_or(false));
    if let Some(app) = app {
        return rdm_ipc::start_hidden(&app);
    }
    use std::process::{Command, Stdio};
    // The daemon outlives this command: it must not keep our stdout/stderr
    // open, or a caller reading our output (an agent, a script) never sees
    // its end. So our own handles are not passed on.
    keep_handles_private();
    let mut cmd = Command::new(&exe);
    cmd.arg("daemon").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // No console window at all; DETACHED_PROCESS would end the daemon.
        let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        cmd.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        if cmd.spawn().is_ok() {
            return Ok(());
        }
        cmd.creation_flags(flags);
    }
    cmd.spawn().map(|_| ())
}

#[cfg(windows)]
fn keep_handles_private() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain calls on our own standard handles.
        unsafe {
            let h = GetStdHandle(which);
            if !h.is_null() && h as isize != -1 {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(not(windows))]
fn keep_handles_private() {}

fn watch(out: &Out, req: &Request) -> i32 {
    let ep = rdm_ipc::endpoint();
    if let Err(e) = call(&Request::Ping, true) {
        return unreachable(out, &e);
    }
    let res = rdm_ipc::watch_at(&ep, req, |r| {
        println!("{}", serde_json::to_string(&r).unwrap_or_default());
        true
    });
    match res {
        Ok(()) => 0,
        Err(e) => unreachable(out, &e),
    }
}

/// Short text for people.
fn human(cmd: &str, r: &Reply) {
    match cmd {
        "add" | "get" => println!("added {}", ids_text(&r.ids)),
        "list" | "ls" | "status" | "info" => print_records(r),
        "queue" | "queues" => print_queues(r),
        "wait" => print_records(r),
        "ping" => println!("RDM {} is running", r.version.as_deref().unwrap_or("?")),
        _ => match &r.data {
            Some(d) => println!("{}", serde_json::to_string_pretty(d).unwrap_or_default()),
            None => println!("ok"),
        },
    }
}

fn print_queues(r: &Reply) {
    let list = match &r.data {
        Some(Value::Array(a)) => a.clone(),
        Some(v @ Value::Object(_)) => vec![v.clone()],
        _ => {
            println!("ok");
            return;
        }
    };
    for qs in list {
        let q = &qs["queue"];
        let id = q["id"].as_u64().unwrap_or(0);
        let raw_name = q["name"].as_str().unwrap_or("");
        let name = if raw_name.is_empty() { "Main queue" } else { raw_name };
        let running = if qs["running"].as_bool().unwrap_or(false) { "running" } else { "stopped" };
        let max_active = q["max_active"].as_u64().unwrap_or(1);
        let end = q["end_action"].as_str().unwrap_or("nothing");
        let sched_on = q["schedule"]["enabled"].as_bool().unwrap_or(false);
        println!("{id:>3}  {name:<20} {running:<8} max={max_active:<2} end={end:<8} sched={}", if sched_on { "on" } else { "off" });
    }
}

fn ids_text(ids: &[u64]) -> String {
    ids.iter().map(u64::to_string).collect::<Vec<_>>().join(" ")
}

fn print_records(r: &Reply) {
    let list = match &r.data {
        Some(Value::Array(a)) => a.clone(),
        Some(v @ Value::Object(_)) => vec![v.clone()],
        _ => vec![],
    };
    if list.is_empty() {
        println!("no downloads");
    }
    let tty = std::io::stdout().is_terminal();
    for d in list {
        let total = d["total"].as_u64();
        let got = d["downloaded"].as_u64().unwrap_or(0);
        let pct = total.map(|t| if t == 0 { 100.0 } else { got as f64 * 100.0 / t as f64 });
        let name = d["file_name"].as_str().or(d["url"].as_str()).unwrap_or("?");
        let extra = match d["state"].as_str() {
            Some("failed") | Some("retrying") => format!("  {}", d["error"].as_str().unwrap_or("")),
            Some("done") => format!("  {}", d["path"].as_str().unwrap_or("")),
            _ => String::new(),
        };
        let line = format!(
            "{:>5}  {:<11} {:>6} {:>10}  {:<12}  {}{}",
            d["id"].as_u64().unwrap_or(0),
            d["state"].as_str().unwrap_or("?"),
            pct.map(|p| format!("{p:.0}%")).unwrap_or_default(),
            total.map(human_size).unwrap_or_else(|| "?".into()),
            d["queue_name"].as_str().unwrap_or(""),
            name,
            extra
        );
        // No colour or cursor tricks: plain lines, also on a terminal.
        let _ = tty;
        println!("{line}");
    }
}

fn human_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < U.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{v:.0} {}", U[u]) } else { format!("{v:.1} {}", U[u]) }
}

fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mul) = match s.chars().last()?.to_ascii_uppercase() {
        'K' => (&s[..s.len() - 1], 1024.0),
        'M' => (&s[..s.len() - 1], 1024.0 * 1024.0),
        'G' => (&s[..s.len() - 1], 1024.0 * 1024.0 * 1024.0),
        _ => (s, 1.0),
    };
    num.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).map(|n| (n * mul) as u64)
}

/// `rdm daemon`: the engine and the pipe with no window, for machines
/// without the RDM app. Started by the command line when needed. The app
/// asks it to quit when the app starts.
fn daemon() -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(_) => return EXIT_FAILED,
    };
    rt.block_on(async {
        let data: PathBuf = std::env::var_os("RDM_DATA").map(PathBuf::from).unwrap_or_else(rdm_core::default_data_dir);
        let note = |line: &str| {
            let _ = std::fs::create_dir_all(&data);
            let _ = std::fs::write(data.join("daemon.log"), format!("{line}\n"));
        };
        let engine = match rdm_core::Engine::start(&data) {
            Ok(e) => e,
            Err(e) => {
                note(&format!("can't start the engine: {e}"));
                return if matches!(e, rdm_core::Error::Locked(_)) { EXIT_UNREACHABLE } else { EXIT_FAILED };
            }
        };
        let quit = std::sync::Arc::new(tokio::sync::Notify::new());
        struct Daemon(std::sync::Arc<tokio::sync::Notify>);
        impl rdm_control::Host for Daemon {
            fn quit(&self) {
                self.0.notify_one();
            }
        }
        let host: std::sync::Arc<dyn rdm_control::Host> = std::sync::Arc::new(Daemon(quit.clone()));
        let ep = rdm_ipc::endpoint();
        let code = tokio::select! {
            r = rdm_control::serve(engine.clone(), host, &ep) => match r {
                Ok(()) => 0,
                Err(e) => {
                    note(&format!("can't listen on {}: {e}", ep.display()));
                    EXIT_UNREACHABLE
                }
            },
            _ = quit.notified() => 0,
        };
        engine.shutdown().await;
        let _ = json!(null);
        code
    })
}
