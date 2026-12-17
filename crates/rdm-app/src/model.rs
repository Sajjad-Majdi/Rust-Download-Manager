//! What the list shows, worked out from the engine's records: the state of a row, its one right action, its status
//! line, the order of the Queue and the groups of the Finished page, search matches, links in pasted text and the
//! segment map. Pure functions: every rule here has a unit test.

use rdm_core::{DownloadId, DownloadInfo, ErrorKind, Lane, Schedule, SourceKind, Status};

use crate::fmt::{self, Lang};
use crate::i18n::{T, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowState {
    Running,
    Connecting,
    Retrying,
    Verifying,
    Waiting,
    Paused,
    Failed,
    Later,
    Done,
    Missing,
}

/// The one right action of a row (its main button, the rightmost control).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Main {
    Pause,
    Resume,
    StartNow,
    Retry,
    NewLink,
    Open,
    Again,
    /// Checking the file: a spinner, never a greyed-out button.
    Busy,
}

pub fn row_state(i: &DownloadInfo) -> RowState {
    match i.status {
        Status::Completed if i.file_missing => RowState::Missing,
        Status::Completed => RowState::Done,
        Status::Verifying => RowState::Verifying,
        Status::Running if i.retry.is_some_and(|r| r.whole) => RowState::Retrying,
        Status::Running if i.downloaded == 0 && i.speed < 1.0 => RowState::Connecting,
        Status::Running => RowState::Running,
        Status::Failed if i.retry.is_some() => RowState::Retrying,
        Status::Failed => RowState::Failed,
        Status::Paused => RowState::Paused,
        Status::Queued if i.lane == Lane::Later => RowState::Later,
        Status::Queued => RowState::Waiting,
    }
}

pub fn main_action(i: &DownloadInfo, s: RowState) -> Main {
    match s {
        RowState::Running | RowState::Connecting | RowState::Retrying => Main::Pause,
        RowState::Verifying => Main::Busy,
        RowState::Waiting | RowState::Later => Main::StartNow,
        RowState::Paused => Main::Resume,
        RowState::Failed if i.error_kind.is_some_and(|k| k.needs_new_link()) => Main::NewLink,
        RowState::Failed => Main::Retry,
        RowState::Done => Main::Open,
        RowState::Missing => Main::Again,
    }
}

pub fn finished(s: RowState) -> bool {
    matches!(s, RowState::Done | RowState::Missing)
}

/// The name shown for a download: its file name, else the last part of its link.
pub fn display_name(i: &DownloadInfo) -> String {
    if let Some(n) = i.file_name.as_deref().filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    name_from_url(&i.url)
}

pub fn name_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
    let decoded = percent_decode(last);
    if decoded.is_empty() || decoded.contains(':') { url.to_string() } else { decoded }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn fail_reason(k: Option<ErrorKind>, t: &T) -> &'static str {
    match k.unwrap_or_default() {
        ErrorKind::Network => t.why_network,
        ErrorKind::Server => t.why_server,
        ErrorKind::LinkExpired => t.why_expired,
        ErrorKind::NotFound => t.why_not_found,
        ErrorKind::Login => t.why_login,
        ErrorKind::Disk => t.why_disk,
        ErrorKind::DiskFull => t.why_disk_full,
        ErrorKind::FileChanged => t.why_changed,
        ErrorKind::Checksum => t.why_checksum,
        ErrorKind::WebPage => t.why_web_page,
        ErrorKind::Other => t.why_other,
    }
}

/// Where a waiting download stands in line (1 = next).
pub fn line_positions(infos: &[DownloadInfo]) -> std::collections::HashMap<DownloadId, usize> {
    let mut n = 0;
    infos
        .iter()
        .filter(|i| row_state(i) == RowState::Waiting)
        .map(|i| {
            n += 1;
            (i.id, n)
        })
        .collect()
}

