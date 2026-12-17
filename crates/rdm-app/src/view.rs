//! The main window: title bar (page switch, omnibox, settings, window buttons), the Queue and Finished pages,
//! rows that open in place, the floating pills, empty states and every popup. Everything moves; see
//! Design/DECISIONS-v3.md "Motion" for the list this file follows.

use rdm_core::{DownloadId, DownloadInfo, Lane, Status};

use crate::anim::{self, Ease, Spring, key};
use crate::app::{App, Popup, Probe, UNDO_SECS};
use crate::fmt;
use crate::gfx::{Align, C, Canvas, R};
use crate::model::{self, Main, RowState};
use crate::theme::{Theme, ico, kind_glyph};
use crate::ui::{BtnKind, FieldId, FieldOpts, Hit, MenuRow, Page, Ui, menu_h};

pub const TITLE_H: f32 = 52.0;
pub const ROW_H: f32 = 64.0;
pub const HEAD_H: f32 = 46.0;
pub const LATER_H: f32 = 52.0;
pub const GROUP_H: f32 = 34.0;
pub const DET_Q: f32 = 204.0;
pub const DET_F: f32 = 168.0;
pub const WIN_BTN_W: f32 = 46.0;

/// Colour of a row state.
pub fn state_color(t: &Theme, s: RowState) -> C {
    match s {
        RowState::Running | RowState::Connecting => t.accent,
        RowState::Retrying => t.warn,
        RowState::Verifying | RowState::Later => t.later,
        RowState::Waiting => t.wait,
        RowState::Paused => t.paused,
        RowState::Failed => t.fail,
        RowState::Done => t.done,
        RowState::Missing => t.warn,
    }
}

/// `s` cut in the middle with an ellipsis so it fits `w` (the extension stays visible).
pub fn fit_middle(cv: &Canvas, s: &str, size: f32, weight: u32, w: f32) -> String {
    if cv.measure(s, size, weight) <= w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let tail_n = s.rsplit_once('.').map(|(_, e)| e.chars().count() + 5).unwrap_or(6).min(chars.len() / 2);
    let tail: String = chars[chars.len() - tail_n..].iter().collect();
    let (mut lo, mut hi) = (0usize, chars.len() - tail_n);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cand = format!("{}…{}", chars[..mid].iter().collect::<String>(), tail);
        if cv.measure(&cand, size, weight) <= w { lo = mid } else { hi = mid - 1 }
    }
    format!("{}…{}", chars[..lo].iter().collect::<String>(), tail)
}

/// The content column: centred, at most 1120 wide.
pub fn column(w: f32) -> (f32, f32) {
    let cw = (w - 32.0).min(1120.0).max(200.0);
    ((w - cw) / 2.0, cw)
}

pub fn paint(app: &mut App, ui: &mut Ui) {
    let (w, h) = ui.size;
    let t = ui.t;
    ui.cv.clear(t.bg);
    // never a flat background: a soft light of the accent behind the title bar, fading down the window
    ui.cv.glow(w * 0.5, -h * 0.25, w * 0.75, h * 0.6, t.accent.a(if t.dark { 0.10 } else { 0.08 }));
    ui.cv.glow(w * 0.08, -20.0, w * 0.3, 160.0, t.accent_hi.a(if t.dark { 0.06 } else { 0.10 }));
    // first appearance: content rises and fades in
    let intro = ui.a.tween_from(key("intro"), 0.0, 1.0, 0.32, Ease::Out);
    // language change: content cross-fades
    let lang_k = if app.lang_t > 0.0 { (ui.a.since(app.lang_t, 0.3) / 0.3).clamp(0.0, 1.0) } else { 1.0 };
    if lang_k < 1.0 {
        ui.a.keep();
    }
    let content_alpha = intro * (0.35 + 0.65 * anim::ease(Ease::Out, lang_k));
    ui.hit(R::new(0.0, 0.0, w, TITLE_H), Hit::Caption);

    // pages and settings slide under the title bar
    let set_p = ui.a.spring(key("settings-open"), if app.settings_open { 1.0 } else { 0.0 }, Spring::Gentle);
    let body = R::new(0.0, TITLE_H, w, h - TITLE_H);
    ui.cv.clip(body);
    ui.cv.push_opacity(content_alpha);
    let old = ui.cv.push_shift(0.0, (1.0 - intro) * 8.0);
    if set_p < 0.999 {
        let dx = -set_p * 40.0;
        let o2 = ui.cv.push_shift(dx, 0.0);
        ui.cv.push_opacity(1.0 - set_p);
        pages(app, ui, body);
        ui.cv.pop_layer();
        ui.cv.set_transform(o2);
    }
    if set_p > 0.001 {
        let dx = (1.0 - set_p) * w.min(520.0);
        let o2 = ui.cv.push_shift(dx, 0.0);
        ui.cv.push_opacity(set_p.min(1.0));
        crate::settings_view::paint(app, ui, body);
        ui.cv.pop_layer();
        ui.cv.set_transform(o2);
    }
    ui.cv.set_transform(old);
    ui.cv.pop_layer();
    ui.cv.unclip();

    title_bar(app, ui, set_p, content_alpha);
    pills(app, ui);
    if let Some(t0) = app.drop_t {
        drop_panel(ui, t0);
    }
    popups(app, ui);
    // the add card hangs from the omnibox, over everything but menus
    if app.omni_add.is_some() && !app.settings_open {
        let anchor = ui_rect(app, Hit::Field(FieldId::Omni));
        if let Some(a) = anchor {
            let card = app.omni_add.clone().unwrap();
            let cw = a.w.max(470.0).min(w - 24.0);
            let x = (a.cx() - cw / 2.0).clamp(12.0, w - cw - 12.0);
            crate::add_view::card(app, ui, &card, R::new(x, a.b() + 8.0, cw, 0.0), false);
        }
    }
    if app.popup.is_some() {
        // edit menus and dropdowns opened from the add card draw over it
        late_popups(app, ui);
    }
    ui.draw_tip();
}

fn ui_rect(app: &App, h: Hit) -> Option<R> {
    app.anchor_rect.get(&h).copied()
}

// -------------------------------------------------------------------------------------------------------------
// title bar

