use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;

/// File name from a `Content-Disposition` header. Prefers the RFC 5987
/// `filename*=UTF-8''...` form, which is how servers send Persian names.
pub fn from_content_disposition(raw: &[u8]) -> Option<String> {
    let value = String::from_utf8_lossy(raw);
    let mut plain: Option<String> = None;
    for part in split_params(&value) {
        let Some((k, v)) = part.split_once('=') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        if k == "filename*" {
            // charset'lang'percent-encoded
            let mut it = v.splitn(3, '\'');
            let (charset, _lang, enc) = (it.next()?, it.next(), it.next());
            let enc = enc.unwrap_or(charset);
            let bytes: Vec<u8> = percent_decode_str(enc.trim_matches('"')).collect();
            let s = if charset.eq_ignore_ascii_case("utf-8") || enc == charset {
                String::from_utf8(bytes).ok()
            } else {
                // ISO-8859-1: bytes map 1:1 to code points.
                Some(bytes.iter().map(|&b| b as char).collect())
            };
            if let Some(s) = s.filter(|s| !s.trim().is_empty()) {
                return Some(s);
            }
        } else if k == "filename" && plain.is_none() {
            let unq = unquote(v);
            let decoded = if unq.contains('%') {
                percent_decode_str(&unq).decode_utf8().map(|c| c.into_owned()).unwrap_or(unq)
            } else {
                unq
            };
            if !decoded.trim().is_empty() {
                plain = Some(decoded);
            }
        }
    }
    plain
}

/// Splits `a; b="x;y"; c` on `;` outside quotes.
fn split_params(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in s.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let mut out = String::new();
        let mut esc = false;
        for c in v[1..v.len() - 1].chars() {
            if esc {
                out.push(c);
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else {
                out.push(c);
            }
        }
        out
    } else {
        v.to_string()
    }
}

/// File name from the last part of a URL path.
pub fn from_url(url: &str) -> Option<String> {
    let no_frag = url.split('#').next()?;
    let no_query = no_frag.split('?').next()?;
    let after_scheme = no_query.split_once("://").map(|(_, r)| r).unwrap_or(no_query);
    let path = after_scheme.split_once('/').map(|(_, p)| p)?;
    let last = path.rsplit('/').find(|s| !s.is_empty())?;
    let decoded = percent_decode_str(last).decode_utf8_lossy().into_owned();
    (!decoded.trim().is_empty()).then_some(decoded)
}

/// A likely extension for a MIME type, for names without one.
pub fn ext_for_mime(mime: &str) -> Option<&'static str> {
    let m = mime.split(';').next()?.trim().to_ascii_lowercase();
    Some(match m.as_str() {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "video/quicktime" => "mov",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-rar-compressed" | "application/vnd.rar" => "rar",
        "application/x-7z-compressed" => "7z",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-msdownload" | "application/x-msdos-program" => "exe",
        "application/x-msi" => "msi",
        "application/vnd.android.package-archive" => "apk",
        "application/x-iso9660-image" => "iso",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "text/plain" => "txt",
        "text/html" => "html",
        "application/json" => "json",
        _ => return None,
    })
}

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Makes a name safe for Windows (and every other OS).
pub fn sanitize_file_name(name: &str) -> String {
    // Keep only the last path component if a server sends a path.
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut s: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            // Bidi controls can disguise extensions ("exe" shown as "txt").
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '_',
            c => c,
        })
        .collect();
    s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() || s == "." || s == ".." {
        return "download".into();
    }
    let stem_upper = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if RESERVED.contains(&stem_upper.as_str()) {
        s.insert(0, '_');
    }
    truncate_keep_ext(&s, 180)
}

fn truncate_keep_ext(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let (stem, ext) = split_ext(s);
    let ext_part = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let budget = max_bytes.saturating_sub(ext_part.len());
    let mut cut = budget.min(stem.len());
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{}", &stem[..cut], ext_part)
}

/// `movie.mkv` -> (`movie`, `mkv`); `a.tar.gz` -> (`a`, `tar.gz`).
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 => {
            if let Some(inner) = stem.strip_suffix(".tar")
                && !inner.is_empty() {
                    return (inner, &name[inner.len() + 1..]);
                }
            (stem, ext)
        }
        _ => (name, ""),
    }
}

/// First of `name`, `name (1)`, `name (2)`, ... in `dir` for which `taken` is false.
pub fn unique_path(dir: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = split_ext(name);
    for i in 1.. {
        let candidate =
            if ext.is_empty() { format!("{stem} ({i})") } else { format!("{stem} ({i}).{ext}") };
        let p = dir.join(candidate);
        if !taken(&p) {
            return p;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_disposition_forms() {
        assert_eq!(
            from_content_disposition(b"attachment; filename=\"report.pdf\"").as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            from_content_disposition(b"attachment; filename=plain.zip").as_deref(),
            Some("plain.zip")
        );
        // Persian name, RFC 5987, wins over the ASCII fallback.
        assert_eq!(
            from_content_disposition(
                b"attachment; filename=\"fallback.txt\"; filename*=UTF-8''%D8%B3%D9%84%D8%A7%D9%85.txt"
            )
            .as_deref(),
            Some("سلام.txt")
        );
        assert_eq!(
            from_content_disposition(b"inline; filename=\"a;b \\\"q\\\".txt\"").as_deref(),
            Some("a;b \"q\".txt")
        );
        // Raw UTF-8 bytes in the header.
        assert_eq!(
            from_content_disposition("attachment; filename=\"فیلم.mp4\"".as_bytes()).as_deref(),
            Some("فیلم.mp4")
        );
        assert_eq!(from_content_disposition(b"attachment"), None);
    }

    #[test]
    fn url_names() {
        assert_eq!(from_url("https://x.com/a/b/file.zip?x=1#y").as_deref(), Some("file.zip"));
        assert_eq!(from_url("https://x.com/a/%D9%81.mp3").as_deref(), Some("ف.mp3"));
        assert_eq!(from_url("https://x.com/dir/").as_deref(), Some("dir"));
        assert_eq!(from_url("https://x.com"), None);
        assert_eq!(from_url("https://x.com/"), None);
    }

    #[test]
    fn sanitizes() {
        assert_eq!(sanitize_file_name("a<b>c:d\"e|f?g*h.txt"), "a_b_c_d_e_f_g_h.txt");
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("C:\\x\\y.exe"), "y.exe");
        assert_eq!(sanitize_file_name("con.txt"), "_con.txt");
        assert_eq!(sanitize_file_name("name. . "), "name");
        assert_eq!(sanitize_file_name("   "), "download");
        assert_eq!(sanitize_file_name("evil\u{202E}txt.exe"), "evil_txt.exe");
        let long = format!("{}.mkv", "ب".repeat(200));
        let s = sanitize_file_name(&long);
        assert!(s.len() <= 180 && s.ends_with(".mkv"));
    }

    #[test]
    fn unique_names() {
        let taken = ["a.txt", "a (1).txt", "x.tar.gz"];
        let dir = Path::new("/d");
        let is_taken = |p: &Path| taken.iter().any(|t| dir.join(t) == p);
        assert_eq!(unique_path(dir, "a.txt", is_taken), dir.join("a (2).txt"));
        assert_eq!(unique_path(dir, "x.tar.gz", is_taken), dir.join("x (1).tar.gz"));
        assert_eq!(unique_path(dir, "new", is_taken), dir.join("new"));
    }
}
