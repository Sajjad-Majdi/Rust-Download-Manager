//! The drawing context of one frame and every control of the app. A control draws itself, moves by itself (hover,
//! press, focus, value) and registers where it can be hit.

use std::collections::HashMap;

use rdm_core::DownloadId;

use crate::anim::{self, Anims, Ease, FAST, NORMAL, Spring, key};
use crate::field::Field;
use crate::fmt::Lang;
use crate::gfx::{Align, C, Canvas, R};
use crate::i18n::{T, tr};
use crate::theme::Theme;

/// Segoe Fluent Icons.
pub mod ic {
    pub const PAUSE: u32 = 0xE769;
    pub const PLAY: u32 = 0xE768;
    pub const ADD: u32 = 0xE710;
    pub const MINUS: u32 = 0xE738;
    pub const SEARCH: u32 = 0xE721;
    pub const GEAR: u32 = 0xE713;
    pub const X: u32 = 0xE711;
    pub const W_MIN: u32 = 0xE921;
    pub const W_MAX: u32 = 0xE922;
    pub const W_RESTORE: u32 = 0xE923;
    pub const W_CLOSE: u32 = 0xE8BB;
    pub const FOLDER: u32 = 0xE8B7;
    pub const FOLDER_OPEN: u32 = 0xE838;
    pub const TRASH: u32 = 0xE74D;
    /// Out of the list, the file stays.
    pub const TAKE_OUT: u32 = 0xECC9;
    pub const COPY: u32 = 0xE8C8;
    pub const CUT: u32 = 0xE8C6;
    pub const PASTE: u32 = 0xE77F;
    pub const LINK: u32 = 0xE71B;
    pub const RETRY: u32 = 0xE72C;
    pub const OPEN: u32 = 0xE8A7;
    pub const EDIT: u32 = 0xE70F;
    pub const SPEED: u32 = 0xEC4A;
    pub const HISTORY: u32 = 0xE81C;
    pub const CLOCK: u32 = 0xE823;
    pub const LIST: u32 = 0xE8FD;
    pub const BACK: u32 = 0xE72B;
    pub const CHECK: u32 = 0xE73E;
    pub const DOWN: u32 = 0xE70D;
    pub const UP: u32 = 0xE70E;
    pub const INFO: u32 = 0xE946;
    pub const WARN: u32 = 0xE7BA;
    pub const EYE: u32 = 0xE7B3;
    pub const EYE_OFF: u32 = 0xED1A;
    pub const UNDO: u32 = 0xE7A7;
    pub const GLOBE: u32 = 0xE774;
    pub const TOP: u32 = 0xE74A;
    pub const BOTTOM: u32 = 0xE74B;
    pub const POWER: u32 = 0xE7E8;
    pub const ALL: u32 = 0xE8B3;
    pub const TUNE: u32 = 0xE9E9;
    pub const SORT: u32 = 0xE8CB;
    pub const BROOM: u32 = 0xEA99;
    pub const SHIELD: u32 = 0xEA18;
    pub const PLUG: u32 = 0xE839;