/// "Every day 02:00-08:00", "Sat Mon 02:00", "Schedule off".
pub fn schedule_text(s: &Schedule, lang: Lang) -> String {
    let t = tr(lang);
    if !s.enabled {
        return t.schedule_off.into();
    }
    let days = if s.days.is_empty() || s.days.len() == 7 {
        t.every_day.to_string()
    } else {
        rdm_core::Weekday::ALL
            .iter()
            .enumerate()
            .filter(|(_, d)| s.days.contains(d))
            .map(|(i, _)| t.week[i])
            .collect::<Vec<_>>()
            .join(if lang.fa() { "، " } else { " " })
    };
    let start = fmt::clock(s.start_minute as i64, lang);
    match s.stop_minute {
        Some(stop) => format!("{days} {start}–{}", fmt::clock(stop as i64, lang)),
        None => format!("{days} {start}"),
    }
}

/// The second line of a row.
pub fn status_line(i: &DownloadInfo, s: RowState, lang: Lang, line_pos: Option<usize>, sched: &Schedule, later_open: bool) -> String {
    let t = tr(lang);
    let sep = fmt::sep(lang);
    let by = match (i.source.kind, i.source.by.as_deref()) {
        (SourceKind::Agent, Some(name)) => format!("{sep}{} {name}", t.by),
        _ => String::new(),
    };
    let done_of = |i: &DownloadInfo| match i.total {
        Some(total) if total > 0 => fmt::size_of(i.downloaded, total, lang),
        _ => fmt::size(i.downloaded, lang),
    };
    let body = match s {
        RowState::Running => {
            let mut parts = vec![done_of(i), fmt::speed(i.speed, lang)];
            if let Some(e) = i.eta.filter(|_| i.total.is_some()) {
                parts.push(fmt::eta(e, lang));
            }
            parts.join(sep)
        }
        RowState::Connecting => t.connecting.to_string(),
        RowState::Retrying => match i.retry {
            Some(r) => retry_text(r, lang),
            None => t.connecting.to_string(),
        },
        RowState::Verifying => t.checking.to_string(),
        RowState::Waiting => match line_pos {
            Some(n) if lang.fa() => format!("{}{sep}نفر {} {}", t.waiting, fmt::ordinal(n, lang), t.in_line),
            Some(n) => format!("{} · {} {}", t.waiting, fmt::ordinal(n, lang), t.in_line),
            None => t.waiting.to_string(),
        },
        RowState::Paused => match i.progress() {
            Some(p) if i.downloaded > 0 => format!("{} {}{sep}{}", t.paused_at, fmt::percent(p, lang), done_of(i)),
            _ => t.paused.to_string(),
        },
        RowState::Failed => fail_reason(i.error_kind, t).to_string(),
        RowState::Later => {
            if later_open {
                t.waiting.to_string()
            } else if sched.enabled {
                format!("{} {}", t.starts_at, fmt::clock(sched.start_minute as i64, lang))
            } else {
                t.starts_with_list.to_string()
            }
        }
        RowState::Done => {
            let mut parts = vec![];
            if let Some(total) = i.total {
                parts.push(fmt::size(total, lang));
            }
            parts.push(tr(lang).kinds[crate::i18n::kind_index(&i.category)].to_string());
            if let Some(at) = i.completed_at {
                parts.push(fmt::time_of(at, lang));
            }
            parts.join(sep)
        }
        RowState::Missing => t.file_missing.to_string(),
    };
    format!("{body}{by}")
}

pub fn retry_text(r: rdm_core::RetryInfo, lang: Lang) -> String {
    let n = |v: u64| fmt::int(v as i64, lang);
    match (lang.fa(), r.of, r.in_secs) {
        (false, 0, 0) => format!("Try {} now", r.attempt),
        (false, 0, s) => format!("Try {} in {s} s", r.attempt),
        (false, of, 0) => format!("Try {} of {of} now", r.attempt),
        (false, of, s) => format!("Try {} of {of} in {s} s", r.attempt),
        (true, 0, 0) => format!("تلاش {} همین حالا", n(r.attempt as u64)),
        (true, 0, s) => format!("تلاش {} تا {} ثانیه دیگر", n(r.attempt as u64), n(s)),
        (true, of, 0) => format!("تلاش {} از {} همین حالا", n(r.attempt as u64), n(of as u64)),
        (true, of, s) => format!("تلاش {} از {} تا {} ثانیه دیگر", n(r.attempt as u64), n(of as u64), n(s)),
    }
}