fn title_bar(app: &mut App, ui: &mut Ui, set_p: f32, alpha: f32) {
    let (w, _) = ui.size;
    let t = ui.t;
    let tr = ui.tr;
    // a hairline shows once the list scrolls under the bar
    let scrolled = app.scroll[page_i(app.page)] > 2.0 && !app.settings_open;
    let line = ui.a.fade(key("title-line"), scrolled, anim::NORMAL, anim::NORMAL);
    ui.cv.fill(R::new(0.0, TITLE_H - ui.cv.hair(), w, ui.cv.hair()), t.line.fade(line));
    ui.cv.push_opacity(alpha);

    // window buttons (Windows' own sizes), Close turns red
    let bx = w - WIN_BTN_W * 3.0;
    for (i, hit) in [Hit::WinMin, Hit::WinMax, Hit::WinClose].into_iter().enumerate() {
        let r = R::new(bx + WIN_BTN_W * i as f32, 0.0, WIN_BTN_W, 34.0);
        let hv = ui.hov(hit);
        let pr = ui.prs(hit);
        let (plate, glyph_c) = if hit == Hit::WinClose {
            (C::hex(0xC42B1C).fade(hv * (1.0 - 0.25 * pr)), t.text.mix(C(1.0, 1.0, 1.0, 1.0), hv))
        } else {
            (t.text.a(0.07 * hv + 0.05 * pr), t.text)
        };
        ui.cv.fill(r, plate);
        let g = match hit {
            Hit::WinMin => ico::MIN,
            Hit::WinMax if app.maximized => ico::RESTORE,
            Hit::WinMax => ico::MAX,
            _ => ico::WIN_CLOSE,
        };
        ui.cv.glyph(g, r, 10.0, glyph_c);
        let tip = match hit {
            Hit::WinMin => tr.minimize,
            Hit::WinMax if app.maximized => tr.restore,
            Hit::WinMax => tr.maximize,
            _ => tr.close,
        };
        ui.tooltip(hit, tip, r);
        ui.hit(r, hit);
    }

    // settings gear: turns on hover; open = tinted
    let gr = R::new(bx - 46.0, 9.0, 36.0, 34.0);
    let on = ui.a.fade(key("gear-on"), app.settings_open, anim::NORMAL, anim::NORMAL);
    ui.cv.fill_round(gr.inset(1.0, 0.0), 10.0, t.accent_soft.fade(on));
    let turn = ui.a.spring(key("gear-turn"), if app.settings_open { 90.0 } else { 0.0 }, Spring::Bouncy);
    let gc = t.text2.mix(t.accent, on);
    let o = ui.cv.push_rotate(turn, gr.cx(), gr.cy());
    ui.icon_button(gr, Hit::Gear, ico::SETTINGS, 15.0, gc, 45.0);
    ui.cv.set_transform(o);
    ui.tooltip(Hit::Gear, &format!("{}  (Ctrl+,)", tr.settings), gr);

    // left: page switch, or Back + "Settings"
    let tabs_a = 1.0 - set_p.clamp(0.0, 1.0);
    let tabs_right = if tabs_a > 0.001 {
        let o = ui.cv.push_shift(-set_p * 16.0, 0.0);
        ui.cv.push_opacity(tabs_a);
        let r = page_switch(app, ui);
        ui.cv.pop_layer();
        ui.cv.set_transform(o);
        r
    } else {
        200.0
    };
    if set_p > 0.001 {
        let a = set_p.clamp(0.0, 1.0);
        let o = ui.cv.push_shift((1.0 - a) * 16.0, 0.0);
        ui.cv.push_opacity(a);
        let br = R::new(12.0, 9.0, 36.0, 34.0);
        ui.icon_button(br, Hit::Back, ico::BACK, 14.0, t.text, 0.0);
        ui.tooltip(Hit::Back, tr.back, br);
        ui.cv.text(tr.settings, R::new(56.0, 9.0, 220.0, 34.0), 15.0, 600, Align::Left, t.text);
        ui.cv.pop_layer();
        ui.cv.set_transform(o);
    }

    // the omnibox: centred in the space left, a little wider while it has the keys
    let focused = app.focus == Some(FieldId::Omni);
    let left = tabs_right + 16.0;
    let right = gr.x - 14.0;
    let avail = (right - left).max(160.0);
    let want = (avail).min(if focused { 600.0 } else { 540.0 });
    let ow = ui.a.spring(key("omni-w"), want, Spring::Snappy);
    let ox = left + (avail - ow) / 2.0;
    let orr = R::new(ox, 8.0, ow, 36.0);
    let oa = 1.0 - set_p.clamp(0.0, 1.0);
    if oa > 0.001 {
        ui.cv.push_opacity(oa);
        let links = model::is_links(&app.fields.text(FieldId::Omni));
        // the icon turns between a link and a magnifier
        let k = ui.a.spring(key("omni-icon"), if links { 1.0 } else { 0.0 }, Spring::Snappy);
        let ptr = if focused { app.fptr.take() } else { None };
        let placeholder = if focused { tr.omni_focus } else { tr.omni };
        let st = app.fields.get(FieldId::Omni, String::new);
        let opts = FieldOpts { placeholder, pill: true, size: 13.5, pad_l: 38.0, pad_r: 10.0, clear_always: true, ..Default::default() };
        ui.field(FieldId::Omni, orr, st, focused, ptr, opts);
        let ic = R::new(orr.x + 9.0, orr.y, 22.0, orr.h);
        let col = t.text2.mix(t.accent, if focused { 0.85 } else { 0.0 });
        let o = ui.cv.push_rotate(-90.0 * (1.0 - k), ic.cx(), ic.cy());
        ui.cv.glyph(ico::LINK, ic, 14.0, col.fade(k));
        ui.cv.set_transform(o);
        let o = ui.cv.push_rotate(90.0 * k, ic.cx(), ic.cy());
        ui.cv.glyph(ico::SEARCH, ic, 13.0, col.fade(1.0 - k));
        ui.cv.set_transform(o);
        ui.cv.pop_layer();
        // the clipboard holds a fresh link: one suggestion under the empty, focused box
        let empty = app.fields.text(FieldId::Omni).is_empty();
        let sugg = if focused && empty { app.clipboard_link() } else { None };
        let sa = ui.a.fade(key("omni-sugg"), sugg.is_some(), anim::NORMAL, anim::FAST);
        if let Some(link) = sugg.or_else(|| if sa > 0.01 { Some(String::new()) } else { None })
            && sa > 0.01
        {
            let sr = R::new(orr.x, orr.b() + 6.0 - (1.0 - sa) * 6.0, orr.w, 44.0);
            ui.cv.push_opacity(sa);
            ui.cv.shadow(sr, 12.0, 4.0, 12.0, t.shadow * 0.6);
            ui.cv.fill_round(sr, 12.0, t.surface2);
            ui.cv.stroke_round(sr, 12.0, t.line, 1.0);
            let row = sr.inset(5.0, 5.0);
            let hv = ui.hov(Hit::AddBtn(90));
            ui.cv.fill_round(row, 8.0, t.text.a(0.06 * hv));
            ui.cv.glyph(ico::PASTE, R::new(row.x + 6.0, row.y, 24.0, row.h), 13.0, t.accent);
            let label = format!("{}  ", tr.paste_from_clipboard);
            let lw = ui.cv.measure(&label, 13.0, 600);
            ui.cv.text(&label, R::new(row.x + 36.0, row.y, lw + 4.0, row.h), 13.0, 600, Align::Left, t.text);
            let name = model::name_from_url(&link);
            let nm = fit_middle(ui.cv, &name, 13.0, 400, row.w - lw - 120.0);
            ui.cv.text_ltr(&nm, R::new(row.x + 36.0 + lw, row.y, row.w - lw - 110.0, row.h), 13.0, 400, Align::Left, t.text2);
            ui.cv.text_ltr("Ctrl+V", R::new(row.r() - 70.0, row.y, 62.0, row.h), 11.5, 400, Align::Right, t.text3);
            ui.hit(row, Hit::AddBtn(90));
            ui.cv.pop_layer();
        }
    }
    ui.cv.pop_layer();
}

pub fn page_i(p: Page) -> usize {
    if p == Page::Queue { 0 } else { 1 }
}

/// The two tabs with their counts; returns the right edge.
fn page_switch(app: &mut App, ui: &mut Ui) -> f32 {
    let t = ui.t;
    let tr = ui.tr;
    let queue_n = app.infos.iter().filter(|i| i.status != Status::Completed).count();
    let fin_n = app.infos.iter().filter(|i| i.status == Status::Completed).count();
    let labels = [(Page::Queue, tr.queue, queue_n), (Page::Finished, tr.finished, fin_n)];
    let mut x = 12.0;
    let y = 9.0;
    let hgt = 34.0;
    let mut rects = vec![];
    for (p, l, n) in labels {
        let lw = ui.cv.measure(l, 13.5, 600);
        let nw = ui.cv.measure(&fmt::int(n as i64, app.lang), 12.0, 600).max(8.0);
        let w = 16.0 + lw + 8.0 + nw * 1.15 + 16.0;
        rects.push((p, l, n, R::new(x, y, w, hgt), lw));
        x += w + 2.0;
    }
    let total = R::new(10.0, y - 2.0, x - 8.0, hgt + 4.0);
    ui.cv.fill_round(total, total.h / 2.0, t.text.a(if t.dark { 0.05 } else { 0.045 }));
    let cur = rects.iter().find(|r| r.0 == app.page).map(|r| r.3).unwrap_or(rects[0].3);
    let tx = ui.a.spring(key("tab-x"), cur.x, Spring::Bouncy);
    let tw = ui.a.spring(key("tab-w"), cur.w, Spring::Bouncy);
    let thumb = R::new(tx, y, tw, hgt).inset(1.0, 1.0);
    ui.cv.shadow(thumb, thumb.h / 2.0, 1.5, 5.0, t.shadow * 0.35);
    ui.cv.fill_round(thumb, thumb.h / 2.0, t.surface2);
    for (p, l, n, r, lw) in rects {
        let h = Hit::Tab(p);
        let hv = ui.hov(h);
        let on = ui.a.fade(key(("tab-on", page_i(p))), app.page == p, anim::NORMAL, anim::NORMAL);
        let pr = ui.prs(h);
        let k = 1.0 - 0.03 * pr;
        let o = ui.cv.push_scale(k, r.cx(), r.cy());
        ui.cv.text(l, R::new(r.x + 16.0, r.y, lw + 2.0, r.h), 13.5, 600, Align::Left, t.text2.mix(t.text, (on + 0.5 * hv).min(1.0)));
        // the count rolls when it changes and pulses when a download lands on Finished
        let v = ui.a.tween(key(("tab-n", page_i(p))), n as f32, 0.35, Ease::Out);
        let nr = R::new(r.x + 16.0 + lw + 8.0, r.y, r.r() - (r.x + 16.0 + lw + 8.0) + 6.0, r.h);
        let pulse = if p == Page::Finished { app.just_done.values().map(|t0| ((ui.a.now - t0) as f32 / 0.6).clamp(0.0, 1.0)).fold(1.0, f32::min) } else { 1.0 };
        let pk = if pulse < 1.0 { (pulse * std::f32::consts::PI).sin() * 0.35 } else { 0.0 };
        let nc = t.text3.mix(t.accent, on * 0.8 + pk);
        let o2 = ui.cv.push_scale(1.0 + pk * 0.4, nr.cx(), nr.cy());
        roll_number(ui, v, nr, 12.0, nc, app.lang);
        ui.cv.set_transform(o2);
        ui.cv.set_transform(o);
        ui.focus_ring(h, r, r.h / 2.0);
        ui.tooltip(h, if p == Page::Queue { "Ctrl+1" } else { "Ctrl+2" }, r);
        ui.hit(r, h);
    }
    x + 4.0
}

/// A whole number that rolls between values (`v` is the tweened value).
pub fn roll_number(ui: &mut Ui, v: f32, r: R, size: f32, c: C, lang: fmt::Lang) {
    let base = v.floor();
    let f = v - base;
    ui.cv.clip(r.grow(2.0));
    if f < 0.01 || f > 0.99 {
        ui.cv.text_num(&fmt::int(v.round() as i64, lang), r, size, 600, Align::Left, c);
    } else {
        let d = r.h * 0.5;
        ui.cv.text_num(&fmt::int(base as i64, lang), r.shift(0.0, -d * f), size, 600, Align::Left, c.fade(1.0 - f));
        ui.cv.text_num(&fmt::int(base as i64 + 1, lang), r.shift(0.0, d * (1.0 - f)), size, 600, Align::Left, c.fade(f));
    }
    ui.cv.unclip();
}

// -------------------------------------------------------------------------------------------------------------
// pages

