//! The drawing context of one frame and every control of the app (buttons, switches, segmented controls, check
//! boxes, steppers, dropdown buttons, text fields, menus, tooltips, spinners). Immediate mode: a view draws a control
//! and registers its hit box; the window finds the hit under the pointer from the last frame. Every control moves:
//! hover plates fade, presses scale, focus rings grow, knobs and thumbs spring, ticks draw themselves.

use std::collections::HashMap;

use crate::anim::{self, Anims, Ease, Spring, key};
use crate::field::Field;
use crate::fmt::Lang;
use crate::gfx::{Align, C, Canvas, R, has_fa, is_rtl_text};
use crate::i18n::T;
use crate::theme::{Theme, ico};
use rdm_core::DownloadId;

/// Pages of the main window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Page {
    #[default]
    Queue,
    Finished,
}

/// Text fields, by what they hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldId {
    Omni,
    AddName(u64, usize),
    AddChecksum(u64),
    AddLimit(u64),
    NewLink(DownloadId),
    Checksum(DownloadId),
    OwnLimit(DownloadId),
    Rename(DownloadId),
    CustomLimit,
    KindFolder(usize),
    ProxyHost,
    ProxyUser,
    ProxyPass,
    UserAgent,
    Timeout,
    MinPart,
    Retries,
}

impl FieldId {
    pub fn secret(self) -> bool {
        self == FieldId::ProxyPass
    }
    /// Links, paths, hashes and numbers never read right to left.
    pub fn ltr(self) -> bool {
        !matches!(self, FieldId::Omni | FieldId::AddName(_, _) | FieldId::Rename(_) | FieldId::KindFolder(_))
    }
    pub fn max(self) -> usize {
        match self {
            FieldId::Omni => 32 * 1024,
            FieldId::NewLink(_) => 32 * 1024,
            FieldId::UserAgent => 512,
            FieldId::AddChecksum(_) | FieldId::Checksum(_) => 160,
            FieldId::AddLimit(_) | FieldId::OwnLimit(_) | FieldId::CustomLimit | FieldId::Timeout | FieldId::MinPart | FieldId::Retries => 8,
            FieldId::ProxyHost => 255,
            _ => 240,
        }
    }
}

/// Everything clickable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hit {
    Caption,
    Tab(Page),
    Gear,
    Back,
    WinMin,
    WinMax,
    WinClose,
    Field(FieldId),
    FieldClear(FieldId),
    FieldEye(FieldId),
    Row(DownloadId),
    RowMain(DownloadId),
    RowMore(DownloadId),
    Detail(DownloadId, u8),
    PauseAll,
    ResumeAll,
    LimitBtn,
    LaterSchedule,
    LaterRun,
    SortBtn,
    ClearList,
    MenuItem(u16),
    Scrim,
    SelAction(u8),
    UndoBtn,
    EmptyAction(u8),
    Scroll,
    AddBtn(u8),
    AddCheck(usize),
    Set(u16),
    SetIdx(u16, u16),
    Tray(u8),
    TrayRow(DownloadId),
    Nothing,
}

impl Hit {
    /// Takes keyboard focus with Tab.
    pub fn focusable(self) -> bool {
        !matches!(self, Hit::Caption | Hit::Scrim | Hit::Scroll | Hit::Nothing | Hit::Row(_) | Hit::FieldClear(_))
    }
}

/// A text field's own state: the EDIT model plus its error and the eye.
#[derive(Clone, Debug, Default)]
pub struct FieldState {
    pub f: Field,
    pub err: Option<(String, f64)>,
    pub shown: bool,
    pub last_input: f64,
}

/// A pointer press waiting for the field that holds the keys (it needs the text measured): x, shift, kind
/// (0 press, 1 drag, 2 double-click).
pub type FieldPtr = (f32, bool, u8);

pub struct Ui<'a, 'b> {
    pub cv: &'a Canvas<'b>,
    pub t: Theme,
    pub a: &'a mut Anims,
    pub hits: Vec<(R, Hit)>,
    pub hover: Option<Hit>,
    pub pressed: Option<Hit>,
    pub kb_focus: Option<Hit>,
    pub mouse: (f32, f32),
    pub lang: Lang,
    pub tr: &'static T,
    /// The window has the keyboard (else no caret).
    pub active: bool,
    pub size: (f32, f32),
    /// Tooltip to show: text and anchor.
    pub tip: Option<(String, R)>,
    pub cursor_ibeam: Vec<R>,
}

