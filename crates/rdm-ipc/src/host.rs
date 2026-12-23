//! Native messaging host registration for Chrome and Edge.
//! Shared by `rdm-host --register/--unregister` and `rdm-app`.

use std::path::{Path, PathBuf};

/// Chrome extension id, fixed by the key in the Chrome build manifest.
pub const CHROME_EXTENSION_ID: &str = "ohhfgkpjbdjmpbblkhaakdghjijhiibj";
/// Edge extension id, fixed by the key in the Edge build manifest.
pub const EDGE_EXTENSION_ID: &str = "ehmbnclaleeimllocdibaalphcmcdmjb";
/// Native messaging host name used by both extension builds.
pub const HOST_NAME: &str = "org.rdm.host";

pub const CHROME_REG_KEY: &str = r"Software\Google\Chrome\NativeMessagingHosts\org.rdm.host";
pub const EDGE_REG_KEY: &str = r"Software\Microsoft\Edge\NativeMessagingHosts\org.rdm.host";
pub const CHROMIUM_REG_KEY: &str = r"Software\Chromium\NativeMessagingHosts\org.rdm.host";

/// JSON manifest allowing both the Chrome and Edge extension IDs.
pub fn manifest(host_exe: &Path) -> serde_json::Value {
    serde_json::json!({
        "name": HOST_NAME,
        "description": "RDM download manager",
        "path": host_exe,
        "type": "stdio",
        "allowed_origins": [
            format!("chrome-extension://{CHROME_EXTENSION_ID}/"),
            format!("chrome-extension://{EDGE_EXTENSION_ID}/"),
        ],
    })
}

/// Checks whether a manifest file on disk matches `host_exe` and allows both Chrome & Edge IDs.
pub fn manifest_valid(path: &Path, host_exe: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return false };
    if v.get("name").and_then(|x| x.as_str()) != Some(HOST_NAME)
        || v.get("type").and_then(|x| x.as_str()) != Some("stdio")
    {
        return false;
    }
    let Some(p) = v.get("path").and_then(|x| x.as_str()) else { return false };
    let same_path = if cfg!(windows) {
        p.eq_ignore_ascii_case(&host_exe.display().to_string())
    } else {
        Path::new(p) == host_exe
    };
    if !same_path {
        return false;
    }
    let Some(origins) = v.get("allowed_origins").and_then(|x| x.as_array()) else { return false };
    let chrome = format!("chrome-extension://{CHROME_EXTENSION_ID}/");
    let edge = format!("chrome-extension://{EDGE_EXTENSION_ID}/");
    origins.iter().any(|o| o.as_str() == Some(chrome.as_str()))
        && origins.iter().any(|o| o.as_str() == Some(edge.as_str()))
}

/// Writes both `<data_dir>/browser/host.json` and `<data_dir>/browser/chrome-host.json`
/// (older registry entries may still point to `chrome-host.json`) pointing at `host_exe`
/// with both Chrome and Edge extension IDs. Returns the path to `host.json`.
pub fn write_manifest(data_dir: &Path, host_exe: &Path) -> std::io::Result<PathBuf> {
    let dir = data_dir.join("browser");
    std::fs::create_dir_all(&dir)?;
    let bytes = serde_json::to_vec_pretty(&manifest(host_exe)).map_err(std::io::Error::other)?;
    let primary = dir.join("host.json");
    let legacy = dir.join("chrome-host.json");
    std::fs::write(&primary, &bytes)?;
    std::fs::write(&legacy, &bytes)?;
    Ok(primary)
}

/// Repairs `host.json` and `chrome-host.json` in `data_dir` if either is missing or wrong.
/// Does not touch the Windows registry (safe in tests). Returns `true` if repaired.
pub fn repair_manifests(data_dir: &Path, host_exe: &Path) -> std::io::Result<bool> {
    let dir = data_dir.join("browser");
    let primary = dir.join("host.json");
    let legacy = dir.join("chrome-host.json");
    if manifest_valid(&primary, host_exe) && manifest_valid(&legacy, host_exe) {
        return Ok(false);
    }
    write_manifest(data_dir, host_exe)?;
    Ok(true)
}

/// Writes the native messaging host manifests (`host.json` + `chrome-host.json`)
/// and registers them for Chrome, Edge, and (best-effort) Chromium.
pub fn register(data_dir: &Path, host_exe: &Path) -> std::io::Result<()> {
    if !host_exe.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("host executable not found: {}", host_exe.display()),
        ));
    }
    let manifest_path = write_manifest(data_dir, host_exe)?;
    #[cfg(windows)]
    {
        let p = manifest_path.display().to_string();
        win::write_default_string(CHROME_REG_KEY, &p)?;
        win::write_default_string(EDGE_REG_KEY, &p)?;
        let _ = win::write_default_string(CHROMIUM_REG_KEY, &p);
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".config/google-chrome", ".config/microsoft-edge", ".config/chromium"] {
            let nm = home.join(d).join("NativeMessagingHosts");
            if home.join(d).exists() && std::fs::create_dir_all(&nm).is_ok() {
                let _ = std::fs::copy(&manifest_path, nm.join(format!("{HOST_NAME}.json")));
            }
        }
    }
    let _ = manifest_path;
    Ok(())
}

