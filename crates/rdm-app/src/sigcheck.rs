//! The signature of an entry of the update list: ECDSA P-256 with SHA-256, checked by Windows (CNG).
//! The same file is used by the other apps of the list: it needs only std and the `windows` crate
//! (feature `Win32_Security_Cryptography`).
//!
//! Signed text (UTF-8, no newline at the end): `wintools-update-v1\n<key>\n<version>\n<size>\n<sha256>`,
//! where `<key>` is the entry's name in the list. `sig` is base64 of r||s (64 bytes).

use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALGORITHM, BCRYPT_ECDSA_PUBLIC_P256_MAGIC, BCRYPT_FLAGS,
    BCRYPT_KEY_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptDestroyKey, BCryptHash, BCryptImportKeyPair, BCryptOpenAlgorithmProvider, BCryptVerifySignature,
};
use windows::core::PCWSTR;

/// x||y of the key the list is signed with.
const PUBLIC_KEY: &str = "a8a7da010fb5fe0e1bdbdd7fbbe97fdb90416c33805a7afd04abc1dbfc9cdaad38d6c4334150a1155e78bde05847f72d714de0d10ae6b6a4a6c2c2d523b44634";

/// `sig` is the signature of this entry.
pub fn verify(key: &str, version: &str, size: u64, sha256: &str, sig: &str) -> bool {
    let text = format!("wintools-update-v1\n{key}\n{version}\n{size}\n{}", sha256.to_ascii_lowercase());
    let Some(sig) = base64(sig).filter(|s| s.len() == 64) else { return false };
    check(text.as_bytes(), &sig)
}

fn check(text: &[u8], sig: &[u8]) -> bool {
    // BCRYPT_ECCKEY_BLOB: magic, length of one coordinate, x, y
    let mut blob = BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes().to_vec();
    blob.extend_from_slice(&32u32.to_le_bytes());
    for i in (0..PUBLIC_KEY.len()).step_by(2) {
        let Ok(b) = u8::from_str_radix(&PUBLIC_KEY[i..i + 2], 16) else { return false };
        blob.push(b);
    }
    let mut hash = [0u8; 32];
    let Some(sha) = Algorithm::open(BCRYPT_SHA256_ALGORITHM) else { return false };
    let Some(ecdsa) = Algorithm::open(BCRYPT_ECDSA_P256_ALGORITHM) else { return false };
    // SAFETY: the handles live for the calls, every buffer is passed with its own length.
    unsafe {
        if BCryptHash(sha.0, None, text, &mut hash).0 != 0 {
            return false;
        }
        let mut key = BCRYPT_KEY_HANDLE::default();
        if BCryptImportKeyPair(ecdsa.0, None, BCRYPT_ECCPUBLIC_BLOB, &mut key, &blob, 0).0 != 0 {
            return false;
        }
        let good = BCryptVerifySignature(key, None, &hash, sig, BCRYPT_FLAGS(0)).0 == 0;
        let _ = BCryptDestroyKey(key);
        good
    }
}

struct Algorithm(BCRYPT_ALG_HANDLE);

impl Algorithm {
    fn open(name: PCWSTR) -> Option<Algorithm> {
        let mut h = BCRYPT_ALG_HANDLE::default();
        // SAFETY: an out pointer of the right type; closed on drop.
        let ok = unsafe { BCryptOpenAlgorithmProvider(&mut h, name, PCWSTR::null(), BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)) };
        (ok.0 == 0).then_some(Algorithm(h))
    }
}

impl Drop for Algorithm {
    fn drop(&mut self) {
        // SAFETY: opened in `open`.
        unsafe {
            let _ = BCryptCloseAlgorithmProvider(self.0, 0);
        }
    }
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut n) = (0u32, 0u32);
    for c in s.trim().trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6 | v as u32) & 0xFFFFFF;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::verify;

    #[test]
    fn only_the_signed_entry_passes() {
        let sum = "3881f9d70444b4f283cb7ca3852c1a05ca6737926659ee7d2642310e32e265f7";
        let sig = "QdHY6zClMlhvFKSeYDMLpBTEOFbAx1i4jUiKhcE89Jfkwhv8H6C/MYNIuyFFfOJgQxXxPz6KcQVvlbLkZDaEuw==";
        assert!(verify("es", "0.2.4", 3305040, sum, sig));
        assert!(verify("es", "0.2.4", 3305040, &sum.to_uppercase(), sig));
        assert!(!verify("es", "0.2.4", 3305041, sum, sig));
        assert!(!verify("es", "0.2.5", 3305040, sum, sig));
        assert!(!verify("es", "0.2.4", 3305040, &sum.replacen('3', "4", 1), sig));
        assert!(!verify("rdm", "0.2.4", 3305040, sum, sig));
        assert!(!verify("es", "0.2.4", 3305040, sum, ""));
        assert!(!verify("es", "0.2.4", 3305040, sum, &sig.replacen('Q', "R", 1)));
    }
}