fn pages(app: &mut App, ui: &mut Ui, body: R) {
    // the page that leaves slides out, the new one slides in from its side
    let k = if app.page_t > 0.0 { (ui.a.since(app.page_t, anim::SLOW) / anim::SLOW).clamp(0.0, 1.0) } else { 1.0 };
    let e = anim::ease(Ease::Out, k);
    if k < 1.0 {
        ui.a.keep();
    }
    let dir = if app.page == Page::Finished { 1.0 } else { -1.0 };
    if k < 1.0 {
        let other = if app.page == Page::Queue { Page::Finished } else { Page::Queue };
        let o = ui.cv.push_shift(-dir * 28.0 * e, 0.0);
        ui.cv.push_opacity(1.0 - e);
        let saved = ui.hits.len();
        page(app, ui, body, other);
        ui.hits.truncate(saved);
        ui.cv.pop_layer();
        ui.cv.set_transform(o);
    }
    let o = ui.cv.push_shift(dir * 28.0 * (1.0 - e), 0.0);
    ui.cv.push_opacity(e);
    page(app, ui, body, app.page);
    ui.cv.pop_layer();
    ui.cv.set_transform(o);
}

/// One entry of a page's list.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    Row(DownloadId),
    Later,
    Group(model::Group),
}

fn entries(app: &App, p: Page) -> Vec<Entry> {
    match p {
        Page::Queue => {
            let (now, later) = model::queue_order(&app.infos);
            // a download that just finished stays a moment with its check mark
            let mut now: Vec<DownloadId> = now;
            for (id, _) in app.just_done.iter() {
                if !now.contains(id) && app.info(*id).is_some() {
                    now.insert(0, *id);
                }
            }
            let mut v: Vec<Entry> = now.into_iter().filter(|id| app.visible(*id)).map(Entry::Row).collect();
            let later: Vec<DownloadId> = later.into_iter().filter(|id| app.visible(*id)).collect();
            if !later.is_empty() || (app.settings.schedule.enabled && app.query().is_empty() && !v.is_empty()) {
                v.push(Entry::Later);
                v.extend(later.into_iter().map(Entry::Row));
            }
            v
        }
        Page::Finished => {
            let mut v = vec![];
            let mut last = None;
            for (g, id) in model::finished_order(&app.infos, app.sort, chrono::Local::now().timestamp()) {
                if app.just_done.contains_key(&id) || !app.visible(id) {
                    continue;
                }
                if g.is_some() && g != last {
                    v.push(Entry::Group(g.unwrap()));
                    last = g;
                }
                v.push(Entry::Row(id));
            }
            v
        }
    }
}

fn entry_h(app: &App, e: Entry, p: Page) -> f32 {
    match e {
        Entry::Row(id) if app.expanded == Some(id) => ROW_H + if p == Page::Queue { DET_Q } else { DET_F },
        Entry::Row(_) => ROW_H,
        Entry::Later => LATER_H,
        Entry::Group(_) => GROUP_H,
    }
}

fn page(app: &mut App, ui: &mut Ui, body: R, p: Page) {
    let t = ui.t;
    let (cx, cw) = column(body.w);
    let pi = page_i(p);
    // header line
    let hr = R::new(cx, body.y + 4.0, cw, HEAD_H);
    header(app, ui, hr, p);
    let list = R::new(0.0, hr.b(), body.w, body.b() - hr.b());
    let ents = entries(app, p);
    let content_h: f32 = ents.iter().map(|e| entry_h(app, *e, p)).sum::<f32>() + 96.0;
    app.scroll_max[pi] = (content_h - list.h).max(0.0);
    app.scroll[pi] = app.scroll[pi].clamp(0.0, app.scroll_max[pi]);
    let sy = ui.a.spring(key(("scroll", pi)), app.scroll[pi], Spring::Gentle);
    ui.cv.clip(list);
    if ents.is_empty() {
        empty_state(app, ui, list, p);
    }
    // list hit for the wheel and the scrollbar
    ui.hit(list, Hit::Scroll);
    let mut y = list.y + 4.0 - sy;
    let mut place: Vec<(Entry, f32, f32)> = vec![];
    for e in &ents {
        let eh = entry_h(app, *e, p);
        place.push((*e, y, eh));
        y += eh;
    }
    // ghosts: rows that left this page collapse where they were
    let ghosts: Vec<(DownloadInfo, f64, f32)> = app.ghosts.iter().filter(|g| g.0 == p).map(|g| (g.1.clone(), g.2, g.3)).collect();
    for (gi, (info, t0, last_y)) in ghosts.into_iter().enumerate() {
        let k = (ui.a.since(t0, 0.3) / 0.3).clamp(0.0, 1.0);
        let gy = if last_y.is_nan() { ui.a.spring(key(("rowy", pi, info.id)), 0.0, Spring::Snappy) } else { last_y };
        if let Some(g) = app.ghosts.iter_mut().filter(|g| g.0 == p).nth(gi)
            && g.3.is_nan()
        {
            g.3 = gy;
        }
        let a = 1.0 - anim::ease(Ease::Out, k);
        let r = R::new(cx, gy, cw, ROW_H * a);
        if r.b() > list.y && r.y < list.b() && r.h > 1.0 {
            ui.cv.clip(r);
            ui.cv.push_opacity(a);
            let saved = ui.hits.len();
            row(app, ui, &info, R::new(cx, gy - ROW_H * (1.0 - a) * 0.5, cw, ROW_H), p, false);
            ui.hits.truncate(saved);
            ui.cv.pop_layer();
            ui.cv.unclip();
        }
    }
    for (e, ty, eh) in place {
        let k = match e {
            Entry::Row(id) => key(("rowy", pi, id)),
            Entry::Later => key(("latery", pi)),
            Entry::Group(g) => key(("groupy", pi, g)),
        };
        let first = !ui.a.has(k);
        let yy = ui.a.spring(k, ty, Spring::Snappy);
        let ak = key(("appear", pi, format!("{e:?}")));
        // rows that arrive fade in and slide a little; the first frame of a page shows everything at once
        let appear = if first && ui.a.now - app.first_paint > 0.4 { ui.a.tween_from(ak, 0.0, 1.0, anim::SLOW, Ease::Out) } else { ui.a.tween(ak, 1.0, anim::SLOW, Ease::Out) };
        if yy + eh < list.y - 4.0 || yy > list.b() + 4.0 {
            continue;
        }
        let yy = yy + (1.0 - appear) * 8.0;
        if appear < 0.999 {
            ui.cv.push_opacity(appear);
        }
        match e {
            Entry::Row(id) => {
                if let Some(info) = app.info(id).cloned() {
                    row(app, ui, &info, R::new(cx, yy, cw, eh), p, true);
                }
            }
            Entry::Later => later_header(app, ui, R::new(cx, yy, cw, LATER_H)),
            Entry::Group(g) => {
                let r = R::new(cx + 14.0, yy + 8.0, cw - 28.0, GROUP_H - 8.0);
                ui.cv.text(model::group_label(g, ui.tr), r, 12.0, 600, Align::Left, t.text3);
            }
        }
        if appear < 0.999 {
            ui.cv.pop_layer();
        }
    }
    scrollbar(app, ui, list, pi, sy, content_h);
    ui.cv.unclip();
}

fn scrollbar(app: &mut App, ui: &mut Ui, list: R, pi: usize, sy: f32, content_h: f32) {
    if content_h <= list.h + 1.0 {
        return;
    }
    let t = ui.t;
    let recent = ui.a.now - app.scroll_t < 1.0;
    if recent {
        ui.a.wake_at(app.scroll_t + 1.01);
    }
    let near = ui.mouse.0 > list.r() - 16.0 && list.has(ui.mouse.0, ui.mouse.1);
    let a = ui.a.fade(key(("sb", pi)), recent || near, anim::FAST, 0.3);
    if a < 0.01 {
        return;
    }
    let wide = ui.a.fade(key(("sbw", pi)), near, anim::FAST, anim::NORMAL);
    let th = (list.h * list.h / content_h).max(36.0);
    let ty = list.y + (list.h - th) * (sy / (content_h - list.h)).clamp(0.0, 1.0);
    let bw = 3.0 + 3.0 * wide;
    let r = R::new(list.r() - 6.0 - bw / 2.0, ty + 2.0, bw, th - 4.0);
    ui.cv.fill_round(r, bw / 2.0, t.text3.fade(a * (0.45 + 0.3 * wide)));
}

