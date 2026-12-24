//! What the list shows, worked out from the engine's records: the state of a row, its one right action, its status
//! line, the order of the Queue and the groups of the Finished page, search matches, links in pasted text and the
//! segment map. Pure functions: every rule here has a unit test.

use rdm_core::{DownloadId, DownloadInfo, ErrorKind, Lane, Schedule, Status};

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
        Status::Running if i.finishing => RowState::Verifying,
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
            .map(|(i, _)| t.week_long[i])
            .collect::<Vec<_>>()
            .join(if lang.fa() { "، " } else { " " })
    };
    let start = fmt::clock(s.start_minute as i64, lang);
    match s.stop_minute {
        Some(stop) => format!("{days} {start}–{}", fmt::clock(stop as i64, lang)),
        None => format!("{days} {start}"),
    }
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
    Type,
    Size,
    Name,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Newest, Sort::Type, Sort::Size, Sort::Name];
    pub fn key(self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Type => "type",
            Sort::Size => "size",
            Sort::Name => "name",
        }
    }
    pub fn from_key(s: &str) -> Sort {
        Sort::ALL.into_iter().find(|x| x.key() == s).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Today,
    Yesterday,
    Week,
    Earlier,
    /// A file type (place in `T::kinds`).
    Kind(usize),
}

pub fn group_label(g: Group, t: &T) -> &'static str {
    match g {
        Group::Today => t.today,
        Group::Yesterday => t.yesterday,
        Group::Week => t.this_week,
        Group::Earlier => t.earlier,
        Group::Kind(k) => t.kinds[k.min(6)],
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
        Sort::Type => v.sort_by_key(|i| (crate::i18n::kind_index(&i.category), std::cmp::Reverse(at(i)), std::cmp::Reverse(i.id))),
        Sort::Name => v.sort_by_key(|i| (display_name(i).to_lowercase(), i.id)),
        Sort::Size => v.sort_by_key(|i| (std::cmp::Reverse(i.total.unwrap_or(i.downloaded)), i.id)),
    }
    let group = |i: &DownloadInfo| match sort {
        Sort::Newest => Some(group_of(at(i), now)),
        Sort::Type => Some(Group::Kind(crate::i18n::kind_index(&i.category))),
        _ => None,
    };
    v.into_iter().map(|i| (group(i), i.id)).collect()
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

/// The category key of a file extension (the engine's own list), "other" when none holds it.
pub fn cat_of_ext(ext: &str) -> &'static str {
    static CATS: std::sync::OnceLock<Vec<rdm_core::Category>> = std::sync::OnceLock::new();
    let cats = CATS.get_or_init(rdm_core::default_categories);
    let e = ext.to_ascii_lowercase();
    cats.iter().find(|c| c.extensions.iter().any(|x| *x == e)).map(|c| c.key.as_str()).unwrap_or("other")
}

/// One part of the file from `x0` to `x1` (0..1 of its length), filled to `level` (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    /// Stays the same while the part lives (its first byte), so the picture can move from one layout to the next.
    pub key: u64,
    pub x0: f32,
    pub x1: f32,
    pub level: f32,
    /// A connection fills it now.
    pub active: bool,
}

/// A bar with more parts than this shows them joined.
pub const MAX_PARTS: usize = 24;

