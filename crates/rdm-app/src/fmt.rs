//! Numbers, sizes, speeds, times and dates in English or Persian. Persian gets Persian digits, a 24-hour clock and
//! Solar Hijri dates; units stay Latin in both languages (owner, 2026-12-07: "MB/s" inside Persian text).

use chrono::{Datelike, Local, TimeZone, Timelike};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Lang {
    #[default]
    En,
    Fa,
}

impl Lang {
    pub fn fa(self) -> bool {
        self == Lang::Fa
    }
    pub fn code(self) -> &'static str {
        if self.fa() { "fa" } else { "en" }
    }
    pub fn from_code(s: &str) -> Lang {
        if s.starts_with("fa") { Lang::Fa } else { Lang::En }
    }
}

/// The dot between parts of a line. In Persian it is wrapped in right-to-left marks, so a part that ends in a
/// Latin unit ("GB", "MB/s") never pulls the next part into its left-to-right run.
pub fn sep(lang: Lang) -> &'static str {
    // Persian: the Persian comma; a middle dot reads as the Persian zero (۰) next to Persian digits
    if lang.fa() { "\u{200F}، " } else { " · " }
}

/// Persian digits and decimal separator.
pub fn digits(s: &str, lang: Lang) -> String {
    if !lang.fa() {
        return s.to_string();
    }
    s.chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(0x06F0 + (c as u32 - '0' as u32)).unwrap_or(c),
            '.' => '٫',
            '%' => '٪',
            c => c,
        })
        .collect()
}

/// Latin digits back from Persian or Arabic ones (what the user typed in a number field).
pub fn latin_digits(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{06F0}'..='\u{06F9}' => char::from_u32('0' as u32 + (c as u32 - 0x06F0)).unwrap_or(c),
            '\u{0660}'..='\u{0669}' => char::from_u32('0' as u32 + (c as u32 - 0x0660)).unwrap_or(c),
            '٫' | ',' | '٬' => '.',
            c => c,
        })
        .collect()
}

pub fn int(n: i64, lang: Lang) -> String {
    digits(&n.to_string(), lang)
}

fn one_decimal(v: f64) -> String {
    if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}").trim_end_matches(".0").to_string() }
}

fn scale(mut v: f64) -> (f64, usize) {
    let mut u = 0;
    while v >= 1000.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    (v, u)
}

fn unit_name(u: usize) -> &'static str {
    match u {
        0 => "B",
        1 => "KB",
        2 => "MB",
        3 => "GB",
        _ => "TB",
    }
}

/// `4.7 GB` / `۴٫۷ GB`.
pub fn size(bytes: u64, lang: Lang) -> String {
    let (v, unit) = scale(bytes as f64);
    let num = if unit == 0 { format!("{v:.0}") } else { one_decimal(v) };
    format!("{} {}", digits(&num, lang), unit_name(unit))
}

/// `2.1 of 4.7 GB` when both share a unit.
pub fn size_of(done: u64, total: u64, lang: Lang) -> String {
    let (_, unit) = scale(total as f64);
    let div = 1024f64.powi(unit as i32);
    let fmt = |v: f64| if unit == 0 { format!("{v:.0}") } else { one_decimal(v) };
    let (a, b) = (fmt(done as f64 / div), fmt(total as f64 / div));
    if lang.fa() {
        format!("{} از {} {}", digits(&a, lang), digits(&b, lang), unit_name(unit))
    } else {
        format!("{a} of {b} {}", unit_name(unit))
    }
}

pub fn speed(bps: f64, lang: Lang) -> String {
    let (v, unit) = scale(bps.max(0.0));
    let num = if unit == 0 { format!("{v:.0}") } else { one_decimal(v) };
    format!("{} {}/s", digits(&num, lang), unit_name(unit))
}

/// `3 min left` / `۳ دقیقه مانده`.
pub fn eta(secs: u64, lang: Lang) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if lang.fa() {
        let body = if h > 0 {
            if m > 0 { format!("{} ساعت و {} دقیقه", int(h as i64, lang), int(m as i64, lang)) } else { format!("{} ساعت", int(h as i64, lang)) }
        } else if m > 0 {
            format!("{} دقیقه", int((m + (s >= 30) as u64) as i64, lang))
        } else {
            format!("{} ثانیه", int(s.max(1) as i64, lang))
        };
        format!("{body} مانده")
    } else if h > 0 {
        if m > 0 { format!("{h} h {m} min left") } else { format!("{h} h left") }
    } else if m > 0 {
        format!("{} min left", m + (s >= 30) as u64)
    } else {
        format!("{} s left", s.max(1))
    }
}

