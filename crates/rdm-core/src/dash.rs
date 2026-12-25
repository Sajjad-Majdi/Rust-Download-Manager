//! DASH video (`.mpd`): an XML list of tracks, each in small pieces. RDM
//! picks the best video and the best sound track, lists their pieces
//! (templates, timelines, lists, or one file with an index), and hands
//! them to the stream downloader in `hls.rs`. A video and a separate sound
//! track in MP4 pieces are joined into one `.mp4` (see `mp4.rs`). Live
//! streams and DRM are refused.

use reqwest::Url;

use crate::download::{Failure, Job};
use crate::hls::{Key, Media, Piece, fetch};
use crate::mp4;
use crate::types::ErrorKind;

/// More pieces than this is a broken list, not a video.
const MAX_PIECES: usize = 500_000;

fn fail(msg: impl Into<String>) -> Failure {
    Failure::new(ErrorKind::Other, msg)
}

/// A link that looks like a DASH list.
pub(crate) fn is_mpd_link(url: &str, mime: Option<&str>) -> bool {
    mime.unwrap_or("").to_ascii_lowercase().contains("dash+xml")
        || Url::parse(url).is_ok_and(|u| u.path().to_ascii_lowercase().ends_with(".mpd"))
}

/// Text that is a DASH list.
pub(crate) fn is_mpd(text: &str) -> bool {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    t.starts_with('<') && (t.contains("<MPD") || t.contains(":MPD"))
}

// ───── A small XML reader (MPDs are plain XML) ─────

#[derive(Debug, Default)]
struct Node {
    /// Without a namespace prefix.
    name: String,
    attrs: Vec<(String, String)>,
    kids: Vec<Node>,
    text: String,
}

impl Node {
    fn attr(&self, k: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }
    fn kids<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.kids.iter().filter(move |k| k.name == name)
    }
    fn kid(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find(|k| k.name == name)
    }
}

fn decode(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|&e| e <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_xml(s: &str) -> Result<Node, String> {
    let bad = || "the video list is not valid XML".to_string();
    let b = s.as_bytes();
    let find = |from: usize, pat: &str| s[from..].find(pat).map(|p| from + p).ok_or_else(bad);
    let mut stack = vec![Node::default()];
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            let e = s[i..].find('<').map_or(b.len(), |p| i + p);
            stack.last_mut().unwrap().text.push_str(&decode(&s[i..e]));
            i = e;
            continue;
        }
        let rest = &s[i..];
        if rest.starts_with("<!--") {
            i = find(i, "-->")? + 3;
        } else if rest.starts_with("<![CDATA[") {
            let e = find(i, "]]>")?;
            stack.last_mut().unwrap().text.push_str(&s[i + 9..e]);
            i = e + 3;
        } else if rest.starts_with("<?") {
            i = find(i, "?>")? + 2;
        } else if rest.starts_with("<!") {
            i = find(i, ">")? + 1;
        } else if rest.starts_with("</") {
            let end = find(i, ">")?;
            let close_full = s[i + 2..end].trim();
            let close_name = close_full.rsplit(':').next().unwrap_or(close_full);
            i = end + 1;
            let node = stack.pop().ok_or_else(bad)?;
            if node.name != close_name {
                return Err(bad());
            }
            stack.last_mut().ok_or_else(bad)?.kids.push(node);
        } else {
            i += 1;
            let start = i;
            while i < b.len() && !matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>') {
                i += 1;
            }
            let full = &s[start..i];
            let mut node = Node { name: full.rsplit(':').next().unwrap_or(full).to_string(), ..Default::default() };
            let closed;
            loop {
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                match b.get(i) {
                    None => return Err(bad()),
                    Some(b'>') => {
                        i += 1;
                        closed = false;
                        break;
                    }
                    Some(b'/') => {
                        if b.get(i + 1) != Some(&b'>') {
                            return Err(bad());
                        }
                        i += 2;
                        closed = true;
                        break;
                    }
                    _ => {}
                }
                let ns = i;
                while i < b.len() && !matches!(b[i], b'=' | b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') {
                    i += 1;
                }
                let name = s[ns..i].to_string();
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                if b.get(i) != Some(&b'=') {
                    // An attribute without a value: not XML, but harmless.
                    node.attrs.push((name, String::new()));
                    continue;
                }
                i += 1;
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                let q = *b.get(i).ok_or_else(bad)?;
                if q != b'"' && q != b'\'' {
                    return Err(bad());
                }
                let e = s[i + 1..].find(q as char).map(|p| i + 1 + p).ok_or_else(bad)?;
                node.attrs.push((name, decode(&s[i + 1..e])));
                i = e + 1;
            }
            if closed {
                stack.last_mut().unwrap().kids.push(node);
            } else {
                stack.push(node);
            }
        }
    }
    if stack.len() != 1 {
        return Err(bad());
    }
    stack.pop().unwrap().kids.into_iter().next().ok_or_else(bad)
}

