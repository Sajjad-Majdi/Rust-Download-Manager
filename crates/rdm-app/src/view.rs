//! Turns engine snapshots into what the window shows. No state here, so the
//! screenshot mode can feed it made-up downloads.

use rdm_core::{DownloadInfo, Lane, Status};
use slint::{ModelRc, SharedString, VecModel};

use crate::fmt::{self, Lang};
use crate::{DlItem, Gap};

pub fn tr(lang: Lang, en: &'static str, fa: &'static str) -> &'static str {
    if lang.fa() { fa } else { en }
}

/// Separator between bits of a status line. Persian zero (۰) looks like a
/// dot, so a dot or bullet next to a number reads as a digit; Persian uses
/// its own comma instead.
pub fn sep(lang: Lang) -> &'static str {
    tr(lang, " · ", "، ")
}

/// Speed limits offered for one download (must match row.slint).
pub const ITEM_LIMITS: [u64; 4] = [0, 200 * 1024, 1024 * 1024, 5 * 1024 * 1024];
/// Speed limits offered for everything.
pub const GLOBAL_LIMITS: [u64; 7] =
    [0, 256 * 1024, 512 * 1024, 1024 * 1024, 2 * 1024 * 1024, 5 * 1024 * 1024, 10 * 1024 * 1024];

/// Category keys in chip order.
pub const CATEGORIES: [&str; 7] = ["video", "music", "document", "archive", "program", "image", "other"];

pub fn limit_index(limits: &[u64], value: u64) -> i32 {
    limits.iter().position(|&l| l == value).unwrap_or(0) as i32
}

pub fn limit_options(lang: Lang) -> Vec<SharedString> {
    GLOBAL_LIMITS
        .iter()
        .map(|&l| if l == 0 { tr(lang, "No limit", "بدون محدودیت").into() } else { fmt::speed(l as f64, lang).into() })
        .collect()
}

pub fn display_name(info: &DownloadInfo) -> String {
    info.file_name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| name_from_url(&info.url))
}

pub fn name_from_url(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or(url);
    let after_scheme = no_query.split_once("://").map(|(_, r)| r).unwrap_or(no_query);
    let last = after_scheme.trim_end_matches('/').rsplit('/').next().unwrap_or(after_scheme);
    if last.is_empty() { after_scheme.to_string() } else { percent_decode(last) }
}

/// `Holiday%20Video.mp4` → `Holiday Video.mp4`.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 0 waiting, 1 downloading, 2 paused, 3 checking, 4 done, 5 failed.
pub fn status_code(s: Status) -> i32 {
    match s {
        Status::Queued => 0,
        Status::Running => 1,
        Status::Paused => 2,
        Status::Verifying => 3,
        Status::Completed => 4,
        Status::Failed => 5,
    }
}

/// Engine errors are short English phrases; say them the user's way.
pub fn error_text(raw: &str, lang: Lang) -> String {
    let r = raw.to_ascii_lowercase();
    let pick = |en: &str, fa: &str| if lang.fa() { fa.to_string() } else { en.to_string() };
    if r.contains("403") {
        pick("Access denied. The link may have expired; try a fresh link.", "دسترسی رد شد. شاید لینک منقضی شده؛ لینک تازه بدهید.")
    } else if r.contains("404") || r.contains("410") {
        pick("The file isn't on the server anymore", "فایل دیگر روی سرور نیست")
    } else if r.contains("401") || r.contains("407") {
        pick("The server asks for a login", "سرور نام کاربری و رمز می‌خواهد")
    } else if let Some(code) = http_code(&r).filter(|c| *c >= 500) {
        if lang.fa() { format!("خطای سرور ({})", fmt::int(code as i64, lang)) } else { format!("Server error ({code})") }
    } else if r.contains("timed out") || r.contains("did not answer") {
        pick("The server stopped answering", "سرور جواب نمی‌دهد")
    } else if r.contains("can't connect") {
        pick("Can't reach the server. Check the internet or the proxy.", "به سرور نرسیدیم. اینترنت یا پراکسی را بررسی کنید.")
    } else if r.contains("interrupted") {
        pick("The connection dropped", "اتصال قطع شد")
    } else if r.contains("disk is full") {
        pick("The disk is full", "دیسک پر است")
    } else if r.contains("can't create") || r.contains("disk error") {
        pick("Can't save to this folder", "در این پوشه نمی‌شود ذخیره کرد")
    } else if r.contains("changed on the server") {
        pick("The file changed on the server", "فایل روی سرور تغییر کرده")
    } else if r.contains("invalid url") {
        pick("That isn't a download link", "این لینک دانلود نیست")
    } else if r.contains("invalid checksum") {
        pick("That checksum isn't valid", "این چک‌سام معتبر نیست")
    } else if lang.fa() {
        format!("خطا: {raw}")
    } else {
        let mut c = raw.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    }
}

