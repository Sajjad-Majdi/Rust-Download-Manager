//! Small operating-system services: Mark of the Web, disk facts, Recycle
//! Bin, keep-awake, power actions and the system proxy fingerprint.
//! Everything degrades to a harmless no-op off Windows.

use std::path::Path;

/// What the engine needs to know about the disk a file goes to.
#[derive(Debug, Clone, Default)]
pub(crate) struct DiskInfo {
    /// File system name, upper case ("NTFS", "EXFAT", "FAT32", "REFS").
    pub fs: String,
    pub free: Option<u64>,
}

impl DiskInfo {
    /// Sparse files work: writes far into a file cost nothing up front.
    pub fn sparse(&self) -> bool {
        self.fs.is_empty() || self.fs == "NTFS" || self.fs == "REFS"
    }

    /// Biggest file the file system can hold.
    pub fn max_file(&self) -> Option<u64> {
        (self.fs == "FAT32" || self.fs == "FAT").then_some(u32::MAX as u64)
    }
}

/// Puts the computer to sleep (the app calls this when the Later list ends).
pub fn sleep_now() -> std::io::Result<()> {
    imp::sleep_now()
}

/// Shuts Windows down in 60 seconds; `shutdown /a` cancels it.
pub fn power_off() -> std::io::Result<()> {
    imp::power_off()
}