// ───── Times and ranges ─────

/// ISO 8601 durations as MPDs write them: `PT1H2M3.5S`, `P1DT2H`.
fn parse_duration(s: &str) -> Option<f64> {
    let s = s.trim().strip_prefix('P')?;
    let mut total = 0.0;
    let mut num = String::new();
    let mut in_time = false;
    for c in s.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' | '.' => num.push(c),
            _ => {
                let n: f64 = num.parse().ok()?;
                num.clear();
                total += n * match (c, in_time) {
                    ('Y', false) => 365.0 * 86400.0,
                    ('M', false) => 30.0 * 86400.0,
                    ('W', false) => 7.0 * 86400.0,
                    ('D', false) => 86400.0,
                    ('H', true) => 3600.0,
                    ('M', true) => 60.0,
                    ('S', true) => 1.0,
                    _ => return None,
                };
            }
        }
    }
    num.is_empty().then_some(total)
}

/// `first-last` (inclusive) → `(start, length)`.
fn parse_range(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.trim().split_once('-')?;
    let (a, b): (u64, u64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    b.checked_sub(a)?.checked_add(1).map(|len| (a, len))
}

/// Fills `$RepresentationID$`, `$Number%05d$`, `$Bandwidth$`, `$Time$`, `$$`.
fn fill(tpl: &str, id: &str, bandwidth: u64, number: u64, time: u64) -> String {
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut rest = tpl;
    while let Some(a) = rest.find('$') {
        out.push_str(&rest[..a]);
        let after = &rest[a + 1..];
        let Some(b) = after.find('$') else {
            out.push_str(&rest[a..]);
            return out;
        };
        let tag = &after[..b];
        let (name, fmt) = tag.split_once('%').unwrap_or((tag, ""));
        let width: usize = fmt.trim_start_matches('0').trim_end_matches(['d', 'u', 'x', 'X']).parse().unwrap_or(0).min(64);
        let num = |v: u64| format!("{v:0width$}");
        match name {
            "" => out.push('$'),
            "RepresentationID" => out.push_str(id),
            "Number" => out.push_str(&num(number)),
            "Bandwidth" => out.push_str(&num(bandwidth)),
            "Time" => out.push_str(&num(time)),
            _ => {
                out.push('$');
                out.push_str(tag);
                out.push('$');
            }
        }
        rest = &after[b + 1..];
    }
    out.push_str(rest);
    out
}

// ───── Tracks ─────

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Video,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Box_ {
    Mp4,
    WebM,
    Ts,
}

struct Rep<'a> {
    period: &'a Node,
    set: &'a Node,
    rep: &'a Node,
    kind: Kind,
    container: Box_,
    bandwidth: u64,
    height: u64,
    protected: bool,
}

impl<'a> Rep<'a> {
    fn levels(&self) -> [&'a Node; 3] {
        [self.period, self.set, self.rep]
    }
    fn id(&self) -> &str {
        self.rep.attr("id").unwrap_or("")
    }
}

