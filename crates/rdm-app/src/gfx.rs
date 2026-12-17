//! Direct2D / DirectWrite drawing: one D3D11 + D2D device per process, a device context per target (a window's
//! swap chain, a DirectComposition swap chain for see-through popups, or an offscreen bitmap for pictures).
//! Units are DIPs: the context carries the monitor's DPI, so layout code never multiplies by the scale.
//! Vazirmatn (three weights) is bundled for Persian; Segoe UI Variable draws Latin; Segoe Fluent Icons the glyphs.
//! Adapted from Rust Taskbar's gfx.rs (same family of apps).
#![allow(clippy::too_many_arguments)]

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, PCWSTR};
use windows_numerics::{Matrix3x2, Vector2};

static VAZIR: [&[u8]; 3] = [
    include_bytes!("../ui/fonts/Vazirmatn-Regular.ttf"),
    include_bytes!("../ui/fonts/Vazirmatn-Medium.ttf"),
    include_bytes!("../ui/fonts/Vazirmatn-SemiBold.ttf"),
];

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A colour, straight alpha, 0..1.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct C(pub f32, pub f32, pub f32, pub f32);

impl C {
    pub const fn hex(v: u32) -> C {
        C(((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0, 1.0)
    }
    pub const fn a(self, a: f32) -> C {
        C(self.0, self.1, self.2, a)
    }
    /// This colour with its alpha multiplied by `k` (fades).
    pub fn fade(self, k: f32) -> C {
        C(self.0, self.1, self.2, self.3 * k.clamp(0.0, 1.0))
    }
    pub fn mix(self, o: C, t: f32) -> C {
        let t = t.clamp(0.0, 1.0);
        C(self.0 + (o.0 - self.0) * t, self.1 + (o.1 - self.1) * t, self.2 + (o.2 - self.2) * t, self.3 + (o.3 - self.3) * t)
    }
    fn d2(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 }
    }
}

/// A rectangle in DIPs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    pub fn r(&self) -> f32 {
        self.x + self.w
    }
    pub fn b(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.r() && y >= self.y && y < self.b()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> R {
        R::new(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    pub fn grow(&self, d: f32) -> R {
        R::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn shift(&self, dx: f32, dy: f32) -> R {
        R::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    /// A box of `w` x `h` centred in this one.
    pub fn center(&self, w: f32, h: f32) -> R {
        R::new(self.cx() - w / 2.0, self.cy() - h / 2.0, w, h)
    }
    /// Scaled by `k` around its centre (press effects).
    pub fn scale(&self, k: f32) -> R {
        self.center(self.w * k, self.h * k)
    }
    pub fn intersects(&self, o: &R) -> bool {
        self.x < o.r() && o.x < self.r() && self.y < o.b() && o.y < self.b()
    }
    fn d2(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Font {
    Ui,
    Icon,
    Fa,
}

/// True when the first letter of `s` is Persian / Arabic / Hebrew: the run reads right to left.
pub fn is_rtl_text(s: &str) -> bool {
    s.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| ('\u{0590}'..='\u{08FF}').contains(&c) || ('\u{FB1D}'..='\u{FEFF}').contains(&c))
}

/// Holds Persian letters or digits (drawn with Vazirmatn).
pub fn has_fa(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c) || ('\u{FB50}'..='\u{FEFF}').contains(&c))
}

/// The shared device (one per process).
pub struct Dev {
    pub d2: ID2D1Factory1,
    pub dw: IDWriteFactory,
    pub d3d: ID3D11Device,
    pub d2dev: ID2D1Device,
    pub dxgi: IDXGIDevice,
    pub icon_family: String,
    fa: RefCell<Option<IDWriteFontCollection>>,
}

impl Dev {
    pub fn new() -> windows::core::Result<Dev> {
        unsafe {
            let d2: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&D2D1_FACTORY_OPTIONS::default()))?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut dev: Option<ID3D11Device> = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let hw = D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, None);
            if hw.is_err() || dev.is_none() {
                D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, None)?;
            }
            let d3d = dev.ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(0x80004005u32 as i32)))?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let d2dev = d2.CreateDevice(&dxgi)?;
            let has = |name: &str| -> bool {
                let mut coll = None;
                if dw.GetSystemFontCollection(&mut coll, false).is_err() {
                    return false;
                }
                let Some(c) = coll else { return false };
                let w = wide(name);
                let mut idx = 0u32;
                let mut exists = windows::core::BOOL(0);
                c.FindFamilyName(PCWSTR(w.as_ptr()), &mut idx, &mut exists).is_ok() && exists.as_bool()
            };
            let icon_family = if has("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" }.to_string();
            Ok(Dev { d2, dw, d3d, d2dev, dxgi, icon_family, fa: RefCell::new(None) })
        }
    }

    fn fa_collection(&self) -> Option<IDWriteFontCollection> {
        if let Some(c) = self.fa.borrow().as_ref() {
            return Some(c.clone());
        }
        unsafe {
            let f5: IDWriteFactory5 = self.dw.cast().ok()?;
            let loader = f5.CreateInMemoryFontFileLoader().ok()?;
            f5.RegisterFontFileLoader(&loader).ok()?;
            let b: IDWriteFontSetBuilder1 = f5.CreateFontSetBuilder().ok()?.cast().ok()?;
            for data in VAZIR {
                let file = loader.CreateInMemoryFontFileReference(&f5, data.as_ptr() as *const _, data.len() as u32, None).ok()?;
                b.AddFontFile(&file).ok()?;
            }
            let set = b.CreateFontSet().ok()?;
            let coll = f5.CreateFontCollectionFromFontSet(&set).ok()?.cast::<IDWriteFontCollection>().ok()?;
            *self.fa.borrow_mut() = Some(coll.clone());
            Some(coll)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FmtKey(Font, u32, u32, Align, bool, bool);

/// A drawing surface: a device context + one brush + caches.
pub struct Canvas<'a> {
    pub dev: &'a Dev,
    pub dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    formats: RefCell<HashMap<FmtKey, IDWriteTextFormat>>,
    widths: RefCell<HashMap<(String, u32, u32, bool), f32>>,
    /// Device pixels per DIP.
    pub scale: f32,
    /// Persian UI: plain labels use Vazirmatn even when they hold only Latin letters (one look for the whole UI).
    pub fa_ui: std::cell::Cell<bool>,
    round: RefCell<Option<ID2D1StrokeStyle>>,
}

impl<'a> Canvas<'a> {
    pub fn new(dev: &'a Dev) -> windows::core::Result<Canvas<'a>> {
        unsafe {
            let dc = dev.d2dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetDpi(96.0, 96.0);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if let Ok(f3) = dev.dw.cast::<IDWriteFactory3>()
                && let Ok(p) = f3.CreateCustomRenderingParams(1.8, 0.6, 1.0, 0.0, DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC, DWRITE_GRID_FIT_MODE_ENABLED)
            {
                dc.SetTextRenderingParams(&p);
            }
            let brush = dc.CreateSolidColorBrush(&C(0.0, 0.0, 0.0, 1.0).d2(), None)?;
            Ok(Canvas { dev, dc, brush, formats: RefCell::new(HashMap::new()), widths: RefCell::new(HashMap::new()), scale: 1.0, fa_ui: std::cell::Cell::new(false), round: RefCell::new(None) })
        }
    }

    /// Draw in DIPs on a target of `scale` device pixels per DIP.
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale.max(0.5);
        unsafe { self.dc.SetDpi(96.0 * self.scale, 96.0 * self.scale) };
    }

    /// Rounds a DIP value to a whole device pixel (sharp 1 px lines).
    pub fn px(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }
    /// One device pixel in DIPs.
    pub fn hair(&self) -> f32 {
        1.0 / self.scale
    }

    /// Round caps and joins (made once).
    fn round_style(&self) -> Option<ID2D1StrokeStyle> {
        if let Some(s) = self.round.borrow().as_ref() {
            return Some(s.clone());
        }
        let props = D2D1_STROKE_STYLE_PROPERTIES1 {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            dashStyle: D2D1_DASH_STYLE_SOLID,
            dashOffset: 0.0,
            transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
        };
        let st: ID2D1StrokeStyle = unsafe { self.dev.d2.CreateStrokeStyle(&props, None) }.ok()?.cast().ok()?;
        *self.round.borrow_mut() = Some(st.clone());
        Some(st)
    }

    fn b(&self, c: C) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c.d2()) };
        &self.brush
    }

    pub fn begin(&self) {
        unsafe {
            self.dc.BeginDraw();
            self.dc.SetTransform(&Matrix3x2::identity());
        }
    }
    /// False when the device is lost.
    pub fn end(&self) -> bool {
        unsafe { self.dc.EndDraw(None, None).is_ok() }
    }

    pub fn transform(&self) -> Matrix3x2 {
        let mut m = Matrix3x2::default();
        unsafe { self.dc.GetTransform(&mut m) };
        m
    }
    pub fn set_transform(&self, m: Matrix3x2) {
        unsafe { self.dc.SetTransform(&m) };
    }
    /// Moves what follows by (dx, dy) on top of the current transform; returns the old one.
    pub fn push_shift(&self, dx: f32, dy: f32) -> Matrix3x2 {
        let old = self.transform();
        self.set_transform(Matrix3x2::translation(dx, dy) * old);
        old
    }
    /// Scales what follows by `k` around (cx, cy) on top of the current transform; returns the old one.
    pub fn push_scale(&self, k: f32, cx: f32, cy: f32) -> Matrix3x2 {
        let old = self.transform();
        let m = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: cx * (1.0 - k), M32: cy * (1.0 - k) };
        self.set_transform(m * old);
        old
    }
    /// Rotates what follows by `deg` around (cx, cy); returns the old transform.
    pub fn push_rotate(&self, deg: f32, cx: f32, cy: f32) -> Matrix3x2 {
        let old = self.transform();
        let m = Matrix3x2::rotation_around(deg, Vector2 { X: cx, Y: cy });
        self.set_transform(m * old);
        old
    }

    pub fn clear(&self, c: C) {
        unsafe { self.dc.Clear(Some(&c.d2())) };
    }

    pub fn fill(&self, r: R, c: C) {
        if c.3 > 0.001 && r.w > 0.0 && r.h > 0.0 {
            unsafe { self.dc.FillRectangle(&r.d2(), self.b(c)) };
        }
    }

    pub fn fill_round(&self, r: R, rad: f32, c: C) {
        if c.3 <= 0.001 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let rad = rad.min(r.h / 2.0).min(r.w / 2.0).max(0.0);
        unsafe { self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, self.b(c)) };
    }

    pub fn stroke_round(&self, r: R, rad: f32, c: C, w: f32) {
        if c.3 <= 0.001 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let r = r.inset(w / 2.0, w / 2.0);
        let rad = (rad - w / 2.0).max(0.0).min(r.h / 2.0).min(r.w / 2.0);
        unsafe { self.dc.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, self.b(c), w, None) };
    }

    /// A rounded outline drawn in dashes that move with `offset` (the drop panel's edge).
    pub fn stroke_round_dashed(&self, r: R, rad: f32, c: C, w: f32, dash: f32, offset: f32) {
        if c.3 <= 0.001 {
            return;
        }
        let r = r.inset(w / 2.0, w / 2.0);
        let rad = (rad - w / 2.0).max(0.0).min(r.h / 2.0).min(r.w / 2.0);
        unsafe {
            let props = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                dashOffset: offset,
                transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
            };
            let Ok(st) = self.dev.d2.CreateStrokeStyle(&props, Some(&[dash, dash * 0.8])) else { return };
            self.dc.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, self.b(c), w, &st);
        }
    }

    fn gradient(&self, stops: &[(f32, C)]) -> Option<ID2D1GradientStopCollection> {
        let st: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: c.d2() }).collect();
        unsafe {
            self.dc
                .CreateGradientStopCollection(&st, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT)
                .ok()
                .and_then(|c| c.cast().ok())
        }
    }

    /// Fill a rounded rect with a straight gradient from p0 to p1.
    pub fn fill_round_grad(&self, r: R, rad: f32, p0: (f32, f32), p1: (f32, f32), stops: &[(f32, C)]) {
        if r.w <= 0.0 || r.h <= 0.0 || stops.len() < 2 {
            return;
        }
        let Some(coll) = self.gradient(stops) else { return };
        unsafe {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: p0.0, Y: p0.1 }, endPoint: Vector2 { X: p1.0, Y: p1.1 } };
            let Ok(br) = self.dc.CreateLinearGradientBrush(&props, None, &coll) else { return };
            let rad = rad.min(r.h / 2.0).min(r.w / 2.0).max(0.0);
            self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, &br);
        }
    }

    /// A soft round light: `c` in the middle fading to nothing at the ellipse's edge.
    pub fn glow(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: C) {
        if c.3 <= 0.001 || rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let Some(coll) = self.gradient(&[(0.0, c), (0.5, c.a(c.3 * 0.45)), (1.0, c.a(0.0))]) else { return };
        unsafe {
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: Vector2 { X: cx, Y: cy }, gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 }, radiusX: rx, radiusY: ry };
            let Ok(br) = self.dc.CreateRadialGradientBrush(&props, None, &coll) else { return };
            self.dc.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: rx, radiusY: ry }, &br);
        }
    }

    /// Soft shadow under a rounded shape (stacked translucent rounds: cheap and smooth).
    pub fn shadow(&self, r: R, rad: f32, dy: f32, spread: f32, alpha: f32) {
        if alpha <= 0.002 {
            return;
        }
        let n = 10;
        for i in (0..n).rev() {
            let t = (i + 1) as f32 / n as f32;
            let e = spread * t;
            let rr = R::new(r.x - e * 0.8, r.y - e * 0.4 + dy, r.w + e * 1.6, r.h + e * 1.2);
            let falloff = (1.0 - t) * (1.0 - t);
            self.fill_round(rr, rad + e * 0.8, C(0.02, 0.04, 0.06, alpha * 2.6 / n as f32 * falloff));
        }
        let cr = R::new(r.x + 1.0, r.y + dy * 0.35 + 1.0, r.w - 2.0, r.h);
        self.fill_round(cr, rad, C(0.0, 0.02, 0.04, alpha * 0.25));
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: C, w: f32) {
        if c.3 <= 0.001 {
            return;
        }
        unsafe { self.dc.DrawLine(Vector2 { X: x0, Y: y0 }, Vector2 { X: x1, Y: y1 }, self.b(c), w, None) };
    }

    pub fn round_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: C, w: f32) {
        if c.3 <= 0.001 {
            return;
        }
        unsafe {
            let st = self.round_style();
            self.dc.DrawLine(Vector2 { X: x0, Y: y0 }, Vector2 { X: x1, Y: y1 }, self.b(c), w, st.as_ref());
        }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: C) {
        if c.3 <= 0.001 || r <= 0.0 {
            return;
        }
        let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: r, radiusY: r };
        unsafe { self.dc.FillEllipse(&e, self.b(c)) };
    }

    pub fn ring_full(&self, cx: f32, cy: f32, r: f32, c: C, w: f32) {
        if c.3 <= 0.001 {
            return;
        }
        let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: r, radiusY: r };
        unsafe { self.dc.DrawEllipse(&e, self.b(c), w, None) };
    }

    /// An arc from `start` (0 = top, turns clockwise, in turns) over `len` turns.
    pub fn arc(&self, cx: f32, cy: f32, r: f32, start: f32, len: f32, c: C, w: f32) {
        let len = len.clamp(0.0, 1.0);
        if len <= 0.001 || c.3 <= 0.001 {
            return;
        }
        if len >= 0.999 {
            self.ring_full(cx, cy, r, c, w);
            return;
        }
        unsafe {
            let Ok(path) = self.dev.d2.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            let a0 = start * std::f32::consts::TAU;
            let a1 = (start + len) * std::f32::consts::TAU;
            sink.BeginFigure(Vector2 { X: cx + r * a0.sin(), Y: cy - r * a0.cos() }, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: Vector2 { X: cx + r * a1.sin(), Y: cy - r * a1.cos() },
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if len > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            let st = self.round_style();
            self.dc.DrawGeometry(&path, self.b(c), w, st.as_ref());
        }
    }

    /// A filled polygon.
    pub fn fill_poly(&self, pts: &[(f32, f32)], c: C) {
        if pts.len() < 3 || c.3 <= 0.001 {
            return;
        }
        unsafe {
            let Ok(path) = self.dev.d2.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(Vector2 { X: pts[0].0, Y: pts[0].1 }, D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(Vector2 { X: p.0, Y: p.1 });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.dc.FillGeometry(&path, self.b(c), None);
        }
    }

    /// A line through `pts`, drawn up to `t` (0..1) of its length (a check mark that draws itself), round caps.
    pub fn polyline(&self, pts: &[(f32, f32)], t: f32, c: C, w: f32) {
        if pts.len() < 2 || t <= 0.0 || c.3 <= 0.001 {
            return;
        }
        let seg: Vec<f32> = pts.windows(2).map(|p| ((p[1].0 - p[0].0).powi(2) + (p[1].1 - p[0].1).powi(2)).sqrt()).collect();
        let total: f32 = seg.iter().sum();
        let mut left = total * t.min(1.0);
        unsafe {
            let Ok(path) = self.dev.d2.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(Vector2 { X: pts[0].0, Y: pts[0].1 }, D2D1_FIGURE_BEGIN_HOLLOW);
            for (i, len) in seg.iter().enumerate() {
                if left <= 0.0 {
                    break;
                }
                let k = (left / len.max(0.001)).min(1.0);
                let (a, b) = (pts[i], pts[i + 1]);
                sink.AddLine(Vector2 { X: a.0 + (b.0 - a.0) * k, Y: a.1 + (b.1 - a.1) * k });
                left -= len;
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            let st = self.round_style();
            self.dc.DrawGeometry(&path, self.b(c), w, st.as_ref());
        }
    }

    /// Clip what follows to a rounded rect; undo with `pop_layer`.
    pub fn push_clip_round(&self, r: R, rad: f32) {
        unsafe {
            let Ok(g) = self.dev.d2.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }) else {
                self.push_opacity(1.0);
                return;
            };
            let mut params = D2D1_LAYER_PARAMETERS {
                contentBounds: r.d2(),
                geometricMask: std::mem::ManuallyDrop::new(g.cast().ok()),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            let rt: &ID2D1RenderTarget = &self.dc;
            rt.PushLayer(&params, None);
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
        }
    }

    /// Draw what follows at `opacity`; undo with `pop_layer`.
    pub fn push_opacity(&self, opacity: f32) {
        unsafe {
            let params = D2D1_LAYER_PARAMETERS {
                contentBounds: D2D_RECT_F { left: -1.0e6, top: -1.0e6, right: 1.0e6, bottom: 1.0e6 },
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: opacity.clamp(0.0, 1.0),
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            let rt: &ID2D1RenderTarget = &self.dc;
            rt.PushLayer(&params, None);
        }
    }

    pub fn pop_layer(&self) {
        unsafe { self.dc.PopLayer() };
    }

    pub fn clip(&self, r: R) {
        unsafe { self.dc.PushAxisAlignedClip(&r.d2(), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn unclip(&self) {
        unsafe { self.dc.PopAxisAlignedClip() };
    }

    fn format(&self, font: Font, size: f32, weight: u32, align: Align, rtl: bool, wrap: bool) -> Option<IDWriteTextFormat> {
        let key = FmtKey(font, (size * 10.0) as u32, weight, align, rtl, wrap);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Some(f.clone());
        }
        let coll = if font == Font::Fa { self.dev.fa_collection() } else { None };
        let family = match font {
            Font::Ui => if size < 13.6 { "Segoe UI Variable Small" } else { "Segoe UI Variable Text" }.to_string(),
            Font::Icon => self.dev.icon_family.clone(),
            Font::Fa => if coll.is_some() { "Vazirmatn" } else { "Segoe UI" }.to_string(),
        };
        let fam = wide(&family);
        let loc = wide(if font == Font::Fa { "fa-IR" } else { "en-us" });
        unsafe {
            let f = self
                .dev
                .dw
                .CreateTextFormat(PCWSTR(fam.as_ptr()), coll.as_ref(), DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, PCWSTR(loc.as_ptr()))
                .ok()?;
            if rtl {
                let _ = f.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT);
            }
            let _ = f.SetTextAlignment(match (align, rtl) {
                (Align::Left, false) | (Align::Right, true) => DWRITE_TEXT_ALIGNMENT_LEADING,
                (Align::Center, _) => DWRITE_TEXT_ALIGNMENT_CENTER,
                _ => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = f.SetParagraphAlignment(if wrap { DWRITE_PARAGRAPH_ALIGNMENT_NEAR } else { DWRITE_PARAGRAPH_ALIGNMENT_CENTER });
            let _ = f.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP });
            if !wrap {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                if let Ok(sign) = self.dev.dw.CreateEllipsisTrimmingSign(&f) {
                    let _ = f.SetTrimming(&trim, &sign);
                }
            }
            self.formats.borrow_mut().insert(key, f.clone());
            Some(f)
        }
    }

    fn font_for(&self, s: &str) -> Font {
        if self.fa_ui.get() || has_fa(s) { Font::Fa } else { Font::Ui }
    }

    /// One line of text, centred vertically in `r`, trimmed with an ellipsis. Persian runs read right to left;
    /// `Align::Left` still starts the run at the left edge of `r` (the layout is never mirrored).
    pub fn text(&self, s: &str, r: R, size: f32, weight: u32, align: Align, c: C) {
        self.text_ex(s, r, size, weight, align, c, false);
    }

    /// Like `text`, with tabular (equal-width) digits for numbers that change.
    pub fn text_num(&self, s: &str, r: R, size: f32, weight: u32, align: Align, c: C) {
        self.text_ex(s, r, size, weight, align, c, true);
    }

    /// Text that never reads right to left (file names, links, paths): Latin order even with Persian inside.
    pub fn text_ltr(&self, s: &str, r: R, size: f32, weight: u32, align: Align, c: C) {
        if s.is_empty() || r.w <= 1.0 || c.3 <= 0.001 {
            return;
        }
        let font = if has_fa(s) { Font::Fa } else { Font::Ui };
        let Some(f) = self.format(font, size, weight, align, false, false) else { return };
        self.draw_fmt(s, r, size, &f, c, false);
    }

    /// A UI line reads right to left: in the Persian UI any line with Persian in it (it may start with a number and
    /// a Latin unit: "۳ MB · برنامه‌ها"); elsewhere when its first letter is Persian.
    fn ui_rtl(&self, s: &str) -> bool {
        if self.fa_ui.get() { has_fa(s) } else { is_rtl_text(s) }
    }

    fn text_ex(&self, s: &str, r: R, size: f32, weight: u32, align: Align, c: C, tabular: bool) {
        if s.is_empty() || r.w <= 1.0 || c.3 <= 0.001 {
            return;
        }
        let rtl = self.ui_rtl(s);
        let font = self.font_for(s);
        if rtl && align == Align::Left {
            // start at the left edge: a box as wide as the text, right-aligned inside
            let w = if tabular { self.measure_tab(s, size, weight) } else { self.measure(s, size, weight) }.min(r.w) + 1.0;
            let Some(f) = self.format(font, size, weight, Align::Right, true, false) else { return };
            self.draw_fmt(s, R::new(r.x, r.y, w, r.h), size, &f, c, tabular);
            return;
        }
        let Some(f) = self.format(font, size, weight, align, rtl, false) else { return };
        self.draw_fmt(s, r, size, &f, c, tabular);
    }

    fn draw_fmt(&self, s: &str, r: R, size: f32, f: &IDWriteTextFormat, c: C, tabular: bool) {
        let w: Vec<u16> = s.encode_utf16().collect();
        // a little room above and below so Persian dots and descenders are never cut
        let rr = R::new(r.x, r.y - size * 0.35, r.w, r.h + size * 0.7);
        unsafe {
            if tabular {
                if let Ok(l) = self.dev.dw.CreateTextLayout(&w, f, rr.w.max(1.0), rr.h.max(1.0)) {
                    if let Ok(t) = self.dev.dw.CreateTypography() {
                        let _ = t.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 });
                        let _ = l.SetTypography(&t, DWRITE_TEXT_RANGE { startPosition: 0, length: w.len() as u32 });
                    }
                    self.dc.DrawTextLayout(Vector2 { X: rr.x, Y: rr.y }, &l, self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                return;
            }
            self.dc.DrawText(&w, f, &rr.d2(), self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    /// Text that wraps inside `r` (from its top) to at most `lines` lines.
    pub fn text_wrap(&self, s: &str, r: R, size: f32, weight: u32, align: Align, c: C, lines: u32) -> f32 {
        if s.is_empty() || r.w <= 1.0 {
            return 0.0;
        }
        let rtl = self.ui_rtl(s);
        let Some(f) = self.format(self.font_for(s), size, weight, align, rtl, true) else { return 0.0 };
        let w: Vec<u16> = s.encode_utf16().collect();
        let line_h = (size * if rtl { 1.65 } else { 1.4 }).round();
        unsafe {
            let Ok(l) = self.dev.dw.CreateTextLayout(&w, &f, r.w, line_h * lines as f32 + 2.0) else { return 0.0 };
            let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK);
            let _ = l.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, line_h, line_h * 0.78);
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = l.GetMetrics(&mut m);
            if c.3 > 0.001 {
                self.dc.DrawTextLayout(Vector2 { X: r.x, Y: r.y }, &l, self.b(c), D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
            m.height.min(line_h * lines as f32)
        }
    }

    /// Width of a text run (cached).
    pub fn measure(&self, s: &str, size: f32, weight: u32) -> f32 {
        let key = (s.to_string(), size.to_bits(), weight, self.fa_ui.get());
        if let Some(w) = self.widths.borrow().get(&key) {
            return *w;
        }
        let w = self.measure_now(s, size, weight, self.font_for(s));
        let mut c = self.widths.borrow_mut();
        if c.len() > 4000 {
            c.clear();
        }
        c.insert(key, w);
        w
    }

    /// Width with tabular digits (as `text_num` draws it).
    pub fn measure_tab(&self, s: &str, size: f32, weight: u32) -> f32 {
        let key = (format!("\u{1}{s}"), size.to_bits(), weight, self.fa_ui.get());
        if let Some(w) = self.widths.borrow().get(&key) {
            return *w;
        }
        let rtl = self.ui_rtl(s);
        let Some(f) = self.format(self.font_for(s), size, weight, Align::Left, rtl, false) else { return 0.0 };
        let w16: Vec<u16> = s.encode_utf16().collect();
        let w = unsafe {
            let Ok(l) = self.dev.dw.CreateTextLayout(&w16, &f, 100000.0, 1000.0) else { return 0.0 };
            if let Ok(t) = self.dev.dw.CreateTypography() {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 });
                let _ = l.SetTypography(&t, DWRITE_TEXT_RANGE { startPosition: 0, length: w16.len() as u32 });
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            if l.GetMetrics(&mut m).is_ok() { m.widthIncludingTrailingWhitespace } else { 0.0 }
        };
        self.widths.borrow_mut().insert(key, w);
        w
    }

    fn measure_now(&self, s: &str, size: f32, weight: u32, font: Font) -> f32 {
        let rtl = self.ui_rtl(s);
        let Some(f) = self.format(font, size, weight, Align::Left, rtl, false) else { return 0.0 };
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(l) = self.dev.dw.CreateTextLayout(&w, &f, 100000.0, 1000.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            if l.GetMetrics(&mut m).is_ok() { m.widthIncludingTrailingWhitespace } else { 0.0 }
        }
    }

    /// Text with some UTF-16 ranges marked in another colour and weight (search matches). Left aligned, one line.
    pub fn text_marked(&self, s: &str, r: R, size: f32, weight: u32, c: C, mark: C, ranges: &[(usize, usize)]) {
        if s.is_empty() || r.w <= 1.0 {
            return;
        }
        let font = if has_fa(s) { Font::Fa } else { Font::Ui };
        let Some(f) = self.format(font, size, weight, Align::Left, false, false) else { return };
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(l) = self.dev.dw.CreateTextLayout(&w, &f, r.w.max(1.0), r.h + size * 0.7) else { return };
            if let Ok(mb) = self.dc.CreateSolidColorBrush(&mark.d2(), None) {
                for &(a, b) in ranges {
                    let range = DWRITE_TEXT_RANGE { startPosition: a as u32, length: (b - a) as u32 };
                    let _ = l.SetDrawingEffect(&mb, range);
                    let _ = l.SetFontWeight(DWRITE_FONT_WEIGHT((weight + 150).min(900) as i32), range);
                }
            }
            self.dc.DrawTextLayout(Vector2 { X: r.x, Y: r.y - size * 0.35 }, &l, self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }

    /// A Segoe Fluent Icons glyph centred in `r`.
    pub fn glyph(&self, code: u32, r: R, size: f32, c: C) {
        if c.3 <= 0.001 {
            return;
        }
        let s: String = char::from_u32(code).map(|c| c.to_string()).unwrap_or_default();
        let Some(f) = self.format(Font::Icon, size, 400, Align::Center, false, false) else { return };
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe { self.dc.DrawText(&w, &f, &r.d2(), self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL) };
    }

    // ---- editable one-line text (field.rs holds the rules; this measures and draws)

    fn field_layout(&self, s: &str, size: f32, h: f32) -> Option<IDWriteTextLayout> {
        let rtl = is_rtl_text(s);
        let f = self.format(if has_fa(s) || self.fa_ui.get() { Font::Fa } else { Font::Ui }, size, 400, Align::Left, rtl, false)?;
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let l = self.dev.dw.CreateTextLayout(&w, &f, 100000.0, h).ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m).ok()?;
            let _ = l.SetMaxWidth(m.widthIncludingTrailingWhitespace + 1.0);
            Some(l)
        }
    }

    /// Width of an editable line and the x (from its start) of the caret before UTF-16 unit `i`.
    pub fn field_caret(&self, s: &str, size: f32, i: usize, lead: bool) -> (f32, f32) {
        if s.is_empty() {
            return (0.0, 0.0);
        }
        let Some(l) = self.field_layout(s, size, size * 2.0) else { return (0.0, 0.0) };
        let n = s.encode_utf16().count();
        unsafe {
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = l.GetMetrics(&mut m);
            let (mut x, mut y) = (0.0f32, 0.0f32);
            let mut hm = DWRITE_HIT_TEST_METRICS::default();
            let _ = if i >= n || (i > 0 && !lead) {
                l.HitTestTextPosition(i.min(n).saturating_sub(1) as u32, true, &mut x, &mut y, &mut hm)
            } else {
                l.HitTestTextPosition(i as u32, false, &mut x, &mut y, &mut hm)
            };
            (m.widthIncludingTrailingWhitespace, x)
        }
    }

    /// The caret place nearest to `dx` (from the start of an editable line) and whether the pointer is on the
    /// near half of the character there.
    pub fn field_index(&self, s: &str, size: f32, dx: f32) -> (usize, bool) {
        if s.is_empty() {
            return (0, false);
        }
        let Some(l) = self.field_layout(s, size, size * 2.0) else { return (0, false) };
        unsafe {
            let (mut trailing, mut inside) = (windows::core::BOOL(0), windows::core::BOOL(0));
            let mut hm = DWRITE_HIT_TEST_METRICS::default();
            if l.HitTestPoint(dx, size, &mut trailing, &mut inside, &mut hm).is_err() {
                return (0, false);
            }
            let i = hm.textPosition as usize + if trailing.as_bool() { hm.length as usize } else { 0 };
            (i, !trailing.as_bool())
        }
    }

    /// An editable line drawn from `x` inside `clip` (centred on its height): the selection `sel` behind it.
    pub fn field_text(&self, s: &str, x: f32, clip: R, size: f32, c: C, sel: (usize, usize), sel_c: C) {
        if s.is_empty() {
            return;
        }
        let h = clip.h + size * 0.7;
        let Some(l) = self.field_layout(s, size, h) else { return };
        let y = clip.y - size * 0.35;
        self.clip(clip);
        unsafe {
            if sel.1 > sel.0 && sel_c.3 > 0.001 {
                let mut cnt = 0u32;
                let _ = l.HitTestTextRange(sel.0 as u32, (sel.1 - sel.0) as u32, 0.0, 0.0, None, &mut cnt);
                let mut v = vec![DWRITE_HIT_TEST_METRICS::default(); cnt as usize];
                if l.HitTestTextRange(sel.0 as u32, (sel.1 - sel.0) as u32, 0.0, 0.0, Some(&mut v), &mut cnt).is_ok() {
                    for hm in v.iter().take(cnt as usize) {
                        self.fill_round(R::new(x + hm.left, clip.cy() - size * 0.78, hm.width, size * 1.56), 3.0, sel_c);
                    }
                }
            }
            self.dc.DrawTextLayout(Vector2 { X: x, Y: y }, &l, self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        self.unclip();
    }

    /// A premultiplied BGRA bitmap from straight-alpha pixels.
    pub fn make_bitmap(&self, w: u32, h: u32, bgra: &[u8]) -> Option<ID2D1Bitmap> {
        let mut px = bgra.to_vec();
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in p.iter_mut().take(3) {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
        let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
        let rt: &ID2D1RenderTarget = &self.dc;
        unsafe { rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as *const _), w * 4, &props).ok() }
    }

    pub fn bitmap(&self, bmp: &ID2D1Bitmap, r: R, opacity: f32) {
        unsafe { self.dc.DrawBitmap(bmp, Some(&r.d2()), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
    }
}

// ---------------------------------------------------------------------------------------------------------------
// targets

/// An offscreen target for pictures: draw, then `read()` the pixels. Size in device pixels.
pub struct Offscreen {
    pub target: ID2D1Bitmap1,
    pub w: u32,
    pub h: u32,
}

impl Offscreen {
    pub fn new(cv: &Canvas, w: u32, h: u32) -> windows::core::Result<Offscreen> {
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0 * cv.scale,
                dpiY: 96.0 * cv.scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let target = cv.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props)?;
            cv.dc.SetTarget(&target);
            Ok(Offscreen { target, w, h })
        }
    }

    /// Straight-alpha BGRA pixels.
    pub fn read(&self, cv: &Canvas) -> windows::core::Result<Vec<u8>> {
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0 * cv.scale,
                dpiY: 96.0 * cv.scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let cpu = cv.dc.CreateBitmap(D2D_SIZE_U { width: self.w, height: self.h }, None, 0, &props)?;
            cpu.CopyFromBitmap(None, &self.target, None)?;
            let m = cpu.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut out = vec![0u8; (self.w * self.h * 4) as usize];
            for y in 0..self.h as usize {
                let src = std::slice::from_raw_parts(m.bits.add(y * m.pitch as usize), self.w as usize * 4);
                out[y * self.w as usize * 4..(y + 1) * self.w as usize * 4].copy_from_slice(src);
            }
            cpu.Unmap()?;
            for p in out.chunks_exact_mut(4) {
                let a = p[3] as u32;
                if a > 0 && a < 255 {
                    for c in p.iter_mut().take(3) {
                        *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            Ok(out)
        }
    }
}

/// Writes straight-alpha BGRA pixels as a PNG (Windows Imaging Component: no extra crate).
pub fn save_png(path: &std::path::Path, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        let stream = f.CreateStream().map_err(|e| e.message())?;
        let wp = wide(&path.to_string_lossy());
        stream.InitializeFromFilename(PCWSTR(wp.as_ptr()), GENERIC_WRITE.0).map_err(|e| e.message())?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).map_err(|e| e.message())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache).map_err(|e| e.message())?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut()).map_err(|e| e.message())?;
        let frame = frame.ok_or("no frame")?;
        frame.Initialize(None).map_err(|e| e.message())?;
        frame.SetSize(w, h).map_err(|e| e.message())?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt).map_err(|e| e.message())?;
        frame.WritePixels(h, w * 4, bgra).map_err(|e| e.message())?;
        frame.Commit().map_err(|e| e.message())?;
        enc.Commit().map_err(|e| e.message())?;
    }
    Ok(())
}

/// A window's swap chain. `alpha`: a DirectComposition swap chain with premultiplied alpha (see-through where
/// nothing is drawn: popups with their own shadow); else a plain flip swap chain for the opaque main window.
pub struct Swap {
    swap: IDXGISwapChain1,
    _dcomp: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
    pub size: (u32, u32),
    alpha: bool,
}

impl Swap {
    pub fn new(dev: &Dev, cv: &Canvas, hwnd: HWND, w: u32, h: u32, alpha: bool) -> windows::core::Result<Swap> {
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.max(1),
                Height: h.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: if alpha { DXGI_ALPHA_MODE_PREMULTIPLIED } else { DXGI_ALPHA_MODE_IGNORE },
                ..Default::default()
            };
            let (swap, dcomp) = if alpha {
                let swap = factory.CreateSwapChainForComposition(&dev.d3d, &desc, None)?;
                let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dev.dxgi)?;
                let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
                let visual = dcomp.CreateVisual()?;
                visual.SetContent(&swap)?;
                target.SetRoot(&visual)?;
                dcomp.Commit()?;
                (swap, Some((dcomp, target, visual)))
            } else {
                let desc = DXGI_SWAP_CHAIN_DESC1 { Scaling: DXGI_SCALING_NONE, ..desc };
                (factory.CreateSwapChainForHwnd(&dev.d3d, hwnd, &desc, None, None)?, None)
            };
            let s = Swap { swap, _dcomp: dcomp, size: (w.max(1), h.max(1)), alpha };
            s.bind(cv)?;
            Ok(s)
        }
    }

    pub fn bind(&self, cv: &Canvas) -> windows::core::Result<()> {
        unsafe {
            let surf: IDXGISurface = self.swap.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: if self.alpha { D2D1_ALPHA_MODE_PREMULTIPLIED } else { D2D1_ALPHA_MODE_IGNORE },
                },
                dpiX: 96.0 * cv.scale,
                dpiY: 96.0 * cv.scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bmp = cv.dc.CreateBitmapFromDxgiSurface(&surf, Some(&props))?;
            cv.dc.SetTarget(&bmp);
            Ok(())
        }
    }

    pub fn unbind(cv: &Canvas) {
        unsafe { cv.dc.SetTarget(None) };
    }

    /// New buffer size in device pixels (exact; the opaque window shows the whole buffer).
    pub fn resize(&mut self, cv: &Canvas, w: u32, h: u32) -> windows::core::Result<()> {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == self.size {
            return Ok(());
        }
        unsafe {
            cv.dc.SetTarget(None);
            self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.size = (w, h);
        Ok(())
    }

    /// Shows the frame. False when the device is gone (driver update, GPU reset).
    pub fn present(&self) -> bool {
        unsafe {
            let hr = self.swap.Present(0, DXGI_PRESENT(0));
            !(hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET)
        }
    }
}