pub enum BtnKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

impl<'a, 'b> Ui<'a, 'b> {
    pub fn hit(&mut self, r: R, h: Hit) {
        if r.w > 0.0 && r.h > 0.0 {
            self.hits.push((r, h));
        }
    }

    /// A colour that cross-fades to `c` whenever it changes (state colours).
    pub fn color(&mut self, k: u64, c: C) -> C {
        let d = anim::NORMAL * 1.6;
        C(
            self.a.tween(k ^ 0x11, c.0, d, Ease::InOut),
            self.a.tween(k ^ 0x22, c.1, d, Ease::InOut),
            self.a.tween(k ^ 0x33, c.2, d, Ease::InOut),
            self.a.tween(k ^ 0x44, c.3, d, Ease::InOut),
        )
    }

    pub fn is_hover(&self, h: Hit) -> bool {
        self.hover == Some(h)
    }

    /// Hover amount (0..1, eased).
    pub fn hov(&mut self, h: Hit) -> f32 {
        let on = self.hover == Some(h);
        self.a.fade(key(("hov", h)), on, anim::FAST, anim::NORMAL)
    }

    /// Press amount (0..1, eased): the pointer is down on it and still over it.
    pub fn prs(&mut self, h: Hit) -> f32 {
        let on = self.pressed == Some(h) && self.hover == Some(h);
        self.a.fade(key(("prs", h)), on, 0.06, anim::NORMAL)
    }

    /// Keyboard focus ring amount.
    pub fn foc(&mut self, h: Hit) -> f32 {
        let on = self.kb_focus == Some(h);
        self.a.fade(key(("foc", h)), on, anim::NORMAL, anim::FAST)
    }

    pub fn focus_ring(&mut self, h: Hit, r: R, rad: f32) {
        let f = self.foc(h);
        if f > 0.001 {
            let g = 2.0 + 2.0 * f;
            self.cv.stroke_round(r.grow(g), rad + g, self.t.accent.fade(f * 0.9), 2.0);
        }
    }

    pub fn tooltip(&mut self, h: Hit, text: &str, anchor: R) {
        if self.hover == Some(h) && self.pressed.is_none() {
            self.tip = Some((text.to_string(), anchor));
        }
    }

    /// A text button; returns its rect after the press scale.
    pub fn button(&mut self, r: R, h: Hit, label: &str, kind: BtnKind, icon: Option<u32>) {
        let hv = self.hov(h);
        let pr = self.prs(h);
        let t = self.t;
        let k = 1.0 - 0.04 * pr;
        let rr = r.scale(k);
        let rad = (r.h / 2.0).min(10.0);
        let (fill, text) = match kind {
            BtnKind::Primary => (t.accent.mix(t.accent_hi, hv * 0.18 - pr * 0.1), t.on_accent),
            BtnKind::Secondary => (t.surface2.mix(t.text, 0.03 + 0.05 * hv + 0.05 * pr), t.text),
            BtnKind::Ghost => (t.text.a((0.06 * hv + 0.06 * pr) * if t.dark { 1.2 } else { 1.0 }), t.text),
            BtnKind::Danger => (t.fail.mix(t.text, hv * 0.08), C(1.0, 1.0, 1.0, 1.0)),
        };
        if matches!(kind, BtnKind::Primary | BtnKind::Danger) {
            self.cv.shadow(rr, rad, 2.0, 6.0, t.shadow * 0.25 * (0.6 + hv * 0.4));
        }
        self.cv.fill_round(rr, rad, fill);
        if matches!(kind, BtnKind::Secondary) {
            self.cv.stroke_round(rr, rad, t.line2.mix(t.text3, hv * 0.4), 1.0);
        }
        let lw = self.cv.measure(label, 13.0, 600);
        let iw = if icon.is_some() { 20.0 } else { 0.0 };
        let total = lw + iw;
        let x0 = rr.cx() - total / 2.0;
        if let Some(g) = icon {
            self.cv.glyph(g, R::new(x0, rr.y, 16.0, rr.h), 14.0, text);
        }
        self.cv.text(label, R::new(x0 + iw, rr.y, lw + 2.0, rr.h), 13.0, 600, Align::Center, text);
        self.focus_ring(h, r, rad);
        self.hit(r, h);
    }