fn classify<'a>(period: &'a Node, set: &'a Node, rep: &'a Node) -> Option<Rep<'a>> {
    let mime = rep.attr("mimeType").or(set.attr("mimeType")).unwrap_or("").to_ascii_lowercase();
    let content = set.attr("contentType").unwrap_or("").to_ascii_lowercase();
    let codecs = rep.attr("codecs").or(set.attr("codecs")).unwrap_or("").to_ascii_lowercase();
    let kind = if mime.starts_with("video/") || content == "video" {
        Kind::Video
    } else if mime.starts_with("audio/") || content == "audio" {
        Kind::Audio
    } else {
        return None;
    };
    // An image track (thumbnails) says "image/"; subtitles "text/" or
    // "application/": both skipped above. A "video/mp4" set holding only
    // subtitles says so in codecs.
    if codecs.starts_with("stpp") || codecs.starts_with("wvtt") {
        return None;
    }
    let container = if mime.contains("webm") {
        Box_::WebM
    } else if mime.contains("mp2t") {
        Box_::Ts
    } else {
        Box_::Mp4
    };
    let num = |n: &str| rep.attr(n).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    Some(Rep {
        period,
        set,
        rep,
        kind,
        container,
        bandwidth: num("bandwidth"),
        height: num("height"),
        protected: set.kid("ContentProtection").is_some() || rep.kid("ContentProtection").is_some(),
    })
}

/// The best track of a kind; MP4 first when `prefer` says so.
fn best<'a, 'b>(reps: &'b [Rep<'a>], kind: Kind, prefer: Option<Box_>) -> Option<&'b Rep<'a>> {
    let of_kind: Vec<&Rep> = reps.iter().filter(|r| r.kind == kind && !r.protected).collect();
    let preferred: Vec<&Rep> = match prefer {
        Some(c) if of_kind.iter().any(|r| r.container == c) => of_kind.into_iter().filter(|r| r.container == c).collect(),
        _ => of_kind,
    };
    preferred.into_iter().max_by_key(|r| (r.height, r.bandwidth))
}

/// The video track a link asks for with `#rdm-video=<id>`, when it exists and is not protected.
fn wanted<'a, 'b>(reps: &'b [Rep<'a>], url: &str) -> Option<&'b Rep<'a>> {
    wanted_kind(reps, url, "rdm-video=", Kind::Video)
}

/// The audio track a link asks for with `#rdm-audio=<id>`, when it exists and is not protected.
fn wanted_audio<'a, 'b>(reps: &'b [Rep<'a>], url: &str) -> Option<&'b Rep<'a>> {
    wanted_kind(reps, url, "rdm-audio=", Kind::Audio)
}

fn wanted_kind<'a, 'b>(reps: &'b [Rep<'a>], url: &str, key: &str, kind: Kind) -> Option<&'b Rep<'a>> {
    let frag = url.split_once('#')?.1;
    let id = frag.split('&').find_map(|kv| kv.strip_prefix(key))?;
    let id = percent_encoding::percent_decode_str(id).decode_utf8().ok()?;
    reps.iter().find(|r| r.kind == kind && !r.protected && r.id() == id)
}

/// One track's pieces: the init piece (if any) and the media pieces.
struct Track {
    init: Option<Piece>,
    pieces: Vec<Piece>,
}

fn piece(url: String, range: Option<(u64, u64)>, seq: u64) -> Piece {
    Piece { url, range, key: Key::none(), seq, track: 0, offset_secs: 0.0, whole: false }
}

fn base_url(mpd_url: &str, mpd: &Node, rep: &Rep) -> Result<Url, Failure> {
    let mut base = Url::parse(mpd_url).map_err(|_| fail("bad video list link"))?;
    for level in [mpd, rep.period, rep.set, rep.rep] {
        if let Some(b) = level.kid("BaseURL") {
            base = base.join(b.text.trim()).map_err(|_| fail(format!("bad link in the video list: {}", b.text.trim())))?;
        }
    }
    Ok(base)
}

/// The attributes of an element that each level may give (`period` →
/// `set` → `rep`, later wins), and the deepest one of those elements.
fn merged<'a>(rep: &Rep<'a>, name: &str) -> Option<(Vec<(String, String)>, &'a Node)> {
    let mut attrs: Vec<(String, String)> = vec![];
    let mut deepest = None;
    for level in rep.levels() {
        if let Some(n) = level.kid(name) {
            for (k, v) in &n.attrs {
                attrs.retain(|(x, _)| x != k);
                attrs.push((k.clone(), v.clone()));
            }
            deepest = Some(n);
        }
    }
    deepest.map(|d| (attrs, d))
}