    pub fn kind(cat: &str) -> u32 {
        match cat {
            "video" => 0xE714,
            "music" => 0xE8D6,
            "document" => 0xE8A5,
            "archive" => 0xE7B8,
            "program" => 0xECAA,
            "image" => 0xE8B9,
            _ => 0xE7C3,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Page {
    /// What runs, waits and stands in the queues.
    #[default]
    Now = 0,
    Finished = 2,
    Settings = 3,
}

impl Page {
    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FieldId {
    /// "Paste a link" at the top of the downloads.
    Add,
    Search,
    CardName(u64),
    CardLimit(u64),
    CardSum(u64),
    /// The name of a queue made for the links of a form.
    CardQueue(u64),
    /// The name and the speed limit in the settings of a queue.
    QueueName,
    QueueLimit,
    DetName,
    DetLink,
    DetSum,
    /// The own value in the limit popover.
    Limit,
    ProxyHost,
    ProxyPort,
    ProxyUser,
    ProxyPass,
    Agent,
    /// A file type of "Sort into folders by type": its folder and its endings.
    TypeName(u8),
    TypeExt(u8),
}

/// What can be done with downloads.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Act {
    Main,
    Pause,
    Resume,
    StartNow,
    Retry,
    NewLink,
    Open,
    Folder,
    Again,
    Details,
    Rename,
    Limit,
    Checksum,
    Copy,
    ToQueue,
    ToLater,
    First,
    Last,
    Remove,
    RemoveFile,
}

/// Switches and lists of the settings.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Set {
    Section(u8),
    Lang(u8),
    Theme(u8),
    Accent(u8),
    Autostart,
    KeepTray,
    NotifyFinished,
    NotifyFailed,
    NotifyLater,
    NotifyCaught,
    Sections,
    Folder,
    SortType,
    TypeAdd,
    TypeDel(u8),
    TypeDefaults,
    AtOnce(i8),
    Conns(i8),
    ResumeStart,
    AutoRetry,
    Tries,
    KeepAwake,
    Catch,
    AskEach,
    Browser(u8),
    CopyAddress,
    CopyPrompt,
    /// Show the whole prompt, or only its beginning.
    Prompt,
    OpenExt,
    Proxy(u8),
    ProxyTest,
    Update,
    SmartRoute,
    MinPart,
    NetTries,
    Timeout,
    SaveEvery,
    Log,
    Defaults,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CardHit {
    Close,
    Start,
    Later,
    /// The list of queues.
    Queue,
    /// No new queue after all.
    QueueBack,
    Folder,
    More,
    Conns(i8),
    Link(u16),
    AllLinks,
    ShowDup,
    ToBrowser,
    Body,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Hit {
    Nothing,
    Caption,
    WinMin,
    WinMax,
    WinClose,
    Tab(Page),
    /// Opens and closes the side bar.
    Nav,
    Gear,
    /// A newer version is there.
    NewVersion,
    Field(FieldId),
    FieldClear(FieldId),
    FieldEye(FieldId),
    /// The link in the clipboard, offered in the field.
    AddClip,
    AddGo,
    LimitBtn,
    PauseAll,
    Row(DownloadId),
    RowMain(DownloadId),
    RowFolder(DownloadId),
    /// The bar of several selected rows.
    Bar(Act),
    BarClose,
    Undo,
    ToastClose,
    MenuRow(u8),
    Backdrop,
    PopBody,
    Preset(u8),
    LimitSet,
    PauseAnyway,
    KeepGoing,
    Card(u64, CardHit),
    /// The opened row.
    Det(Act),
    DetBody,
    DetSaveLink,
    DetMoveFolder,
    // the queues: tab, start or stop, settings, a new one
    QTab(u32),
    QRun(u32),
    QGear(u32),
    QMax(i8),
    QEnd(u8),
    /// The close button in the tab of a queue.
    QClose(u32),
    /// The finished ones of the open queue: show or hide them.
    QDone,
    QNew,
    SchedOn,
    /// A digit pair of the alarm clock: 0 from-hour, 1 from-minute, 2 to-hour, 3 to-minute; the change per click.
    Clock(u8),
    ClockStep(u8, i8),
    SchedDay(u8),
    SchedEndless,
    // Finished
    SortBtn,
    ClearFinished,
    ClearSearch,
    ConnectBrowser,
    Set(Set),
    Scrollbar,
    // the note about a taken download, and the menu of the tray icon
    NoteRow(DownloadId),
    NoteAct(DownloadId),
    NoteClose,
    TrayMenu(u8),
}

impl Hit {
    /// Tab stops here.
    pub fn focusable(self) -> bool {
        !matches!(
            self,
            Hit::Nothing
                | Hit::Caption
                | Hit::WinMin
                | Hit::WinMax
                | Hit::WinClose
                | Hit::Backdrop
                | Hit::PopBody
                | Hit::DetBody
                | Hit::Scrollbar
                | Hit::Card(_, CardHit::Body)
                | Hit::FieldClear(_)
                | Hit::FieldEye(_)
                | Hit::RowMain(_)
                | Hit::RowFolder(_)
                | Hit::ClockStep(..)
                | Hit::ToastClose
        )
    }
}

/// The topmost hit at a point (the last one registered wins).
pub fn hit_at(hits: &[(R, Hit)], x: f32, y: f32) -> Option<Hit> {
    hits.iter().rev().find(|(r, _)| r.has(x, y)).map(|x| x.1)
}

/// The pointer and window state a frame draws with.
#[derive(Clone, Copy, Debug)]
pub struct Input {
    pub size: (f32, f32),
    pub hover: Option<Hit>,
    pub pressed: Option<Hit>,
    pub kb_focus: Option<Hit>,
    pub mouse: (f32, f32),
    pub active: bool,
    /// Since when the pointer rests on `hover`.
    pub hover_t: f64,
}

#[derive(Default)]
pub struct FState {
    pub f: Field,
    /// An error text and when it came (the box shakes).
    pub err: Option<(String, f64)>,
    pub shown: bool,
}

#[derive(Default)]
pub struct Fields {
    pub map: HashMap<FieldId, FState>,
}

impl Fields {
    pub fn text(&self, id: FieldId) -> String {
        self.map.get(&id).map(|s| s.f.text.clone()).unwrap_or_default()
    }
    pub fn set(&mut self, id: FieldId, s: &str) {
        let e = self.map.entry(id).or_default();
        e.f.set(s);
        e.err = None;
    }
    pub fn fail(&mut self, id: FieldId, s: &str) {
        self.map.entry(id).or_default().err = Some((s.to_string(), anim::now()));
    }
}

/// A pointer event on the focused field: it needs the text layout, so the next frame works it out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FPtr {
    Press { x: f32, shift: bool, double: bool },
    Drag { x: f32 },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Btn {
    Primary,
    Tonal,
    Plain,
    Danger,
}

pub struct FieldOpts<'s> {
    pub hint: &'s str,
    pub secret: bool,
    pub icon: u32,
    pub size: f32,
    pub suffix: &'s str,
}

impl Default for FieldOpts<'_> {
    fn default() -> Self {
        FieldOpts { hint: "", secret: false, icon: 0, size: 14.0, suffix: "" }
    }
}

pub struct Ui<'a> {
    pub cv: &'a Canvas<'static>,
    pub a: &'a mut Anims,
    pub th: Theme,
    pub lang: Lang,
    pub tr: &'static T,
    pub inp: Input,
    pub hits: Vec<(R, Hit)>,
    pub ibeam: Vec<R>,
    /// Hits only count inside this box (scrolled lists).
    pub hit_clip: Option<R>,
    /// Drawing moved by this much: hits move with it.
    pub shift: (f32, f32),
    /// Leaving pages draw but cannot be hit.
    pub dead: bool,
    pub tip: Option<(R, String)>,
}

impl<'a> Ui<'a> {
    pub fn new(cv: &'a Canvas<'static>, a: &'a mut Anims, th: Theme, lang: Lang, inp: Input) -> Ui<'a> {
        cv.fa_ui.set(lang.fa());
        Ui { cv, a, th, lang, tr: tr(lang), inp, hits: vec![], ibeam: vec![], hit_clip: None, shift: (0.0, 0.0), dead: false, tip: None }
    }

    pub fn hit(&mut self, r: R, h: Hit) {
        if self.dead {
            return;
        }
        let mut r = r.shift(self.shift.0, self.shift.1);
        if let Some(c) = self.hit_clip {
            let (x0, y0, x1, y1) = (r.x.max(c.x), r.y.max(c.y), r.r().min(c.r()), r.b().min(c.b()));
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            r = R::new(x0, y0, x1 - x0, y1 - y0);
        }
        self.hits.push((r, h));
    }

    /// How much a thing is hovered and pressed right now (0..1 each, moving).
    pub fn hot(&mut self, h: Hit) -> (f32, f32) {
        let on = !self.dead && self.inp.hover == Some(h);
        let down = on && self.inp.pressed == Some(h);
        let hv = self.a.fade(key(("hv", h)), on, FAST, NORMAL);
        let pr = self.a.fade(key(("pr", h)), down, 0.06, NORMAL);
        (hv, pr)
    }

    pub fn tip(&mut self, h: Hit, r: R, text: &str) {
        if self.inp.hover == Some(h) && self.inp.pressed.is_none() && !self.dead {
            self.tip = Some((r.shift(self.shift.0, self.shift.1), text.to_string()));
        }
    }

    /// The keyboard focus ring: grows in around the control.
    pub fn ring(&mut self, h: Hit, r: R, rad: f32) {
        let t = self.a.fade(key(("ring", h)), self.inp.kb_focus == Some(h), NORMAL, NORMAL);
        if t > 0.01 {
            let g = 2.5 + (1.0 - t) * 4.0;
            self.cv.stroke_round(r.grow(g), rad + g, self.th.accent.fade(t), 2.0);
        }
    }

    // ---- text

    pub fn text(&self, s: &str, r: R, size: f32, weight: u32, align: Align, c: C) {
        self.cv.text(s, r, size, weight, align, c);
    }

    /// Text that changes with a cross-fade: the old one leaves upwards, the new one comes from below.
    pub fn swap(&mut self, k: u64, s: &str, r: R, size: f32, weight: u32, align: Align, c: C) {
        let (old, t) = self.a.text(k, s);
        if let Some(o) = old {
            let d = if anim::reduced() { 0.0 } else { 5.0 };
            self.cv.text(&o, r.shift(0.0, -d * t), size, weight, align, c.fade((1.0 - t * 1.6).max(0.0)));
            self.cv.text(s, r.shift(0.0, d * (1.0 - t)), size, weight, align, c.fade(t));
        } else {
            self.cv.text(s, r, size, weight, align, c);
        }
    }

    /// A file name: its end stays readable (long names are cut in the middle).
    pub fn name(&self, s: &str, r: R, size: f32, weight: u32, c: C, marks: &[(usize, usize)], mark: C) {
        if !marks.is_empty() && self.cv.measure(s, size, weight + 100) <= r.w {
            self.cv.text_marked(s, r, size, weight, c, mark, marks);
            return;
        }
        // (a Latin name is drawn in the Latin font in a Persian window too)
        let fa = self.cv.fa_ui.replace(false);
        let s = self.middle(s, r.w, size, weight);
        self.cv.fa_ui.set(fa);
        self.cv.text_ltr(&s, r, size, weight, Align::Left, c);
    }

    pub fn middle(&self, s: &str, w: f32, size: f32, weight: u32) -> String {
        if self.cv.measure(s, size, weight) <= w {
            return s.to_string();
        }
        let ch: Vec<char> = s.chars().collect();
        let tail: usize = 10.min(ch.len() / 3);
        let end: String = ch[ch.len() - tail..].iter().collect();
        let (mut lo, mut hi) = (1usize, ch.len() - tail);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let head: String = ch[..mid].iter().collect();
            if self.cv.measure(&format!("{}\u{2026}{end}", head.trim_end()), size, weight) <= w { lo = mid } else { hi = mid - 1 }
        }
        let head: String = ch[..lo].iter().collect();
        format!("{}\u{2026}{end}", head.trim_end())
    }