fn header(app: &mut App, ui: &mut Ui, r: R, p: Page) {
    let t = ui.t;
    let tr = ui.tr;
    let lang = app.lang;
    match p {
        Page::Queue => {
            let s = model::queue_summary(&app.infos, lang);
            let mut x = r.r();
            // Resume all / Pause all: only the ones that apply
            let any_run = app.infos.iter().any(|i| matches!(i.status, Status::Running | Status::Queued) && i.lane == Lane::Now);
            let any_stopped = app.infos.iter().any(|i| matches!(i.status, Status::Paused | Status::Failed));
            for (show, hit, label, g) in [(any_stopped, Hit::ResumeAll, tr.resume_all, ico::PLAY), (any_run, Hit::PauseAll, tr.pause_all, ico::PAUSE)] {
                let a = ui.a.fade(key(("hdr-btn", hit)), show, anim::NORMAL, anim::NORMAL);
                if a < 0.01 {
                    continue;
                }
                let bw = ui.button_w(label, true) * a;
                let br = R::new(x - bw, r.cy() - 16.0, bw, 32.0);
                ui.cv.push_opacity(a);
                ui.button(br, hit, label, BtnKind::Ghost, Some(g));
                ui.cv.pop_layer();
                x -= bw + 6.0 * a;
            }
            // the speed limit: amber while on, so it stays visible as a warning (hidden while the queue is empty)
            let lim = app.settings.speed_limit;
            let shown = ui.a.fade(key("lim-shown"), lim > 0 || app.infos.iter().any(|i| i.status != Status::Completed), anim::NORMAL, anim::NORMAL);
            if shown < 0.01 {
                return;
            }
            ui.cv.push_opacity(shown);
            let label = if lim > 0 { format!("{} {}", tr.limit, fmt::speed(lim as f64, lang)) } else { tr.no_limit.to_string() };
            let on = ui.a.fade(key("lim-on"), lim > 0, anim::NORMAL, anim::NORMAL);
            let lw = ui.cv.measure(&label, 12.5, 600) + 44.0;
            let lr = R::new(x - lw, r.cy() - 15.0, lw, 30.0);
            let hv = ui.hov(Hit::LimitBtn);
            let pr = ui.prs(Hit::LimitBtn);
            let rr = lr.scale(1.0 - 0.03 * pr);
            ui.cv.fill_round(rr, rr.h / 2.0, t.warn.a(0.14 * on).mix(t.text.a(0.06), hv * (1.0 - on)));
            ui.cv.stroke_round(rr, rr.h / 2.0, t.line2.mix(t.warn, on), 1.0);
            let c = t.text2.mix(t.warn, on);
            ui.cv.glyph(ico::SPEED, R::new(rr.x + 8.0, rr.y, 20.0, rr.h), 13.0, c);
            ui.cv.text(&label, R::new(rr.x + 30.0, rr.y, rr.w - 36.0, rr.h), 12.5, 600, Align::Left, c.mix(t.text, 0.25 * (1.0 - on)));
            ui.focus_ring(Hit::LimitBtn, lr, lr.h / 2.0);
            ui.tooltip(Hit::LimitBtn, tr.speed_limit, lr);
            ui.hit(lr, Hit::LimitBtn);
            ui.cv.pop_layer();
            x = lr.x - 12.0;
            let sv = R::new(r.x + 6.0, r.y, (x - r.x - 6.0).max(0.0), r.h);
            ui.cv.text(&s, sv, 13.0, 500, Align::Left, t.text2);
        }
        Page::Finished => {
            let done: Vec<&DownloadInfo> = app.infos.iter().filter(|i| i.status == Status::Completed).collect();
            let bytes: u64 = done.iter().map(|i| i.total.unwrap_or(i.downloaded)).sum();
            let s = if done.is_empty() { String::new() } else { format!("{} {}{}{}", fmt::int(done.len() as i64, lang), tr.files_n, fmt::sep(lang), fmt::size(bytes, lang)) };
            let mut x = r.r();
            if !done.is_empty() {
                let bw = ui.button_w(tr.clear_list, false);
                let br = R::new(x - bw, r.cy() - 16.0, bw, 32.0);
                ui.button(br, Hit::ClearList, tr.clear_list, BtnKind::Ghost, None);
                x -= bw + 8.0;
                let sort = match app.sort {
                    model::Sort::Newest => tr.sort_newest,
                    model::Sort::Oldest => tr.sort_oldest,
                    model::Sort::Name => tr.sort_name,
                    model::Sort::Size => tr.sort_size,
                };
                let sw = ui.cv.measure(sort, 13.0, 500) + 64.0;
                let sr = R::new(x - sw, r.cy() - 15.0, sw, 30.0);
                let open = matches!(app.popup.as_ref().map(|p| &p.p), Some(Popup::Sort));
                ui.dropdown(sr, Hit::SortBtn, sort, open, Some((ico::SORT, t.text2)));
                x = sr.x - 12.0;
            }
            ui.cv.text(&s, R::new(r.x + 6.0, r.y, (x - r.x).max(0.0), r.h), 13.0, 500, Align::Left, t.text2);
        }
    }
}

fn later_header(app: &mut App, ui: &mut Ui, r: R) {
    let t = ui.t;
    let tr = ui.tr;
    let inner = R::new(r.x + 4.0, r.y + 10.0, r.w - 8.0, r.h - 12.0);
    ui.cv.fill(R::new(inner.x + 10.0, r.y + 6.0, inner.w - 20.0, ui.cv.hair()), t.line);
    ui.cv.glyph(ico::MOON, R::new(inner.x + 10.0, inner.y, 22.0, inner.h), 14.0, t.later);
    let n = model::queue_order(&app.infos).1.len();
    let title = format!("{}  ", tr.later);
    let tw = ui.cv.measure(&title, 14.0, 600);
    ui.cv.text(&title, R::new(inner.x + 38.0, inner.y, tw + 4.0, inner.h), 14.0, 600, Align::Left, t.text);
    ui.cv.text_num(&fmt::int(n as i64, app.lang), R::new(inner.x + 38.0 + tw, inner.y, 40.0, inner.h), 12.5, 600, Align::Left, t.text3);
    // schedule button
    let st = model::schedule_text(&app.settings.schedule, app.lang);
    let sw = ui.cv.measure(&st, 12.5, 500) + 40.0;
    let sr = R::new(inner.x + 38.0 + tw + 34.0, inner.cy() - 14.0, sw, 28.0);
    let hv = ui.hov(Hit::LaterSchedule);
    let on = app.settings.schedule.enabled;
    ui.cv.fill_round(sr, 14.0, t.later.a(if on { 0.14 } else { 0.0 } + 0.06 * hv));
    ui.cv.stroke_round(sr, 14.0, t.later.fade(if on { 0.5 } else { 0.25 + 0.25 * hv }), 1.0);
    ui.cv.glyph(ico::CLOCK, R::new(sr.x + 8.0, sr.y, 16.0, sr.h), 11.5, t.later);
    ui.cv.text(&st, R::new(sr.x + 28.0, sr.y, sr.w - 32.0, sr.h), 12.5, 500, Align::Left, t.later.mix(t.text, 0.2));
    ui.focus_ring(Hit::LaterSchedule, sr, 14.0);
    ui.tooltip(Hit::LaterSchedule, tr.schedule, sr);
    ui.hit(sr, Hit::LaterSchedule);
    // Start now / Stop on the right
    let running = app.later_open;
    let label = if running { tr.stop } else { tr.start_now };
    let bw = ui.button_w(label, true);
    let br = R::new(inner.r() - bw - 4.0, inner.cy() - 16.0, bw, 32.0);
    ui.button(br, Hit::LaterRun, label, BtnKind::Secondary, Some(if running { ico::PAUSE } else { ico::PLAY }));
}

// -------------------------------------------------------------------------------------------------------------
// a row

pub fn tile(ui: &mut Ui, r: R, cat: &str, a: f32) {
    let t = ui.t;
    let kc = t.kind(cat);
    ui.cv.fill_round(r, r.w * 0.28, kc.a(if t.dark { 0.20 } else { 0.14 } * a));
    ui.cv.glyph(kind_glyph(cat), r, r.w * 0.44, kc.fade(a));
}

/// The main button: pause bars that morph into a play triangle, retry, new link, open, a spinner, a drawn check.
fn main_button(app: &mut App, ui: &mut Ui, r: R, info: &DownloadInfo, s: RowState, just_done: Option<f64>) {
    let t = ui.t;
    let id = info.id;
    let h = Hit::RowMain(id);
    let m = model::main_action(info, s);
    let hv = ui.hov(h);
    let pr = ui.prs(h);
    let c = state_color(&t, s);
    let rr = r.scale(1.0 - 0.07 * pr);
    if let Some(t0) = just_done {
        // finished: a green disc with a check that draws itself
        let k = ui.a.since(t0, 0.6) / 0.6;
        let k = k.clamp(0.0, 1.0);
        let e = anim::ease(Ease::Back, k);
        ui.cv.circle(rr.cx(), rr.cy(), rr.w / 2.0 * e, t.done.a(0.18));
        let pts = [(rr.cx() - 6.0, rr.cy() + 0.5), (rr.cx() - 1.5, rr.cy() + 5.0), (rr.cx() + 7.0, rr.cy() - 5.0)];
        ui.cv.polyline(&pts, ((k - 0.25) / 0.75).clamp(0.0, 1.0), t.done, 2.4);
        return;
    }
    let tint = match m {
        Main::Pause => t.accent,
        Main::Resume => t.accent,
        Main::StartNow => if s == RowState::Later { t.later } else { t.accent },
        Main::Retry | Main::NewLink => t.fail,
        Main::Open => t.done,
        Main::Again => t.warn,
        Main::Busy => t.later,
    };
    let _ = c;
    ui.cv.fill_round(rr, rr.w / 2.0, tint.a(0.12 + 0.12 * hv + 0.08 * pr));
    ui.cv.stroke_round(rr, rr.w / 2.0, tint.fade(0.25 + 0.35 * hv), 1.0);
    let (cx, cy) = (rr.cx(), rr.cy());
    match m {
        Main::Pause | Main::Resume | Main::StartNow => {
            let mo = ui.a.spring(key(("morph", id)), if m == Main::Pause { 0.0 } else { 1.0 }, Spring::Snappy).clamp(0.0, 1.0);
            let lerp = |a: (f32, f32), b: (f32, f32)| (a.0 + (b.0 - a.0) * mo + cx, a.1 + (b.1 - a.1) * mo + cy);
            let l = [((-5.0, -6.0), (-4.0, -6.5)), ((-1.6, -6.0), (1.2, -3.6)), ((-1.6, 6.0), (1.2, 3.6)), ((-5.0, 6.0), (-4.0, 6.5))];
            let rr2 = [((1.6, -6.0), (1.0, -3.65)), ((5.0, -6.0), (6.5, 0.0)), ((5.0, 6.0), (6.5, 0.0)), ((1.6, 6.0), (1.0, 3.65))];
            let pl: Vec<(f32, f32)> = l.iter().map(|(a, b)| lerp(*a, *b)).collect();
            let pr2: Vec<(f32, f32)> = rr2.iter().map(|(a, b)| lerp(*a, *b)).collect();
            ui.cv.fill_poly(&pl, tint);
            ui.cv.fill_poly(&pr2, tint);
        }
        Main::Retry => {
            let turn = ui.a.spring(key(("retry-turn", id)), 0.0, Spring::Gentle);
            let o = ui.cv.push_rotate(turn + hv * 40.0, cx, cy);
            ui.cv.glyph(ico::RETRY, rr, 14.0, tint);
            ui.cv.set_transform(o);
        }
        Main::NewLink => ui.cv.glyph(ico::LINK, rr, 14.0, tint),
        Main::Open => ui.cv.glyph(ico::OPEN_FILE, rr.shift(0.0, -hv), 14.0, tint),
        Main::Again => ui.cv.glyph(ico::DOWNLOAD, rr.shift(0.0, hv * 1.5), 14.0, tint),
        Main::Busy => ui.spinner(cx, cy, 8.0, tint),
    }
    let tip = match m {
        Main::Pause => format!("{}  (Space)", ui.tr.pause),
        Main::Resume => format!("{}  (Space)", ui.tr.resume),
        Main::StartNow => ui.tr.start_now.to_string(),
        Main::Retry => ui.tr.retry.to_string(),
        Main::NewLink => ui.tr.new_link.to_string(),
        Main::Open => format!("{}  (Enter)", ui.tr.open),
        Main::Again => ui.tr.download_again.to_string(),
        Main::Busy => ui.tr.checking.to_string(),
    };
    ui.tooltip(h, &tip, r);
    ui.focus_ring(h, r, r.w / 2.0);
    if m != Main::Busy {
        ui.hit(r, h);
    }
    let _ = app;
}