/// `3 min 20 s` / `۳ دقیقه و ۲۰ ثانیه`: a time that is over, so to the second under an hour.
pub fn took(secs: u64, lang: Lang) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let names = if lang.fa() { ["ساعت", "دقیقه", "ثانیه"] } else { ["h", "min", "s"] };
    let (big, small) = if h > 0 { ((h, names[0]), (m, names[1])) } else if m > 0 { ((m, names[1]), (s, names[2])) } else { ((s.max(1), names[2]), (0, "")) };
    let one = |(n, name): (u64, &str)| format!("{} {name}", int(n as i64, lang));
    if small.0 == 0 { one(big) } else { format!("{}{}{}", one(big), if lang.fa() { " و " } else { " " }, one(small)) }
}

/// `02:30` / `۰۲:۳۰`.
pub fn clock(minutes: i64, lang: Lang) -> String {
    let m = minutes.rem_euclid(24 * 60);
    digits(&format!("{:02}:{:02}", m / 60, m % 60), lang)
}

pub fn percent(frac: f64, lang: Lang) -> String {
    let p = (frac * 100.0).floor().clamp(0.0, 100.0);
    if lang.fa() { format!("{}٪", int(p as i64, lang)) } else { format!("{p:.0}%") }
}

/// English ordinal (`1st`, `2nd`, `23rd`) or the Persian one (`۲ام` reads badly: Persian uses «نفر دوم» forms).
pub fn ordinal(n: usize, lang: Lang) -> String {
    if lang.fa() {
        return match n {
            1 => "اول".into(),
            2 => "دوم".into(),
            3 => "سوم".into(),
            n => format!("{}م", int(n as i64, lang)),
        };
    }
    let suf = match (n % 10, n % 100) {
        (1, x) if x != 11 => "st",
        (2, x) if x != 12 => "nd",
        (3, x) if x != 13 => "rd",
        _ => "th",
    };
    format!("{n}{suf}")
}

pub const JALALI_MONTHS: [&str; 12] =
    ["فروردین", "اردیبهشت", "خرداد", "تیر", "مرداد", "شهریور", "مهر", "آبان", "آذر", "دی", "بهمن", "اسفند"];
const EN_MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Gregorian to Solar Hijri (Jalali), the calendar Persian users read.
pub fn to_jalali(gy: i32, gm: u32, gd: u32) -> (i32, u32, u32) {
    let g_d_m = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let gy2 = if gm > 2 { gy + 1 } else { gy };
    let mut days = 355666 + 365 * gy as i64 + ((gy2 + 3) / 4) as i64 - ((gy2 + 99) / 100) as i64
        + ((gy2 + 399) / 400) as i64
        + gd as i64
        + g_d_m[(gm - 1) as usize] as i64;
    let mut jy = -1595 + 33 * (days / 12053) as i32;
    days %= 12053;
    jy += 4 * (days / 1461) as i32;
    days %= 1461;
    if days > 365 {
        jy += ((days - 1) / 365) as i32;
        days = (days - 1) % 365;
    }
    let (jm, jd) = if days < 186 { (1 + days / 31, 1 + days % 31) } else { (7 + (days - 186) / 30, 1 + (days - 186) % 30) };
    (jy, jm as u32, jd as u32)
}

/// A date without the time: `3 Dec` / `۱۲ آذر` (the year only when it is not this year).
pub fn date(ts: i64, lang: Lang) -> String {
    let Some(t) = Local.timestamp_opt(ts, 0).single() else { return String::new() };
    let now = Local::now();
    if lang.fa() {
        let (jy, jm, jd) = to_jalali(t.year(), t.month(), t.day());
        let (ny, _, _) = to_jalali(now.year(), now.month(), now.day());
        let base = format!("{} {}", int(jd as i64, lang), JALALI_MONTHS[(jm - 1) as usize]);
        if jy == ny { base } else { format!("{base} {}", int(jy as i64, lang)) }
    } else {
        let base = format!("{} {}", t.day(), EN_MONTHS[(t.month() - 1) as usize]);
        if t.year() == now.year() { base } else { format!("{base} {}", t.year()) }
    }
}

