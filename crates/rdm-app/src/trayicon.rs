//! Icons drawn at run time: the window icon (from the bundled PNG) and the tray icon, whose arrow shows the state
//! (a ring that fills with the overall progress, a pause mark, a coral dot after a failure). Drawn with Direct2D
//! offscreen at the taskbar's pixel size, turned into an HICON.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{C, Canvas, Dev, Offscreen, R};
use crate::theme::Theme;

static PNG_32: &[u8] = include_bytes!("../assets/icon-32.png");
static PNG_16: &[u8] = include_bytes!("../assets/icon-16.png");
static PNG_64: &[u8] = include_bytes!("../assets/icon-64.png");

/// Straight-alpha BGRA pixels of a PNG (Windows Imaging Component).
pub fn decode_png(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let st = f.CreateStream().ok()?;
        st.InitializeFromMemory(data).ok()?;
        let dec = f.CreateDecoderFromStream(&st, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h).ok()?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut px).ok()?;
        Some((w, h, px))
    }
}

/// An HICON from straight-alpha BGRA pixels.
pub fn hicon(w: u32, h: u32, bgra: &[u8]) -> Option<HICON> {
    unsafe {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(color.into());
            return None;
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len().min((w * h * 4) as usize));
        let mask = CreateBitmap(w as i32, h as i32, 1, 1, None);
        let ii = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

/// The app icon at `size` (window and taskbar).
pub fn app_icon(_dev: &Dev, size: u32) -> Option<HICON> {
    let png = match size {
        0..=16 => PNG_16,
        17..=32 => PNG_32,
        _ => PNG_64,
    };
    let (w, h, px) = decode_png(png)?;
    hicon(w, h, &px)
}

/// Whether the taskbar is light (the tray glyph is drawn dark on it).
fn taskbar_light() -> bool {
    use windows::Win32::System::Registry::*;
    use windows::core::w;
    let mut v = 0u32;
    let mut sz = 4u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("SystemUsesLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut sz)).is_ok() && v == 1
    }
}

/// The tray icon: `pct` -1 = idle, else the overall progress; `state` 0 idle, 1 downloading, 2 all paused, 3 failed.
pub fn tray_icon(dev: &Dev, size: u32, t: &Theme, pct: i32, state: u8) -> Option<HICON> {
    let mut cv = Canvas::new(dev).ok()?;
    cv.set_scale(size as f32 / 16.0);
    let off = Offscreen::new(&cv, size, size).ok()?;
    let fg = if taskbar_light() { C(0.1, 0.12, 0.14, 1.0) } else { C(0.97, 0.98, 0.98, 1.0) };
    let acc = Theme::new(!taskbar_light(), 0).accent;
    let accent = if t.dark || !taskbar_light() { t.accent_hi } else { t.accent };
    let _ = acc;
    cv.begin();
    cv.clear(C(0.0, 0.0, 0.0, 0.0));
    let (cx, cy) = (8.0, 8.0);
    if state == 1 || (state == 3 && pct >= 0) {
        cv.ring_full(cx, cy, 6.6, fg.fade(0.28), 1.5);
        cv.arc(cx, cy, 6.6, 0.0, (pct.max(0) as f32 / 100.0).max(0.04), accent, 1.7);
    }
    if state == 2 {
        cv.fill_round(R::new(5.2, 4.0, 2.0, 8.0), 0.8, fg);
        cv.fill_round(R::new(8.8, 4.0, 2.0, 8.0), 0.8, fg);
    } else if state == 1 || (state == 3 && pct >= 0) {
        cv.round_line(cx, 4.2, cx, 10.4, fg, 1.6);
        cv.polyline(&[(5.4, 8.0), (cx, 10.6), (10.6, 8.0)], 1.0, fg, 1.6);
    } else {
        // idle: the RDM mark, an arrow into a tray
        cv.round_line(cx, 2.0, cx, 9.6, fg, 1.7);
        cv.polyline(&[(4.6, 6.4), (cx, 9.8), (11.4, 6.4)], 1.0, fg, 1.7);
        cv.polyline(&[(2.4, 10.0), (2.4, 13.4), (13.6, 13.4), (13.6, 10.0)], 1.0, fg, 1.6);
    }
    if state == 3 {
        cv.circle(12.6, 12.6, 3.0, C(0.0, 0.0, 0.0, 0.35));
        cv.circle(12.6, 12.6, 2.4, t.fail);
    }
    cv.end();
    let px = off.read(&cv).ok()?;
    hicon(size, size, &px)
}
