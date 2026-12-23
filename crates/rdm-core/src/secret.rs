//! Secrets at rest (browser cookies, proxy passwords).
//!
//! On Windows the text is sealed with DPAPI for the current user, so another
//! user or a copied file cannot read it. Stored as `dpapi:<hex>`. Plain values
//! from older versions still load and are sealed on the next save.

const PREFIX: &str = "dpapi:";

/// Seals `plain` for the current user. Falls back to the plain text if the
/// system refuses (never loses the value).
pub(crate) fn protect(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    match sys::protect(plain.as_bytes()) {
        Some(sealed) => format!("{PREFIX}{}", hex(&sealed)),
        None => plain.to_string(),
    }
}

/// Opens a value written by [`protect`]. Plain text passes through. A value
/// that can't be opened (another user, another PC) becomes empty.
pub(crate) fn unprotect(stored: &str) -> String {
    let Some(h) = stored.strip_prefix(PREFIX) else { return stored.to_string() };
    unhex(h).and_then(|b| sys::unprotect(&b)).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default()
}

fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// Serde helper: request headers (cookies, authorization) saved sealed.
pub(crate) mod headers {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Sealed(String),
        Plain(Vec<(String, String)>),
    }

    pub fn serialize<S: Serializer>(h: &[(String, String)], s: S) -> Result<S::Ok, S::Error> {
        if h.is_empty() {
            return Vec::<(String, String)>::new().serialize(s);
        }
        let json = serde_json::to_string(h).map_err(serde::ser::Error::custom)?;
        super::protect(&json).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(String, String)>, D::Error> {
        Ok(match Stored::deserialize(d)? {
            Stored::Plain(v) => v,
            Stored::Sealed(t) => serde_json::from_str(&super::unprotect(&t)).unwrap_or_default(),
        })
    }
}

/// Serde helper: one text value (a proxy address that may hold a password).
pub(crate) mod text {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &str, s: S) -> Result<S::Ok, S::Error> {
        // Only an address with a user:password part is worth sealing.
        if v.contains('@') { super::protect(v).serialize(s) } else { v.serialize(s) }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        Ok(super::unprotect(&String::deserialize(d)?))
    }
}

/// Serde helper: optional binary body (POST payload) saved DPAPI-sealed as hex.
pub(crate) mod bytes_opt {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            None => Option::<String>::None.serialize(s),
            Some(b) => {
                let hexed = super::hex(b);
                Some(super::protect(&hexed)).serialize(s)
            }
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let Some(stored) = Option::<String>::deserialize(d)? else {
            return Ok(None);
        };
        let plain = super::unprotect(&stored);
        Ok(super::unhex(&plain))
    }
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn run(input: &[u8], seal: bool) -> Option<Vec<u8>> {
        let inp = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: valid in/out blobs; the output buffer is freed with LocalFree.
        let ok = unsafe {
            if seal {
                CryptProtectData(
                    &inp,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &inp,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            }
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        // SAFETY: DPAPI returned `cbData` bytes at `pbData`.
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe { LocalFree(out.pbData as _) };
        Some(v)
    }

    pub fn protect(b: &[u8]) -> Option<Vec<u8>> {
        run(b, true)
    }

    pub fn unprotect(b: &[u8]) -> Option<Vec<u8>> {
        run(b, false)
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn protect(_b: &[u8]) -> Option<Vec<u8>> {
        None
    }

    pub fn unprotect(_b: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_plain_passthrough() {
        let s = protect("Cookie: a=1");
        assert_eq!(unprotect(&s), "Cookie: a=1");
        if cfg!(windows) {
            assert!(s.starts_with(PREFIX) && !s.contains("a=1"), "{s}");
        }
        assert_eq!(unprotect("plain"), "plain");
        assert_eq!(unprotect("dpapi:zz"), "");
    }

    #[test]
    fn headers_old_and_new_forms() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct R {
            #[serde(with = "headers")]
            h: Vec<(String, String)>,
        }
        let r = R { h: vec![("Cookie".into(), "sid=secret".into())] };
        let json = serde_json::to_string(&r).unwrap();
        if cfg!(windows) {
            assert!(!json.contains("secret"), "{json}");
        }
        let back: R = serde_json::from_str(&json).unwrap();
        assert_eq!(back.h, r.h);
        let old: R = serde_json::from_str(r#"{"h":[["Cookie","x"]]}"#).unwrap();
        assert_eq!(old.h, vec![("Cookie".to_string(), "x".to_string())]);
    }
}