    // ---- buttons

    /// A round icon button. Its icon changes with a small turn-over.
    pub fn icon_btn(&mut self, h: Hit, r: R, glyph: u32, size: f32, c: C, tip: &str) {
        let (hv, pr) = self.hot(h);
        let k = 1.0 - 0.08 * pr;
        self.cv.fill_round(r.scale(k), r.h / 2.0, self.th.text.a((0.09 * hv + 0.07 * pr) * c.3));
        self.glyph_swap(key(("ig", h)), glyph, r, size * k, c.mix(self.th.text.a(c.3), hv));
        self.ring(h, r, r.h / 2.0);
        self.hit(r, h);
        if !tip.is_empty() {
            self.tip(h, r, tip);
        }
    }

    pub fn glyph_swap(&mut self, k: u64, glyph: u32, r: R, size: f32, c: C) {
        let (old, t) = self.a.text(k, &glyph.to_string());
        if let Some(o) = old.and_then(|o| o.parse().ok()) {
            self.cv.glyph(o, r, size * (1.0 - 0.35 * t), c.fade(1.0 - t));
        }
        self.cv.glyph(glyph, r, size * (0.65 + 0.35 * t), c.fade(t));
    }

    pub fn btn_w(&self, label: &str, icon: u32) -> f32 {
        (self.cv.measure(label, 13.0, 600) + 30.0 + if icon != 0 { 22.0 } else { 0.0 }).ceil()
    }