/// The thin bar under a row: done parts in the state colour, bright pulsing heads where connections work, a
/// moving shimmer while the size is unknown.
fn row_bar(ui: &mut Ui, r: R, info: &DownloadInfo, s: RowState) {
    let t = ui.t;
    let c = state_color(&t, s);
    // the state colour cross-fades (running -> paused turns the bar sand)
    let col = ui.color(key(("barc", info.id)), c);
    ui.cv.fill_round(r, r.h / 2.0, t.track);
    let (done, heads) = model::bar_parts(info);
    let p = info.progress().unwrap_or(0.0) as f32;
    let gp = ui.a.tween(key(("barp", info.id)), p, anim::GLIDE, Ease::Out);
    if info.total.is_none() || (s == RowState::Connecting && done.is_empty()) {
        if matches!(s, RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Verifying) {
            // unknown size: a soft sweep moves along the track
            let ph = ui.a.phase(1.4);
            let sw = r.w * 0.28;
            let x = r.x - sw + (r.w + sw) * ph;
            ui.cv.clip(r);
            ui.cv.fill_round_grad(R::new(x, r.y, sw, r.h), r.h / 2.0, (x, 0.0), (x + sw, 0.0), &[(0.0, col.a(0.0)), (0.5, col.a(0.9)), (1.0, col.a(0.0))]);
            ui.cv.unclip();
        }
        return;
    }
    // one continuous fill that glides between engine ticks; the pieces show in the opened row's map
    let _ = (done, heads);
    let fw = (r.w * gp).clamp(0.0, r.w);
    if fw > 0.3 {
        ui.cv.fill_round(R::new(r.x, r.y, fw.max(r.h), r.h), r.h / 2.0, col);
    }
    if s == RowState::Running && fw > 4.0 {
        // a light runs along the fill and the head glows while data comes in
        let ph = ui.a.phase(1.6);
        let gx = r.x + fw * ph;
        ui.cv.clip(R::new(r.x, r.y - 2.0, fw, r.h + 4.0));
        ui.cv.fill_round_grad(R::new(gx - 40.0, r.y, 40.0, r.h), r.h / 2.0, (gx - 40.0, 0.0), (gx, 0.0), &[(0.0, t.accent_hi.a(0.0)), (1.0, t.accent_hi.a(0.85))]);
        ui.cv.unclip();
        let pulse = 0.6 + 0.4 * (ph * std::f32::consts::TAU).sin();
        ui.cv.glow(r.x + fw, r.cy(), 8.0, 5.0, t.accent_hi.fade(0.5 * pulse));
    }
}

/// One row (and, when opened, its card).
fn row(app: &mut App, ui: &mut Ui, info: &DownloadInfo, r: R, p: Page, live: bool) {
    let t = ui.t;
    let tr = ui.tr;
    let id = info.id;
    let just = app.just_done.get(&id).copied().filter(|_| p == Page::Queue);
    let s = if just.is_some() { RowState::Done } else { model::row_state(info) };
    let open = app.expanded == Some(id) && live;
    let selected = app.sel.contains(&id);
    let h = Hit::Row(id);
    let hv = ui.hov(h).max(if ui.hover.is_some_and(|x| matches!(x, Hit::RowMain(i) | Hit::RowMore(i) | Hit::Detail(i, _) if i == id)) { 1.0 } else { 0.0 });
    let op = ui.a.spring(key(("open", id)), if open { 1.0 } else { 0.0 }, Spring::Gentle).clamp(0.0, 1.2);
    let sel = ui.a.fade(key(("sel", id)), selected, anim::FAST, anim::NORMAL);
    let head = R::new(r.x, r.y, r.w, ROW_H);
    let card = R::new(r.x, r.y, r.w, ROW_H + (r.h - ROW_H).max(0.0) * op.min(1.0));
    if op > 0.01 {
        ui.cv.shadow(card, 14.0, 4.0, 14.0, t.shadow * 0.5 * op.min(1.0));
        ui.cv.fill_round(card, 14.0, t.surface.fade(op.min(1.0)));
        ui.cv.stroke_round(card, 14.0, t.line.fade(op.min(1.0)), 1.0);
    }
    let plate = t.hover.fade(hv * (1.0 - op.min(1.0))).mix(t.sel, sel * (1.0 - op.min(1.0)));
    ui.cv.fill_round(head, 12.0, plate);
    if sel > 0.01 && !open {
        let bh = 26.0 * sel;
        ui.cv.fill_round(R::new(head.x + 3.0, head.cy() - bh / 2.0, 3.0, bh), 1.5, t.accent);
    }
    ui.hit(card, h);
    // tile
    tile(ui, R::new(head.x + 14.0, head.y + 14.0, 36.0, 36.0), &info.category, 1.0);
    // right block: main button rightmost, More before it (shows on hover, selection or open)
    let mb = R::new(head.r() - 14.0 - 36.0, head.y + 14.0, 36.0, 36.0);
    main_button(app, ui, mb, info, s, just);
    let more_on = hv > 0.0 || selected || open || ui.kb_focus == Some(Hit::RowMore(id)) || matches!(app.popup.as_ref().map(|x| &x.p), Some(Popup::RowMenu(x)) if *x == id);
    let ma = ui.a.fade(key(("more", id)), more_on, anim::FAST, anim::NORMAL);
    let mr = R::new(mb.x - 38.0, head.y + 16.0, 32.0, 32.0);
    if ma > 0.01 {
        ui.cv.push_opacity(ma);
        ui.icon_button(mr, Hit::RowMore(id), ico::MORE, 14.0, t.text2, 0.0);
        ui.tooltip(Hit::RowMore(id), tr.more, mr);
        ui.cv.pop_layer();
    }
    // text block
    let tx = head.x + 62.0;
    let right_end = mr.x - 10.0;
    let name = model::display_name(info);
    let pct = if !model::finished(s) && info.total.is_some() && info.downloaded > 0 {
        let gp = ui.a.tween(key(("pct", id)), info.progress().unwrap_or(0.0) as f32, anim::GLIDE, Ease::Out);
        Some(fmt::percent(gp as f64, app.lang))
    } else {
        None
    };
    let pw = pct.as_ref().map(|s| ui.cv.measure(s, 13.0, 600) + 12.0).unwrap_or(0.0);
    let name_w = (right_end - tx - pw).max(40.0);
    let q = app.query();
    let marks = if q.is_empty() { None } else { model::find(&name, &info.url, &q) };
    let missing = s == RowState::Missing;
    let nc = if missing { t.text2 } else { t.text };
    match marks.filter(|m| !m.is_empty()) {
        Some(m) if ui.cv.measure(&name, 14.0, 600) <= name_w => {
            ui.cv.text_marked(&name, R::new(tx, head.y + 11.0, name_w, 22.0), 14.0, 600, nc, t.accent, &m);
        }
        _ => {
            let shown = fit_middle(ui.cv, &name, 14.0, 600, name_w);
            ui.cv.text_ltr(&shown, R::new(tx, head.y + 11.0, name_w, 22.0), 14.0, 600, Align::Left, nc);
        }
    }
    if let Some(pc) = &pct {
        let c = ui.color(key(("pctc", id)), state_color(&t, s));
        ui.cv.text_num(pc, R::new(right_end - pw, head.y + 11.0, pw, 22.0), 13.0, 600, Align::Right, c);
    }
    // status line, with the state word coloured
    let pos = if s == RowState::Waiting { model::line_positions(&app.infos).get(&id).copied() } else { None };
    let line = if just.is_some() { tr.done.to_string() } else { model::status_line(info, s, app.lang, pos, &app.settings.schedule, app.later_open) };
    let lc = match s {
        RowState::Failed => t.fail,
        RowState::Retrying | RowState::Missing => t.warn,
        RowState::Verifying | RowState::Later => t.later,
        RowState::Done if just.is_some() => t.done,
        _ => t.text2,
    };
    let lc = ui.color(key(("linec", id)), lc);
    // a live countdown ("in 8 s") wakes the window each second
    if s == RowState::Retrying {
        ui.a.wake_at(ui.a.now + 1.0);
    }
    ui.cv.text_num(&line, R::new(tx, head.y + 33.0, right_end - tx, 18.0), 12.5, 400, Align::Left, lc);
    if p == Page::Queue && !model::finished(s) && op < 0.98 {
        ui.cv.push_opacity(1.0 - op.clamp(0.0, 1.0));
        row_bar(ui, R::new(tx, head.y + 55.0, (right_end - tx).max(10.0), 3.5), info, s);
        ui.cv.pop_layer();
    } else if just.is_some() {
        // the bar fills and fades while the check draws
        let k = ui.a.since(just.unwrap_or(0.0), 0.8) / 0.8;
        let bar = R::new(tx, head.y + 55.0, (right_end - tx).max(10.0), 3.5);
        ui.cv.fill_round(bar, 1.75, t.done.fade(1.0 - k.clamp(0.0, 1.0)));
    }
    if op > 0.01 {
        let det = R::new(card.x, head.b(), card.w, card.h - ROW_H);
        ui.cv.clip(det);
        ui.cv.push_opacity(op.min(1.0));
        crate::details::paint(app, ui, info, s, R::new(card.x, head.b(), card.w, r.h - ROW_H), p, op);
        ui.cv.pop_layer();
        ui.cv.unclip();
    }
}

