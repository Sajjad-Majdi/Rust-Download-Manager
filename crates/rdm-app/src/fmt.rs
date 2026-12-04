//! Numbers, sizes, speeds, times and dates in English or Persian.

use chrono::{Datelike, Local, TimeZone, Timelike};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Fa,
}

impl Lang {
    pub fn fa(self) -> bool {
        self == Lang::Fa
    }
}

/// Persian digits and decimal separator.
pub fn digits(s: &str, lang: Lang) -> String {
    if !lang.fa() {
        return s.to_string();
    }
    s.chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(0x06F0 + (c as u32 - '0' as u32)).unwrap(),
            '.' => '٫',
            '%' => '٪',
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

/// `4.7 GB` / `۴٫۷ گیگابایت`.
pub fn size(bytes: u64, lang: Lang) -> String {
    let (v, unit) = scale(bytes as f64);
    let num = if unit == 0 { format!("{v:.0}") } else { one_decimal(v) };
    format!("{} {}", digits(&num, lang), unit_name(unit, lang))
}

/// `2.1 of 4.7 GB` when both share a unit.
pub fn size_of(done: u64, total: u64, lang: Lang) -> String {
    let (_, unit) = scale(total as f64);
    let div = 1024f64.powi(unit as i32);
    let a = done as f64 / div;
    let b = total as f64 / div;
    let fmt = |v: f64| if unit == 0 { format!("{v:.0}") } else { one_decimal(v) };
    let of = if lang.fa() { "از" } else { "of" };
    format!("{} {of} {} {}", digits(&fmt(a), lang), digits(&fmt(b), lang), unit_name(unit, lang))
}

pub fn speed(bps: f64, lang: Lang) -> String {
    let (v, unit) = scale(bps.max(0.0));
    let num = if unit == 0 { format!("{v:.0}") } else { one_decimal(v) };
    if lang.fa() {
        format!("{} {}/ث", digits(&num, lang), unit_name(unit, lang))
    } else {
        format!("{num} {}/s", unit_name(unit, lang))
    }
}

fn scale(mut v: f64) -> (f64, usize) {
    let mut u = 0;
    while v >= 1000.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    (v, u)
}

fn unit_name(u: usize, lang: Lang) -> &'static str {
    match (lang, u) {
        (Lang::Fa, 0) => "بایت",
        (Lang::Fa, 1) => "کیلوبایت",
        (Lang::Fa, 2) => "مگابایت",
        (Lang::Fa, 3) => "گیگابایت",
        (Lang::Fa, _) => "ترابایت",
        (_, 0) => "B",
        (_, 1) => "KB",
        (_, 2) => "MB",
        (_, 3) => "GB",
        _ => "TB",
    }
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

/// `02:30` / `۰۲:۳۰`.
pub fn clock(minutes: i64, lang: Lang) -> String {
    let m = minutes.rem_euclid(24 * 60);
    digits(&format!("{:02}:{:02}", m / 60, m % 60), lang)
}

pub fn percent(frac: f64, lang: Lang) -> String {
    let p = (frac * 100.0).floor().clamp(0.0, 100.0);
    if lang.fa() { format!("{}٪", int(p as i64, lang)) } else { format!("{p:.0}%") }
}

const JALALI_MONTHS: [&str; 12] =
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
    let (jm, jd) = if days < 186 {
        (1 + days / 31, 1 + days % 31)
    } else {
        (7 + (days - 186) / 30, 1 + (days - 186) % 30)
    };
    (jy, jm as u32, jd as u32)
}

/// `Today 14:20`, `Yesterday 09:05`, `3 Dec` / `امروز ۱۴:۲۰`, `۱۳ آذر`.
pub fn when(ts: i64, lang: Lang) -> String {
    let Some(t) = Local.timestamp_opt(ts, 0).single() else { return String::new() };
    let now = Local::now();
    let days_ago = (now.date_naive() - t.date_naive()).num_days();
    let hm = clock((t.hour() * 60 + t.minute()) as i64, lang);
    match (days_ago, lang) {
        (0, Lang::Fa) => format!("امروز {hm}"),
        (0, _) => format!("Today {hm}"),
        (1, Lang::Fa) => format!("دیروز {hm}"),
        (1, _) => format!("Yesterday {hm}"),
        (_, Lang::Fa) => {
            let (jy, jm, jd) = to_jalali(t.year(), t.month(), t.day());
            let (ny, _, _) = to_jalali(now.year(), now.month(), now.day());
            let base = format!("{} {}", int(jd as i64, lang), JALALI_MONTHS[(jm - 1) as usize]);
            if jy == ny { base } else { format!("{base} {}", int(jy as i64, lang)) }
        }
        _ => {
            let base = format!("{} {}", t.day(), EN_MONTHS[(t.month() - 1) as usize]);
            if t.year() == now.year() { base } else { format!("{base} {}", t.year()) }
        }
    }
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
        assert_eq!(size(5_046_586_573, Lang::Fa), "۴٫۷ گیگابایت");
        assert_eq!(size_of(2_254_857_830, 5_046_586_573, Lang::En), "2.1 of 4.7 GB");
        assert_eq!(speed(12.4 * 1024.0 * 1024.0, Lang::En), "12.4 MB/s");
        assert_eq!(speed(512.0 * 1024.0, Lang::Fa), "۵۱۲ کیلوبایت/ث");
    }

    #[test]
    fn times() {
        assert_eq!(eta(185, Lang::En), "3 min left");
        assert_eq!(eta(3900, Lang::En), "1 h 5 min left");
        assert_eq!(eta(12, Lang::Fa), "۱۲ ثانیه مانده");
        assert_eq!(clock(150, Lang::Fa), "۰۲:۳۰");
        assert_eq!(percent(0.456, Lang::Fa), "۴۵٪");
    }

    #[test]
    fn jalali() {
        assert_eq!(to_jalali(2026, 12, 4), (1405, 9, 13));
        assert_eq!(to_jalali(2025, 3, 21), (1404, 1, 1));
        assert_eq!(to_jalali(2024, 3, 20), (1403, 1, 1));
    }
}