fn get<'a>(attrs: &'a [(String, String)], k: &str) -> Option<&'a str> {
    attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

async fn track(job: &Job, mpd_url: &str, mpd: &Node, rep: &Rep<'_>, period_secs: Option<f64>) -> Result<Track, Failure> {
    let base = base_url(mpd_url, mpd, rep)?;
    let join = |rel: &str| base.join(rel.trim()).map(|u| u.to_string()).map_err(|_| fail(format!("bad link in the video list: {rel}")));
    let id = rep.id().to_string();
    let bw = rep.bandwidth;

    if let Some((a, node)) = merged(rep, "SegmentTemplate") {
        let timescale: u64 = get(&a, "timescale").and_then(|v| v.parse().ok()).filter(|&t| t > 0).unwrap_or(1);
        let start: u64 = get(&a, "startNumber").and_then(|v| v.parse().ok()).unwrap_or(1);
        let media = get(&a, "media").ok_or_else(|| fail("the video list has no piece links"))?;
        let init = match get(&a, "initialization") {
            Some(t) => Some(piece(join(&fill(t, &id, bw, 0, 0))?, None, 0)),
            None => None,
        };
        // The timeline may sit at another level than the attributes.
        let timeline = rep.levels().iter().rev().find_map(|l| l.kid("SegmentTemplate").and_then(|t| t.kid("SegmentTimeline")));
        let _ = node;
        let end_ticks = period_secs.map(|s| (s * timescale as f64).round() as u64);
        let mut list: Vec<(u64, u64)> = vec![]; // (number, time)
        if let Some(tl) = timeline {
            let ss: Vec<&Node> = tl.kids("S").collect();
            let mut t: u64 = 0;
            let mut n = start;
            for (i, s) in ss.iter().enumerate() {
                if let Some(st) = s.attr("t").and_then(|v| v.parse().ok()) {
                    t = st;
                }
                let d: u64 = s.attr("d").and_then(|v| v.parse().ok()).filter(|&d| d > 0).ok_or_else(|| fail("a broken piece timeline"))?;
                let r: i64 = s.attr("r").and_then(|v| v.parse().ok()).unwrap_or(0);
                let count = if r >= 0 {
                    r as u64 + 1
                } else {
                    let until = ss
                        .get(i + 1)
                        .and_then(|nx| nx.attr("t"))
                        .and_then(|v| v.parse::<u64>().ok())
                        .or(end_ticks)
                        .ok_or_else(|| fail("the video list doesn't say how long the video is"))?;
                    until.saturating_sub(t).div_ceil(d)
                };
                for _ in 0..count {
                    list.push((n, t));
                    n = n.saturating_add(1);
                    t = t.saturating_add(d);
                    if list.len() > MAX_PIECES {
                        return Err(fail("the video list is too long"));
                    }
                }
            }
        } else {
            let d: u64 = get(&a, "duration").and_then(|v| v.parse().ok()).filter(|&d| d > 0).ok_or_else(|| fail("the video list has no piece length"))?;
            let count = match get(&a, "endNumber").and_then(|v| v.parse::<u64>().ok()) {
                Some(e) if e >= start => e.saturating_sub(start).saturating_add(1),
                _ => end_ticks.ok_or_else(|| fail("the video list doesn't say how long the video is"))?.div_ceil(d),
            };
            if count > MAX_PIECES as u64 {
                return Err(fail("the video list is too long"));
            }
            for i in 0..count {
                list.push((start.saturating_add(i), i.saturating_mul(d)));
            }
        }
        let mut pieces = Vec::with_capacity(list.len());
        for (i, (n, t)) in list.into_iter().enumerate() {
            pieces.push(piece(join(&fill(media, &id, bw, n, t))?, None, i as u64));
        }
        return Ok(Track { init, pieces });
    }

    if let Some((_, node)) = merged(rep, "SegmentList") {
        let init = node
            .kid("Initialization")
            .or_else(|| rep.levels().iter().rev().find_map(|l| l.kid("SegmentList").and_then(|s| s.kid("Initialization"))))
            .map(|i| -> Result<Piece, Failure> {
                let url = match i.attr("sourceURL") {
                    Some(u) => join(u)?,
                    None => base.to_string(),
                };
                Ok(piece(url, i.attr("range").and_then(parse_range), 0))
            })
            .transpose()?;
        let mut pieces = vec![];
        for (i, s) in node.kids("SegmentURL").enumerate() {
            if pieces.len() >= MAX_PIECES {
                return Err(fail("the video list is too long"));
            }
            let url = match s.attr("media") {
                Some(u) => join(u)?,
                None => base.to_string(),
            };
            pieces.push(piece(url, s.attr("mediaRange").and_then(parse_range), i as u64));
        }
        return Ok(Track { init, pieces });
    }

    // One file per track (SegmentBase or a bare BaseURL).
    let url = base.to_string();
    let sb = merged(rep, "SegmentBase");
    let index = sb.as_ref().and_then(|(a, _)| get(a, "indexRange")).and_then(parse_range);
    let init_range = sb.as_ref().and_then(|(_, n)| n.kid("Initialization")).and_then(|i| i.attr("range")).and_then(parse_range);
    let Some((io, il)) = index else {
        // No index: the file comes whole, as one piece.
        return Ok(Track { init: None, pieces: vec![Piece { whole: true, ..piece(url, None, 0) }] });
    };
    let idx = fetch(job, &url, Some((io, il))).await?;
    let ranges = mp4::sidx_ranges(&idx, io).map_err(fail)?;
    let init = piece(url.clone(), Some(init_range.unwrap_or((0, io))), 0);
    let pieces = ranges.into_iter().enumerate().map(|(i, r)| piece(url.clone(), Some(r), i as u64)).collect();
    Ok(Track { init: Some(init), pieces })
}