    /// Width a button needs for its label.
    pub fn button_w(&self, label: &str, icon: bool) -> f32 {
        self.cv.measure(label, 13.0, 600) + if icon { 20.0 } else { 0.0 } + 28.0
    }

    /// A round icon button. `turn` rotates the glyph on hover (degrees).
    pub fn icon_button(&mut self, r: R, h: Hit, glyph: u32, size: f32, c: C, turn: f32) {
        let hv = self.hov(h);
        let pr = self.prs(h);
        let rr = r.scale(1.0 - 0.06 * pr);
        let rad = rr.w.min(rr.h) / 2.0;
        self.cv.fill_round(rr, rad, self.t.text.a(0.07 * hv + 0.07 * pr));
        if turn != 0.0 {
            let old = self.cv.push_rotate(turn * hv, rr.cx(), rr.cy());
            self.cv.glyph(glyph, rr, size, c);
            self.cv.set_transform(old);
        } else {
            self.cv.glyph(glyph, rr, size, c);
        }
        self.focus_ring(h, r, rad);
        self.hit(r, h);
    }

    /// An on/off switch (36 x 20): the knob slides with a spring, the track colour fades.
    pub fn switch(&mut self, r: R, h: Hit, on: bool) {
        let t = self.t;
        let hv = self.hov(h);
        let pr = self.prs(h);
        let p = self.a.spring(key(("sw", h)), if on { 1.0 } else { 0.0 }, Spring::Bouncy);
        let tr = R::new(r.r() - 38.0, r.cy() - 10.0, 38.0, 20.0);
        let off_c = if t.dark { t.line2 } else { t.line2.mix(t.bg, 0.2) };
        self.cv.fill_round(tr, 10.0, off_c.mix(t.accent, p.clamp(0.0, 1.0)));
        if p < 0.98 {
            self.cv.stroke_round(tr, 10.0, t.text3.fade((1.0 - p).clamp(0.0, 1.0) * 0.5), 1.0);
        }
        let kw = 14.0 + 4.0 * pr;
        let kx = tr.x + 3.0 + (tr.w - 6.0 - kw) * p;
        let knob = R::new(kx, tr.cy() - 7.0, kw, 14.0);
        self.cv.shadow(knob, 7.0, 1.0, 3.0, 0.2 * t.shadow);
        let kc = if t.dark { C(0.96, 0.97, 0.97, 1.0).mix(t.on_accent, p * 0.0) } else { t.surface2 };
        self.cv.fill_round(knob.scale(1.0 + 0.06 * hv), 7.0, kc);
        self.focus_ring(h, tr, 10.0);
        self.hit(r, h);
    }

    /// A segmented control; the thumb slides to the chosen one. `h(i)` names each part.
    pub fn segmented(&mut self, r: R, labels: &[&str], sel: usize, h: impl Fn(usize) -> Hit) {
        let t = self.t;
        let n = labels.len().max(1);
        self.cv.fill_round(r, r.h / 2.0, t.text.a(if t.dark { 0.06 } else { 0.05 }));
        let w = r.w / n as f32;
        let x = self.a.spring(key(("seg", h(0))), r.x + w * sel as f32, Spring::Bouncy);
        let thumb = R::new(x + 3.0, r.y + 3.0, w - 6.0, r.h - 6.0);
        self.cv.shadow(thumb, thumb.h / 2.0, 1.0, 4.0, t.shadow * 0.3);
        self.cv.fill_round(thumb, thumb.h / 2.0, t.surface2);
        for (i, l) in labels.iter().enumerate() {
            let cell = R::new(r.x + w * i as f32, r.y, w, r.h);
            let hv = self.hov(h(i));
            let on = self.a.fade(key(("segon", h(i))), i == sel, anim::NORMAL, anim::NORMAL);
            let c = t.text2.mix(t.text, (on + hv * 0.5).min(1.0));
            self.cv.text(l, cell, 12.5, if i == sel { 600 } else { 500 }, Align::Center, c);
            self.focus_ring(h(i), cell.inset(2.0, 2.0), cell.h / 2.0);
            self.hit(cell, h(i));
        }
    }