pub(crate) use imp::{disk_info, mark_of_the_web, proxy_fingerprint, recycle, system_proxy_on, KeepAwake};

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Tags a downloaded file as coming from the internet (zone 3), like a
    /// browser does, so SmartScreen and Office Protected View check it.
    pub fn mark_of_the_web(path: &Path, url: &str, referrer: Option<&str>) {
        let clean = |u: &str| match reqwest::Url::parse(u) {
            Ok(mut p) => {
                let _ = p.set_username("");
                let _ = p.set_password(None);
                p.to_string()
            }
            Err(_) => String::new(),
        };
        let mut text = String::from("[ZoneTransfer]\r\nZoneId=3\r\n");
        if let Some(r) = referrer.map(clean).filter(|r| !r.is_empty()) {
            text += &format!("ReferrerUrl={r}\r\n");
        }
        let host = clean(url);
        if !host.is_empty() {
            text += &format!("HostUrl={host}\r\n");
        }
        let mut ads = path.as_os_str().to_owned();
        ads.push(":Zone.Identifier");
        // A file system without streams (FAT) refuses; nothing to do then.
        let _ = std::fs::write(&ads, text.as_bytes());
    }

    pub fn disk_info(dir: &Path) -> DiskInfo {
        use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationByHandleW};
        let mut info = DiskInfo::default();
        let w = wide(dir.as_os_str());
        let mut free = 0u64;
        // SAFETY: null-terminated path; out pointers valid.
        if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0 {
            info.free = Some(free);
        }
        // A directory handle is enough to ask about the volume.
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        if let Ok(f) = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir) {
            let mut name = [0u16; 64];
            // SAFETY: valid handle and buffer of the given length.
            let ok = unsafe {
                GetVolumeInformationByHandleW(
                    f.as_raw_handle() as _,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                )
            };
            if ok != 0 {
                let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                info.fs = String::from_utf16_lossy(&name[..n]).to_ascii_uppercase();
            }
        }
        info
    }

    /// Moves a file to the Recycle Bin (it can be restored there).
    pub fn recycle(path: &Path) -> std::io::Result<()> {
        use windows_sys::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
            SHFileOperationW,
        };
        let abs = std::path::absolute(path)?;
        // The list ends with two nulls.
        let mut from = wide(abs.as_os_str());
        from.push(0);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        // SAFETY: the struct and its strings live for the call.
        let r = unsafe { SHFileOperationW(&mut op) };
        if r == 0 && op.fAnyOperationsAborted == 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("could not move to the Recycle Bin (code {r})")))
        }
    }

    /// Keeps the PC awake while it lives (a power request, so it does not
    /// depend on which thread made it).
    pub struct KeepAwake(isize);

    // SAFETY: a power request handle may be used and closed from any thread.
    unsafe impl Send for KeepAwake {}
    unsafe impl Sync for KeepAwake {}

    impl KeepAwake {
        pub fn new() -> Option<KeepAwake> {
            use windows_sys::Win32::System::Power::{PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest};
            use windows_sys::Win32::System::Threading::{
                POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
            };
            let reason = wide(std::ffi::OsStr::new("RDM is downloading"));
            let ctx = REASON_CONTEXT {
                Version: 0,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 { SimpleReasonString: reason.as_ptr() as *mut u16 },
            };
            // SAFETY: valid context; the handle is closed in Drop.
            let h = unsafe { PowerCreateRequest(&ctx) };
            if h.is_null() || h as isize == -1 {
                return None;
            }
            if unsafe { PowerSetRequest(h, PowerRequestSystemRequired) } == 0 {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
                return None;
            }
            Some(KeepAwake(h as isize))
        }
    }

    impl Drop for KeepAwake {
        fn drop(&mut self) {
            use windows_sys::Win32::System::Power::{PowerClearRequest, PowerRequestSystemRequired};
            // SAFETY: the handle came from PowerCreateRequest.
            unsafe {
                PowerClearRequest(self.0 as _, PowerRequestSystemRequired);
                windows_sys::Win32::Foundation::CloseHandle(self.0 as _);
            }
        }
    }

    pub fn sleep_now() -> std::io::Result<()> {
        use windows_sys::Win32::System::Power::SetSuspendState;
        // SAFETY: plain call; FALSE, FALSE, FALSE = sleep (not hibernate).
        if unsafe { SetSuspendState(false, false, false) } { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }

    pub fn power_off() -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("shutdown")
            .args(["/s", "/t", "60", "/c", "RDM finished the Later list."])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .and_then(|s| if s.success() { Ok(()) } else { Err(std::io::Error::other("shutdown refused")) })
    }

    /// Windows has a proxy turned on (a server or a setup script).
    pub fn system_proxy_on() -> bool {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_ANY, RegGetValueW};
        let key = wide(std::ffi::OsStr::new(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"));
        let read = |name: &str| -> Option<Vec<u8>> {
            let n = wide(std::ffi::OsStr::new(name));
            let mut buf = [0u8; 1024];
            let mut len = buf.len() as u32;
            // SAFETY: valid key path, value name and buffer.
            let r = unsafe {
                RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), n.as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), buf.as_mut_ptr() as _, &mut len)
            };
            (r == 0).then(|| buf[..len as usize].to_vec())
        };
        let enabled = read("ProxyEnable").is_some_and(|b| b.iter().any(|&x| x != 0));
        let script = read("AutoConfigURL").is_some_and(|b| b.len() > 2);
        enabled || script
    }

    /// The Windows proxy settings as one string, to notice a change.
    pub fn proxy_fingerprint() -> String {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_ANY, RegGetValueW};
        let key = wide(std::ffi::OsStr::new(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"));
        let mut out = String::new();
        for name in ["ProxyEnable", "ProxyServer", "AutoConfigURL", "ProxyOverride"] {
            let n = wide(std::ffi::OsStr::new(name));
            let mut buf = [0u8; 2048];
            let mut len = buf.len() as u32;
            // SAFETY: valid key path, value name and buffer.
            let r = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    n.as_ptr(),
                    RRF_RT_ANY,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr() as _,
                    &mut len,
                )
            };
            out.push_str(name);
            out.push('=');
            if r == 0 {
                for b in &buf[..len as usize] {
                    out.push_str(&format!("{b:02x}"));
                }
            }
            out.push(';');
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn mark_of_the_web(_path: &Path, _url: &str, _referrer: Option<&str>) {}

    pub fn disk_info(_dir: &Path) -> DiskInfo {
        DiskInfo::default()
    }

    pub fn recycle(path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }

    pub struct KeepAwake;

    impl KeepAwake {
        pub fn new() -> Option<KeepAwake> {
            None
        }
    }

    pub fn sleep_now() -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub fn power_off() -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub fn proxy_fingerprint() -> String {
        String::new()
    }

    pub fn system_proxy_on() -> bool {
        std::env::var_os("HTTPS_PROXY").or_else(|| std::env::var_os("https_proxy")).is_some()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn motw_and_disk_info() {
        let d = std::env::temp_dir().join(format!("rdm-sys-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.bin");
        std::fs::write(&f, b"x").unwrap();
        mark_of_the_web(&f, "https://user:pw@example.com/a.bin?x=1", Some("https://example.com/"));
        let mut ads = f.as_os_str().to_owned();
        ads.push(":Zone.Identifier");
        let z = std::fs::read_to_string(&ads).unwrap();
        assert!(z.contains("ZoneId=3") && z.contains("HostUrl=https://example.com/a.bin?x=1"), "{z}");
        assert!(!z.contains("pw"), "{z}");
        let info = disk_info(&d);
        assert!(!info.fs.is_empty() && info.free.is_some(), "{info:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