// -------------------------------------------------------------------------------------------------------------
// empty states

fn empty_state(app: &mut App, ui: &mut Ui, list: R, p: Page) {
    let t = ui.t;
    let tr = ui.tr;
    let q = app.query();
    let a = ui.a.appear(key(("empty", page_i(p), !q.is_empty())), true, anim::SLOW);
    let cy = list.y + (list.h * 0.38).min(260.0);
    let o = ui.cv.push_shift(0.0, (1.0 - a) * 10.0);
    ui.cv.push_opacity(a);
    if !q.is_empty() {
        let msg = format!("{} «{}»", tr.no_match, q);
        ui.cv.glyph(ico::SEARCH, R::new(list.cx() - 30.0, cy - 70.0, 60.0, 60.0), 30.0, t.text3);
        ui.cv.text(&msg, R::new(list.x + 20.0, cy, list.w - 40.0, 26.0), 15.0, 600, Align::Center, t.text2);
        let bw = ui.button_w(tr.clear_search, false);
        ui.button(R::new(list.cx() - bw / 2.0, cy + 40.0, bw, 34.0), Hit::EmptyAction(0), tr.clear_search, BtnKind::Secondary, None);
    } else {
        let first = app.infos.is_empty();
        // the drawing: an arrow drops into a tray (plays once)
        let k = ui.a.since(app.first_paint, 1.1).min(1.1) / 1.1;
        let e = anim::ease(Ease::Back, ((k - 0.15) / 0.85).clamp(0.0, 1.0));
        let ic = R::new(list.cx() - 44.0, cy - 110.0, 88.0, 88.0);
        ui.cv.glow(ic.cx(), ic.cy() + 6.0, 70.0, 52.0, t.accent.a(if t.dark { 0.12 } else { 0.10 }));
        let tray_y = ic.b() - 20.0;
        let tray = [(ic.x + 10.0, tray_y - 14.0), (ic.x + 10.0, tray_y), (ic.r() - 10.0, tray_y), (ic.r() - 10.0, tray_y - 14.0)];
        ui.cv.polyline(&tray, 1.0, t.text3.mix(t.accent, 0.3), 3.0);
        let ay = ic.y + 2.0 + 22.0 * e;
        ui.cv.round_line(ic.cx(), ay, ic.cx(), ay + 30.0, t.accent.fade(k.min(1.0)), 3.2);
        ui.cv.polyline(&[(ic.cx() - 11.0, ay + 19.0), (ic.cx(), ay + 31.0), (ic.cx() + 11.0, ay + 19.0)], 1.0, t.accent.fade(k.min(1.0)), 3.2);
        let title = match (p, first) {
            (_, true) => tr.nothing_yet,
            (Page::Queue, _) => tr.queue_empty,
            (Page::Finished, _) => tr.finished_empty,
        };
        ui.cv.text(title, R::new(list.x + 20.0, cy - 4.0, list.w - 40.0, 28.0), 17.0, 600, Align::Center, t.text);
        if first || p == Page::Queue {
            // two live rows: the browser bridge and the download folder
            let bw = 420.0f32.min(list.w - 40.0);
            let x = list.cx() - bw / 2.0;
            let rows_r = R::new(x, cy + 40.0, bw, 112.0);
            ui.cv.fill_round(rows_r, 14.0, t.surface);
            ui.cv.stroke_round(rows_r, 14.0, t.line, 1.0);
            let bridge = app.sys.bridge_state();
            let ready = bridge.iter().any(|b| *b);
            let r1 = R::new(x + 16.0, rows_r.y + 6.0, bw - 32.0, 50.0);
            ui.cv.glyph(ico::GLOBE, R::new(r1.x, r1.y, 22.0, r1.h), 15.0, t.text2);
            ui.cv.text(tr.browser_bridge, R::new(r1.x + 32.0, r1.y, 140.0, r1.h), 13.0, 600, Align::Left, t.text);
            if ready {
                let rw = ui.cv.measure(tr.ready, 12.5, 600) + 28.0;
                let rr = R::new(r1.r() - rw, r1.cy() - 13.0, rw, 26.0);
                ui.cv.fill_round(rr, 13.0, t.done.a(0.14));
                ui.cv.circle(rr.x + 12.0, rr.cy(), 3.5, t.done);
                ui.cv.text(tr.ready, R::new(rr.x + 20.0, rr.y, rw - 22.0, rr.h), 12.5, 600, Align::Left, t.done);
            } else {
                let w = ui.button_w(tr.set_up, false);
                ui.button(R::new(r1.r() - w, r1.cy() - 15.0, w, 30.0), Hit::EmptyAction(1), tr.set_up, BtnKind::Secondary, None);
            }
            ui.cv.fill(R::new(r1.x, r1.b(), r1.w, ui.cv.hair()), t.line);
            let r2 = R::new(x + 16.0, r1.b(), bw - 32.0, 50.0);
            ui.cv.glyph(ico::FOLDER, R::new(r2.x, r2.y, 22.0, r2.h), 15.0, t.text2);
            ui.cv.text(tr.save_to, R::new(r2.x + 32.0, r2.y, 100.0, r2.h), 13.0, 600, Align::Left, t.text);
            let w = ui.button_w(tr.change, false);
            ui.button(R::new(r2.r() - w, r2.cy() - 15.0, w, 30.0), Hit::EmptyAction(2), tr.change, BtnKind::Secondary, None);
            let path = app.settings.download_dir.display().to_string();
            let pw = r2.w - 32.0 - 110.0 - w - 10.0;
            let shown = fit_middle(ui.cv, &path, 12.5, 400, pw);
            ui.cv.text_ltr(&shown, R::new(r2.x + 32.0 + 100.0, r2.y, pw, r2.h), 12.5, 400, Align::Left, t.text2);
        }
    }
    ui.cv.pop_layer();
    ui.cv.set_transform(o);
}

// -------------------------------------------------------------------------------------------------------------
// floating pills: selection, undo, notes