/// The time of day of a timestamp, 24-hour.
pub fn time_of(ts: i64, lang: Lang) -> String {
    let Some(t) = Local.timestamp_opt(ts, 0).single() else { return String::new() };
    clock((t.hour() * 60 + t.minute()) as i64, lang)
}

/// `Today 14:20`, `Yesterday 09:05`, `3 Dec 14:20` / `امروز ۱۴:۲۰`, `۱۳ آذر ۱۴:۲۰`.
pub fn when(ts: i64, lang: Lang) -> String {
    let Some(t) = Local.timestamp_opt(ts, 0).single() else { return String::new() };
    let days_ago = (Local::now().date_naive() - t.date_naive()).num_days();
    let hm = time_of(ts, lang);
    match (days_ago, lang) {
        (0, Lang::Fa) => format!("امروز {hm}"),
        (0, _) => format!("Today {hm}"),
        (1, Lang::Fa) => format!("دیروز {hm}"),
        (1, _) => format!("Yesterday {hm}"),
        _ => format!("{} {hm}", date(ts, lang)),
    }
}

/// Whole days between a timestamp's day and today (0 = today), local time.
pub fn days_ago(ts: i64, now: i64) -> i64 {
    match (Local.timestamp_opt(ts, 0).single(), Local.timestamp_opt(now, 0).single()) {
        (Some(t), Some(n)) => (n.date_naive() - t.date_naive()).num_days(),
        _ => 0,
    }
}

/// Parses a speed the user typed ("1.5", "۵۰۰") in `unit` bytes; None when it is not a number.
pub fn parse_amount(s: &str) -> Option<f64> {
    let s = latin_digits(s.trim());
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(0, Lang::En), "0 B");
        assert_eq!(size(1536, Lang::En), "1.5 KB");
        assert_eq!(size(5 * 1024 * 1024, Lang::En), "5 MB");
        assert_eq!(size(5_046_586_573, Lang::En), "4.7 GB");
        assert_eq!(size(5_046_586_573, Lang::Fa), "۴٫۷ GB");
        assert_eq!(size_of(2_254_857_830, 5_046_586_573, Lang::En), "2.1 of 4.7 GB");
        assert_eq!(size_of(2_254_857_830, 5_046_586_573, Lang::Fa), "۲٫۱ از ۴٫۷ GB");
        assert_eq!(speed(12.4 * 1024.0 * 1024.0, Lang::En), "12.4 MB/s");
        assert_eq!(speed(512.0 * 1024.0, Lang::Fa), "۵۱۲ KB/s");
    }

    #[test]
    fn times() {
        assert_eq!(eta(185, Lang::En), "3 min left");
        assert_eq!(eta(3900, Lang::En), "1 h 5 min left");
        assert_eq!(eta(12, Lang::Fa), "۱۲ ثانیه مانده");
        assert_eq!(clock(150, Lang::Fa), "۰۲:۳۰");
        assert_eq!(clock(23 * 60 + 5, Lang::En), "23:05");
        assert_eq!(percent(0.456, Lang::Fa), "۴۵٪");
        assert_eq!(percent(0.999, Lang::En), "99%");
    }

    #[test]
    fn ordinals_and_parsing() {
        assert_eq!(ordinal(1, Lang::En), "1st");
        assert_eq!(ordinal(2, Lang::En), "2nd");
        assert_eq!(ordinal(11, Lang::En), "11th");
        assert_eq!(ordinal(23, Lang::En), "23rd");
        assert_eq!(ordinal(2, Lang::Fa), "دوم");
        assert_eq!(parse_amount("۱٫۵"), Some(1.5));
        assert_eq!(parse_amount("2,5"), Some(2.5));
        assert_eq!(parse_amount("abc"), None);
        assert_eq!(latin_digits("۱۲۳"), "123");
    }

    #[test]
    fn jalali() {
        assert_eq!(to_jalali(2026, 12, 4), (1405, 9, 13));
        assert_eq!(to_jalali(2025, 3, 21), (1404, 1, 1));
        assert_eq!(to_jalali(2024, 3, 20), (1403, 1, 1));
        assert_eq!(to_jalali(2026, 12, 17), (1405, 9, 26));
    }
}