    /// A button with a label and an optional icon.
    pub fn btn(&mut self, h: Hit, r: R, icon: u32, label: &str, kind: Btn) {
        self.btn_a(h, r, icon, label, kind, 1.0);
    }

    pub fn btn_a(&mut self, h: Hit, r: R, icon: u32, label: &str, kind: Btn, alpha: f32) {
        let (hv, pr) = self.hot(h);
        let r2 = r.scale(1.0 - 0.03 * pr);
        let th = &self.th;
        let (bg, fg) = match kind {
            Btn::Primary => (th.accent.mix(th.accent_hi, hv), th.on_accent),
            Btn::Tonal => (th.tint.mix(th.tint_hi, (hv + pr).min(1.0)), th.text),
            Btn::Plain => (th.text.a(0.08 * hv + 0.06 * pr), th.text2.mix(th.text, hv)),
            Btn::Danger => (th.bad.a(0.13 * hv + 0.08 * pr), th.bad_text),
        };
        self.cv.fill_round(r2, 8.0, bg.fade(alpha));
        let w = self.cv.measure(label, 13.0, 600) + if icon != 0 { 22.0 } else { 0.0 };
        let mut x = r2.cx() - w / 2.0;
        if icon != 0 {
            self.cv.glyph(icon, R::new(x - 1.0, r2.y, 16.0, r2.h), 14.0, fg.fade(alpha));
            x += 22.0;
        }
        self.swap(key(("bt", h)), label, R::new(x, r2.y, r2.r() - x - 4.0, r2.h), 13.0, 600, Align::Left, fg.fade(alpha));
        self.ring(h, r, 8.0);
        self.hit(r, h);
    }

