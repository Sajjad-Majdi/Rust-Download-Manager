//! `rdm`: drive the RDM engine from a terminal.
//!
//!     rdm get <url> [-o DIR] [-n NAME] [-c CONNECTIONS] [-l LIMIT] [-k CHECKSUM] [-p PROXY]
//!     rdm list
//!     rdm resume <id>
//!
//! Ctrl+C pauses and saves; `rdm resume <id>` continues later.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use rdm_core::{AddRequest, DownloadId, DownloadInfo, Engine, ProxyConfig, Status, default_data_dir};

const USAGE: &str = "\
rdm - Rust Download Manager (command line)

usage:
  rdm get <url> [options]   download a file
  rdm list                  show saved downloads
  rdm resume <id>           continue a paused download

options for get:
  -o, --dir DIR             save into DIR
  -n, --name NAME           save as NAME
  -c, --connections N       connections (default 8)
  -l, --limit SPEED         speed limit, e.g. 500K or 2M (bytes/s)
  -k, --checksum SUM        check the file, e.g. sha256:9f86d0...
  -p, --proxy URL           http://.., socks5://.., none or system

env: RDM_DATA sets the data folder";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let code = rt.block_on(run(args));
    std::process::exit(code);
}

async fn run(args: Vec<String>) -> i32 {
    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{USAGE}");
        return 2;
    };
    let data = std::env::var_os("RDM_DATA").map(PathBuf::from).unwrap_or_else(default_data_dir);
    let engine = match Engine::start(&data) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("can't open {}: {e}", data.display());
            return 1;
        }
    };
    let code = match cmd {
        "get" => get(&engine, &args[1..]).await,
        "list" | "ls" => {
            list(&engine);
            0
        }
        "resume" => match args.get(1).and_then(|s| s.parse().ok()) {
            Some(id) => {
                let id = DownloadId(id);
                match engine.resume(id) {
                    Ok(()) => follow(&engine, id).await,
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                }
            }
            None => {
                eprintln!("usage: rdm resume <id>");
                2
            }
        },
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            0
        }
        other => {
            eprintln!("unknown command {other:?}\n\n{USAGE}");
            2
        }
    };
    engine.shutdown().await;
    code
}

async fn get(engine: &Engine, args: &[String]) -> i32 {
    let mut req = AddRequest::default();
    let mut it = args.iter();
    let mut settings = engine.settings();
    let mut settings_changed = false;
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().unwrap_or_default();
        match a.as_str() {
            "-o" | "--dir" => req.dir = Some(PathBuf::from(val())),
            "-n" | "--name" => req.file_name = Some(val()),
            "-c" | "--connections" => req.connections = val().parse().ok(),
            "-l" | "--limit" => req.speed_limit = parse_size(&val()),
            "-k" | "--checksum" => req.checksum = Some(val()),
            "-p" | "--proxy" => {
                let v = val();
                settings.proxy = match v.as_str() {
                    "none" => ProxyConfig::None,
                    "system" => ProxyConfig::System,
                    u if u.starts_with("socks") => ProxyConfig::Socks5 { url: u.into() },
                    u => ProxyConfig::Http { url: u.into() },
                };
                settings_changed = true;
            }
            url if req.url.is_empty() && !url.starts_with('-') => req.url = url.to_string(),
            other => {
                eprintln!("unknown option {other:?}");
                return 2;
            }
        }
    }
    if req.url.is_empty() {
        eprintln!("usage: rdm get <url> [options]");
        return 2;
    }
    if settings_changed {
        if let Err(e) = engine.update_settings(settings) {
            eprintln!("{e}");
            return 1;
        }
    }
    match engine.add(req) {
        Ok(id) => follow(engine, id).await,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Shows progress until the download ends or Ctrl+C.
async fn follow(engine: &Engine, id: DownloadId) -> i32 {
    let mut ctrl_c = std::pin::pin!(tokio::signal::ctrl_c());
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = &mut ctrl_c => {
                let _ = engine.pause(id);
                println!("\npaused. continue with: rdm resume {}", id.0);
                return 130;
            }
            _ = tick.tick() => {}
        }
        let Some(info) = engine.get(id) else { return 1 };
        draw(&info);
        match info.status {
            Status::Completed => {
                println!();
                if let Some(p) = &info.path {
                    println!("saved {}", p.display());
                }
                match info.checksum_ok {
                    Some(true) => println!("checksum OK"),
                    Some(false) => {
                        println!("{}", info.error.unwrap_or_default());
                        return 3;
                    }
                    None => {}
                }
                return 0;
            }
            Status::Failed => {
                println!("\nfailed: {}", info.error.unwrap_or_default());
                return 1;
            }
            _ => {}
        }
    }
}

fn draw(i: &DownloadInfo) {
    const W: usize = 28;
    let frac = i.progress().unwrap_or(0.0).clamp(0.0, 1.0);
    let filled = (frac * W as f64).round() as usize;
    let bar: String = "█".repeat(filled) + &"░".repeat(W - filled);
    let pct = i.total.map(|_| format!("{:5.1}%", frac * 100.0)).unwrap_or_else(|| "  ?  ".into());
    let size = match i.total {
        Some(t) => format!("{} / {}", human(i.downloaded as f64), human(t as f64)),
        None => human(i.downloaded as f64),
    };
    let eta = i.eta.map(|s| format!("{}:{:02}", s / 60, s % 60)).unwrap_or_else(|| "-:--".into());
    let state = match i.status {
        Status::Queued => "waiting",
        Status::Running => "",
        Status::Paused => "paused",
        Status::Verifying => "checking",
        Status::Completed => "done",
        Status::Failed => "failed",
    };
    print!(
        "\r{bar} {pct}  {size}  {}/s  {} conn  {eta}  {} {state}\x1b[K",
        human(i.speed),
        i.connections,
        i.file_name.as_deref().unwrap_or("…"),
    );
    let _ = std::io::stdout().flush();
}

fn list(engine: &Engine) {
    let items = engine.list();
    if items.is_empty() {
        println!("no downloads");
    }
    for i in items {
        let size = i.total.map(|t| human(t as f64)).unwrap_or_else(|| "?".into());
        let pct = i.progress().map(|p| format!("{:.0}%", p * 100.0)).unwrap_or_default();
        println!(
            "{:>4}  {:<10} {:>5} {:>10}  {}",
            i.id.0,
            format!("{:?}", i.status).to_lowercase(),
            pct,
            size,
            i.file_name.as_deref().unwrap_or(&i.url)
        );
    }
}

fn human(b: f64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b;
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
    num.trim().parse::<f64>().ok().map(|n| (n * mul) as u64)
}