/// Queue order: failed (pinned), running and checking, waiting (engine order), paused; then the Later lane.
/// Returns (now rows, later rows).
pub fn queue_order(infos: &[DownloadInfo]) -> (Vec<DownloadId>, Vec<DownloadId>) {
    let rank = |s: RowState| match s {
        RowState::Failed => 0,
        RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Verifying => 1,
        RowState::Waiting => 2,
        RowState::Paused => 3,
        _ => 4,
    };
    let mut now: Vec<(usize, usize, DownloadId)> = vec![];
    let mut later = vec![];
    for (pos, i) in infos.iter().enumerate() {
        let s = row_state(i);
        if finished(s) {
            continue;
        }
        if i.lane == Lane::Later && !matches!(s, RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Verifying | RowState::Failed) {
            later.push(i.id);
        } else {
            now.push((rank(s), pos, i.id));
        }
    }
    now.sort();
    (now.into_iter().map(|x| x.2).collect(), later)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Name,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Today,
    Yesterday,
    Week,
    Earlier,
}

pub fn group_label(g: Group, t: &T) -> &'static str {
    match g {
        Group::Today => t.today,
        Group::Yesterday => t.yesterday,
        Group::Week => t.this_week,
        Group::Earlier => t.earlier,
    }
}

pub fn group_of(completed: i64, now: i64) -> Group {
    match fmt::days_ago(completed, now) {
        i64::MIN..=0 => Group::Today,
        1 => Group::Yesterday,
        2..=6 => Group::Week,
        _ => Group::Earlier,
    }
}

/// The Finished page: rows in the chosen order; by date the rows come in day groups.
pub fn finished_order(infos: &[DownloadInfo], sort: Sort, now: i64) -> Vec<(Option<Group>, DownloadId)> {
    let mut v: Vec<&DownloadInfo> = infos.iter().filter(|i| finished(row_state(i))).collect();
    let at = |i: &DownloadInfo| i.completed_at.unwrap_or(i.added_at);
    match sort {
        Sort::Newest => v.sort_by_key(|i| (std::cmp::Reverse(at(i)), std::cmp::Reverse(i.id))),
        Sort::Oldest => v.sort_by_key(|i| (at(i), i.id)),
        Sort::Name => v.sort_by_key(|i| (display_name(i).to_lowercase(), i.id)),
        Sort::Size => v.sort_by_key(|i| (std::cmp::Reverse(i.total.unwrap_or(i.downloaded)), i.id)),
    }
    let dated = matches!(sort, Sort::Newest | Sort::Oldest);
    v.into_iter().map(|i| (dated.then(|| group_of(at(i), now)), i.id)).collect()
}

/// Where `query` occurs in `name` (case-insensitive), as UTF-16 ranges; None when neither the name nor the link
/// holds it. An empty query matches everything with no marks.
pub fn find(name: &str, url: &str, query: &str) -> Option<Vec<(usize, usize)>> {
    let q = query.trim();
    if q.is_empty() {
        return Some(vec![]);
    }
    let words: Vec<String> = q.split_whitespace().map(|w| w.to_lowercase()).collect();
    let lname = name.to_lowercase();
    let lurl = url.to_lowercase();
    let mut marks = vec![];
    for w in &words {
        let mut found = false;
        // byte offsets of the lower-cased name map 1:1 only for same-length lowering; walk chars to be safe
        let chars: Vec<char> = name.chars().collect();
        let wl: Vec<char> = w.chars().collect();
        let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
        if wl.len() <= lower.len() {
            for s in 0..=lower.len() - wl.len() {
                if lower[s..s + wl.len()] == wl[..] {
                    let a: usize = chars[..s].iter().map(|c| c.len_utf16()).sum();
                    let b: usize = a + chars[s..s + wl.len()].iter().map(|c| c.len_utf16()).sum::<usize>();
                    marks.push((a, b));
                    found = true;
                }
            }
        }
        if !found && !lname.contains(w.as_str()) && !lurl.contains(w.as_str()) {
            return None;
        }
    }
    marks.sort();
    Some(marks)
}