fn http_code(r: &str) -> Option<u16> {
    let i = r.find("http ")?;
    r[i + 5..].get(..3)?.parse().ok()
}

fn gaps(info: &DownloadInfo) -> Vec<Gap> {
    let Some(total) = info.total.filter(|&t| t > 0) else { return vec![] };
    if info.status == Status::Completed {
        return vec![];
    }
    let t = total as f64;
    info.segments
        .iter()
        .filter(|s| s.pos < s.end)
        .map(|s| Gap { a: (s.pos as f64 / t) as f32, b: (s.end as f64 / t).min(1.0) as f32, active: s.active })
        .collect()
}

fn line(info: &DownloadInfo, lang: Lang) -> String {
    let sep = sep(lang);
    let amount = match info.total {
        Some(t) if info.downloaded > 0 && info.downloaded < t => fmt::size_of(info.downloaded, t, lang),
        Some(t) => fmt::size(t, lang),
        None if info.downloaded > 0 => fmt::size(info.downloaded, lang),
        None => String::new(),
    };
    let join = |a: &str, b: &str| match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        _ => format!("{a}{sep}{b}"),
    };
    match info.status {
        Status::Running => {
            if info.speed < 1.0 {
                return join(&amount, tr(lang, "Connecting…", "در حال اتصال…"));
            }
            let mut s = join(&amount, &fmt::speed(info.speed, lang));
            if let Some(eta) = info.eta {
                s = join(&s, &fmt::eta(eta, lang));
            }
            s
        }
        Status::Queued if info.lane == Lane::Later => join(tr(lang, "In the Later list", "در فهرست بعداً"), &amount),
        Status::Queued => join(tr(lang, "Waiting for a free slot", "در صف"), &amount),
        Status::Paused => join(tr(lang, "Paused", "متوقف"), &amount),
        Status::Verifying => tr(lang, "Checking the checksum…", "در حال بررسی چک‌سام…").into(),
        Status::Completed => {
            let size = info.total.map(|t| fmt::size(t, lang)).unwrap_or_default();
            join(&size, &info.completed_at.map(|t| fmt::when(t, lang)).unwrap_or_default())
        }
        Status::Failed => error_text(info.error.as_deref().unwrap_or("failed"), lang),
    }
}

fn side(info: &DownloadInfo, lang: Lang) -> String {
    match (info.status, info.progress()) {
        (Status::Completed, _) | (Status::Failed, _) => String::new(),
        (Status::Queued, _) if info.downloaded == 0 => String::new(),
        (_, Some(p)) if info.total.is_some_and(|t| t > 0) => fmt::percent(p, lang),
        _ => String::new(),
    }
}

fn check(info: &DownloadInfo, lang: Lang) -> (i32, String) {
    let kind = info.checksum.as_ref().map(|c| c.kind.name()).unwrap_or("Checksum");
    match (info.status, info.checksum_ok) {
        (Status::Verifying, _) => (3, tr(lang, "Checking…", "در حال بررسی…").into()),
        (_, Some(true)) => {
            (1, if lang.fa() { format!("{kind} درست است؛ فایل سالم است") } else { format!("{kind} matches. The file is intact.") })
        }
        (_, Some(false)) => (
            2,
            if lang.fa() {
                format!("{kind} نمی‌خواند؛ فایل ممکن است خراب باشد")
            } else {
                format!("{kind} doesn't match. The file may be damaged.")
            },
        ),
        _ => (0, String::new()),
    }
}