/// Reads a DASH list and lists what to fetch (supports single & multi-Period,
/// MP4 video+audio, and WebM video+audio).
pub(crate) async fn plan(job: &Job, text: &str, url: &str) -> Result<Media, Failure> {
    let mpd = parse_xml(text).map_err(|e| Failure::new(ErrorKind::WebPage, e))?;
    if mpd.name != "MPD" {
        return Err(Failure::new(ErrorKind::WebPage, "the link gave something else than a video list"));
    }
    if mpd.attr("type") == Some("dynamic") {
        return Err(fail("This is a live stream; RDM can only download finished videos."));
    }
    let periods: Vec<&Node> = mpd.kids("Period").collect();
    if periods.is_empty() {
        return Err(fail("the video list is empty"));
    }

    let spec = job.rec.media.as_ref();
    let want_v_id = spec.and_then(|s| s.video.as_deref());
    let want_a_id = spec.and_then(|s| s.audio.as_deref());
    let audio_only = spec.is_some_and(|s| s.audio_only);
    let want_h = spec.and_then(|s| s.height).filter(|&h| h > 0).map(|h| h as u64);

    let mpd_dur = mpd.attr("mediaPresentationDuration").and_then(parse_duration);

    // Precompute start and duration for each period.
    let mut period_times: Vec<(f64, Option<f64>)> = Vec::with_capacity(periods.len());
    let mut cursor = 0.0f64;
    for (i, p) in periods.iter().enumerate() {
        let start = p.attr("start").and_then(parse_duration).unwrap_or(cursor);
        let dur = p
            .attr("duration")
            .and_then(parse_duration)
            .or_else(|| {
                periods
                    .get(i + 1)
                    .and_then(|nx| nx.attr("start"))
                    .and_then(parse_duration)
                    .map(|ns| (ns - start).max(0.0))
            })
            .or_else(|| if periods.len() == 1 { mpd_dur } else { mpd_dur.map(|m| (m - start).max(0.0)) });
        period_times.push((start, dur));
        if let Some(d) = dur {
            cursor = start + d;
        }
    }

    // Collect candidate (period_idx, video, audio) per period.
    let mut saw_any_rep = false;
    let mut saw_any_unprotected = false;
    struct PeriodPick<'a> {
        idx: usize,
        start_secs: f64,
        dur_secs: Option<f64>,
        video: Option<Rep<'a>>,
        audio: Option<Rep<'a>>,
    }
    let mut picks: Vec<PeriodPick<'_>> = Vec::new();
    let explicit_v = want_v_id.is_some() || url.contains("#rdm-video=");
    let explicit_a = want_a_id.is_some() || url.contains("#rdm-audio=");

    for (idx, period) in periods.iter().enumerate() {
        let reps: Vec<Rep> = period
            .kids("AdaptationSet")
            .flat_map(|set| set.kids("Representation").filter_map(move |r| classify(period, set, r)))
            .collect();
        if !reps.is_empty() {
            saw_any_rep = true;
        }
        if reps.iter().any(|r| !r.protected) {
            saw_any_unprotected = true;
        }

        let pick_v = |reps: &[Rep<'_>]| -> Option<usize> {
            if let Some(id) = want_v_id {
                if let Some(pos) = reps.iter().position(|r| r.kind == Kind::Video && !r.protected && r.id() == id) {
                    return Some(pos);
                }
            }
            if let Some(w) = wanted(reps, url) {
                return reps.iter().position(|r| std::ptr::eq(r, w));
            }
            if let Some(h) = want_h {
                return reps
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.kind == Kind::Video && !r.protected)
                    .min_by_key(|(_, r)| (r.height.abs_diff(h), r.container != Box_::Mp4, std::cmp::Reverse(r.bandwidth)))
                    .map(|(i, _)| i);
            }
            best(reps, Kind::Video, Some(Box_::Mp4)).and_then(|b| reps.iter().position(|r| std::ptr::eq(r, b)))
        };

        let pick_a = |reps: &[Rep<'_>], prefer: Option<Box_>| -> Option<usize> {
            if let Some(id) = want_a_id {
                if let Some(pos) = reps.iter().position(|r| r.kind == Kind::Audio && !r.protected && r.id() == id) {
                    return Some(pos);
                }
            }
            if let Some(w) = wanted_audio(reps, url) {
                return reps.iter().position(|r| std::ptr::eq(r, w));
            }
            best(reps, Kind::Audio, prefer).and_then(|b| reps.iter().position(|r| std::ptr::eq(r, b)))
        };

        let (vi, ai) = if audio_only || (explicit_a && !explicit_v && wanted(&reps, url).is_none()) {
            (None, pick_a(&reps, Some(Box_::Mp4)))
        } else {
            let vi = pick_v(&reps);
            let prefer_box = vi.map(|i| reps[i].container).unwrap_or(Box_::Mp4);
            let ai = pick_a(&reps, Some(prefer_box));
            (vi, ai)
        };
        if vi.is_none() && ai.is_none() {
            continue;
        }
        let v_rep = vi.map(|i| Rep {
            period: reps[i].period,
            set: reps[i].set,
            rep: reps[i].rep,
            kind: reps[i].kind,
            container: reps[i].container,
            bandwidth: reps[i].bandwidth,
            height: reps[i].height,
            protected: reps[i].protected,
        });
        let a_rep = ai.map(|i| Rep {
            period: reps[i].period,
            set: reps[i].set,
            rep: reps[i].rep,
            kind: reps[i].kind,
            container: reps[i].container,
            bandwidth: reps[i].bandwidth,
            height: reps[i].height,
            protected: reps[i].protected,
        });
        picks.push(PeriodPick {
            idx,
            start_secs: period_times[idx].0,
            dur_secs: period_times[idx].1,
            video: v_rep,
            audio: a_rep,
        });
    }

    if !saw_any_rep {
        return Err(fail("the video list has no video or sound"));
    }
    if !saw_any_unprotected || picks.is_empty() {
        return Err(fail("This video is protected with DRM and cannot be downloaded."));
    }

    // If an explicit track id matched in a subset of periods, keep only matching periods.
    if let Some(vid) = want_v_id.or_else(|| {
        url.split_once('#')
            .and_then(|(_, f)| f.split('&').find_map(|kv| kv.strip_prefix("rdm-video=")))
    }) {
        let matched: Vec<_> = picks
            .iter()
            .filter(|p| p.video.as_ref().is_some_and(|v| v.id() == vid))
            .map(|p| p.idx)
            .collect();
        if !matched.is_empty() && matched.len() < picks.len() {
            picks.retain(|p| matched.contains(&p.idx));
        }
    }

    // Validate container compatibility BEFORE downloading any pieces.
    let first = &picks[0];
    let ext_of = |c: Box_, k: Kind| match (c, k) {
        (Box_::Mp4, Kind::Video) => "mp4",
        (Box_::Mp4, Kind::Audio) => "m4a",
        (Box_::WebM, _) => "webm",
        (Box_::Ts, _) => "ts",
    };

    let (first_box, has_v, has_a) = match (&first.video, &first.audio) {
        (Some(v), Some(a)) => {
            if v.container != a.container {
                return Err(fail(
                    "RDM cannot join video and audio of different container formats (e.g. WebM video with MP4 audio); choose matching formats or audio-only.",
                ));
            }
            if !matches!(v.container, Box_::Mp4 | Box_::WebM) {
                return Err(fail("RDM can join a separate sound track only for MP4 or WebM videos"));
            }
            (v.container, true, true)
        }
        (Some(v), None) => (v.container, true, false),
        (None, Some(a)) => (a.container, false, true),
        (None, None) => unreachable!(),
    };

    let base_offset = first.start_secs;
    let mut inits: Vec<Piece> = Vec::new();
    let mut all_pieces: Vec<Piece> = Vec::new();

    for (p_ord, pick) in picks.iter().enumerate() {
        let rel_offset = (pick.start_secs - base_offset).max(0.0);
        match (&pick.video, &pick.audio) {
            (Some(v), Some(a)) if has_v && has_a => {
                if v.container != first_box || a.container != first_box {
                    continue;
                }
                let mut vt = track(job, url, &mpd, v, pick.dur_secs).await?;
                let mut at = track(job, url, &mpd, a, pick.dur_secs).await?;
                if p_ord == 0 {
                    let (Some(vi), Some(ai)) = (vt.init, at.init) else {
                        return Err(fail("RDM can't join this video and its sound (missing init header)"));
                    };
                    inits = vec![vi, ai];
                }
                for p in &mut vt.pieces {
                    p.offset_secs = rel_offset;
                }
                for p in &mut at.pieces {
                    p.offset_secs = rel_offset;
                }
                all_pieces.extend(interleave(vt.pieces, at.pieces));
            }
            (Some(r), _) if has_v => {
                if r.container != first_box {
                    continue;
                }
                let mut t = track(job, url, &mpd, r, pick.dur_secs).await?;
                if p_ord == 0
                    && let Some(i) = t.init
                {
                    inits = vec![i];
                }
                for p in &mut t.pieces {
                    p.offset_secs = rel_offset;
                }
                all_pieces.extend(t.pieces);
            }
            (_, Some(r)) if has_a => {
                if r.container != first_box {
                    continue;
                }
                let mut t = track(job, url, &mpd, r, pick.dur_secs).await?;
                if p_ord == 0
                    && let Some(i) = t.init
                {
                    inits = vec![i];
                }
                for p in &mut t.pieces {
                    p.offset_secs = rel_offset;
                }
                all_pieces.extend(t.pieces);
            }
            _ => {}
        }
    }

    let kind = if has_v { Kind::Video } else { Kind::Audio };
    let mux = has_v && has_a;
    Ok(Media {
        inits,
        pieces: all_pieces,
        ended: true,
        ext: Some(ext_of(first_box, kind)),
        fmp4: first_box == Box_::Mp4,
        mux,
        webm_mux: mux && first_box == Box_::WebM,
        ts_mux: false,
        video_is_ts: false,
        audio_is_ts: false,
        duration_secs: mpd_dur.or_else(|| {
            let sum: f64 = picks.iter().filter_map(|p| p.dur_secs).sum();
            (sum > 0.0).then_some(sum)
        }),
    })
}