/// The links in pasted or typed text. A bare "host.tld/path" or "www." gets https://.
pub fn parse_links(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for raw in text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>') {
        let w = raw.trim_matches(|c: char| c == ',' || c == ';' || c == '(' || c == ')' || c == '[' || c == ']');
        if w.is_empty() {
            continue;
        }
        let lower = w.to_ascii_lowercase();
        let link = if lower.starts_with("http://") || lower.starts_with("https://") {
            Some(w.to_string())
        } else if lower.starts_with("www.") && w.len() > 6 {
            Some(format!("https://{w}"))
        } else if bare_host_path(w) {
            Some(format!("https://{w}"))
        } else {
            None
        };
        if let Some(l) = link
            && l.len() > 10
            && !out.contains(&l)
        {
            out.push(l);
        }
    }
    out
}

/// "example.com/file.zip": a host with a dot and a top-level part of letters, then a path.
fn bare_host_path(w: &str) -> bool {
    let Some((host, path)) = w.split_once('/') else { return false };
    if path.is_empty() || host.contains('@') || host.starts_with('.') {
        return false;
    }
    let host = host.split(':').next().unwrap_or(host);
    let Some((_, tld)) = host.rsplit_once('.') else { return false };
    tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()) && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// True when the omnibox text is links (add), false when it is words (search).
pub fn is_links(text: &str) -> bool {
    !parse_links(text).is_empty()
}

/// The segment map in `n` cells: how full each cell is (0..1) and whether a connection works in it now.
pub fn cells(i: &DownloadInfo, n: usize) -> Vec<(f32, bool)> {
    let n = n.max(1);
    let Some(total) = i.total.filter(|t| *t > 0) else {
        let p = 0.0;
        return vec![(p, false); n];
    };
    if row_state(i) == RowState::Done || i.status == Status::Completed {
        return vec![(1.0, false); n];
    }
    let cell = total as f64 / n as f64;
    let mut missing = vec![0.0f64; n];
    let mut active = vec![false; n];
    // Before the engine knows the pieces, the file is one piece from the start.
    let segs: Vec<(u64, u64, bool)> = if i.segments.is_empty() {
        if i.downloaded >= total { vec![] } else { vec![(i.downloaded, total, i.status == Status::Running)] }
    } else {
        i.segments.iter().map(|s| (s.pos.min(s.end), s.end.min(total), s.active)).collect()
    };
    for (pos, end, act) in segs {
        if end <= pos {
            continue;
        }
        let (a, b) = (pos as f64, end as f64);
        let first = ((a / cell) as usize).min(n - 1);
        let last = (((b - 1.0) / cell) as usize).min(n - 1);
        for (c, m) in missing.iter_mut().enumerate().take(last + 1).skip(first) {
            let (ca, cb) = (c as f64 * cell, (c + 1) as f64 * cell);
            *m += (b.min(cb) - a.max(ca)).max(0.0);
        }
        if act {
            active[first] = true;
        }
    }
    (0..n).map(|c| ((1.0 - missing[c] / cell).clamp(0.0, 1.0) as f32, active[c])).collect()
}

/// For the thin row bar: the parts already downloaded (as 0..1 spans) and the heads of working connections.
pub fn bar_parts(i: &DownloadInfo) -> (Vec<(f32, f32)>, Vec<f32>) {
    let Some(total) = i.total.filter(|t| *t > 0) else { return (vec![], vec![]) };
    let t = total as f64;
    if i.status == Status::Completed || i.segments.is_empty() {
        let p = (i.downloaded as f64 / t).clamp(0.0, 1.0) as f32;
        let heads = if i.status == Status::Running && p < 1.0 { vec![p] } else { vec![] };
        return (vec![(0.0, p)], heads);
    }
    // missing ranges -> done spans are the gaps between them
    let mut missing: Vec<(f64, f64)> = i.segments.iter().filter(|s| s.end > s.pos).map(|s| (s.pos.min(s.end) as f64 / t, s.end.min(total) as f64 / t)).collect();
    missing.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut done = vec![];
    let mut at = 0.0;
    for (a, b) in &missing {
        if *a > at + 1e-6 {
            done.push((at as f32, *a as f32));
        }
        at = at.max(*b);
    }
    if at < 1.0 - 1e-6 {
        done.push((at as f32, 1.0));
    }
    let heads = i.segments.iter().filter(|s| s.active && s.pos < s.end).map(|s| (s.pos as f64 / t) as f32).collect();
    (done, heads)
}