    /// A switch at the right end of its row `r`; the whole row can be hit.
    pub fn switch(&mut self, h: Hit, r: R, on: bool) {
        let (hv, pr) = self.hot(h);
        let s = R::new(r.r() - 40.0, r.cy() - 10.5, 40.0, 21.0);
        let t = self.a.spring(key(("sw", h)), if on { 100.0 } else { 0.0 }, Spring::Bouncy) / 100.0;
        let tc = t.clamp(0.0, 1.0);
        let th = &self.th;
        self.cv.fill_round(s, 10.5, th.track.mix(th.line2, 0.5 + hv * 0.5).mix(th.accent.mix(th.accent_hi, hv), tc));
        // the knob stretches while pressed
        let w = 15.0 + 4.0 * pr;
        let x = s.x + 3.0 + (s.w - 6.0 - w) * t;
        self.cv.fill_round(R::new(x, s.y + 3.0, w, 15.0), 7.5, th.raised.mix(th.on_accent, tc).mix(th.text2, if th.dark { 1.0 - tc } else { 0.0 }));
        self.ring(h, s, 10.5);
        self.hit(r, h);
    }

    /// Choices side by side with a thumb that slides.
    pub fn seg(&mut self, hits: &[Hit], labels: &[&str], sel: usize, r: R) {
        let n = hits.len().max(1) as f32;
        let w = r.w / n;
        self.cv.fill_round(r, 9.0, self.th.track.mix(self.th.field, 0.45));
        let x = self.a.spring(key(("seg", hits[0])), r.x + sel as f32 * w, Spring::Bouncy);
        let tr = R::new(x + 3.0, r.y + 3.0, w - 6.0, r.h - 6.0);
        self.cv.shadow(tr, 6.5, 1.0, 3.0, if self.th.dark { 0.25 } else { 0.08 });
        self.cv.fill_round(tr, 6.5, if self.th.dark { self.th.line2 } else { self.th.card_hi });
        for (i, h) in hits.iter().enumerate() {
            let b = R::new(r.x + i as f32 * w, r.y, w, r.h);
            let (hv, pr) = self.hot(*h);
            let on = self.a.fade(key(("sgo", *h)), i == sel, NORMAL, NORMAL);
            let c = self.th.text2.mix(self.th.text, on.max(hv));
            self.cv.fill_round(b.inset(3.0, 3.0), 6.5, self.th.text.a((0.05 * hv + 0.05 * pr) * (1.0 - on)));
            let old = self.cv.push_scale(1.0 - 0.05 * pr, b.cx(), b.cy());
            self.cv.text(labels[i], b, 13.0, if on > 0.5 { 600 } else { 400 }, Align::Center, c);
            self.cv.set_transform(old);
            self.ring(*h, b.inset(3.0, 3.0), 6.5);
            self.hit(b, *h);
        }
    }