/// The parts of the file from left to right. The filled area (sum of width x level) is the progress.
pub fn parts(i: &DownloadInfo) -> Vec<Part> {
    let whole = |level: f32, active: bool| vec![Part { key: 0, x0: 0.0, x1: 1.0, level, active }];
    if i.status == Status::Completed || i.status == Status::Verifying {
        return whole(1.0, false);
    }
    let Some(total) = i.total.filter(|t| *t > 0) else { return whole(0.0, i.status == Status::Running) };
    let t = total as f64;
    if i.segments.is_empty() {
        return whole((i.downloaded as f64 / t).clamp(0.0, 1.0) as f32, i.status == Status::Running && i.connections > 0);
    }
    let mut segs: Vec<_> = i.segments.iter().filter(|s| s.end > s.start).copied().collect();
    segs.sort_by_key(|s| s.start);
    let mut v: Vec<Part> = vec![];
    let mut at = 0u64;
    let done = |v: &mut Vec<Part>, a: u64, b: u64| {
        if b > a {
            v.push(Part { key: a, x0: (a as f64 / t) as f32, x1: (b as f64 / t) as f32, level: 1.0, active: false });
        }
    };
    for s in segs {
        let (a, b) = (s.start.max(at), s.end.min(total));
        if b <= a {
            continue;
        }
        done(&mut v, at, a);
        let level = ((s.pos.clamp(a, b) - a) as f64 / (b - a) as f64) as f32;
        v.push(Part { key: a, x0: (a as f64 / t) as f32, x1: (b as f64 / t) as f32, level, active: s.active });
        at = b;
    }
    done(&mut v, at, total);
    // too many parts to tell apart: join neighbours, narrowest pair first; the area stays the same
    while v.len() > MAX_PARTS {
        let w = |c: &Part| c.x1 - c.x0;
        let k = (0..v.len() - 1).min_by(|a, b| (w(&v[*a]) + w(&v[*a + 1])).total_cmp(&(w(&v[*b]) + w(&v[*b + 1])))).unwrap_or(0);
        let (a, b) = (v[k], v.remove(k + 1));
        let width = b.x1 - a.x0;
        v[k] = Part { key: a.key, x0: a.x0, x1: b.x1, level: (a.level * w(&a) + b.level * w(&b)) / width.max(1e-6), active: a.active || b.active };
    }
    v
}

/// The state of a row in one line.
pub fn still_text(i: &DownloadInfo, s: RowState, lang: Lang, line_pos: Option<usize>, sched: Option<&Schedule>, later_open: bool) -> String {
    let t = tr(lang);
    let sep = fmt::sep(lang);
    let size = i.total.map(|x| fmt::size(x, lang));
    let with = |a: String, b: Option<String>| match b {
        Some(b) => format!("{a}{sep}{b}"),
        None => a,
    };
    match s {
        RowState::Waiting => {
            let a = match line_pos {
                Some(1) => t.next_in_line.to_string(),
                Some(n) if lang.fa() => format!("نفر {} صف", fmt::ordinal(n, lang)),
                Some(n) => format!("{} {}", fmt::ordinal(n, lang), t.in_line),
                None => t.waiting.to_string(),
            };
            with(a, size)
        }
        RowState::Paused => match i.progress() {
            Some(p) if i.downloaded > 0 => with(format!("{} {}", t.paused_at, fmt::percent(p, lang)), size),
            _ => with(t.paused.to_string(), size),
        },
        RowState::Failed => fail_reason(i.error_kind, t).to_string(),
        RowState::Later => {
            let a = if later_open {
                t.waiting.to_string()
            } else if let Some(sched) = sched.filter(|s| s.enabled) {
                format!("{} {}", t.starts_at, fmt::clock(sched.start_minute as i64, lang))
            } else {
                t.planned.to_string()
            };
            with(a, size)
        }
        RowState::Done => {
            // size, average speed and the whole time; without them the hour it was finished
            let a = size.unwrap_or_else(|| fmt::size(i.downloaded, lang));
            match i.average_speed() {
                Some(v) => format!("{a} · {} · {}", fmt::speed(v, lang), fmt::took(i.active_ms.div_ceil(1000), lang)),
                None => with(a, i.completed_at.map(|at| fmt::time_of(at, lang))),
            }
        }
        RowState::Missing => t.file_missing.to_string(),
        RowState::Connecting => t.connecting.to_string(),
        RowState::Verifying => if i.status == Status::Running { t.saving } else { t.checking }.to_string(),
        RowState::Retrying => i.retry.map(|r| retry_text(r, lang)).unwrap_or_else(|| t.connecting.to_string()),
        RowState::Running => fmt::speed(i.speed, lang),
    }
}