    /// A check box with a tick that draws itself.
    pub fn checkbox(&mut self, r: R, h: Hit, on: bool, label: &str) {
        let t = self.t;
        let hv = self.hov(h);
        let pr = self.prs(h);
        let p = self.a.tween(key(("chk", h)), if on { 1.0 } else { 0.0 }, anim::NORMAL, Ease::Out);
        let b = R::new(r.x, r.cy() - 9.0, 18.0, 18.0).scale(1.0 - 0.08 * pr);
        self.cv.fill_round(b, 5.0, t.field.mix(t.accent, p));
        self.cv.stroke_round(b, 5.0, t.line2.mix(t.text3, hv * 0.6).fade(1.0 - p), 1.2);
        if p > 0.01 {
            let pts = [(b.x + 4.5, b.cy() + 0.2), (b.x + 7.8, b.cy() + 3.4), (b.r() - 4.2, b.y + 5.2)];
            self.cv.polyline(&pts, p, t.on_accent, 1.8);
        }
        if !label.is_empty() {
            self.cv.text(label, R::new(b.r() + 10.0, r.y, r.w - 28.0, r.h), 13.0, 400, Align::Left, t.text.mix(t.text2, 0.15 - hv * 0.15));
        }
        self.focus_ring(h, b, 5.0);
        self.hit(r, h);
    }

    /// A number with - and + buttons; the number rolls when it changes.
    pub fn stepper(&mut self, r: R, minus: Hit, plus: Hit, value: i64) {
        let t = self.t;
        self.cv.fill_round(r, r.h / 2.0, t.field);
        self.cv.stroke_round(r, r.h / 2.0, t.line2, 1.0);
        let bw = r.h;
        self.icon_button(R::new(r.x, r.y, bw, r.h), minus, ico::MINUS, 11.0, t.text2, 0.0);
        self.icon_button(R::new(r.r() - bw, r.y, bw, r.h), plus, ico::ADD, 11.0, t.text2, 0.0);
        let mid = R::new(r.x + bw, r.y, r.w - 2.0 * bw, r.h);
        let v = self.a.tween(key(("step", minus)), value as f32, anim::NORMAL, Ease::Out);
        let base = v.floor();
        let frac = v - base;
        self.cv.clip(mid);
        let d = mid.h * 0.8;
        let num = |x: f32| crate::fmt::int(x as i64, self.lang);
        if frac < 0.001 {
            self.cv.text_num(&num(base), mid, 13.0, 600, Align::Center, t.text);
        } else {
            self.cv.text_num(&num(base), mid.shift(0.0, -d * frac), 13.0, 600, Align::Center, t.text.fade(1.0 - frac));
            self.cv.text_num(&num(base + 1.0), mid.shift(0.0, d * (1.0 - frac)), 13.0, 600, Align::Center, t.text.fade(frac));
        }
        self.cv.unclip();
    }

    /// A button that opens a dropdown: label and a chevron that turns while open.
    pub fn dropdown(&mut self, r: R, h: Hit, label: &str, open: bool, icon: Option<(u32, C)>) {
        let t = self.t;
        let hv = self.hov(h);
        let pr = self.prs(h);
        let rr = r.scale(1.0 - 0.03 * pr);
        let rad = 8.0f32.min(rr.h / 2.0);
        self.cv.fill_round(rr, rad, t.field.mix(t.text, 0.02 * hv));
        self.cv.stroke_round(rr, rad, t.line2.mix(t.accent, if open { 0.8 } else { hv * 0.3 }), 1.0);
        let mut x = rr.x + 12.0;
        if let Some((g, c)) = icon {
            self.cv.glyph(g, R::new(x - 2.0, rr.y, 18.0, rr.h), 13.0, c);
            x += 20.0;
        }
        self.cv.text(label, R::new(x, rr.y, rr.r() - x - 30.0, rr.h), 13.0, 500, Align::Left, t.text);
        let turn = self.a.spring(key(("ddv", h)), if open { 180.0 } else { 0.0 }, Spring::Snappy);
        let c = R::new(rr.r() - 28.0, rr.y, 20.0, rr.h);
        let old = self.cv.push_rotate(turn, c.cx(), c.cy());
        self.cv.glyph(ico::DOWN, c, 10.0, t.text2);
        self.cv.set_transform(old);
        self.focus_ring(h, r, rad);
        self.hit(r, h);
    }