    /// A button that opens a list: the value and a small arrow that turns while it is open.
    pub fn drop(&mut self, h: Hit, r: R, icon: u32, label: &str, open: bool) {
        let (hv, pr) = self.hot(h);
        let o = self.a.fade(key(("dro", h)), open, NORMAL, NORMAL);
        let th = &self.th;
        self.cv.fill_round(r, 8.0, th.field.mix(th.tint, (hv * 0.5 + pr * 0.4).min(1.0)));
        self.cv.stroke_round(r, 8.0, th.line2.mix(th.text3, hv * 0.4).mix(th.accent, o), 1.0 + 0.5 * o);
        let mut x = r.x + 11.0;
        if icon != 0 {
            self.cv.glyph(icon, R::new(x - 1.0, r.y, 16.0, r.h), 14.0, self.th.text2);
            x += 23.0;
        }
        self.swap(key(("drt", h)), label, R::new(x, r.y, r.r() - x - 26.0, r.h), 13.0, 400, Align::Left, self.th.text);
        let c = R::new(r.r() - 24.0, r.y, 14.0, r.h);
        let old = self.cv.push_rotate(180.0 * o, c.cx(), c.cy());
        self.cv.glyph(ic::DOWN, c, 9.0, self.th.text2);
        self.cv.set_transform(old);
        self.ring(h, r, 8.0);
        self.hit(r, h);
    }

    pub fn drop_w(&self, label: &str, icon: u32) -> f32 {
        (self.cv.measure(label, 13.0, 400) + 40.0 + if icon != 0 { 23.0 } else { 0.0 }).ceil()
    }

    /// A tick box; `r` is its row.
    pub fn check(&mut self, h: Hit, r: R, on: bool) {
        let (hv, pr) = self.hot(h);
        let b = R::new(r.x, r.cy() - 9.0, 18.0, 18.0).scale(1.0 - 0.08 * pr);
        let t = self.a.tween(key(("ck", h)), if on { 1.0 } else { 0.0 }, NORMAL, Ease::Out);
        self.cv.fill_round(b, 5.0, self.th.field.mix(self.th.accent, t));
        self.cv.stroke_round(b, 5.0, self.th.line2.mix(self.th.accent, t.max(hv * 0.6)), 1.4);
        self.cv.polyline(&[(b.x + 4.4, b.y + 9.4), (b.x + 7.7, b.y + 12.6), (b.x + 13.6, b.y + 5.9)], t, self.th.on_accent, 1.8);
        self.ring(h, b, 5.0);
        self.hit(r, h);
    }

