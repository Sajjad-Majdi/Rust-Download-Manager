//! The app's own icon, for the windows and the notification area.

use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

/// The program's own icon (resource 1).
pub fn app_icon(size: i32) -> Option<HICON> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let h = LoadImageW(Some(inst.into()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).ok()?;
        Some(HICON(h.0))
    }
}