/// Repairs missing or wrong `host.json`, `chrome-host.json`, or browser registry entries
/// at startup (F-35). Safe to call on every start; skips registry writes when everything
/// already matches.
pub fn repair_registration(data_dir: &Path, host_exe: &Path) -> std::io::Result<bool> {
    if !host_exe.exists() {
        return Ok(false);
    }
    let mut changed = repair_manifests(data_dir, host_exe)?;
    let manifest_path = data_dir.join("browser").join("host.json");
    #[cfg(windows)]
    {
        let want = manifest_path.display().to_string();
        for (key, required) in [(CHROME_REG_KEY, true), (EDGE_REG_KEY, true), (CHROMIUM_REG_KEY, false)] {
            let cur = win::read_default_string(key);
            let ok = cur.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(&want));
            if !ok {
                let r = win::write_default_string(key, &want);
                if r.is_ok() {
                    changed = true;
                } else if required {
                    r?;
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".config/google-chrome", ".config/microsoft-edge", ".config/chromium"] {
            let nm = home.join(d).join("NativeMessagingHosts");
            let dst = nm.join(format!("{HOST_NAME}.json"));
            if home.join(d).exists() && !manifest_valid(&dst, host_exe) && std::fs::create_dir_all(&nm).is_ok() {
                let _ = std::fs::copy(&manifest_path, &dst);
                changed = true;
            }
        }
    }
    let _ = manifest_path;
    Ok(changed)
}

/// Removes the Chrome, Edge, and Chromium native messaging host registrations and manifests.
pub fn unregister() {
    #[cfg(windows)]
    {
        win::delete_key(CHROME_REG_KEY);
        win::delete_key(EDGE_REG_KEY);
        win::delete_key(CHROMIUM_REG_KEY);
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".config/google-chrome", ".config/microsoft-edge", ".config/chromium"] {
            let _ = std::fs::remove_file(home.join(d).join("NativeMessagingHosts").join(format!("{HOST_NAME}.json")));
        }
    }
    let dir = data_dir().join("browser");
    let _ = std::fs::remove_file(dir.join("host.json"));
    let _ = std::fs::remove_file(dir.join("chrome-host.json"));
}

/// Default per-user data directory (`%LOCALAPPDATA%\RDM` on Windows), respecting `RDM_DATA`.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RDM_DATA").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()) {
        return PathBuf::from(local).join("RDM");
    }
    std::env::temp_dir().join("RDM")
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteKeyW, RegGetValueW, RegSetValueExW,
    };

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    pub fn read_default_string(key: &str) -> Option<String> {
        let k = wide(OsStr::new(key));
        let n = wide(OsStr::new(""));
        let mut buf = [0u16; 1024];
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: valid null-terminated strings and UTF-16 buffer.
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr() as *mut _,
                &mut bytes,
            )
        };
        if r != 0 {
            return None;
        }
        let words = (bytes as usize / 2).min(buf.len());
        let len = buf[..words].iter().position(|&c| c == 0).unwrap_or(words);
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    pub fn write_default_string(key: &str, value: &str) -> io::Result<()> {
        let k = wide(OsStr::new(key));
        let mut h: HKEY = null_mut();
        // SAFETY: valid null-terminated key path and out-pointer.
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                0,
                null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                null(),
                &mut h,
                null_mut(),
            )
        };
        if r != 0 {
            return Err(io::Error::from_raw_os_error(r as i32));
        }
        let n = wide(OsStr::new(""));
        let v = wide(OsStr::new(value));
        // SAFETY: valid handle and null-terminated UTF-16 value.
        let r2 = unsafe {
            let r2 = RegSetValueExW(h, n.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32);
            RegCloseKey(h);
            r2
        };
        if r2 != 0 {
            return Err(io::Error::from_raw_os_error(r2 as i32));
        }
        Ok(())
    }

    pub fn delete_key(key: &str) {
        let k = wide(OsStr::new(key));
        // SAFETY: valid null-terminated key path under HKCU.
        unsafe {
            RegDeleteKeyW(HKEY_CURRENT_USER, k.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_allows_chrome_and_edge_only() {
        let m = manifest(Path::new(r"C:\RDM\rdm-host.exe"));
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["type"], "stdio");
        assert!(m.get("allowed_extensions").is_none());
        let origins: Vec<&str> = m["allowed_origins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            origins,
            vec![
                format!("chrome-extension://{CHROME_EXTENSION_ID}/"),
                format!("chrome-extension://{EDGE_EXTENSION_ID}/"),
            ]
        );
    }

    #[test]
    fn write_manifest_creates_host_and_chrome_host_json_and_repairs() {
        let dir = std::env::temp_dir().join(format!("rdm-host-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exe = Path::new(r"C:\RDM\rdm-host.exe");
        let p = write_manifest(&dir, exe).unwrap();
        let legacy = dir.join("browser").join("chrome-host.json");
        assert!(p.ends_with("host.json") && p.exists());
        assert!(legacy.exists());
        for f in [&p, &legacy] {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(f).unwrap()).unwrap();
            assert_eq!(v["allowed_origins"].as_array().unwrap().len(), 2);
            assert!(manifest_valid(f, exe));
        }
        // No repair needed when both are valid.
        assert!(!repair_manifests(&dir, exe).unwrap());
        // Corrupt chrome-host.json with wrong path / missing Edge ID -> repaired!
        std::fs::write(&legacy, br#"{"name":"org.rdm.host","path":"C:\\Old\\rdm-host.exe","type":"stdio","allowed_origins":["chrome-extension://ohhfgkpjbdjmpbblkhaakdghjijhiibj/"]}"#).unwrap();
        assert!(!manifest_valid(&legacy, exe));
        assert!(repair_manifests(&dir, exe).unwrap());
        assert!(manifest_valid(&legacy, exe));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
