//! Small things the operating system does for us.

use std::path::{Path, PathBuf};

/// Opens a file with its default app.
pub fn open_path(path: &Path) {
    #[cfg(windows)]
    win::shell_open(path);
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

/// Opens the folder and selects the file in it.
pub fn show_in_folder(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let target = if path.exists() { path.to_path_buf() } else { part_or_dir(path) };
        if target.is_dir() {
            win::shell_open(&target);
        } else {
            let _ = std::process::Command::new("explorer.exe")
                .raw_arg(format!("/select,\"{}\"", target.display()))
                .spawn();
        }
    }
    #[cfg(not(windows))]
    {
        let dir = if path.is_dir() { path.to_path_buf() } else { path.parent().map(Path::to_path_buf).unwrap_or_default() };
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn part_or_dir(path: &Path) -> PathBuf {
    let mut part = path.as_os_str().to_owned();
    part.push(".rdmpart");
    let part = PathBuf::from(part);
    if part.exists() { part } else { path.parent().map(Path::to_path_buf).unwrap_or_default() }
}

pub fn clipboard_text() -> Option<String> {
    #[cfg(windows)]
    return win::clipboard_text();
    #[cfg(not(windows))]
    None
}

pub fn set_clipboard_text(text: &str) -> bool {
    #[cfg(windows)]
    return win::set_clipboard_text(text);
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

/// Tells the user something went wrong before there is a window.
pub fn error_box(text: &str) {
    #[cfg(windows)]
    win::message_box(text);
    #[cfg(not(windows))]
    eprintln!("{text}");
}

/// Lets the user choose a folder. `None` when cancelled or not supported.
pub fn pick_folder(start: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    return rfd::FileDialog::new().set_directory(start).pick_folder();
    #[cfg(not(windows))]
    {
        let _ = start;
        None
    }
}

/// Whether Windows apps are set to dark.
pub fn system_dark() -> bool {
    #[cfg(windows)]
    return win::read_dword(
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    ) == Some(0);
    #[cfg(not(windows))]
    false
}

/// Starts RDM (in the tray) when the user signs in.
pub fn set_autostart(on: bool) {
    #[cfg(windows)]
    {
        let key = r"Software\Microsoft\Windows\CurrentVersion\Run";
        if on {
            if let Ok(exe) = std::env::current_exe() {
                win::write_string(key, "RDM", &format!("\"{}\" --background", exe.display()));
            }
        } else {
            win::delete_value(key, "RDM");
        }
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// Chrome extension id, fixed by the key in the extension manifest.
pub const CHROME_EXTENSION_ID: &str = "ohhfgkpjbdjmpbblkhaakdghjijhiibj";
pub const FIREFOX_EXTENSION_ID: &str = "rdm@rdm-app.org";
pub const HOST_NAME: &str = "org.rdm.host";

/// Tells Chrome, Edge and Firefox where the RDM browser host is. Writes the
/// host manifests into `data_dir` and points the browsers' registry keys at
/// them. Safe to run on every start. Returns true when the host exists.
pub fn register_browser_host(data_dir: &Path) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let host_name = if cfg!(windows) { "rdm-host.exe" } else { "rdm-host" };
    let host = exe.with_file_name(host_name);
    if !host.exists() {
        return false;
    }
    let chrome = serde_json::json!({
        "name": HOST_NAME,
        "description": "RDM download manager",
        "path": host,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{CHROME_EXTENSION_ID}/")],
    });
    let firefox = serde_json::json!({
        "name": HOST_NAME,
        "description": "RDM download manager",
        "path": host,
        "type": "stdio",
        "allowed_extensions": [FIREFOX_EXTENSION_ID],
    });
    let dir = data_dir.join("browser");
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let chrome_path = dir.join("chrome-host.json");
    let firefox_path = dir.join("firefox-host.json");
    let ok = std::fs::write(&chrome_path, serde_json::to_vec_pretty(&chrome).unwrap()).is_ok()
        && std::fs::write(&firefox_path, serde_json::to_vec_pretty(&firefox).unwrap()).is_ok();
    #[cfg(windows)]
    {
        let c = chrome_path.display().to_string();
        let f = firefox_path.display().to_string();
        win::write_string(&format!(r"Software\Google\Chrome\NativeMessagingHosts\{HOST_NAME}"), "", &c);
        win::write_string(&format!(r"Software\Microsoft\Edge\NativeMessagingHosts\{HOST_NAME}"), "", &c);
        win::write_string(&format!(r"Software\Chromium\NativeMessagingHosts\{HOST_NAME}"), "", &c);
        win::write_string(&format!(r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\{HOST_NAME}"), "", &c);
        win::write_string(&format!(r"Software\Mozilla\NativeMessagingHosts\{HOST_NAME}"), "", &f);
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".config/google-chrome", ".config/chromium", ".config/microsoft-edge", ".config/BraveSoftware/Brave-Browser"] {
            let nm = home.join(d).join("NativeMessagingHosts");
            if home.join(d).exists() && std::fs::create_dir_all(&nm).is_ok() {
                let _ = std::fs::copy(&chrome_path, nm.join(format!("{HOST_NAME}.json")));
            }
        }
        let ff = home.join(".mozilla/native-messaging-hosts");
        if home.join(".mozilla").exists() && std::fs::create_dir_all(&ff).is_ok() {
            let _ = std::fs::copy(&firefox_path, ff.join(format!("{HOST_NAME}.json")));
        }
    }
    ok
}

/// Removes what [`register_browser_host`] added (for the uninstaller).
pub fn unregister_browser_host() {
    #[cfg(windows)]
    for key in [
        r"Software\Google\Chrome\NativeMessagingHosts",
        r"Software\Microsoft\Edge\NativeMessagingHosts",
        r"Software\Chromium\NativeMessagingHosts",
        r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts",
        r"Software\Mozilla\NativeMessagingHosts",
    ] {
        win::delete_key(&format!(r"{key}\{HOST_NAME}"));
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [
            ".config/google-chrome",
            ".config/chromium",
            ".config/microsoft-edge",
            ".config/BraveSoftware/Brave-Browser",
        ] {
            let _ = std::fs::remove_file(home.join(d).join("NativeMessagingHosts").join(format!("{HOST_NAME}.json")));
        }
        let _ = std::fs::remove_file(home.join(".mozilla/native-messaging-hosts").join(format!("{HOST_NAME}.json")));
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL};

    const CF_UNICODETEXT: u32 = 13;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    pub fn shell_open(target: &Path) {
        let op = wide(OsStr::new("open"));
        let file = wide(target.as_os_str());
        // SAFETY: valid null-terminated strings.
        unsafe {
            ShellExecuteW(null_mut(), op.as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL);
        }
    }

    pub fn message_box(text: &str) {
        let t = wide(OsStr::new(text));
        let c = wide(OsStr::new("RDM"));
        // SAFETY: valid null-terminated strings, no owner window.
        unsafe {
            MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONERROR);
        }
    }

    pub fn clipboard_text() -> Option<String> {
        // SAFETY: standard clipboard sequence; the handle is only read while locked.
        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                return None;
            }
            let mut out = None;
            let h = GetClipboardData(CF_UNICODETEXT);
            if !h.is_null() {
                let p = GlobalLock(h as _) as *const u16;
                if !p.is_null() {
                    let mut len = 0;
                    while *p.add(len) != 0 && len < 1 << 20 {
                        len += 1;
                    }
                    out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
                    GlobalUnlock(h as _);
                }
            }
            CloseClipboard();
            out
        }
    }

    pub fn set_clipboard_text(text: &str) -> bool {
        let w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        // SAFETY: the clipboard owns the memory after SetClipboardData succeeds.
        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                return false;
            }
            EmptyClipboard();
            let mem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
            let mut ok = false;
            if !mem.is_null() {
                let p = GlobalLock(mem) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                    GlobalUnlock(mem);
                    ok = !SetClipboardData(CF_UNICODETEXT, mem as HANDLE).is_null();
                }
                if !ok {
                    GlobalFree(mem);
                }
            }
            CloseClipboard();
            ok
        }
    }

    fn open(key: &str, write: bool) -> Option<HKEY> {
        let k = wide(OsStr::new(key));
        let mut h: HKEY = null_mut();
        // SAFETY: out-pointer to a local handle.
        let r = unsafe {
            if write {
                RegCreateKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, null_mut(), REG_OPTION_NON_VOLATILE, KEY_WRITE, null(), &mut h, null_mut())
            } else {
                RegOpenKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, KEY_READ, &mut h)
            }
        };
        (r == 0).then_some(h)
    }

    pub fn write_string(key: &str, name: &str, value: &str) {
        let Some(h) = open(key, true) else { return };
        let n = wide(OsStr::new(name));
        let v = wide(OsStr::new(value));
        // SAFETY: byte length includes the terminating null.
        unsafe {
            RegSetValueExW(h, n.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32);
            RegCloseKey(h);
        }
    }

    pub fn delete_value(key: &str, name: &str) {
        let Some(h) = open(key, true) else { return };
        let n = wide(OsStr::new(name));
        // SAFETY: valid key handle and name.
        unsafe {
            RegDeleteValueW(h, n.as_ptr());
            RegCloseKey(h);
        }
    }

    pub fn delete_key(key: &str) {
        let k = wide(OsStr::new(key));
        // SAFETY: valid null-terminated key path under HKCU.
        unsafe {
            RegDeleteKeyW(HKEY_CURRENT_USER, k.as_ptr());
        }
    }

    pub fn read_dword(key: &str, name: &str) -> Option<u32> {
        let h = open(key, false)?;
        let n = wide(OsStr::new(name));
        let mut data = 0u32;
        let mut size = 4u32;
        let mut kind = 0u32;
        // SAFETY: 4-byte buffer for a DWORD.
        let r = unsafe {
            let r = RegQueryValueExW(h, n.as_ptr(), null(), &mut kind, &mut data as *mut u32 as *mut u8, &mut size);
            RegCloseKey(h);
            r
        };
        (r == 0 && kind == REG_DWORD).then_some(data)
    }
}