fn pills(app: &mut App, ui: &mut Ui) {
    let (w, h) = ui.size;
    let t = ui.t;
    let tr = ui.tr;
    let mut base = h - 20.0;
    // undo
    let undo = app.undo.clone();
    let ua = ui.a.fade(key("undo-pill"), undo.as_ref().is_some_and(|u| (ui.a.now - u.t0) < UNDO_SECS as f64), anim::NORMAL, anim::NORMAL);
    if let Some(u) = undo.as_ref().filter(|_| ua > 0.01) {
        let label = format!("{}{}{}", tr.removed, fmt::sep(app.lang), u.label);
        let lw = ui.cv.measure(&label, 13.0, 500).min(360.0);
        let bw = ui.button_w(tr.undo, false);
        let pw = lw + bw + 40.0;
        let r = R::new(w / 2.0 - pw / 2.0, base - 46.0 + (1.0 - ua) * 20.0, pw, 46.0);
        ui.cv.push_opacity(ua);
        glass_pill(ui, r);
        ui.cv.text(&label, R::new(r.x + 18.0, r.y, lw, r.h), 13.0, 500, Align::Left, t.text);
        ui.button(R::new(r.r() - bw - 8.0, r.y + 7.0, bw, 32.0), Hit::UndoBtn, tr.undo, BtnKind::Primary, None);
        // the line shrinks over the undo time
        let k = (1.0 - (ui.a.now - u.t0) as f32 / UNDO_SECS).clamp(0.0, 1.0);
        ui.a.keep();
        ui.cv.fill_round(R::new(r.x + 16.0, r.b() - 4.0, (r.w - 32.0) * k, 2.0), 1.0, t.accent.fade(0.7));
        ui.cv.pop_layer();
        base = r.y - 10.0;
    }
    // selection
    let n = app.sel.len();
    let sa = ui.a.fade(key("sel-pill"), n >= 2, anim::NORMAL, anim::NORMAL);
    if sa > 0.01 {
        let infos: Vec<DownloadInfo> = app.sel.iter().filter_map(|id| app.info(*id).cloned()).collect();
        let states: Vec<RowState> = infos.iter().map(model::row_state).collect();
        let can_pause = states.iter().any(|s| matches!(s, RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Waiting));
        let can_resume = states.iter().any(|s| matches!(s, RowState::Paused | RowState::Failed | RowState::Later));
        let can_later = infos.iter().any(|i| i.lane == Lane::Now && i.status != Status::Completed);
        let mut acts: Vec<(u8, &str, u32)> = vec![];
        if can_pause {
            acts.push((0, tr.pause, ico::PAUSE));
        }
        if can_resume {
            acts.push((1, tr.resume, ico::PLAY));
        }
        if can_later {
            acts.push((2, tr.later, ico::MOON));
        }
        acts.push((3, tr.remove, ico::DELETE));
        let label = format!("{} {}", fmt::int(n.max(2) as i64, app.lang), tr.selected);
        let lw = ui.cv.measure(&label, 13.0, 600);
        let widths: Vec<f32> = acts.iter().map(|a| ui.button_w(a.1, true)).collect();
        let pw = lw + 36.0 + widths.iter().sum::<f32>() + 6.0 * acts.len() as f32 + 44.0;
        let r = R::new(w / 2.0 - pw / 2.0, base - 50.0 + (1.0 - sa) * 24.0, pw, 50.0);
        ui.cv.push_opacity(sa);
        glass_pill(ui, r);
        let v = ui.a.tween(key("sel-n"), n as f32, anim::NORMAL, Ease::Out);
        let nn = fmt::int(v.round() as i64, app.lang);
        let _ = nn;
        ui.cv.text(&label, R::new(r.x + 20.0, r.y, lw + 4.0, r.h), 13.0, 600, Align::Left, t.text);
        let mut x = r.x + 20.0 + lw + 16.0;
        for (a, bw) in acts.iter().zip(widths) {
            let kind = if a.0 == 3 { BtnKind::Secondary } else { BtnKind::Ghost };
            ui.button(R::new(x, r.y + 9.0, bw, 32.0), Hit::SelAction(a.0), a.1, kind, Some(a.2));
            x += bw + 6.0;
        }
        ui.icon_button(R::new(r.r() - 40.0, r.y + 9.0, 32.0, 32.0), Hit::SelAction(9), ico::CLOSE, 11.0, t.text2, 0.0);
        ui.tooltip(Hit::SelAction(9), tr.clear_selection, R::new(r.r() - 40.0, r.y + 9.0, 32.0, 32.0));
        ui.cv.pop_layer();
        base = r.y - 10.0;
    }
    // a short note (Copied, an error)
    let note = app.note.clone();
    let na = ui.a.fade(key("note"), note.as_ref().is_some_and(|n| ui.a.now - n.t0 < 2.8), anim::NORMAL, anim::NORMAL);
    if let Some(nt) = note.filter(|_| na > 0.01) {
        if ui.a.now - nt.t0 < 2.8 {
            ui.a.wake_at(nt.t0 + 2.81);
        }
        let lw = ui.cv.measure(&nt.text, 13.0, 500).min(w - 80.0);
        let r = R::new(w / 2.0 - (lw + 48.0) / 2.0, base - 40.0 + (1.0 - na) * 16.0, lw + 48.0, 40.0);
        let shake = if nt.bad { anim::shake((ui.a.now - nt.t0) as f32) } else { 0.0 };
        let r = r.shift(shake, 0.0);
        ui.cv.push_opacity(na);
        glass_pill(ui, r);
        let c = if nt.bad { t.fail } else { t.done };
        ui.cv.glyph(if nt.bad { ico::WARN } else { ico::CHECK }, R::new(r.x + 12.0, r.y, 20.0, r.h), 12.0, c);
        ui.cv.text(&nt.text, R::new(r.x + 36.0, r.y, lw, r.h), 13.0, 500, Align::Left, t.text);
        ui.cv.pop_layer();
    }
}

pub fn glass_pill(ui: &mut Ui, r: R) {
    let t = ui.t;
    ui.cv.shadow(r, r.h / 2.0, 6.0, 18.0, t.shadow * 0.8);
    ui.cv.fill_round(r, r.h / 2.0, t.surface2.a(0.97));
    ui.cv.stroke_round(r, r.h / 2.0, if t.dark { C(1.0, 1.0, 1.0, 0.08) } else { t.line }, 1.0);
}

fn drop_panel(ui: &mut Ui, t0: f64) {
    let (w, h) = ui.size;
    let t = ui.t;
    let a = ui.a.appear(key("drop"), true, anim::NORMAL);
    let _ = t0;
    let r = R::new(24.0, TITLE_H + 16.0, w - 48.0, h - TITLE_H - 40.0);
    ui.cv.fill(R::new(0.0, TITLE_H, w, h - TITLE_H), t.scrim.fade(a));
    ui.cv.push_opacity(a);
    ui.cv.fill_round(r, 20.0, t.surface.a(0.92));
    let off = ui.a.phase(1.2) * 24.0;
    ui.cv.stroke_round_dashed(r.inset(6.0, 6.0), 16.0, t.accent, 2.0, 12.0, -off);
    ui.cv.glyph(ico::DOWNLOAD, R::new(r.cx() - 30.0, r.cy() - 60.0, 60.0, 60.0), 34.0, t.accent);
    ui.cv.text(ui.tr.drop_link, R::new(r.x, r.cy() + 6.0, r.w, 30.0), 17.0, 600, Align::Center, t.text);
    ui.cv.pop_layer();
}

// -------------------------------------------------------------------------------------------------------------
// popups

/// Rows of a row's menu: (id, label, icon, keys, danger).
pub fn row_menu(app: &App, id: DownloadId) -> Vec<MenuRow> {
    let tr = app.t();
    let Some(i) = app.info(id) else { return vec![] };
    let s = model::row_state(i);
    let mut v = vec![];
    if model::finished(s) {
        if s == RowState::Done {
            v.push(MenuRow::new(1, tr.open, Some(ico::OPEN_FILE)).keys("Enter"));
            v.push(MenuRow::new(2, tr.show_in_folder, Some(ico::FOLDER)).keys("Ctrl+Enter"));
            v.push(MenuRow::new(3, tr.rename, Some(ico::RENAME)).keys("F2"));
        } else {
            v.push(MenuRow::new(4, tr.download_again, Some(ico::DOWNLOAD)));
        }
    } else {
        match s {
            RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Waiting => v.push(MenuRow::new(10, tr.pause, Some(ico::PAUSE)).keys("Space")),
            RowState::Paused | RowState::Failed => v.push(MenuRow::new(11, tr.resume, Some(ico::PLAY)).keys("Space")),
            _ => {}
        }
        if matches!(s, RowState::Waiting | RowState::Later | RowState::Paused) {
            v.push(MenuRow::new(12, tr.start_now, Some(ico::PLAY)));
        }
        if i.lane == Lane::Now {
            v.push(MenuRow::new(13, tr.move_to_later, Some(ico::MOON)));
        } else {
            v.push(MenuRow::new(14, tr.move_to_now, Some(ico::LIST)));
        }
        if matches!(s, RowState::Waiting | RowState::Later) {
            v.push(MenuRow::new(15, tr.move_up, Some(ico::UP)).keys("Alt+Up"));
            v.push(MenuRow::new(16, tr.move_down, Some(ico::DOWN)).keys("Alt+Down"));
        }
        if i.path.is_some() {
            v.push(MenuRow::new(2, tr.show_in_folder, Some(ico::FOLDER)).keys("Ctrl+Enter"));
        }
        if !matches!(s, RowState::Running | RowState::Connecting | RowState::Verifying) {
            v.push(MenuRow::new(3, tr.rename, Some(ico::RENAME)).keys("F2"));
            v.push(MenuRow::new(17, tr.new_link, Some(ico::LINK)));
        }
    }
    v.push(MenuRow::new(5, tr.copy_link, Some(ico::COPY)).keys("Ctrl+C"));
    v.push(MenuRow::sep());
    v.push(MenuRow::new(6, tr.remove, Some(ico::DELETE)).keys("Del").danger());
    v
}

pub const LIMITS: [u64; 7] = [0, 256 * 1024, 512 * 1024, 1024 * 1024, 2 * 1024 * 1024, 5 * 1024 * 1024, 10 * 1024 * 1024];

pub fn limit_menu(app: &App) -> Vec<MenuRow> {
    let tr = app.t();
    let cur = app.settings.speed_limit;
    let mut v: Vec<MenuRow> = LIMITS
        .iter()
        .enumerate()
        .map(|(n, l)| MenuRow::new(n as u16, &if *l == 0 { tr.no_limit.to_string() } else { fmt::speed(*l as f64, app.lang) }, None).check(*l == cur))
        .collect();
    let custom = cur > 0 && !LIMITS.contains(&cur);
    v.push(MenuRow::sep());
    v.push(MenuRow::new(50, &if custom { format!("{}{}{}", tr.custom, fmt::sep(app.lang), fmt::speed(cur as f64, app.lang)) } else { tr.custom.to_string() }, Some(ico::RENAME)).check(custom));
    v
}

pub fn sort_menu(app: &App) -> Vec<MenuRow> {
    let tr = app.t();
    [(0, tr.sort_newest, model::Sort::Newest), (1, tr.sort_oldest, model::Sort::Oldest), (2, tr.sort_name, model::Sort::Name), (3, tr.sort_size, model::Sort::Size)]
        .iter()
        .map(|(n, l, s)| MenuRow::new(*n, l, None).check(app.sort == *s))
        .collect()
}