    /// A spinner (turning arc).
    pub fn spinner(&mut self, cx: f32, cy: f32, rad: f32, c: C) {
        let p = self.a.phase(0.9);
        let len = 0.25 + 0.15 * (p * std::f32::consts::TAU).sin().abs();
        self.cv.arc(cx, cy, rad, p, len, c, 2.0);
    }

    /// A text field (border, focus ring, hover, caret, selection, placeholder, clear, eye, error, disabled).
    /// `ptr` is the pending pointer press for the field that holds the keys.
    pub fn field(&mut self, id: FieldId, r: R, st: &mut FieldState, focused: bool, ptr: Option<FieldPtr>, o: FieldOpts) {
        let t = self.t;
        let h = Hit::Field(id);
        let hv = if o.disabled { 0.0 } else { self.hov(h) };
        let foc = self.a.fade(key(("ffoc", id)), focused, anim::NORMAL, anim::NORMAL);
        let dis = self.a.fade(key(("fdis", id)), o.disabled, anim::NORMAL, anim::NORMAL);
        let err_t = st.err.as_ref().map(|e| e.1);
        let err = self.a.fade(key(("ferr", id)), err_t.is_some(), anim::NORMAL, anim::NORMAL);
        let sx = err_t.map(|t0| anim::shake((self.a.now - t0) as f32)).unwrap_or(0.0);
        if err_t.is_some_and(|t0| self.a.now - t0 < 0.4) {
            self.a.keep();
        }
        let r = r.shift(sx, 0.0);
        let rad = if o.pill { r.h / 2.0 } else { 8.0 };
        if !o.bare {
            if foc > 0.001 {
                let ring = t.fail.mix(t.accent, 1.0 - err).fade(foc * 0.28);
                self.cv.stroke_round(r.grow(3.0 * foc), rad + 3.0 * foc, ring, 3.0);
            }
            let bg = t.field.mix(t.text, 0.015 * hv + 0.0 * foc);
            self.cv.fill_round(r, rad, bg.fade(1.0 - 0.4 * dis));
            let border = t.line2.mix(t.text3, hv * 0.5).mix(t.accent, foc).mix(t.fail, err);
            self.cv.stroke_round(r, rad, border.fade(1.0 - 0.5 * dis), 1.0 + 0.3 * foc);
        }
        let mut view = R::new(r.x + o.pad_l, r.y, r.w - o.pad_l - o.pad_r, r.h);
        if let Some(g) = o.icon {
            self.cv.glyph(g, R::new(r.x + 10.0, r.y, 20.0, r.h), 14.0, t.text2.mix(t.accent, foc * 0.8).fade(1.0 - 0.5 * dis));
        }
        // the clear and eye buttons take room on the right
        let empty = st.f.text.is_empty();
        let clear_on = o.clear && !empty && !o.disabled && (focused || hv > 0.0 || o.clear_always);
        let cl = self.a.fade(key(("fclr", id)), clear_on, anim::NORMAL, anim::FAST);
        let mut right = view.r();
        if o.eye {
            let er = R::new(right - 26.0, r.cy() - 13.0, 26.0, 26.0);
            let g = if st.shown { ico::EYE_OFF } else { ico::EYE };
            self.icon_button(er, Hit::FieldEye(id), g, 13.0, t.text2, 0.0);
            right -= 30.0;
        }
        if cl > 0.001 {
            let cr = R::new(right - 24.0, r.cy() - 12.0, 24.0, 24.0);
            let old = self.cv.push_scale(0.6 + 0.4 * cl, cr.cx(), cr.cy());
            self.cv.push_opacity(cl);
            self.icon_button(cr, Hit::FieldClear(id), ico::CLOSE, 10.0, t.text2, 0.0);
            self.cv.pop_layer();
            self.cv.set_transform(old);
            right -= 26.0 * cl;
        }
        view.w = (right - view.x).max(10.0);
        let size = o.size;
        let secret = id.secret() && !st.shown;
        let shown = if secret { st.f.masked() } else { st.f.text.clone() };
        let rtl = !id.ltr() && !secret && is_rtl_text(&shown);
        // placeholder: slides a little and fades as text comes in
        // (it leaves fast, so typed text never reads over it; it comes back softly)
        let ph = self.a.fade(key(("fph", id)), empty, anim::FAST, 0.05);
        if ph > 0.001 && !o.placeholder.is_empty() {
            let dx = (1.0 - ph) * 10.0 + foc * 2.0;
            let pc = t.text3.fade(ph * ph * (1.0 - 0.5 * dis));
            let pr = view.shift(if has_fa(o.placeholder) && is_rtl_text(o.placeholder) { -dx } else { dx }, 0.0);
            self.cv.text(o.placeholder, pr, size, 400, Align::Left, pc);
        }
        // a press waiting for this field lands on the character under it
        let start_x = |tw: f32, scroll: f32| if tw <= view.w { if rtl { view.r() - tw } else { view.x } } else { view.x - scroll };
        if let Some((px, shift, kind)) = ptr.filter(|_| focused) {
            let (tw, _) = self.cv.field_caret(&shown, size, 0, false);
            let (i, lead) = self.cv.field_index(&shown, size, px - start_x(tw, st.f.scroll));
            match kind {
                0 => st.f.click(i, shift, lead),
                1 => st.f.drag(i, lead),
                _ => {
                    st.f.click(i, false, lead);
                    st.f.double_click(false);
                }
            }
            st.last_input = self.a.now;
        }
        let (tw, cx) = self.cv.field_caret(&shown, size, st.f.caret, st.f.lead);
        if focused {
            st.f.scroll = if tw <= view.w { 0.0 } else { st.f.scroll_for(cx, tw, view.w) };
        }
        let x0 = start_x(tw, st.f.scroll);
        let sel = if focused { st.f.sel_range() } else { (0, 0) };
        let sel_a = self.a.fade(key(("fsel", id)), sel.1 > sel.0, anim::FAST, anim::FAST);
        let sel_c = t.accent.fade(if t.dark { 0.42 } else { 0.28 } * sel_a.max(if sel.1 > sel.0 { 0.3 } else { 0.0 }));
        let tc = o.color.unwrap_or(t.text).fade(1.0 - 0.45 * dis);
        if !focused && !shown.is_empty() && !o.keep_scroll {
            // resting: the start of the text, trimmed
            let al = if rtl { Align::Right } else { Align::Left };
            if id.ltr() || secret {
                self.cv.text_ltr(&shown, view, size, 400, al, tc);
            } else {
                self.cv.text(&shown, view, size, 400, al, tc);
            }
        } else {
            self.cv.field_text(&shown, x0, view, size, tc, sel, sel_c);
        }
        if focused && self.active {
            // smooth blink, solid after 5 s without input (as Windows does)
            let since = (self.a.now - st.last_input) as f32;
            let alpha = if since > 5.0 || anim::reduced() {
                1.0
            } else {
                let p = (since / 1.06).fract();
                let edge = 0.1;
                let v = if p < 0.5 - edge {
                    1.0
                } else if p < 0.5 {
                    (0.5 - p) / edge
                } else if p < 1.0 - edge {
                    0.0
                } else {
                    (p - (1.0 - edge)) / edge
                };
                if (0.5 - edge..0.5).contains(&p) || p >= 1.0 - edge {
                    self.a.keep();
                } else {
                    let base = st.last_input + ((since / 1.06).floor() as f64) * 1.06;
                    self.a.wake_at(if p < 0.5 { base + 1.06 * (0.5 - edge as f64) } else { base + 1.06 * (1.0 - edge as f64) });
                }
                if since <= 5.0 {
                    self.a.wake_at(st.last_input + 5.01);
                }
                v
            };
            let x = (x0 + cx).clamp(view.x - 1.0, view.r() + 1.0);
            let ch = (size * 1.35).round();
            self.cv.fill(R::new(self.cv.px(x), view.cy() - ch / 2.0, 1.5, ch), t.accent.fade(alpha * foc.max(0.3)));
        }
        if let Some((msg, _)) = &st.err {
            let mr = R::new(r.x + 4.0, r.b() + 2.0, r.w - 8.0, 18.0);
            self.cv.text(msg, mr.shift(0.0, (1.0 - err) * -4.0), 11.5, 500, Align::Left, t.fail.fade(err));
        }
        if !o.disabled {
            self.cursor_ibeam.push(view);
            self.hit(r, h);
        }
    }