pub fn item(info: &DownloadInfo, lang: Lang) -> DlItem {
    let (check, check_text) = check(info, lang);
    DlItem {
        id: info.id.0 as i32,
        name: display_name(info).into(),
        category: info.category.clone().into(),
        status: status_code(info.status),
        later: info.lane == Lane::Later,
        progress: info.progress().unwrap_or(0.0) as f32,
        known_size: info.total.is_some(),
        gaps: ModelRc::new(VecModel::from(gaps(info))),
        line: line(info, lang).into(),
        side: side(info, lang).into(),
        conns: info.segments.iter().filter(|s| s.active).count() as i32,
        url: info.url.clone().into(),
        path: info.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default().into(),
        error: info.error.as_deref().map(|e| error_text(e, lang)).unwrap_or_default().into(),
        check,
        check_text: check_text.into(),
        resumable: info.resumable,
        limit_index: limit_index(&ITEM_LIMITS, info.speed_limit),
    }
}

/// Same item, ignoring the gap model (compared separately).
pub fn same_item(a: &DlItem, b: &DlItem) -> bool {
    use slint::Model;
    let gaps_eq = a.gaps.row_count() == b.gaps.row_count() && a.gaps.iter().zip(b.gaps.iter()).all(|(x, y)| x == y);
    gaps_eq
        && a.id == b.id
        && a.name == b.name
        && a.category == b.category
        && a.status == b.status
        && a.later == b.later
        && a.progress == b.progress
        && a.known_size == b.known_size
        && a.line == b.line
        && a.side == b.side
        && a.conns == b.conns
        && a.url == b.url
        && a.path == b.path
        && a.error == b.error
        && a.check == b.check
        && a.check_text == b.check_text
        && a.resumable == b.resumable
        && a.limit_index == b.limit_index
}

/// Which tab a download shows in (besides "All"): 1 downloading, 2 later, 3 done.
pub fn tab_of(info: &DownloadInfo) -> i32 {
    match (info.status, info.lane) {
        (Status::Completed, _) => 3,
        (_, Lane::Later) => 2,
        _ => 1,
    }
}

/// Path commands for the speed sparkline in a 100×24 box.
pub fn sparkline(samples: &[f64]) -> String {
    if samples.len() < 2 {
        return String::new();
    }
    let max = samples.iter().cloned().fold(1.0, f64::max);
    let step = 100.0 / (samples.len() - 1) as f64;
    let mut out = String::new();
    for (i, v) in samples.iter().enumerate() {
        let x = i as f64 * step;
        let y = 22.0 - (v / max) * 19.0;
        out.push_str(&format!("{}{x:.1} {y:.1} ", if i == 0 { "M " } else { "L " }));
    }
    out
}

pub fn status_text(running: usize, waiting: usize, lang: Lang) -> String {
    let mut parts = vec![];
    if running > 0 {
        parts.push(if lang.fa() {
            format!("{} در حال دانلود", fmt::int(running as i64, lang))
        } else {
            format!("{running} downloading")
        });
    }
    if waiting > 0 {
        parts.push(if lang.fa() { format!("{} در صف", fmt::int(waiting as i64, lang)) } else { format!("{waiting} waiting") });
    }
    parts.join(sep(lang))
}

/// All http(s) links in a piece of text, without duplicates.
pub fn links_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for tok in text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>') {
        let tok = tok.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'));
        let lower = tok.to_ascii_lowercase();
        if (lower.starts_with("http://") || lower.starts_with("https://")) && tok.len() > 10 && !out.iter().any(|u| u == tok) {
            out.push(tok.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_links() {
        assert_eq!(name_from_url("https://a.com/x/file.zip?t=1"), "file.zip");
        assert_eq!(name_from_url("https://a.com/"), "a.com");
        assert_eq!(name_from_url("https://a.com/Holiday%20Video.mp4"), "Holiday Video.mp4");
        assert_eq!(name_from_url("https://a.com/%D9%81%DB%8C%D9%84%D9%85.mkv"), "فیلم.mkv");
        assert_eq!(name_from_url("https://a.com/100%"), "100%");
        assert_eq!(name_from_url("https://a.com/%éé.zip"), "%éé.zip");
        assert_eq!(links_in("get https://a.com/f.zip, and\nhttps://b.org/g.iso"), vec!["https://a.com/f.zip", "https://b.org/g.iso"]);
        assert!(links_in("hello world").is_empty());
    }

    #[test]
    fn errors() {
        assert!(error_text("HTTP 403: access denied", Lang::En).starts_with("Access denied"));
        assert_eq!(error_text("HTTP 503", Lang::En), "Server error (503)");
        assert_eq!(error_text("weird thing", Lang::En), "Weird thing");
    }
}