pub fn edit_menu(app: &App, f: FieldId) -> Vec<MenuRow> {
    let tr = app.t();
    let st = app.fields.map.get(&f);
    let has_sel = st.is_some_and(|s| s.f.has_sel());
    let can_undo = st.is_some_and(|s| s.f.can_undo());
    let secret = f.secret();
    let mut v = vec![
        MenuRow { disabled: !can_undo, ..MenuRow::new(0, tr.undo, Some(ico::UNDO)).keys("Ctrl+Z") },
        MenuRow::sep(),
        MenuRow { disabled: !has_sel || secret, ..MenuRow::new(1, tr.cut, Some(ico::CUT)).keys("Ctrl+X") },
        MenuRow { disabled: !has_sel || secret, ..MenuRow::new(2, tr.copy, Some(ico::COPY)).keys("Ctrl+C") },
        MenuRow { disabled: app.sys.clipboard().is_none(), ..MenuRow::new(3, tr.paste, Some(ico::PASTE)).keys("Ctrl+V") },
        MenuRow { disabled: !has_sel, ..MenuRow::new(4, tr.delete, Some(ico::DELETE)).keys("Del") },
        MenuRow::sep(),
        MenuRow::new(5, tr.select_all, Some(ico::SELECT_ALL)).keys("Ctrl+A"),
    ];
    if st.is_none_or(|s| s.f.text.is_empty()) {
        v[7].disabled = true;
    }
    v
}

/// Place a popup of `w` x `h` under (or above) its anchor, inside the window.
pub fn place(ui: &Ui, anchor: R, w: f32, h: f32, right_align: bool) -> R {
    let (ww, wh) = ui.size;
    let mut x = if right_align { anchor.r() - w } else { anchor.x };
    x = x.clamp(8.0, (ww - w - 8.0).max(8.0));
    let below = anchor.b() + 6.0;
    let y = if below + h > wh - 8.0 && anchor.y - 6.0 - h > TITLE_H { anchor.y - 6.0 - h } else { below.min((wh - h - 8.0).max(TITLE_H)) };
    R::new(x, y, w, h)
}

fn popups(app: &mut App, ui: &mut Ui) {
    let Some(ps) = app.popup.clone() else { return };
    if matches!(ps.p, Popup::EditMenu(_) | Popup::Drop(_)) {
        return;
    }
    popup_body(app, ui, &ps);
}

fn late_popups(app: &mut App, ui: &mut Ui) {
    let Some(ps) = app.popup.clone() else { return };
    if matches!(ps.p, Popup::EditMenu(_) | Popup::Drop(_)) {
        popup_body(app, ui, &ps);
    }
}

fn popup_body(app: &mut App, ui: &mut Ui, ps: &crate::app::PopupState) {
    let (w, h) = ui.size;
    let t = ui.t;
    let tr = ui.tr;
    // clicks outside close it
    ui.hit(R::new(0.0, 0.0, w, h), Hit::Scrim);
    let k = key(("popup", format!("{:?}", ps.p)));
    match &ps.p {
        Popup::RowMenu(id) => {
            let rows = row_menu(app, *id);
            let r = place(ui, ps.anchor, 250.0, menu_h(&rows), true);
            ui.menu(r, ps.t0, &rows, k);
        }
        Popup::Limit => {
            let rows = limit_menu(app);
            let r = place(ui, ps.anchor, 220.0, menu_h(&rows) + 0.0, true);
            ui.menu(r, ps.t0, &rows, k);
            if rows.iter().any(|m| m.id == 50) && app.focus == Some(FieldId::CustomLimit) {
                custom_limit_field(app, ui, R::new(r.x, r.b() + 6.0, r.w, 48.0));
            }
        }
        Popup::Sort => {
            let rows = sort_menu(app);
            let r = place(ui, ps.anchor, 190.0, menu_h(&rows), true);
            ui.menu(r, ps.t0, &rows, k);
        }
        Popup::EditMenu(f) => {
            let rows = edit_menu(app, *f);
            let r = place(ui, ps.anchor, 230.0, menu_h(&rows), false);
            ui.menu(r, ps.t0, &rows, k);
        }
        Popup::Schedule => crate::details::schedule_popover(app, ui, ps),
        Popup::Remove(ids) => {
            let ids = ids.clone();
            let card = place(ui, ps.anchor, 300.0, 150.0, true);
            pop_card(ui, card, ps.t0);
            let n = ids.len();
            let title = if n == 1 {
                app.info(ids[0]).map(model::display_name).unwrap_or_default()
            } else {
                format!("{} {}", fmt::int(n as i64, app.lang), tr.files_n)
            };
            let tt = format!("{} {}", tr.remove, fit_middle(ui.cv, &title, 13.5, 600, 200.0));
            ui.cv.text(&tt, R::new(card.x + 18.0, card.y + 14.0, card.w - 36.0, 24.0), 13.5, 600, Align::Left, t.text);
            let any_file = ids.iter().filter_map(|id| app.info(*id)).any(|i| i.path.is_some() && i.downloaded > 0);
            let del = app.fields.text(FieldId::Retries) == "__del";
            let _ = del;
            if any_file {
                let on = app.remove_file;
                ui.checkbox(R::new(card.x + 18.0, card.y + 48.0, card.w - 36.0, 32.0), Hit::AddBtn(40), on, tr.also_delete_file);
            }
            let bw = ui.button_w(tr.remove, false);
            ui.button(R::new(card.r() - 16.0 - bw, card.b() - 50.0, bw, 34.0), Hit::AddBtn(41), tr.remove, BtnKind::Danger, None);
            let cw = ui.button_w(tr.cancel, false);
            ui.button(R::new(card.r() - 24.0 - bw - cw, card.b() - 50.0, cw, 34.0), Hit::AddBtn(42), tr.cancel, BtnKind::Ghost, None);
        }
        Popup::PauseWarn(id) => {
            let card = place(ui, ps.anchor, 300.0, 132.0, true);
            pop_card(ui, card, ps.t0);
            ui.cv.glyph(ico::WARN, R::new(card.x + 14.0, card.y + 14.0, 24.0, 24.0), 15.0, t.warn);
            ui.cv.text_wrap(tr.pause_restarts, R::new(card.x + 46.0, card.y + 14.0, card.w - 62.0, 48.0), 13.0, 400, Align::Left, t.text, 2);
            let bw = ui.button_w(tr.pause_anyway, false);
            ui.button(R::new(card.r() - 16.0 - bw, card.b() - 50.0, bw, 34.0), Hit::Detail(*id, 90), tr.pause_anyway, BtnKind::Primary, None);
            let cw = ui.button_w(tr.cancel, false);
            ui.button(R::new(card.r() - 24.0 - bw - cw, card.b() - 50.0, cw, 34.0), Hit::AddBtn(42), tr.cancel, BtnKind::Ghost, None);
        }
        Popup::NewLink(id) => crate::details::new_link_popover(app, ui, ps, *id),
        Popup::Rename(id) => crate::details::rename_popover(app, ui, ps, *id),
        Popup::Drop(d) => crate::details::dropdown_popup(app, ui, ps, *d),
        Popup::Tray => {}
    }
    let _ = k;
}

fn custom_limit_field(app: &mut App, ui: &mut Ui, r: R) {
    let t = ui.t;
    pop_card(ui, r, app.popup.as_ref().map(|p| p.t0).unwrap_or(0.0));
    let focused = app.focus == Some(FieldId::CustomLimit);
    let ptr = if focused { app.fptr.take() } else { None };
    let st = app.fields.get(FieldId::CustomLimit, String::new);
    ui.field(FieldId::CustomLimit, R::new(r.x + 10.0, r.y + 8.0, r.w - 70.0, 32.0), st, focused, ptr, FieldOpts { placeholder: "1.5", ..Default::default() });
    ui.cv.text_ltr("MB/s", R::new(r.r() - 56.0, r.y + 8.0, 46.0, 32.0), 12.5, 500, Align::Left, t.text2);
}

/// A raised popover card with the open motion.
pub fn pop_card(ui: &mut Ui, r: R, t0: f64) {
    let t = ui.t;
    let k = ((ui.a.now - t0) as f32 / 0.18).clamp(0.0, 1.0);
    let e = if ui.a.instant { 1.0 } else { anim::ease(Ease::Out, k) };
    if e < 1.0 {
        ui.a.keep();
    }
    ui.cv.shadow(r.shift(0.0, (1.0 - e) * -6.0), 14.0, 6.0, 18.0, t.shadow * 0.7 * e);
    ui.cv.fill_round(r.shift(0.0, (1.0 - e) * -6.0), 14.0, t.surface2.fade(e));
    ui.cv.stroke_round(r.shift(0.0, (1.0 - e) * -6.0), 14.0, t.line.fade(e), 1.0);
    ui.hit(r, Hit::Nothing);
}

/// Width of the main window's probe card meta line pieces, used by the add card too.
pub fn probe_meta(app: &App, p: &Probe) -> (String, C, bool) {
    let t = app.current_theme();
    let tr = app.t();
    match p {
        Probe::Pending(_) => (tr.probing.to_string(), t.text3, true),
        Probe::Ok(f) => {
            let size = f.size.map(|s| fmt::size(s, app.lang)).unwrap_or_else(|| tr.size_unknown.to_string());
            let res = if f.resumable { tr.can_resume } else { tr.cannot_resume };
            (format!("{size}{}{res}", fmt::sep(app.lang)), if f.resumable { t.text2 } else { t.warn }, false)
        }
        Probe::Err(_) => (tr.size_unknown.to_string(), t.text3, false),
    }
}