/// Header summary of the Queue: "2 downloading · 14.2 MB/s · 1 failed".
pub fn queue_summary(infos: &[DownloadInfo], lang: Lang) -> String {
    let t = tr(lang);
    let mut running = 0;
    let mut failed = 0;
    let mut waiting = 0;
    let mut paused = 0;
    let mut speed = 0.0;
    for i in infos {
        match row_state(i) {
            RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Verifying => {
                running += 1;
                speed += i.speed;
            }
            RowState::Failed => failed += 1,
            RowState::Waiting | RowState::Later => waiting += 1,
            RowState::Paused => paused += 1,
            _ => {}
        }
    }
    let n = |v: usize| fmt::int(v as i64, lang);
    let mut parts = vec![];
    if running > 0 {
        parts.push(format!("{} {}", n(running), t.downloading_n));
        if speed > 0.0 {
            parts.push(fmt::speed(speed, lang));
        }
    }
    if waiting > 0 {
        parts.push(format!("{} {}", n(waiting), t.waiting_n));
    }
    if paused > 0 {
        parts.push(format!("{} {}", n(paused), t.paused_n));
    }
    if failed > 0 {
        parts.push(format!("{} {}", n(failed), t.failed_n));
    }
    parts.join(fmt::sep(lang))
}

/// Totals over running downloads: (count, bytes per second, overall progress 0..1 when known, seconds left).
pub fn totals(infos: &[DownloadInfo]) -> (usize, f64, Option<f64>, Option<u64>) {
    let run: Vec<&DownloadInfo> = infos.iter().filter(|i| matches!(i.status, Status::Running | Status::Verifying)).collect();
    let speed: f64 = run.iter().map(|i| i.speed).sum();
    let known: Vec<&&DownloadInfo> = run.iter().filter(|i| i.total.is_some()).collect();
    let (done, total) = known.iter().fold((0u64, 0u64), |(d, t), i| (d + i.downloaded, t + i.total.unwrap_or(0)));
    let progress = (total > 0).then(|| done as f64 / total as f64);
    let eta = run.iter().filter_map(|i| i.eta).max();
    (run.len(), speed, progress, eta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdm_core::{RetryInfo, Route, SegmentView, Source};

    pub fn info(id: u64, status: Status) -> DownloadInfo {
        DownloadInfo {
            id: DownloadId(id),
            url: format!("https://example.com/files/file{id}.zip"),
            file_name: Some(format!("file{id}.zip")),
            path: None,
            category: "archive".into(),
            status,
            lane: Lane::Now,
            total: Some(1000),
            downloaded: 400,
            speed: 100.0,
            eta: Some(6),
            connections: 4,
            resumable: true,
            segments: vec![],
            error: None,
            error_kind: None,
            retry: None,
            file_missing: false,
            route: Route::Default,
            source: Source::default(),
            referrer: None,
            checksum: None,
            checksum_ok: None,
            speed_limit: 0,
            added_at: 1_765_000_000 + id as i64,
            completed_at: None,
        }
    }

    #[test]
    fn states_and_actions() {
        let mut i = info(1, Status::Running);
        assert_eq!(row_state(&i), RowState::Running);
        assert_eq!(main_action(&i, row_state(&i)), Main::Pause);
        i.downloaded = 0;
        i.speed = 0.0;
        assert_eq!(row_state(&i), RowState::Connecting);
        i.retry = Some(RetryInfo { attempt: 3, of: 8, in_secs: 8, whole: true });
        assert_eq!(row_state(&i), RowState::Retrying);
        let mut f = info(2, Status::Failed);
        f.error_kind = Some(ErrorKind::LinkExpired);
        assert_eq!(main_action(&f, row_state(&f)), Main::NewLink);
        f.error_kind = Some(ErrorKind::Network);
        assert_eq!(main_action(&f, row_state(&f)), Main::Retry);
        f.retry = Some(RetryInfo { attempt: 2, of: 30, in_secs: 15, whole: true });
        assert_eq!(row_state(&f), RowState::Retrying);
        let mut q = info(3, Status::Queued);
        assert_eq!(main_action(&q, row_state(&q)), Main::StartNow);
        q.lane = Lane::Later;
        assert_eq!(row_state(&q), RowState::Later);
        let mut d = info(4, Status::Completed);
        assert_eq!(main_action(&d, row_state(&d)), Main::Open);
        d.file_missing = true;
        assert_eq!(main_action(&d, row_state(&d)), Main::Again);
        assert_eq!(main_action(&info(5, Status::Verifying), RowState::Verifying), Main::Busy);
        assert_eq!(main_action(&info(6, Status::Paused), RowState::Paused), Main::Resume);
    }

    #[test]
    fn status_lines_in_both_languages() {
        let s = Schedule::default();
        let mut i = info(1, Status::Running);
        i.total = Some(5_046_586_573);
        i.downloaded = 2_254_857_830;
        i.speed = 12.4 * 1024.0 * 1024.0;
        i.eta = Some(240);
        assert_eq!(status_line(&i, RowState::Running, Lang::En, None, &s, false), "2.1 of 4.7 GB · 12.4 MB/s · 4 min left");
        assert_eq!(status_line(&i, RowState::Running, Lang::Fa, None, &s, false), "۲٫۱ از ۴٫۷ GB\u{200F}، ۱۲٫۴ MB/s\u{200F}، ۴ دقیقه مانده");
        let w = info(2, Status::Queued);
        assert_eq!(status_line(&w, RowState::Waiting, Lang::En, Some(2), &s, false), "Waiting · 2nd in line");
        let mut p = info(3, Status::Paused);
        p.downloaded = 450;
        assert_eq!(status_line(&p, RowState::Paused, Lang::En, None, &s, false), "Paused at 45% · 450 of 1000 B".replace("450 of 1000 B", "0.4 of 1 KB"));
        let mut f = info(4, Status::Failed);
        f.error_kind = Some(ErrorKind::LinkExpired);
        assert_eq!(status_line(&f, RowState::Failed, Lang::Fa, None, &s, false), "لینک منقضی شده");
        let mut r = info(5, Status::Running);
        r.retry = Some(RetryInfo { attempt: 3, of: 8, in_secs: 8, whole: true });
        assert_eq!(status_line(&r, RowState::Retrying, Lang::En, None, &s, false), "Try 3 of 8 in 8 s");
        let mut l = info(6, Status::Queued);
        l.lane = Lane::Later;
        let on = Schedule { enabled: true, ..Schedule::default() };
        assert_eq!(status_line(&l, RowState::Later, Lang::En, None, &on, false), "Starts 02:00");
        assert_eq!(status_line(&l, RowState::Later, Lang::Fa, None, &on, false), "شروع ۰۲:۰۰");
        let mut a = info(7, Status::Queued);
        a.source = Source { kind: SourceKind::Agent, by: Some("Claude".into()) };
        assert_eq!(status_line(&a, RowState::Waiting, Lang::En, None, &s, false), "Waiting · by Claude");
    }

    #[test]
    fn schedule_texts() {
        let mut s = Schedule { enabled: true, start_minute: 120, stop_minute: Some(480), days: vec![] };
        assert_eq!(schedule_text(&s, Lang::En), "Every day 02:00–08:00");
        s.days = vec![rdm_core::Weekday::Sat, rdm_core::Weekday::Mon];
        s.stop_minute = None;
        assert_eq!(schedule_text(&s, Lang::En), "Sat Mon 02:00");
        s.enabled = false;
        assert_eq!(schedule_text(&s, Lang::Fa), "زمان‌بندی خاموش");
    }

    #[test]
    fn queue_puts_failed_first_and_later_apart() {
        let mut v = vec![info(1, Status::Queued), info(2, Status::Paused), info(3, Status::Running), info(4, Status::Failed), info(5, Status::Completed), info(6, Status::Queued)];
        v[5].lane = Lane::Later;
        let (now, later) = queue_order(&v);
        assert_eq!(now, vec![DownloadId(4), DownloadId(3), DownloadId(1), DownloadId(2)]);
        assert_eq!(later, vec![DownloadId(6)]);
        // a Later download that runs (the list is open) shows with the running ones
        v[5].status = Status::Running;
        let (now, later) = queue_order(&v);
        assert!(now.contains(&DownloadId(6)) && later.is_empty());
        let pos = line_positions(&v);
        assert_eq!(pos.get(&DownloadId(1)), Some(&1));
    }

    #[test]
    fn finished_sorts_and_groups() {
        let now = chrono::Local::now().timestamp();
        let mut a = info(1, Status::Completed);
        a.completed_at = Some(now - 60);
        a.file_name = Some("b.zip".into());
        let mut b = info(2, Status::Completed);
        b.completed_at = Some(now - 86_400 * 10);
        b.file_name = Some("a.zip".into());
        b.total = Some(5000);
        let v = vec![a, b, info(3, Status::Running)];
        let f = finished_order(&v, Sort::Newest, now);
        assert_eq!(f, vec![(Some(Group::Today), DownloadId(1)), (Some(Group::Earlier), DownloadId(2))]);
        let n = finished_order(&v, Sort::Name, now);
        assert_eq!(n.iter().map(|x| x.1).collect::<Vec<_>>(), vec![DownloadId(2), DownloadId(1)]);
        assert!(n.iter().all(|x| x.0.is_none()));
        assert_eq!(finished_order(&v, Sort::Size, now)[0].1, DownloadId(2));
    }

    #[test]
    fn search_marks_and_links() {
        assert_eq!(find("Ubuntu-24.04-desktop.iso", "", "desk"), Some(vec![(13, 17)]));
        assert_eq!(find("Ubuntu.iso", "https://x/y", "UBU"), Some(vec![(0, 3)]));
        assert_eq!(find("Ubuntu.iso", "https://mirror.org/u", "mirror"), Some(vec![]));
        assert_eq!(find("Ubuntu.iso", "", "fedora"), None);
        assert_eq!(find("گزارش نهایی.pdf", "", "نهایی"), Some(vec![(6, 11)]));
        assert_eq!(find("a b", "", ""), Some(vec![]));
        assert_eq!(parse_links("https://a.com/x.zip"), vec!["https://a.com/x.zip"]);
        assert_eq!(parse_links("get www.site.org/f.iso now"), vec!["https://www.site.org/f.iso"]);
        assert_eq!(parse_links("example.com/file.zip\nhttps://b.org/2.mp4, https://b.org/2.mp4"), vec!["https://example.com/file.zip", "https://b.org/2.mp4"]);
        assert!(parse_links("ubuntu.iso").is_empty());
        assert!(parse_links("ubuntu desktop").is_empty());
        assert!(is_links("HTTP://A.COM/B"));
        assert!(!is_links("1.5 GB/s"));
        assert_eq!(name_from_url("https://x.org/a/My%20File.zip?x=1"), "My File.zip");
    }

    #[test]
    fn segment_map_and_bar() {
        let mut i = info(1, Status::Running);
        i.total = Some(1000);
        i.segments = vec![
            SegmentView { start: 0, pos: 250, end: 500, active: true },
            SegmentView { start: 500, pos: 900, end: 1000, active: false },
        ];
        let c = cells(&i, 4);
        assert_eq!(c[0], (1.0, false));
        assert_eq!(c[1], (0.0, true));
        assert_eq!(c[2], (1.0, false));
        assert!((c[3].0 - 0.6).abs() < 1e-4);
        let (done, heads) = bar_parts(&i);
        assert_eq!(done, vec![(0.0, 0.25), (0.5, 0.9)]);
        assert_eq!(heads, vec![0.25]);
        let mut d = info(2, Status::Completed);
        d.downloaded = 1000;
        assert!(cells(&d, 3).iter().all(|x| x.0 == 1.0));
        let mut u = info(3, Status::Running);
        u.total = None;
        assert!(bar_parts(&u).0.is_empty());
    }

    #[test]
    fn summary_and_totals() {
        let mut a = info(1, Status::Running);
        a.speed = 1024.0 * 1024.0;
        let v = vec![a, info(2, Status::Failed), info(3, Status::Queued)];
        assert_eq!(queue_summary(&v, Lang::En), "1 downloading · 1 MB/s · 1 waiting · 1 failed");
        assert_eq!(queue_summary(&v, Lang::Fa).replace('\u{200F}', ""), "۱ در حال دانلود، ۱ MB/s، ۱ در انتظار، ۱ ناموفق");
        let (n, s, p, _) = totals(&v);
        assert_eq!((n, s as u64), (1, 1024 * 1024));
        assert!((p.unwrap() - 0.4).abs() < 1e-9);
    }
}
