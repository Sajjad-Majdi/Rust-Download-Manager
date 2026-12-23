//! The tray icon: the app's mark; while downloading an arrow over a small bar that fills with the progress; amber when
//! paused, red after a failure.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use crate::gfx::{C, Canvas, Dev, Offscreen, R};

/// The program's own icon (resource 1).
pub fn app_icon(size: i32) -> Option<HICON> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let h = LoadImageW(Some(inst.into()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).ok()?;
        Some(HICON(h.0))
    }
}

/// `pct`: -1 = nothing runs. `state`: 0 idle, 1 downloading, 2 all paused, 3 something failed.
pub fn tray_icon(dev: &Dev, size: u32, pct: i32, state: u8) -> Option<HICON> {
    let px = draw(dev, size, pct, state)?;
    icon_of(size, &px)
}

pub fn draw(dev: &Dev, size: u32, pct: i32, state: u8) -> Option<Vec<u8>> {
    // the canvas lives only for this picture
    let mut cv = Canvas::new(dev).ok()?;
    cv.set_scale(size as f32 / 16.0);
    let off = Offscreen::new(&cv, size, size).ok()?;
    // light on dark and dark on light task bars: a filled tile carries its own ground
    cv.begin();
    cv.clear(C(0.0, 0.0, 0.0, 0.0));
    let b = R::new(0.25, 0.25, 15.5, 15.5);
    if state == 0 {
        crate::marks::logo(&cv, b);
        return if cv.end() { off.read(&cv).ok() } else { None };
    }
    match state {
        2 => cv.fill_round(b, 4.0, C::hex(0xE8A317)),
        3 => cv.fill_round(b, 4.0, C::hex(0xE5484D)),
        _ => crate::marks::ground(&cv, b),
    }
    let ink = C::hex(if state == 1 { 0xFFFFFF } else { 0x0E1B22 });
    if state == 2 {
        cv.fill_round(R::new(5.0, 3.4, 2.2, 6.4), 0.8, ink);
        cv.fill_round(R::new(8.8, 3.4, 2.2, 6.4), 0.8, ink);
    } else if state == 3 {
        cv.fill_round(R::new(7.0, 3.0, 2.0, 5.0), 0.8, ink);
        cv.circle(8.0, 9.6, 1.15, ink);
    } else {
        cv.round_line(8.0, 3.2, 8.0, 9.2, ink, 1.9);
        cv.polyline(&[(5.3, 6.7), (8.0, 9.4), (10.7, 6.7)], 1.0, ink, 1.9);
    }
    cv.fill_round(R::new(3.0, 11.4, 10.0, 2.0), 1.0, ink.a(if pct >= 0 { 0.28 } else { 1.0 }));
    if pct >= 0 {
        cv.fill_round(R::new(3.0, 11.4, (10.0 * pct as f32 / 100.0).clamp(2.0, 10.0), 2.0), 1.0, ink);
    }
    if !cv.end() {
        return None;
    }
    off.read(&cv).ok()
}

fn icon_of(size: u32, px: &[u8]) -> Option<HICON> {
    unsafe {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: size as i32, biHeight: -(size as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let dc = GetDC(Some(HWND::default()));
        let color = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0);
        ReleaseDC(None, dc);
        let color = color.ok()?;
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len());
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}
