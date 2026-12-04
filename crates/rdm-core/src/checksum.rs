use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksumKind {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl ChecksumKind {
    fn hex_len(self) -> usize {
        match self {
            ChecksumKind::Md5 => 32,
            ChecksumKind::Sha1 => 40,
            ChecksumKind::Sha256 => 64,
            ChecksumKind::Sha512 => 128,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ChecksumKind::Md5 => "MD5",
            ChecksumKind::Sha1 => "SHA-1",
            ChecksumKind::Sha256 => "SHA-256",
            ChecksumKind::Sha512 => "SHA-512",
        }
    }
}

/// An expected digest, lower-case hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checksum {
    pub kind: ChecksumKind,
    pub hex: String,
}

impl Checksum {
    /// Parses what people paste: `sha256:ab12..`, `SHA-256 = AB12..`,
    /// `ab12..  file.iso` (sha256sum output) or a bare hex digest, whose
    /// length picks the kind.
    pub fn parse(input: &str) -> Option<Checksum> {
        let s = input.trim();
        let (label, rest) = match s.find([':', '=']) {
            Some(i) => (Some(&s[..i]), &s[i + 1..]),
            None => (None, s),
        };
        let hex: String = rest.split_whitespace().next()?.to_ascii_lowercase();
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let kind = match label {
            Some(l) => {
                let l: String =
                    l.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
                match l.as_str() {
                    "md5" => ChecksumKind::Md5,
                    "sha1" => ChecksumKind::Sha1,
                    "sha256" => ChecksumKind::Sha256,
                    "sha512" => ChecksumKind::Sha512,
                    _ => return None,
                }
            }
            None => match hex.len() {
                32 => ChecksumKind::Md5,
                40 => ChecksumKind::Sha1,
                64 => ChecksumKind::Sha256,
                128 => ChecksumKind::Sha512,
                _ => return None,
            },
        };
        (hex.len() == kind.hex_len()).then_some(Checksum { kind, hex })
    }
}

impl std::fmt::Display for Checksum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.kind.name().to_ascii_lowercase().replace('-', ""), self.hex)
    }
}

fn hash_reader<D: sha2::Digest>(mut r: impl Read) -> std::io::Result<String> {
    let mut d = D::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        d.update(&buf[..n]);
    }
    let out = d.finalize();
    let mut hex = String::with_capacity(out.len() * 2);
    for b in out.iter() {
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

/// Hashes a file (blocking). Returns lower-case hex.
pub fn compute_file_checksum(path: &Path, kind: ChecksumKind) -> std::io::Result<String> {
    let f = std::fs::File::open(path)?;
    match kind {
        ChecksumKind::Md5 => hash_reader::<md5::Md5>(f),
        ChecksumKind::Sha1 => hash_reader::<sha1::Sha1>(f),
        ChecksumKind::Sha256 => hash_reader::<sha2::Sha256>(f),
        ChecksumKind::Sha512 => hash_reader::<sha2::Sha512>(f),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn parses_common_forms() {
        let c = Checksum::parse(&format!("sha256:{SHA256_ABC}")).unwrap();
        assert_eq!(c.kind, ChecksumKind::Sha256);
        let c = Checksum::parse(&format!("SHA-256 = {}", SHA256_ABC.to_uppercase())).unwrap();
        assert_eq!(c.hex, SHA256_ABC);
        let c = Checksum::parse(&format!("{SHA256_ABC}  ubuntu.iso")).unwrap();
        assert_eq!(c.kind, ChecksumKind::Sha256);
        let c = Checksum::parse("900150983cd24fb0d6963f7d28e17f72").unwrap();
        assert_eq!(c.kind, ChecksumKind::Md5);
        assert!(Checksum::parse("sha256:abc").is_none());
        assert!(Checksum::parse("xyz").is_none());
        assert!(Checksum::parse("crc32:12345678").is_none());
    }

    #[test]
    fn hashes_file() {
        let dir = std::env::temp_dir().join(format!("rdm-ck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("abc.txt");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(compute_file_checksum(&p, ChecksumKind::Sha256).unwrap(), SHA256_ABC);
        assert_eq!(
            compute_file_checksum(&p, ChecksumKind::Md5).unwrap(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            compute_file_checksum(&p, ChecksumKind::Sha1).unwrap(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