    /// - value +
    pub fn stepper(&mut self, minus: Hit, plus: Hit, r: R, value: &str) {
        self.cv.fill_round(r, 8.0, self.th.field);
        self.cv.stroke_round(r, 8.0, self.th.line2, 1.0);
        let b = r.h - 6.0;
        let c = self.th.text2;
        self.icon_btn(minus, R::new(r.x + 3.0, r.y + 3.0, b, b), ic::MINUS, 11.0, c, "");
        self.icon_btn(plus, R::new(r.r() - 3.0 - b, r.y + 3.0, b, b), ic::ADD, 11.0, c, "");
        self.swap(key(("st", plus)), value, R::new(r.x + b, r.y, r.w - 2.0 * b, r.h), 13.0, 600, Align::Center, self.th.text);
    }

    /// A full one-line text box: see field.rs for its rules. `focused` = it has the keys.
    pub fn field(&mut self, id: FieldId, r: R, o: FieldOpts, fields: &mut Fields, focused: bool, fptr: &mut Option<FPtr>) {
        let h = Hit::Field(id);
        let (hv, _) = self.hot(h);
        let now = self.a.now;
        let st = fields.map.entry(id).or_default();
        let fo = self.a.fade(key(("ff", id)), focused, NORMAL, NORMAL);
        let er = self.a.fade(key(("fe", id)), st.err.is_some(), NORMAL, NORMAL);
        let mut r = r;
        if let Some((_, t0)) = &st.err {
            let t = self.a.since(*t0, 0.36);
            r.x += anim::shake(t);
        }
        let th = self.th.clone();
        let rad = 8.0f32;
        self.cv.stroke_round(r.grow(3.0 * fo), rad + 3.0 * fo, th.accent.mix(th.bad, er).a(0.24 * fo), 3.0);
        self.cv.fill_round(r, rad, th.field.mix(th.card_hi, fo.max(hv * 0.6)));
        self.cv.stroke_round(r, rad, th.line2.mix(th.text3, hv * 0.45).mix(th.accent, fo).mix(th.bad, er), 1.0 + 0.6 * fo.max(er));
        let mut x0 = r.x + 11.0;
        if o.icon != 0 {
            self.cv.glyph(o.icon, R::new(x0 - 1.0, r.y, 16.0, r.h), 14.0, th.text3.mix(th.accent, fo));
            x0 += 25.0;
        }
        self.hit(r, h);
        let mut x1 = r.r() - 11.0;
        let bw = 24.0f32.min(r.h - 6.0);
        let empty = st.f.text.is_empty();
        if o.secret {
            let b = R::new(x1 - bw + 5.0, r.cy() - bw / 2.0, bw, bw);
            let shown = self.a.fade(key(("feye", id)), !empty, NORMAL, NORMAL);
            if shown > 0.02 {
                self.icon_btn(Hit::FieldEye(id), b, if st.shown { ic::EYE_OFF } else { ic::EYE }, 13.0, th.text2.fade(shown), "");
            }
            x1 = b.x - 2.0;
        }
        if !o.suffix.is_empty() {
            let w = self.cv.measure(o.suffix, 12.5, 400);
            self.cv.text(o.suffix, R::new(x1 - w, r.y, w + 2.0, r.h), 12.5, 400, Align::Left, th.text3);
            x1 -= w + 6.0;
        }
        let on_it = self.inp.hover == Some(h) || self.inp.hover == Some(Hit::FieldClear(id));
        let cx = self.a.fade(key(("fx", id)), !empty && (focused || on_it), NORMAL, NORMAL);
        let b = R::new(x1 - bw + 5.0, r.cy() - bw / 2.0, bw, bw);
        if !empty {
            x1 = b.x - 2.0;
        }
        if cx > 0.02 {
            self.icon_btn(Hit::FieldClear(id), b.scale(0.6 + 0.4 * cx), ic::X, 9.5, th.text2.fade(cx), "");
        }
        let view = R::new(x0, r.y + 2.0, (x1 - x0).max(8.0), r.h - 4.0);
        if !self.dead {
            self.ibeam.push(view.shift(self.shift.0, self.shift.1));
        }
        let shown = if o.secret && !st.shown { st.f.masked() } else { st.f.text.clone() };
        // the hint slides away when text comes
        let hint = self.a.fade(key(("fh", id)), empty, NORMAL, FAST);
        if hint > 0.02 {
            self.cv.text(o.hint, view.shift(8.0 * (1.0 - hint), 0.0), o.size, 400, Align::Left, th.text3.fade(hint));
        }
        if focused && let Some(p) = fptr.take() {
            let vx = view.x + self.shift.0;
            let ox = vx - st.f.scroll;
            match p {
                FPtr::Press { x, shift, double } => {
                    let (i, lead) = self.cv.field_index(&shown, o.size, x - ox);
                    st.f.click(i, shift, lead);
                    if double {
                        st.f.double_click(shift);
                    }
                }
                FPtr::Drag { x } => {
                    if x < vx || x > vx + view.w {
                        // outside: the text scrolls under the pointer step by step
                        let left = x < vx;
                        let edge = self.cv.field_index(&shown, o.size, if left { vx - ox } else { vx + view.w - ox }).0;
                        st.f.drag_out(edge, left);
                        *fptr = Some(p);
                        self.a.wake_at(now + 0.05);
                    } else {
                        let (i, lead) = self.cv.field_index(&shown, o.size, x - ox);
                        st.f.drag(i, lead);
                    }
                }
            }
        }
        let (tw, caret_x) = self.cv.field_caret(&shown, o.size, st.f.caret, st.f.lead);
        st.f.scroll = if focused { st.f.scroll_for(caret_x, tw, view.w - 2.0) } else { 0.0 };
        let sc = self.a.tween(key(("fs", id)), st.f.scroll, FAST, Ease::Out);
        let sel = if fo > 0.02 { st.f.sel_range() } else { (0, 0) };
        self.cv.field_text(&shown, view.x - sc, view, o.size, th.text, sel, th.sel.fade(fo));
        if focused && self.inp.active {
            // the caret glides to its place and blinks softly; it stays solid right after it moved
            let k = key(("fcm", id));
            let _ = self.a.text(k, &format!("{}:{}", st.f.caret, shown.len()));
            let x = self.a.tween(key(("fcx", id)), caret_x, 0.07, Ease::Out);
            let since = self.a.text_age(k);
            let blink = if since < 0.5 || self.a.instant { 1.0 } else { ((((since - 0.5) as f32 * std::f32::consts::PI / 0.55).cos() + 1.0) * 0.8 - 0.3).clamp(0.0, 1.0) };
            self.a.wake_at(now + 0.05);
            let cxp = (view.x - sc + x).clamp(view.x, view.r() - 1.0);
            self.cv.fill_round(R::new(self.cv.px(cxp), view.cy() - o.size * 0.66, 1.6, o.size * 1.32), 0.8, th.accent.a(blink * fo));
        }
        if let Some((e, _)) = &st.err
            && !e.is_empty()
        {
            // the reason sits on the lower edge of the box
            let w = self.cv.measure(e, 12.0, 500) + 14.0;
            let lb = R::new(r.x + 10.0, r.b() - 9.0, w.min(r.w - 20.0), 18.0);
            self.cv.fill_round(lb, 6.0, th.bad_bg.fade(er));
            self.cv.stroke_round(lb, 6.0, th.bad.fade(er), 1.0);
            self.cv.text(e, lb.inset(7.0, 0.0), 12.0, 500, Align::Left, th.bad_text.fade(er));
        }
    }

    /// An arc that turns while something is on its way.
    pub fn spinner(&mut self, cx: f32, cy: f32, r: f32, c: C, w: f32) {
        let p = self.a.phase(1.0);
        let len = 0.28 + 0.14 * (p * std::f32::consts::TAU).sin();
        self.cv.arc(cx, cy, r, p, len, c, w);
    }
}