    /// A menu (or the inside of a dropdown) at `r`, opened at `t0`; returns nothing: rows register
    /// `Hit::MenuItem(i)`. The hover plate glides between rows.
    pub fn menu(&mut self, r: R, t0: f64, rows: &[MenuRow], kind_key: u64) {
        let t = self.t;
        let open = ((self.a.now - t0) as f32 / 0.17).clamp(0.0, 1.0);
        if open < 1.0 && !self.a.instant {
            self.a.keep();
        }
        let e = if self.a.instant { 1.0 } else { anim::ease(Ease::Out, open) };
        let old = self.cv.push_scale(0.96 + 0.04 * e, r.cx(), r.y);
        let old2 = self.cv.push_shift(0.0, (1.0 - e) * -6.0);
        self.cv.push_opacity(e);
        self.cv.shadow(r, 12.0, 6.0, 18.0, t.shadow * 0.7);
        self.cv.fill_round(r, 12.0, t.surface2);
        self.cv.stroke_round(r, 12.0, t.line, 1.0);
        let mut y = r.y + 6.0;
        let hov_i = rows.iter().position(|m| self.hover == Some(Hit::MenuItem(m.id)));
        if let Some(i) = hov_i {
            let ry = r.y + 6.0 + rows[..i].iter().map(|m| m.h()).sum::<f32>();
            let py = self.a.spring(key(("menuhov", kind_key)), ry, Spring::Snappy);
            let pa = self.a.fade(key(("menuhova", kind_key)), true, anim::FAST, anim::FAST);
            self.cv.fill_round(R::new(r.x + 6.0, py, r.w - 12.0, 32.0), 7.0, t.text.a(0.07 * pa));
        } else {
            let pa = self.a.fade(key(("menuhova", kind_key)), false, anim::FAST, anim::FAST);
            if pa > 0.001 {
                let py = self.a.spring(key(("menuhov", kind_key)), r.y + 6.0, Spring::Snappy);
                self.cv.fill_round(R::new(r.x + 6.0, py, r.w - 12.0, 32.0), 7.0, t.text.a(0.07 * pa));
            }
        }
        for (i, m) in rows.iter().enumerate() {
            if m.sep {
                self.cv.fill(R::new(r.x + 12.0, y + 4.0, r.w - 24.0, self.cv.hair()), t.line);
                y += 9.0;
                continue;
            }
            let stagger = ((self.a.now - t0) as f32 - i as f32 * 0.015).max(0.0) / 0.14;
            let sa = if self.a.instant { 1.0 } else { stagger.min(1.0) };
            let row = R::new(r.x + 6.0, y, r.w - 12.0, 32.0);
            let c = if m.danger { t.fail } else if m.disabled { t.text3 } else { t.text };
            let ic = R::new(row.x + 6.0, row.y, 22.0, row.h);
            if m.check {
                self.cv.glyph(ico::CHECK, ic, 12.0, t.accent.fade(sa));
            } else if let Some(g) = m.icon {
                self.cv.glyph(g, ic, 14.0, c.mix(t.text2, 0.3).fade(sa));
            }
            self.cv.text(&m.label, R::new(row.x + 34.0, row.y + (1.0 - sa) * 3.0, row.w - 44.0, row.h), 13.0, if m.check { 600 } else { 400 }, Align::Left, c.fade(sa));
            if let Some(k) = &m.keys {
                self.cv.text_ltr(k, R::new(row.r() - 90.0, row.y, 82.0, row.h), 11.5, 400, Align::Right, t.text3.fade(sa));
            }
            if !m.disabled {
                self.hit(row, Hit::MenuItem(m.id));
            }
            y += 32.0;
        }
        self.cv.pop_layer();
        self.cv.set_transform(old2);
        self.cv.set_transform(old);
    }

