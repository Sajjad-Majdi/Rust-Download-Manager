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

/// Writes `<data_dir>/browser/host.json` pointing at `host_exe`.
pub fn write_manifest(data_dir: &Path, host_exe: &Path) -> std::io::Result<PathBuf> {
    let dir = data_dir.join("browser");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("host.json");
    let bytes = serde_json::to_vec_pretty(&manifest(host_exe)).map_err(std::io::Error::other)?;
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// Writes the native messaging host manifest and registers it for Chrome and Edge.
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
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".config/google-chrome", ".config/microsoft-edge"] {
            let nm = home.join(d).join("NativeMessagingHosts");
            if home.join(d).exists() && std::fs::create_dir_all(&nm).is_ok() {
                let _ = std::fs::copy(&manifest_path, nm.join(format!("{HOST_NAME}.json")));
            }
        }
    }
    let _ = manifest_path;
    Ok(())
}

/// Removes the Chrome and Edge native messaging host registrations.
pub fn unregister() {
    #[cfg(windows)]
    {
        win::delete_key(CHROME_REG_KEY);
        win::delete_key(EDGE_REG_KEY);
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".config/google-chrome", ".config/microsoft-edge"] {
            let _ = std::fs::remove_file(home.join(d).join("NativeMessagingHosts").join(format!("{HOST_NAME}.json")));
        }
    }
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
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW,
    };

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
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
    fn write_manifest_creates_host_json() {
        let dir = std::env::temp_dir().join(format!("rdm-host-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = write_manifest(&dir, Path::new(r"C:\RDM\rdm-host.exe")).unwrap();
        assert!(p.ends_with("host.json") && p.exists());
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["allowed_origins"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
