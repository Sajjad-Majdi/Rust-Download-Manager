//! `api::Sys` on Windows: files, folders, links, clipboard, the folder picker, autostart, free space and the
//! browser bridge's registry entries.

use std::path::{Path, PathBuf};

use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::{HSTRING, PCWSTR};

use crate::api::Sys;
use crate::os;

pub struct WinSys {
    pub data_dir: PathBuf,
}

fn reg_string(key: &str, name: &str) -> Option<String> {
    let k = HSTRING::from(key);
    let n = HSTRING::from(name);
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &k, if name.is_empty() { PCWSTR::null() } else { PCWSTR(n.as_ptr()) }, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size))
    };
    if r.is_err() {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..len.min(buf.len())]))
}

impl Sys for WinSys {
    fn open(&self, path: &Path) {
        os::open_path(path);
    }
    fn show_in_folder(&self, path: &Path) {
        os::show_in_folder(path);
    }
    fn open_url(&self, url: &str) {
        if url.starts_with("http://") || url.starts_with("https://") {
            os::open_path(Path::new(url));
        }
    }
    fn clipboard(&self) -> Option<String> {
        if std::env::var_os("RDM_TEST_NO_CLIPBOARD").is_some() {
            return None;
        }
        os::clipboard_text().filter(|s| !s.trim().is_empty())
    }
    fn set_clipboard(&self, text: &str) {
        if std::env::var_os("RDM_TEST_NO_CLIPBOARD").is_some() {
            return;
        }
        os::set_clipboard_text(text);
    }
    fn pick_folder(&self, start: &Path) -> Option<PathBuf> {
        os::pick_folder(start)
    }
    fn set_autostart(&self, on: bool) {
        os::set_autostart(on);
    }
    fn free_space(&self, dir: &Path) -> Option<u64> {
        // the folder may not exist yet: ask its nearest existing parent
        let mut d = dir.to_path_buf();
        while !d.exists() {
            d = d.parent()?.to_path_buf();
        }
        let mut free = 0u64;
        let h = HSTRING::from(d.as_os_str());
        unsafe { GetDiskFreeSpaceExW(&h, Some(&mut free), None, None).ok()? };
        Some(free)
    }
    fn bridge_state(&self) -> [bool; 2] {
        let ok = |key: &str| reg_string(key, "").is_some_and(|p| Path::new(&p).exists());
        [ok(rdm_ipc::host::CHROME_REG_KEY), ok(rdm_ipc::host::EDGE_REG_KEY)]
    }
    fn register_bridge(&self) -> bool {
        os::register_browser_host(&self.data_dir)
    }
    fn extension_dir(&self) -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let d = exe.parent()?.join("extension");
        d.exists().then_some(d)
    }
    fn cli_path(&self) -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let d = exe.parent()?.join("cli").join("rdm.exe");
        d.exists().then_some(d)
    }
    fn system_dark(&self) -> bool {
        os::system_dark()
    }
}