    /// The tooltip of this frame (drawn last, over everything).
    pub fn draw_tip(&mut self) {
        let Some((text, anchor)) = self.tip.take() else {
            self.a.fade(key("tipa"), false, anim::FAST, anim::FAST);
            return;
        };
        let k = key(("tip", &text));
        // shows after a short rest of the pointer
        if !self.a.has(k) {
            self.a.snap(k, 0.0);
        }
        let started = self.a.tween_from(key(("tipt", &text)), 0.0, 1.0, 0.45, Ease::Linear);
        if started < 1.0 {
            return;
        }
        let a = self.a.appear(key(("tipa2", &text)), true, anim::NORMAL);
        let t = self.t;
        let w = self.cv.measure(&text, 12.0, 400) + 20.0;
        let mut x = anchor.cx() - w / 2.0;
        x = x.clamp(6.0, self.size.0 - w - 6.0);
        let below = anchor.b() + 6.0 + 26.0 < self.size.1;
        let y = if below { anchor.b() + 6.0 } else { anchor.y - 32.0 } + (1.0 - a) * 4.0;
        let r = R::new(x, y, w, 26.0);
        self.cv.push_opacity(a);
        self.cv.shadow(r, 7.0, 3.0, 8.0, t.shadow * 0.5);
        self.cv.fill_round(r, 7.0, t.surface2.mix(t.text, if t.dark { 0.06 } else { 0.0 }));
        self.cv.stroke_round(r, 7.0, t.line, 1.0);
        self.cv.text(&text, r, 12.0, 400, Align::Center, t.text);
        self.cv.pop_layer();
    }
}