/// The host of a link ("mirrors.example.org").
pub fn host_of(url: &str) -> String {
    let s = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let h = s.split(['/', '?', '#']).next().unwrap_or(s);
    let h = h.rsplit_once('@').map(|x| x.1).unwrap_or(h);
    h.strip_prefix("www.").unwrap_or(h).to_string()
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
            queue: None,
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
            active_ms: 0,
            finishing: false,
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
    fn schedule_texts() {
        let mut s = Schedule { enabled: true, start_minute: 120, stop_minute: Some(480), days: vec![] };
        assert_eq!(schedule_text(&s, Lang::En), "Every day 02:00–08:00");
        s.days = vec![rdm_core::Weekday::Sat, rdm_core::Weekday::Mon];
        s.stop_minute = None;
        assert_eq!(schedule_text(&s, Lang::En), "Sat Mon 02:00");
        s.enabled = false;
        assert_eq!(schedule_text(&s, Lang::Fa), "خاموش");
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
        assert_eq!(name_from_url("https://x.org/a/My%20File.zip?x=1"), "My File.zip");
    }

    #[test]
    fn parts_cover_the_file_and_their_area_is_the_progress() {
        let mut i = info(1, Status::Running);
        i.total = Some(1000);
        i.segments = vec![
            SegmentView { start: 100, pos: 250, end: 500, active: true },
            SegmentView { start: 600, pos: 700, end: 1000, active: false },
        ];
        i.downloaded = 1000 - 250 - 300;
        let c = parts(&i);
        assert_eq!(c.len(), 4, "done, working, done, waiting part");
        assert_eq!((c[0].level, c[0].active), (1.0, false));
        assert!((c[1].level - 0.375).abs() < 1e-5 && c[1].active);
        let area: f32 = c.iter().map(|c| (c.x1 - c.x0) * c.level).sum();
        assert!((area as f64 - i.progress().unwrap()).abs() < 1e-5);
        // many parts are joined, the area stays
        i.segments = (0..60).map(|k| SegmentView { start: k * 10, pos: k * 10 + 5, end: k * 10 + 10, active: k % 3 == 0 }).collect();
        i.downloaded = 1000 - 300;
        let c = parts(&i);
        assert!(c.len() <= MAX_PARTS);
        let area: f32 = c.iter().map(|c| (c.x1 - c.x0) * c.level).sum();
        assert!((area as f64 - i.progress().unwrap()).abs() < 1e-4);
        assert!((c[0].x0, c.last().unwrap().x1) == (0.0, 1.0));
        assert!(c.windows(2).all(|w| (w[0].x1 - w[1].x0).abs() < 1e-5));
        let mut u = info(3, Status::Running);
        u.total = None;
        assert_eq!(parts(&u)[0].level, 0.0);
        assert_eq!(parts(&info(4, Status::Completed))[0].level, 1.0);
    }

    #[test]
    fn still_texts() {
        let s = Schedule::default();
        let mut w = info(2, Status::Queued);
        w.total = Some(140 * 1024 * 1024);
        assert_eq!(still_text(&w, RowState::Waiting, Lang::En, Some(1), Some(&s), false), "Next in line · 140 MB");
        assert_eq!(still_text(&w, RowState::Waiting, Lang::En, Some(3), Some(&s), false), "3rd in line · 140 MB");
        assert_eq!(still_text(&w, RowState::Waiting, Lang::Fa, Some(3), Some(&s), false).replace('\u{200F}', ""), "نفر سوم صف، ۱۴۰ MB");
        let mut f = info(4, Status::Failed);
        f.error_kind = Some(ErrorKind::LinkExpired);
        assert_eq!(still_text(&f, RowState::Failed, Lang::Fa, None, Some(&s), false), "لینک منقضی شده");
        let mut r = info(5, Status::Running);
        r.retry = Some(RetryInfo { attempt: 3, of: 8, in_secs: 8, whole: true });
        assert_eq!(still_text(&r, RowState::Retrying, Lang::En, None, Some(&s), false), "Try 3 of 8 in 8 s");
        // a finished one: how fast it was and how long it took, when that is known
        let mut d = info(6, Status::Completed);
        d.total = Some(140 << 20);
        d.downloaded = 140 << 20;
        let plain = still_text(&d, RowState::Done, Lang::En, None, None, false);
        assert_eq!(plain, "140 MB");
        d.active_ms = 200_000;
        assert_eq!(still_text(&d, RowState::Done, Lang::En, None, None, false), "140 MB · 717 KB/s · 3 min 20 s");
        assert_eq!((fmt::took(3_660, Lang::En), fmt::took(59, Lang::En), fmt::took(120, Lang::En)), ("1 h 1 min".into(), "59 s".into(), "2 min".into()));
        let on = Schedule { enabled: true, ..Schedule::default() };
        w.lane = Lane::Later;
        assert_eq!(still_text(&w, RowState::Later, Lang::En, None, Some(&on), false), "Starts 02:00 · 140 MB");
        assert_eq!(host_of("https://user:x@www.a.org:8080/x?y=/z"), "a.org:8080");
        assert_eq!(cat_of_ext("MKV"), "video");
        assert_eq!(cat_of_ext("xyz"), "other");
    }
}