/// Video pieces (track 1) and sound pieces (track 2) in time order, so
/// the file plays while it is copied and seeks well.
pub(crate) fn interleave(v: Vec<Piece>, a: Vec<Piece>) -> Vec<Piece> {
    let (nv, na) = (v.len().max(1) as u128, a.len().max(1) as u128);
    let mut out = Vec::with_capacity(v.len() + a.len());
    let mut v = v.into_iter().enumerate().peekable();
    let mut a = a.into_iter().enumerate().peekable();
    loop {
        // i/nv <= j/na  ⇔  i*na <= j*nv
        let take_v = match (v.peek(), a.peek()) {
            (Some((i, _)), Some((j, _))) => *i as u128 * na <= *j as u128 * nv,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let (mut p, track) = if take_v { (v.next().unwrap().1, 1) } else { (a.next().unwrap().1, 2) };
        p.track = track;
        out.push(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_reader_handles_prefixes_comments_and_entities() {
        let x = parse_xml(
            "<?xml version=\"1.0\"?><!-- hi --><mpd:MPD xmlns:mpd='urn:x' type=\"static\"><BaseURL>a&amp;b/</BaseURL><Period><X a=\"1\"/></Period></mpd:MPD>",
        )
        .unwrap();
        assert_eq!(x.name, "MPD");
        assert_eq!(x.attr("type"), Some("static"));
        assert_eq!(x.kid("BaseURL").unwrap().text, "a&b/");
        assert_eq!(x.kid("Period").unwrap().kid("X").unwrap().attr("a"), Some("1"));
        assert!(parse_xml("<a").is_err());
    }

    #[test]
    fn durations_ranges_and_templates() {
        assert_eq!(parse_duration("PT1H2M3.5S"), Some(3723.5));
        assert_eq!(parse_duration("P1DT1S"), Some(86401.0));
        assert_eq!(parse_duration("PT"), Some(0.0));
        assert_eq!(parse_duration("1H"), None);
        assert_eq!(parse_range("100-199"), Some((100, 100)));
        assert_eq!(parse_range("9-1"), None);
        assert_eq!(fill("$RepresentationID$/seg-$Number%05d$.m4s", "v1", 0, 7, 0), "v1/seg-00007.m4s");
        assert_eq!(fill("t$Time$_$Bandwidth$$$x", "", 800, 0, 9000), "t9000_800$x");
    }

    #[test]
    fn interleaves_by_position() {
        let p = |s| piece(format!("u{s}"), None, s);
        let out = interleave((0..4).map(p).collect(), (0..2).map(p).collect());
        let tracks: Vec<u32> = out.iter().map(|p| p.track).collect();
        assert_eq!(tracks, vec![1, 2, 1, 1, 2, 1]);
    }

    #[test]
    fn picks_best_mp4_video_and_audio_and_skips_protected() {
        let x = parse_xml(
            r#"<MPD><Period>
              <AdaptationSet mimeType="video/webm"><Representation id="w" bandwidth="9000000" height="2160"/></AdaptationSet>
              <AdaptationSet mimeType="video/mp4"><Representation id="v1" bandwidth="1000" height="720"/><Representation id="v2" bandwidth="3000" height="1080"/></AdaptationSet>
              <AdaptationSet mimeType="video/mp4"><ContentProtection/><Representation id="drm" bandwidth="99999" height="4320"/></AdaptationSet>
              <AdaptationSet contentType="audio" mimeType="audio/mp4"><Representation id="a1" bandwidth="64000"/><Representation id="a2" bandwidth="128000"/></AdaptationSet>
              <AdaptationSet mimeType="text/vtt"><Representation id="s"/></AdaptationSet>
            </Period></MPD>"#,
        )
        .unwrap();
        let period = x.kid("Period").unwrap();
        let reps: Vec<Rep> = period.kids("AdaptationSet").flat_map(|s| s.kids("Representation").filter_map(move |r| classify(period, s, r))).collect();
        assert_eq!(best(&reps, Kind::Video, Some(Box_::Mp4)).unwrap().id(), "v2");
        assert_eq!(best(&reps, Kind::Audio, Some(Box_::Mp4)).unwrap().id(), "a2");
        // the browser's quality list picks one track by id; unknown or protected ids fall back to the best
        assert_eq!(wanted(&reps, "https://x/v.mpd#rdm-video=v1").unwrap().id(), "v1");
        assert!(wanted(&reps, "https://x/v.mpd#rdm-video=drm").is_none());
        assert!(wanted(&reps, "https://x/v.mpd#rdm-video=zz").is_none());
        assert!(wanted(&reps, "https://x/v.mpd").is_none());
    }
}