#[derive(Clone, Copy)]
pub struct FieldOpts<'p> {
    pub placeholder: &'p str,
    pub icon: Option<u32>,
    pub clear: bool,
    pub clear_always: bool,
    pub eye: bool,
    pub disabled: bool,
    pub pill: bool,
    pub bare: bool,
    pub size: f32,
    pub pad_l: f32,
    pub pad_r: f32,
    pub color: Option<C>,
    pub keep_scroll: bool,
}

impl Default for FieldOpts<'_> {
    fn default() -> Self {
        FieldOpts {
            placeholder: "",
            icon: None,
            clear: true,
            clear_always: false,
            eye: false,
            disabled: false,
            pill: false,
            bare: false,
            size: 13.0,
            pad_l: 10.0,
            pad_r: 6.0,
            color: None,
            keep_scroll: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MenuRow {
    pub id: u16,
    pub label: String,
    pub icon: Option<u32>,
    pub keys: Option<String>,
    pub check: bool,
    pub danger: bool,
    pub disabled: bool,
    pub sep: bool,
}

impl MenuRow {
    pub fn new(id: u16, label: &str, icon: Option<u32>) -> MenuRow {
        MenuRow { id, label: label.into(), icon, ..Default::default() }
    }
    pub fn sep() -> MenuRow {
        MenuRow { sep: true, ..Default::default() }
    }
    pub fn keys(mut self, k: &str) -> MenuRow {
        self.keys = Some(k.into());
        self
    }
    pub fn check(mut self, on: bool) -> MenuRow {
        self.check = on;
        self
    }
    pub fn danger(mut self) -> MenuRow {
        self.danger = true;
        self
    }
    pub fn h(&self) -> f32 {
        if self.sep { 9.0 } else { 32.0 }
    }
}

/// Height of a menu with these rows.
pub fn menu_h(rows: &[MenuRow]) -> f32 {
    rows.iter().map(MenuRow::h).sum::<f32>() + 12.0
}

/// The topmost hit at a point.
pub fn hit_at(hits: &[(R, Hit)], x: f32, y: f32) -> Option<Hit> {
    hits.iter().rev().find(|(r, _)| r.has(x, y)).map(|(_, h)| *h)
}

/// The rect of a hit in the last frame.
pub fn rect_of(hits: &[(R, Hit)], h: Hit) -> Option<R> {
    hits.iter().rev().find(|(_, x)| *x == h).map(|(r, _)| *r)
}

/// Text fields by id, created on first use.
#[derive(Default)]
pub struct Fields {
    pub map: HashMap<FieldId, FieldState>,
}

impl Fields {
    pub fn get(&mut self, id: FieldId, init: impl FnOnce() -> String) -> &mut FieldState {
        self.map.entry(id).or_insert_with(|| FieldState { f: Field::new(&init()), ..Default::default() })
    }
    pub fn text(&self, id: FieldId) -> String {
        self.map.get(&id).map(|s| s.f.text.clone()).unwrap_or_default()
    }
    pub fn set(&mut self, id: FieldId, s: &str) {
        let st = self.map.entry(id).or_default();
        st.f.set(s);
        st.err = None;
    }
    pub fn error(&mut self, id: FieldId, msg: &str, now: f64) {
        let st = self.map.entry(id).or_default();
        st.err = Some((msg.to_string(), now));
    }
    pub fn clear_error(&mut self, id: FieldId) {
        if let Some(st) = self.map.get_mut(&id) {
            st.err = None;
        }
    }
    pub fn remove(&mut self, id: FieldId) {
        self.map.remove(&id);
    }
}
