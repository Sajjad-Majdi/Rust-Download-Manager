//! The main window: title bar, the three lists and their rows. A row opens in its place.

use rdm_core::{DownloadId, DownloadInfo, Status};

use crate::anim::{self, Ease, FAST, NORMAL, SLOW, Spring, key};
use crate::app::{App, Drag};
use crate::fmt;
use crate::gfx::{Align, C, Canvas, R};
use crate::i18n::kind_index;
use crate::marks;
use crate::model::{self, Part, RowState};
use crate::ui::{Act, Btn, FieldId, FieldOpts, Hit, Input, Page, Ui, ic};
use crate::{anim::Anims, card, over, settings_view};

pub const TITLE_H: f32 = 48.0;
/// Label column of the forms (the add form, the opened row).
pub const LABEL_W: f32 = 96.0;
const HEAD_H: f32 = 36.0;
const MAX_W: f32 = 1000.0;

pub struct Painted {
    pub hits: Vec<(R, Hit)>,
    pub ibeam: Vec<R>,
}

/// One frame of the main window.
pub fn main(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, inp: &Input) -> Painted {
    a.begin();
    app.tick();
    if crate::input::drag_scroll(app, a.now) {
        a.keep();
    }
    let (th, moving) = app.theme_now(a.now);
    if moving {
        a.keep();
    }
    let (w, h) = inp.size;
    let mut ui = Ui::new(cv, a, th, app.lang, *inp);
    cv.clear(ui.th.bg);
    ui.hit(R::new(0.0, 0.0, w, h), Hit::Nothing);
    let body = nav(&mut ui, app, w, h);
    // the queues stand as tabs on the page
    let strip = ui.a.spring(key("tabsh"), if app.page == Page::Now && app.query().is_empty() { TABS_H } else { 0.0 }, Spring::Snappy);
    let body = R::new(body.x, body.y + strip, body.w, body.h - strip);
    ui.cv.fill_round(body, PANEL_R, ui.th.bg.mix(ui.th.field, 0.5));
    ui.cv.push_clip_round(body, PANEL_R);
    // Pages slide past each other in the order of the side bar, never faded: a fade through nothing looks like a blink. Only the page
    // that leaves and the one that comes are drawn, not those between them.
    let side = |p: Page, of: Page| if p.index() > of.index() { 100.0 } else { -100.0 };
    if app.shown.last() != Some(&app.page) {
        if let Some(&from) = app.shown.last()
            && !app.shown.contains(&app.page)
        {
            ui.a.forget(key(("pgx", app.page)));
            if !anim::reduced() {
                ui.a.spring_from(key(("pgx", app.page)), side(app.page, from), side(app.page, from), Spring::Snappy);
            }
        }
        app.shown.retain(|p| *p != app.page);
        app.shown.push(app.page);
    }
    // what slides in is complete: its rows do not fade in a second time
    ui.a.settled = app.shown.len() > 1;
    for p in app.shown.clone() {
        let here = p == app.page;
        let x = if anim::reduced() {
            if here { 0.0 } else { 100.0 }
        } else {
            ui.a.spring(key(("pgx", p)), if here { 0.0 } else { side(p, app.page) }, Spring::Snappy)
        } / 100.0;
        if !here && x.abs() > 0.995 {
            app.shown.retain(|q| *q != p);
            continue;
        }
        ui.dead = !here;
        let old = cv.push_shift(0.0, (x * body.h).round());
        match p {
            Page::Settings => settings_view::page(&mut ui, app, body),
            _ => list_page(&mut ui, app, p, R::new(body.x, body.y + 10.0, body.w, body.h - 10.0)),
        }
        cv.set_transform(old);
        ui.dead = false;
        ui.hit_clip = None;
    }
    ui.a.settled = false;
    ui.cv.pop_layer();
    ui.cv.stroke_round(body, PANEL_R, ui.th.line, ui.cv.hair().max(0.8));
    if strip > 1.0 {
        tabs(&mut ui, app, body, strip);
    }
    title(&mut ui, app, w);
    over::ghosts(&mut ui, app);
    over::bar(&mut ui, app, body);
    over::toast(&mut ui, app, body);
    over::drop_hint(&mut ui, app, w, h);
    over::popup(&mut ui, app, crate::app::Win::Main, w, h);
    if app.popup_open() {
        ui.tip = None; // its button's name would cover the open list
    }
    over::tooltip(&mut ui, w, h);
    finish(ui, app, crate::app::Win::Main)
}

/// Remembers where everything was (menus open under their buttons, tests click there).
pub fn finish(ui: Ui, app: &mut App, win: crate::app::Win) -> Painted {
    app.anchors.retain(|(w, _), _| *w != win);
    for (r, h) in &ui.hits {
        app.anchors.insert((win, *h), *r);
    }
    Painted { hits: ui.hits, ibeam: ui.ibeam }
}

// ------------------------------------------------------------------------------------------------ title bar

fn title(ui: &mut Ui, app: &mut App, w: f32) {
    let th = ui.th.clone();
    ui.hit(R::new(0.0, 0.0, w, TITLE_H), Hit::Caption);
    let t = ui.tr;
    // the window buttons
    let bw = 46.0;
    let wb = [(Hit::WinClose, ic::W_CLOSE, t.close), (Hit::WinMax, if app.maximized { ic::W_RESTORE } else { ic::W_MAX }, if app.maximized { t.restore } else { t.maximize }), (Hit::WinMin, ic::W_MIN, t.minimize)];
    let mut x = w;
    for (h, g, _) in wb {
        x -= bw;
        let r = R::new(x, 0.0, bw, TITLE_H);
        let (hv, pr) = ui.hot(h);
        let red = h == Hit::WinClose;
        let bg = if red { C::hex(0xC42B1C) } else { th.text.a(0.10) };
        ui.cv.fill(r, bg.fade(hv * (1.0 - 0.25 * pr)));
        let idle = if ui.inp.active { th.text2 } else { th.text3 };
        ui.cv.glyph(g, r, 10.0, idle.mix(if red { C::hex(0xFFFFFF) } else { th.text }, hv));
        ui.hit(r, h);
    }
    // the app, and the search in the middle
    let ink = if ui.inp.active { th.text2 } else { th.text3 };
    let ir = R::new(13.0, 13.0, 22.0, 22.0);
    marks::logo(ui.cv, ir);
    ui.cv.text("RDM", R::new(44.0, 0.0, 60.0, TITLE_H), 13.0, 500, Align::Left, ink);
    let fw = (w - 2.0 * (3.0 * bw + 14.0)).clamp(120.0, 340.0);
    let r = R::new(((w - fw) / 2.0).round(), 8.0, fw, 32.0);
    let foc = app.focus == Some(FieldId::Search);
    let mut p = app.fptr;
    ui.field(FieldId::Search, r, FieldOpts { hint: t.search, icon: ic::SEARCH, ..Default::default() }, &mut app.fields, foc, &mut p);
    if foc {
        app.fptr = p;
    }
}

// ------------------------------------------------------------------------------------------------ side bar

/// Side bar: icons only, and icons with names.
pub const NAV_W: f32 = 48.0;
pub const NAV_W_OPEN: f32 = 200.0;
const PANEL_R: f32 = 12.0;

/// The pages on the left, settings at the bottom; returns the panel that is left for the page.
fn nav(ui: &mut Ui, app: &mut App, w: f32, h: f32) -> R {
    let th = ui.th.clone();
    let t = ui.tr;
    let open = app.prefs.nav_open;
    let nw = ui.a.spring(key("navw"), if open { NAV_W_OPEN } else { NAV_W }, Spring::Snappy);
    let names = ((nw - NAV_W) / (NAV_W_OPEN - NAV_W)).clamp(0.0, 1.0);
    const IH: f32 = 36.0;
    let tr = R::new(4.0, TITLE_H + 2.0, 40.0, IH);
    let (hv, pr) = ui.hot(Hit::Nav);
    ui.cv.fill_round(tr, 8.0, th.text.a(0.05 * hv));
    let old = ui.cv.push_scale(1.0 - 0.08 * pr, tr.cx(), tr.cy());
    marks::pane(ui.cv, tr, names, th.text3.mix(th.text, hv));
    ui.cv.set_transform(old);
    ui.tip(Hit::Nav, tr, if open { t.nav_close } else { t.nav_open });
    ui.ring(Hit::Nav, tr, 8.0);
    ui.hit(tr, Hit::Nav);

    // it is no page: a line keeps it apart from them
    ui.cv.line(14.0, tr.b() + 6.0, nw - 10.0, tr.b() + 6.0, th.line, 1.0);

    let y0 = tr.b() + 13.0;
    let items = [
        (Page::Now, t.downloads, y0),
        (Page::Finished, t.history, y0 + IH + 4.0),
        (Page::Settings, t.settings, h - 8.0 - IH),
    ];
    let (busy, _, total, _) = model::totals(&app.infos);
    let pct = ui.a.spring(key("navp"), total.unwrap_or(0.0) as f32 * 100.0, Spring::Snappy) / 100.0;
    let searching = !app.query().is_empty();
    for (p, label, y) in items {
        let r = R::new(4.0, y, nw - 8.0, IH);
        let hit = if p == Page::Settings { Hit::Gear } else { Hit::Tab(p) };
        let (hv, pr) = ui.hot(hit);
        let on = ui.a.fade(key(("navo", p)), app.page == p, NORMAL, NORMAL);
        ui.cv.fill_round(r, 8.0, th.text.a(0.05 * hv * (1.0 - on)));
        ui.cv.fill_round(r, 8.0, th.tint.fade(on));
        // a file lands here: the item swells for a moment
        let mut k = 1.0 - 0.02 * pr;
        if p == Page::Finished {
            let s = (ui.a.now - app.landed) as f32;
            if (-0.6..0.35).contains(&s) {
                ui.a.keep();
                if s > 0.0 && !anim::reduced() {
                    k += 0.06 * (s / 0.35 * std::f32::consts::PI).sin();
                }
            }
        }
        let old = ui.cv.push_scale(k, r.cx(), r.cy());
        let (ib, c) = (R::new(r.x, r.y, 40.0, r.h), th.text2.mix(th.text, hv).mix(th.accent, on));
        match p {
            Page::Now => marks::downloads(ui.cv, ib, 1.0, (busy > 0 && total.is_some()).then_some(pct), c),
            Page::Finished => ui.cv.glyph(ic::HISTORY, ib, 17.0, c),
            Page::Settings => ui.cv.glyph(ic::GEAR, ib, 17.0, c),
        }
        if names > 0.01 {
            ui.cv.clip(r);
            let c = th.text2.mix(th.text, on.max(hv)).fade(names);
            ui.cv.text(label, R::new(r.x + 42.0, r.y, NAV_W_OPEN - 100.0, r.h), 13.5, if on > 0.5 { 600 } else { 400 }, Align::Left, c);
            if p != Page::Settings {
                let n = fmt::int(app.count(p) as i64, app.lang);
                let nc = if searching { th.accent } else { th.text3.mix(th.text2, on) }.fade(names);
                ui.swap(key(("navc", p)), &n, R::new(r.x + NAV_W_OPEN - 8.0 - 60.0, r.y, 48.0, r.h), 12.5, 500, Align::Right, nc);
            }
            ui.cv.unclip();
        }
        ui.cv.set_transform(old);
        if !open {
            ui.tip(hit, r, label);
        }
        ui.ring(hit, r, 8.0);
        ui.hit(r, hit);
    }
    // a newer version waits over the settings
    if app.update.offer().is_some() {
        let r = R::new(4.0, h - 8.0 - IH * 2.0 - 4.0, nw - 8.0, IH);
        let hit = Hit::NewVersion;
        let (hv, pr) = ui.hot(hit);
        let o = ui.a.appear(key("newv"), true, SLOW);
        ui.cv.fill_round(r, 8.0, th.accent.a((0.12 + 0.08 * hv) * o));
        let old = ui.cv.push_scale(1.0 - 0.02 * pr, r.cx(), r.cy());
        ui.cv.glyph(ic::TOP, R::new(r.x, r.y, 40.0, r.h), 16.0, th.accent.fade(o));
        if names > 0.01 {
            ui.cv.clip(r);
            ui.cv.text(t.up_get, R::new(r.x + 42.0, r.y, r.w - 46.0, r.h), 13.5, 600, Align::Left, th.accent.fade(names * o));
            ui.cv.unclip();
        }
        ui.cv.set_transform(old);
        if !open {
            ui.tip(hit, r, t.up_get);
        }
        ui.ring(hit, r, 8.0);
        ui.hit(r, hit);
    }
    // the mark at the left edge glides to the page
    let sel = items.iter().find(|i| i.0 == app.page).map(|i| i.2 + IH / 2.0).unwrap_or(y0);
    let my = ui.a.spring(key("navy"), sel, Spring::Snappy);
    let mh = 16.0 + ((sel - my).abs() * 0.12).min(14.0);
    ui.cv.fill_round(R::new(4.0, my - mh / 2.0, 3.0, mh), 1.5, th.accent);
    R::new(nw + 4.0, TITLE_H, w - nw - 12.0, h - TITLE_H - 8.0)
}

// ------------------------------------------------------------------------------------------------ list pages

/// The column the content stands in.
pub fn column(body: R) -> R {
    let w = (body.w - 40.0).min(MAX_W);
    R::new((body.cx() - w / 2.0).round(), body.y, w, body.h)
}

fn list_page(ui: &mut Ui, app: &mut App, page: Page, body: R) {
    let col = column(body);
    let pi = page.index();
    let live = page == app.page;
    // the line on top stays, the rows scroll under it
    let card_here = app.card.is_some() && page == Page::Now;
    let has_card = card_here && app.card.as_ref().is_some_and(|c| c.leave.is_none());
    let mut groups = app.groups(page);
    // the finished ones of this queue stand last, folded or not
    let done = if page == Page::Now { app.done_here() } else { vec![] };
    if !done.is_empty() && !app.done_folded() {
        groups.pop();
    }
    let total: usize = groups.iter().map(|g| g.1.len()).sum();
    let done_at = if done.is_empty() { usize::MAX } else { groups.len() };
    if !done.is_empty() {
        groups.push((ui.tr.done_here.to_string(), done));
    }
    let unfold = if page == Page::Now { ui.a.spring(key(("unfold", app.tab())), if app.done_folded() { 0.0 } else { 100.0 }, Spring::Snappy).clamp(0.0, 100.0) / 100.0 } else { 1.0 };
    let searching = !app.query().is_empty();
    let first_time = app.infos.is_empty() && page == Page::Now;
    let head_on = match page {
        Page::Finished => total > 0,
        _ => !has_card,
    };
    let hk = ui.a.spring(key(("head", page)), if head_on { 100.0 } else { 0.0 }, Spring::Snappy) / 100.0;
    let head_h = 52.0 * hk + 6.0;
    let view = R::new(body.x, body.y + head_h, body.w, body.h - head_h);
    if live {
        ui.hits.push((view, Hit::Scrollbar));
        app.anchors.insert((crate::app::Win::Main, Hit::Scrollbar), view);
    }

    let sc = ui.a.spring(key(("sc", page)), app.scroll[pi], Spring::Snappy);
    ui.cv.clip(view);
    ui.hit_clip = Some(view);
    let mut y = 4.0;
    let y0 = view.y - sc;
    if card_here {
        let id = app.card.as_ref().map(|c| c.id).unwrap_or(0);
        let want = card::height(ui, app, id, col.w);
        let o = ui.a.spring_from(key(("cardo", id)), 0.0, if has_card { 100.0 } else { 0.0 }, Spring::Snappy) / 100.0;
        let hh = ui.a.spring_from(key(("cardh", id)), 40.0, if has_card { want } else { 40.0 }, Spring::Snappy);
        let r = R::new(col.x, y0 + y, col.w, hh);
        // a form that goes is gone before the rows arrive in its place
        let o = if has_card { o } else { o.max(0.0).powi(3) };
        ui.cv.push_opacity(o.clamp(0.0, 1.0));
        ui.dead = !has_card || !live;
        card::draw(ui, app, id, r);
        ui.dead = !live;
        ui.cv.pop_layer();
        if has_card {
            y += want + 10.0;
        }
    }
    if total == 0 {
        let space = R::new(col.x, y0 + y, col.w, if done_at < usize::MAX { 170.0 } else { (view.b() - y0 - y).max(170.0) });
        empty(ui, app, page, space, searching, first_time);
        y += if done_at < usize::MAX { 190.0 } else { 170.0 };
    }
    // the rows of a tab come in from its side
    let slide = if anim::reduced() { 1.0 } else { ((ui.a.now - app.tab_t0) / 0.24).clamp(0.0, 1.0) as f32 };
    let slide_x = if slide < 1.0 && page == Page::Now {
        ui.a.keep();
        app.tab_dir * 56.0 * (1.0 - slide).powi(3)
    } else {
        0.0
    };
    let tab = app.tab();
    let line: Vec<_> = app.infos.iter().filter(|i| searching || app.queue_of(i.id) == Some(tab)).cloned().collect();
    let pos = model::line_positions(&line);
    let mut in_hand = None;
    let dx = slide_x;
    for (gi, (label, ids)) in groups.iter().enumerate() {
        let fin = gi == done_at;
        if fin {
            y += 4.0;
        }
        if !label.is_empty() {
            let gy = ui.a.spring(key(("gy", page, label)), y, Spring::Snappy);
            let r = R::new(col.x + 4.0 + dx, y0 + gy, col.w - 8.0, HEAD_H);
            if r.intersects(&view) {
                let fade = ui.a.appear(key(("gya", page, label)), true, SLOW);
                if fin {
                    done_heading(ui, app, ids.len(), r, unfold, fade);
                } else {
                    heading(ui, app, page, label, ids, r, fade);
                }
            }
            y += HEAD_H;
        } else if gi > 0 {
            y += 10.0;
        }
        if fin && unfold < 0.01 {
            continue;
        }
        // while it folds, the section is cut at its lower edge
        let (top, was) = (y, (ui.dead, ui.hit_clip));
        let cut = fin && unfold < 0.99;
        if cut {
            let full: f32 = ids.iter().filter_map(|id| app.info(*id)).map(|i| row_h(model::row_state(i)) + 2.0).sum();
            ui.cv.clip(R::new(view.x, y0 + y, view.w, full * unfold));
            ui.cv.push_opacity(unfold);
            ui.dead = true;
        }
        for id in ids {
            let Some(i) = app.info(*id).cloned() else { continue };
            let st = model::row_state(&i);
            let base = row_h(st);
            let open = app.open == Some(*id) && live;
            let want = base + if open { details_h(ui, &i, st, col.w) } else { 0.0 };
            let hh = ui.a.spring(key(("rh", id)), want, Spring::Snappy);
            let mut ry = ui.a.spring(key(("ry", page, id)), y, Spring::Snappy);
            let mut lifted = 0.0;
            if let Some(Drag::Row { id: d, dy, y: py, moved: true, .. }) = &app.drag
                && d == id
            {
                // it never leaves the list, however far the pointer goes
                ry = (py - dy).min(view.b() - hh - 4.0).max(view.y + 4.0) - y0;
                ui.a.snap(key(("ry", page, id)), ry);
                lifted = 1.0;
            }
            let lift = ui.a.fade(key(("lift", id)), lifted > 0.0, NORMAL, NORMAL);
            if dx != 0.0 {
                ui.a.snap(key(("ra", page, id)), 1.0);
                ui.a.snap(key(("ry", page, id)), y);
                ry = y;
            }
            let r = R::new(col.x + dx, y0 + ry, col.w, hh);
            let gap = if card_like(st) { 8.0 } else { 2.0 };
            // a row just opened: scroll as far as its details need, never past its own top
            if open && app.show_open {
                app.show_open = false;
                let need = (y + want + 12.0 - view.h).min(y - 8.0);
                if need > app.scroll[pi] {
                    app.scroll[pi] = need;
                    app.scroll_max[pi] = app.scroll_max[pi].max(need);
                }
            }
            y += want + gap;
            if lifted > 0.0 {
                // the row in the hand is drawn over all others, after them
                app.rects.insert(*id, r);
                in_hand = Some((i, st, r, base, lift));
            } else if r.intersects(&view) {
                if live {
                    app.rects.insert(*id, r.shift(ui.shift.0, 0.0));
                }
                // what is done steps back until the pointer is on it
                let near = fin && (app.open == Some(*id) || app.sel.contains(id) || matches!(ui.inp.hover, Some(Hit::Row(x) | Hit::RowMain(x) | Hit::RowFolder(x)) if x == *id));
                let o = if fin { 0.55 + 0.45 * ui.a.fade(key(("dim", id)), near, NORMAL, NORMAL) } else { 1.0 };
                if o < 0.99 {
                    ui.cv.push_opacity(o);
                }
                row(ui, app, page, &i, st, r, base, pos.get(id).copied(), lift);
                if o < 0.99 {
                    ui.cv.pop_layer();
                }
            } else {
                ui.a.snap(key(("ra", page, id)), 1.0);
                if live {
                    app.rects.insert(*id, r);
                }
            }
        }
        if cut {
            ui.cv.pop_layer();
            ui.cv.unclip();
            (ui.dead, ui.hit_clip) = was;
            y = top + (y - top) * unfold;
        }
        y += 6.0;
    }
    if let Some((i, st, r, base, lift)) = in_hand {
        row(ui, app, page, &i, st, r, base, pos.get(&i.id).copied(), lift);
    }
    ui.cv.unclip();
    ui.hit_clip = None;
    // several selected rows: room for the bar
    if app.sel.len() > 1 {
        y += 56.0;
    }
    if live {
        app.scroll_max[pi] = (y + 10.0 - view.h).max(0.0);
        app.scroll[pi] = app.scroll[pi].clamp(0.0, app.scroll_max[pi]);
    }
    // a soft edge where rows go under the head line
    let edge = (sc / 24.0).clamp(0.0, 1.0);
    if edge > 0.0 {
        ui.cv.fill(R::new(col.x, view.y, col.w, ui.cv.hair()), ui.th.line2.fade(edge));
    }
    scrollbar(ui, app, page, view, sc);
    if hk > 0.01 {
        head(ui, app, page, R::new(col.x, body.y + 6.0, col.w, 40.0), hk, total);
    }
}

pub fn scrollbar(ui: &mut Ui, app: &mut App, page: Page, view: R, sc: f32) {
    let max = app.scroll_max[page.index()];
    if max < 1.0 || page != app.page {
        return;
    }
    let near = ui.inp.mouse.0 > view.r() - 18.0 && view.has(ui.inp.mouse.0, ui.inp.mouse.1);
    let grabbed = matches!(app.drag, Some(Drag::Scroll { .. }));
    let recent = ui.a.now - app.scroll_t < 1.0;
    if recent {
        ui.a.wake_at(app.scroll_t + 1.02);
    }
    let on = ui.a.fade(key("sbon"), near || grabbed || recent, NORMAL, 0.4);
    let wide = ui.a.fade(key("sbw"), near || grabbed, NORMAL, NORMAL);
    let h = (view.h * view.h / (view.h + max)).max(32.0);
    let y = view.y + (view.h - h) * (sc / max).clamp(0.0, 1.0);
    let w = 3.0 + 4.0 * wide;
    ui.cv.fill_round(R::new(view.r() - 4.0 - w, y + 2.0, w, h - 4.0), w / 2.0, ui.th.text3.a(0.18 + 0.42 * on));
}

/// The line on top of a page.
fn head(ui: &mut Ui, app: &mut App, page: Page, r: R, k: f32, total: usize) {
    let t = ui.tr;
    let th = ui.th.clone();
    let layer = k < 0.99;
    if layer {
        ui.cv.push_opacity(k);
    }
    let was = ui.dead;
    ui.dead |= k < 0.6;
    let r = r.shift(0.0, -10.0 * (1.0 - k));
    if page == Page::Finished {
        let key_ = model::Sort::from_key(&app.prefs.sort);
        let label = sort_label(ui, key_);
        let open = app.popup.as_ref().is_some_and(|p| p.owner == Hit::SortBtn && p.leave.is_none());
        let w = ui.drop_w(label, ic::SORT);
        let w = ui.a.spring(key("sortw"), w, Spring::Snappy);
        ui.drop(Hit::SortBtn, R::new(r.x, r.y + 3.0, w, 34.0), ic::SORT, label, open);
        let cw = ui.btn_w(t.clear, ic::BROOM);
        ui.btn(Hit::ClearFinished, R::new(r.r() - cw, r.y + 3.0, cw, 34.0), ic::BROOM, t.clear, Btn::Plain);
        let sum: u64 = app.groups(Page::Finished).iter().flat_map(|g| &g.1).filter_map(|id| app.info(*id)).filter_map(|i| i.total).sum();
        let s = fmt::size(sum, app.lang);
        ui.swap(key("finsum"), &s, R::new(r.x + w + 14.0, r.y, 160.0, r.h), 13.0, 400, Align::Left, th.text3);
    } else {
        // paste a link | limit | pause all
        let runs = app.anything_runs();
        let can = runs || app.infos.iter().any(|i| matches!(i.status, Status::Paused | Status::Failed));
        let (g, label) = if runs { (ic::PAUSE, t.pause_all) } else { (ic::PLAY, t.resume_all) };
        let mut x = r.r();
        let narrow = r.w < 600.0;
        let q = app.tab();
        if page == Page::Now {
            // the settings of this queue, always at the right edge
            x = r.r() - r.h;
            let b = R::new(x, r.y, r.h, r.h);
            let open = app.popup.as_ref().is_some_and(|p| p.owner == Hit::QGear(q) && p.leave.is_none());
            let (hv, pr) = ui.hot(Hit::QGear(q));
            let o = ui.a.fade(key("qgear"), open, NORMAL, NORMAL);
            ui.cv.fill_round(b, 8.0, th.text.a(0.07 * hv.max(o) + 0.05 * pr));
            ui.cv.stroke_round(b, 8.0, th.line2.mix(th.accent, o), 1.0);
            let old = ui.cv.push_rotate(60.0 * o, b.cx(), b.cy());
            ui.cv.glyph(ic::GEAR, b, 16.0, th.text2.mix(th.text, hv).mix(th.accent, o));
            ui.cv.set_transform(old);
            ui.tip(Hit::QGear(q), b, t.queue_settings);
            ui.ring(Hit::QGear(q), b, 8.0);
            ui.hit(b, Hit::QGear(q));
            x -= 8.0;
        }
        if can && page == Page::Now && total > 0 {
            let w = if narrow { 40.0 } else { ui.btn_w(t.pause_all, g).max(ui.btn_w(t.resume_all, g)) };
            x -= w;
            ui.btn(Hit::PauseAll, R::new(x, r.y, w, r.h), if narrow { 0 } else { g }, if narrow { "" } else { label }, Btn::Tonal);
            if narrow {
                ui.glyph_swap(key("pag"), g, R::new(x, r.y, w, r.h), 15.0, th.text);
                ui.tip(Hit::PauseAll, R::new(x, r.y, w, r.h), label);
            }
            x -= 8.0;
        }
        // the queue of the open tab: its Later ones start, or stop
        let running = app.queue(q).is_some_and(|s| s.running);
        if page == Page::Now && (running || app.infos.iter().any(|i| i.lane == rdm_core::Lane::Later && app.queue_of(i.id) == Some(q))) {
            let (g, l) = if running { (ic::PAUSE, t.stop_list) } else { (ic::PLAY, t.start_list) };
            let w = if narrow { 40.0 } else { ui.btn_w(t.start_list, g).max(ui.btn_w(t.stop_list, g)) };
            x -= w;
            let b = R::new(x, r.y, w, r.h);
            ui.btn(Hit::QRun(q), b, if narrow { 0 } else { g }, if narrow { "" } else { l }, if running { Btn::Tonal } else { Btn::Primary });
            if narrow {
                ui.glyph_swap(key("qrg"), g, b, 15.0, if running { th.text } else { th.on_accent });
                ui.tip(Hit::QRun(q), b, l);
            }
            x -= 8.0;
        }
        add_box(ui, app, R::new(r.x, r.y, x - r.x, r.h));
    }
    ui.dead = was;
    if layer {
        ui.cv.pop_layer();
    }
}

pub fn sort_label(ui: &Ui, s: model::Sort) -> &'static str {
    match s {
        model::Sort::Newest => ui.tr.by_day,
        model::Sort::Type => ui.tr.by_type,
        model::Sort::Size => ui.tr.by_size,
        model::Sort::Name => ui.tr.by_name,
    }
}

/// "Paste a link". A link in the clipboard is offered inside the box, one click adds it.
fn add_box(ui: &mut Ui, app: &mut App, r: R) {
    let t = ui.tr;
    let id = FieldId::Add;
    let foc = app.focus == Some(id);
    let mut p = app.fptr;
    ui.field(id, r, FieldOpts { hint: t.paste_link, icon: ic::LINK, ..Default::default() }, &mut app.fields, foc, &mut p);
    if foc {
        app.fptr = p;
    }
    let text = app.fields.text(id);
    let go = !text.trim().is_empty();
    let clip = app.clip.clone().filter(|_| !go);
    let (label, h, on) = if go {
        (t.add_link.to_string(), Hit::AddGo, !model::parse_links(&text).is_empty())
    } else if let Some(c) = &clip {
        let n = if c.len() == 1 { model::name_from_url(&c[0]) } else { format!("{} {}", fmt::int(c.len() as i64, app.lang), t.links) };
        (n, Hit::AddClip, true)
    } else {
        (String::new(), Hit::AddClip, false)
    };
    let o = ui.a.fade(key("addo"), on, NORMAL, NORMAL);
    if on || o > 0.02 {
        let hint = ui.cv.measure(t.paste_link, 14.0, 400) + 60.0;
        let max = (r.w - if go { 90.0 } else { hint }).max(80.0);
        let s = ui.middle(&label, max - 52.0, 13.0, 600);
        let w = ui.btn_w(&s, ic::ADD).min(max);
        let off = if go { 34.0 } else { 0.0 };
        let b = R::new(r.r() - w - 5.0 - off + 10.0 * (1.0 - o), r.y + 5.0, w, r.h - 10.0);
        ui.btn_a(h, b, ic::ADD, &s, if go { Btn::Primary } else { Btn::Tonal }, o);
        if !on {
            ui.hits.retain(|x| x.1 != h);
        }
    }
}

/// The speed of the open queue together and the time of day when its last one is done; empty when nothing comes in.
fn queue_speed(app: &App) -> String {
    let mine: Vec<_> = app.infos.iter().filter(|i| !app.query().is_empty() || app.queue_of(i.id) == Some(app.tab())).cloned().collect();
    let (_, speed, _, _) = model::totals(&mine);
    if speed <= 0.0 {
        return String::new();
    }
    let s = fmt::speed(speed, app.lang);
    let left: Vec<Option<u64>> = mine.iter().filter(|i| i.lane == rdm_core::Lane::Now && matches!(i.status, Status::Running | Status::Queued)).map(|i| i.total.map(|t| t.saturating_sub(i.downloaded))).collect();
    if left.is_empty() || left.iter().any(|x| x.is_none()) {
        return s;
    }
    let secs = left.iter().flatten().sum::<u64>() as f64 / speed;
    if secs >= 86_400.0 {
        return s;
    }
    format!("{s}{}{} {}", fmt::sep(app.lang), app.t().all_done, fmt::time_of(app.unix() + secs as i64, app.lang))
}

/// The line over the finished ones of a queue: it folds them away and brings them back.
fn done_heading(ui: &mut Ui, app: &App, n: usize, r: R, unfold: f32, fade: f32) {
    let th = ui.th.clone();
    let b = R::new(r.x, r.y + 8.0, r.w, r.h - 8.0);
    let (hv, pr) = ui.hot(Hit::QDone);
    let c = th.text3.mix(th.text2, hv).fade(fade);
    let lw = ui.cv.measure(ui.tr.done_here, 13.0, 600);
    let back = R::new(b.x - 4.0, b.cy() - 14.0, lw + 68.0, 28.0);
    ui.cv.fill_round(back, 7.0, th.text.a(0.05 * hv + 0.04 * pr));
    let g = R::new(b.x, b.y, 16.0, b.h);
    let old = ui.cv.push_rotate(-90.0 * (1.0 - unfold), g.cx(), g.cy());
    ui.cv.glyph(ic::DOWN, g, 10.0, c);
    ui.cv.set_transform(old);
    ui.cv.text(ui.tr.done_here, R::new(b.x + 22.0, b.y, lw + 4.0, b.h), 13.0, 600, Align::Left, c);
    ui.swap(key("hdone"), &fmt::int(n as i64, app.lang), R::new(b.x + 22.0 + lw + 8.0, b.y, 40.0, b.h), 13.0, 400, Align::Left, c);
    // a thin line leads to the edge
    ui.cv.fill(R::new(back.r() + 8.0, b.cy(), (b.r() - back.r() - 8.0).max(0.0), ui.cv.hair()), th.line.fade(fade));
    ui.ring(Hit::QDone, back, 7.0);
    ui.hit(b, Hit::QDone);
}

fn heading(ui: &mut Ui, app: &App, page: Page, label: &str, ids: &[DownloadId], r: R, fade: f32) {
    let th = ui.th.clone();
    let base = R::new(r.x, r.y + 8.0, r.w, r.h - 8.0);
    let bad = page == Page::Now && label == ui.tr.attention;
    ui.cv.text(label, base, 13.0, 600, Align::Left, if bad { th.bad_text } else { th.text }.fade(fade));
    let lw = ui.cv.measure(label, 13.0, 600);
    let n = fmt::int(ids.len() as i64, app.lang);
    ui.swap(key(("hn", page, label)), &n, R::new(base.x + lw + 8.0, base.y, 60.0, base.h), 13.0, 400, Align::Left, th.text3.fade(fade));
    if page == Page::Now && label == ui.tr.downloading {
        let s = queue_speed(app);
        ui.cv.text_num(&s, base, 13.0, 400, Align::Right, th.text2.fade(fade));
    }
}

fn empty(ui: &mut Ui, app: &mut App, page: Page, r: R, searching: bool, first: bool) {
    let t = ui.tr;
    let th = ui.th.clone();
    let k = ui.a.appear(key(("empty", page, searching, first)), true, 0.35);
    let cy = r.y + (r.h * 0.42).min(200.0).max(60.0) + 10.0 * (1.0 - k);
    let (icon, text) = if searching {
        (Some(ic::SEARCH), t.no_match)
    } else {
        match page {
            Page::Now => (None, if first { t.paste_link } else { t.nothing_runs }),
            _ => (Some(ic::HISTORY), t.fin_empty),
        }
    };
    ui.cv.circle(r.cx(), cy - 34.0, 32.0 * (0.8 + 0.2 * k), th.tint.fade(k));
    // the arrow of the first screen drops in gently
    let ib = R::new(r.cx() - 30.0, cy - 64.0 - 8.0 * (1.0 - k), 60.0, 60.0);
    match icon {
        Some(g) => ui.cv.glyph(g, ib, 26.0, th.accent.fade(k)),
        None => marks::downloads(ui.cv, ib, 1.5, None, th.accent.fade(k)),
    }
    let mut y = cy + 12.0;
    ui.cv.text(text, R::new(r.x, y, r.w, 26.0), 16.0, 600, Align::Center, th.text.fade(k));
    y += 38.0;
    if searching {
        let w = ui.btn_w(t.clear_search, 0);
        ui.btn_a(Hit::ClearSearch, R::new(r.cx() - w / 2.0, y, w, 34.0), 0, t.clear_search, Btn::Tonal, k);
    } else if page == Page::Now && app.prefs.browser_seen == 0 {
        let w = ui.btn_w(t.connect_browser, ic::GLOBE);
        ui.btn_a(Hit::ConnectBrowser, R::new(r.cx() - w / 2.0, y, w, 34.0), ic::GLOBE, t.connect_browser, Btn::Tonal, k);
    }
}

// ------------------------------------------------------------------------------------------------ a row

/// What works stands in a raised card, what waits is a plain row.
pub fn card_like(s: RowState) -> bool {
    matches!(s, RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Verifying)
}

pub fn row_h(s: RowState) -> f32 {
    if card_like(s) { 74.0 } else { 54.0 }
}

pub fn tile(ui: &mut Ui, id: u64, r: R, cat: &str, st: RowState, alpha: f32) {
    let th = ui.th.clone();
    let bad = ui.a.fade(key(("tb", id)), matches!(st, RowState::Failed | RowState::Missing), NORMAL, NORMAL);
    let live = ui.a.fade(key(("tl", id)), card_like(st) || st == RowState::Done, NORMAL, NORMAL);
    ui.cv.fill_round(r, 9.0, th.tint.mix(th.bad_bg, bad).fade(alpha));
    ui.cv.glyph(ic::kind(cat), r, r.h * 0.47, th.text2.mix(th.accent, live).mix(th.bad_text, bad).fade(alpha));
}

#[allow(clippy::too_many_arguments)]
fn row(ui: &mut Ui, app: &mut App, page: Page, i: &DownloadInfo, st: RowState, r: R, base: f32, line: Option<usize>, lift: f32) {
    let th = ui.th.clone();
    let id = i.id;
    let fade = ui.a.appear(key(("ra", page, id)), true, SLOW);
    if fade < 0.99 {
        ui.cv.push_opacity(fade);
    }
    let h = Hit::Row(id);
    ui.hit(R::new(r.x, r.y, r.w, r.h.min(base)), h);
    let (hv, pr) = ui.hot(h);
    let hv2 = ui.a.fade(key(("rhv", id)), !ui.dead && matches!(ui.inp.hover, Some(Hit::Row(x) | Hit::RowMain(x) | Hit::RowFolder(x)) if x == id), FAST, NORMAL);
    let sel = ui.a.fade(key(("rsel", id)), app.sel.contains(&id), NORMAL, NORMAL);
    let open = ui.a.fade(key(("rop", id)), app.open == Some(id), NORMAL, NORMAL);
    let raised = ui.a.fade(key(("rca", id)), card_like(st), SLOW, SLOW).max(open).max(lift);
    let _ = hv;
    // surface
    if raised > 0.01 {
        ui.cv.shadow(r, 12.0, 1.0 + 6.0 * lift, 5.0 + 12.0 * lift, (if th.dark { 0.24 } else { 0.07 }) * raised + 0.14 * lift);
        ui.cv.fill_round(r, 12.0, th.card.mix(th.card_hi, hv2).fade(raised));
        ui.cv.stroke_round(r, 12.0, th.line.mix(th.line2, hv2 * 0.5).fade(raised), ui.cv.hair().max(0.8));
    }
    ui.cv.fill_round(r, 12.0, th.row_hi.fade(hv2 * (1.0 - raised)));
    ui.cv.fill_round(r, 12.0, th.text.a(0.055 * pr));
    if sel > 0.01 {
        ui.cv.fill_round(r, 12.0, th.row_sel.fade(sel * if app.sel.len() > 1 { 1.0 } else { 1.0 - 0.75 * open }));
    }
    ui.ring(h, r, 12.0);

    let big = base > 60.0;
    let ts = if big { 40.0 } else { 34.0 };
    let tr_ = R::new(r.x + 12.0 + (40.0 - ts) / 2.0, r.y + (base - ts) / 2.0, ts, ts);
    // under its queue a finished one keeps no colour
    let quiet = page == Page::Now && st == RowState::Done;
    tile(ui, id.0, tr_, &i.category, if quiet { RowState::Waiting } else { st }, 1.0);
    let x0 = r.x + 66.0;

    // the one right action, always at the right edge
    let mut x1 = r.r() - 12.0;
    let busy = st == RowState::Verifying;
    if let Some(a) = App::main_act(i) {
        let (g, label, _) = app.act_look(a);
        let bh = Hit::RowMain(id);
        if matches!(st, RowState::Failed | RowState::Missing) {
            let w = ui.btn_w(label, g);
            x1 -= w;
            ui.btn(bh, R::new(x1, r.y + (base - 34.0) / 2.0, w, 34.0), g, label, Btn::Tonal);
        } else {
            x1 -= 38.0;
            let b = R::new(x1, r.y + (base - 38.0) / 2.0, 38.0, 38.0);
            let c = if st == RowState::Paused || st == RowState::Done && !quiet { th.accent } else { th.text2 };
            ui.icon_btn(bh, b, g, 16.0, c, label);
        }
    } else if busy {
        x1 -= 38.0;
        ui.spinner(x1 + 19.0, r.y + base / 2.0, 8.0, th.accent, 2.2);
    }
    x1 -= 14.0;
    if st == RowState::Done {
        // the folder comes with the pointer
        let o = ui.a.fade(key(("rfo", id)), hv2 > 0.05 || app.sel == [id], NORMAL, NORMAL);
        if o > 0.02 {
            let b = R::new(x1 - 28.0, r.y + (base - 38.0) / 2.0, 38.0, 38.0);
            ui.icon_btn(Hit::RowFolder(id), b, ic::FOLDER_OPEN, 16.0, th.text2.fade(o), ui.tr.folder_show);
        }
        x1 -= 36.0;
    }

    let name = model::display_name(i);
    let marks = app.matches(i).unwrap_or_default();
    let s2 = 12.5;
    if big {
        let parts = model::parts(i);
        let p = i.progress().filter(|_| i.total.is_some());
        let pg = ui.a.glide(key(("pct", id)), p.unwrap_or(0.0) as f32);
        let pct = if st == RowState::Verifying { String::new() } else { p.map(|_| fmt::percent(pg as f64, app.lang)).unwrap_or_default() };
        let pw = if pct.is_empty() { 0.0 } else { 54.0 };
        ui.name(&name, R::new(x0, r.y + 10.0, x1 - x0 - pw, 22.0), 14.0, 600, th.text, &marks, th.accent);
        ui.cv.text_num(&pct, R::new(x1 - pw, r.y + 10.0, pw, 22.0), 14.0, 600, Align::Right, th.text);
        bar(ui, id.0, R::new(x0, r.y + 38.0, x1 - x0, 6.0), &parts, st);
        let by = R::new(x0, r.y + 49.0, x1 - x0, 18.0);
        let (left, right) = big_texts(i, st, app);
        let c = if st == RowState::Retrying { th.warn_text } else { th.text2 };
        if st == RowState::Running {
            ui.cv.text_num(&left, by, s2, 400, Align::Left, c);
            ui.cv.text_num(&right, by, s2, 400, Align::Right, th.text2);
        } else {
            ui.swap(key(("rs", id)), &left, by, s2, 400, Align::Left, c);
        }
    } else {
        // paused ones keep a short still bar
        let mut xr = x1;
        if st == RowState::Paused
            && let Some(p) = i.progress().filter(|_| i.downloaded > 0)
            && r.w > 520.0
        {
            let b = R::new(x1 - 110.0, r.y + base / 2.0 - 2.5, 110.0, 5.0);
            ui.cv.fill_round(b, 2.5, th.track);
            let w = ui.a.glide(key(("pct", id)), p as f32) * b.w;
            ui.cv.fill_round(R::new(b.x, b.y, w.max(5.0), b.h), 2.5, th.still);
            xr = b.x - 18.0;
        }
        // a finished one: how fast it was and how long it took, in two columns; a narrow row says it in its line
        let speed = i.average_speed().filter(|_| st == RowState::Done && x1 - x0 > 380.0);
        if let Some(v) = speed {
            const W: f32 = 118.0;
            let took = fmt::took(i.active_ms.div_ceil(1000), app.lang);
            for (n, value, label) in [(2.0, fmt::speed(v, app.lang), ui.tr.average), (1.0, took, ui.tr.took)] {
                let c = R::new(x1 - W * n, r.y + 7.0, W - 10.0, 21.0);
                ui.cv.text_num(&value, c, 13.5, 600, Align::Right, th.text);
                ui.cv.text(label, R { y: r.y + 28.0, h: 18.0, ..c }, 12.0, 400, Align::Right, th.text2);
            }
            xr = x1 - W * 2.0 - 8.0;
        }
        ui.name(&name, R::new(x0, r.y + 7.0, xr - x0, 21.0), 14.0, 500, if st == RowState::Missing { th.text2 } else { th.text }, &marks, th.accent);
        let mut s = match speed {
            Some(_) => app.still(&DownloadInfo { active_ms: 0, ..i.clone() }, st, line),
            None => app.still(i, st, line),
        };
        if i.source.kind == rdm_core::SourceKind::Agent && !model::finished(st) {
            // the name keeps its own direction inside a Persian line
            s = format!("{s}{}{} \u{2068}{}\u{2069}", fmt::sep(app.lang), ui.tr.src_agent, i.source.by.as_deref().unwrap_or("AI"));
        }
        let c = if st == RowState::Failed { th.bad_text } else { th.text3 };
        let sr = R::new(x0, r.y + 28.0, xr - x0, 18.0);
        ui.swap(key(("rs", id)), &s, sr, s2, 400, Align::Left, c);
    }
    if r.h > base + 2.0 {
        ui.cv.push_opacity(((r.h - base) / 120.0).clamp(0.0, 1.0));
        let old = ui.hit_clip;
        let vis = R::new(r.x, r.y + base, r.w, r.h - base);
        ui.hit_clip = match old {
            Some(c) => {
                let (y0, y1) = (vis.y.max(c.y), vis.b().min(c.b()));
                Some(R::new(vis.x, y0, vis.w, (y1 - y0).max(0.0)))
            }
            None => Some(vis),
        };
        ui.cv.clip(vis);
        details(ui, app, i, st, R::new(r.x, r.y + base, r.w, r.h - base));
        ui.cv.unclip();
        ui.hit_clip = old;
        ui.cv.pop_layer();
    }
    if fade < 0.99 {
        ui.cv.pop_layer();
    }
}

/// The line under the bar: left and right part.
fn big_texts(i: &DownloadInfo, st: RowState, app: &App) -> (String, String) {
    let l = app.lang;
    let t = app.t();
    let sep = fmt::sep(l);
    match st {
        RowState::Running => {
            let size = match i.total {
                Some(total) => fmt::size_of(i.downloaded, total, l),
                None => fmt::size(i.downloaded, l),
            };
            let mut s = format!("{size}{sep}{}", fmt::speed(i.speed, l));
            if i.speed_limit > 0 {
                s = format!("{s}{sep}{} {}", t.limit_word, fmt::speed(i.speed_limit as f64, l));
            }
            if i.source.kind == rdm_core::SourceKind::Agent {
                s = format!("{s}{sep}{} {}", t.src_agent, i.source.by.as_deref().unwrap_or("AI"));
            }
            (s, i.eta.filter(|_| i.total.is_some()).map(|e| fmt::eta(e, l)).unwrap_or_default())
        }
        _ => (app.still(i, st, None), String::new()),
    }
}

/// The progress bar: filled to the percentage, with a fine notch where one part of the file ends and the next begins.
/// How far each part is shows when the row is open.
pub fn bar(ui: &mut Ui, id: u64, r: R, parts: &[Part], st: RowState) {
    let th = ui.th.clone();
    let rad = r.h / 2.0;
    ui.cv.fill_round(r, rad, th.track);
    let still = ui.a.fade(key(("bst", id)), !card_like(st), SLOW, SLOW);
    let bad = ui.a.fade(key(("bbd", id)), st == RowState::Failed, SLOW, SLOW);
    let c = th.fill.mix(th.still, still).mix(th.bad, bad);
    if st == RowState::Connecting || (st == RowState::Running && parts.len() == 1 && parts[0].level == 0.0 && parts[0].active) {
        // no size or no answer yet: a light band runs through
        let p = ui.a.phase(1.5);
        ui.cv.push_clip_round(r, rad);
        let w = r.w * 0.28;
        let x = r.x - w + (r.w + w) * anim::ease(Ease::InOut, p);
        ui.cv.fill_round_grad(R::new(x, r.y, w, r.h), rad, (x, 0.0), (x + w, 0.0), &[(0.0, c.a(0.0)), (0.5, c), (1.0, c.a(0.0))]);
        ui.cv.pop_layer();
        return;
    }
    let done: f32 = parts.iter().map(|p| (p.x1 - p.x0) * p.level).sum();
    let level = ui.a.glide(key(("lvall", id)), done).clamp(0.0, 1.0);
    let x1 = r.x + (r.w * level).max(if level > 0.0 { r.h } else { 0.0 });
    ui.cv.fill_round(R::new(r.x, r.y, x1 - r.x, r.h), rad, c);
    let tip = ui.a.fade(key(("tipall", id)), st == RowState::Running && parts.iter().any(|p| p.active), NORMAL, NORMAL);
    if level > 0.0 && level < 0.999 {
        ui.cv.fill_round(R::new((x1 - 8.0).max(r.x), r.y, (x1 - r.x).min(8.0), r.h), rad, th.tip.fade(tip));
    }
    if card_like(st) {
        for p in parts.iter().skip(1) {
            let o = ui.a.appear(key(("notch", id, p.key)), true, SLOW);
            ui.cv.fill(R::new(ui.cv.px(r.x + p.x0 * r.w), r.y, 1.5, r.h), th.card.fade(o));
        }
    }
    if st == RowState::Verifying {
        let p = ui.a.phase(1.5);
        ui.cv.push_clip_round(r, rad);
        let w = r.w * 0.2;
        let x = r.x - w + (r.w + w) * p;
        ui.cv.fill_round_grad(R::new(x, r.y, w, r.h), 0.0, (x, 0.0), (x + w, 0.0), &[(0.0, th.tip.a(0.0)), (0.5, th.tip.a(0.75)), (1.0, th.tip.a(0.0))]);
        ui.cv.pop_layer();
    }
}

// ------------------------------------------------------------------------------------------------ an opened row

const FORM_ROW: f32 = 42.0;

/// Which lines the opened row has.
fn has_parts(i: &DownloadInfo, st: RowState) -> bool {
    i.total.is_some() && !model::finished(st) && (i.downloaded > 0 || st == RowState::Running) && st != RowState::Verifying
}

fn two_cols(w: f32) -> bool {
    w >= 780.0
}

fn acts_of(app: &App, i: &DownloadInfo) -> Vec<Act> {
    // what has a box above is not offered again as a button
    app.acts(&[i.id]).into_iter().filter(|a| !matches!(a, Act::Rename | Act::NewLink | Act::Checksum | Act::Limit | Act::Copy) && Some(*a) != App::main_act(i)).collect()
}

fn flow(ui: &Ui, app: &App, i: &DownloadInfo, w: f32) -> (Vec<(Act, R)>, f32) {
    let mut v = vec![];
    let (mut x, mut y) = (0.0, 0.0);
    for a in acts_of(app, i) {
        let (g, l, _) = app.act_look(a);
        let bw = ui.btn_w(l, g);
        if x + bw > w && x > 0.0 {
            x = 0.0;
            y += 38.0;
        }
        v.push((a, R::new(x, y, bw, 34.0)));
        x += bw + 4.0;
    }
    (v, y + 34.0)
}

fn details_h(ui: &mut Ui, i: &DownloadInfo, st: RowState, w: f32) -> f32 {
    let lines = if two_cols(w) { 3.0 } else { if model::finished(st) { 5.0 } else { 6.0 } };
    let k = ui.a.last_flow;
    (if has_parts(i, st) { 38.0 } else { 0.0 }) + lines * FORM_ROW + 12.0 + k.max(34.0) + 14.0
}

fn details(ui: &mut Ui, app: &mut App, i: &DownloadInfo, st: RowState, r: R) {
    let th = ui.th.clone();
    let t = ui.tr;
    let live = app.open == Some(i.id);
    let was = ui.dead;
    ui.dead |= !live;
    ui.hit(r, Hit::DetBody);
    let x = r.x + 16.0;
    let w = r.w - 32.0;
    let mut y = r.y + 2.0;
    if has_parts(i, st) {
        let parts = model::parts(i);
        let n = i.segments.iter().filter(|s| s.active).count();
        let label = if st == RowState::Running && i.connections > 0 { format!("{} {} {}", fmt::int(n as i64, app.lang), t.of, fmt::int(i.connections as i64, app.lang)) } else { fmt::int(i.connections as i64, app.lang) };
        ui.cv.text(t.connections, R::new(x, y, LABEL_W, 30.0), 13.0, 400, Align::Left, th.text2);
        let lw = 70.0;
        parts_strip(ui, i.id.0, R::new(x + LABEL_W, y + 7.0, w - LABEL_W - lw, 16.0), &parts, st);
        ui.cv.text_num(&label, R::new(x + w - lw, y, lw, 30.0), 13.0, 400, Align::Right, th.text2);
        y += 38.0;
    }
    let two = two_cols(r.w);
    let cw = if two { (w - 28.0) / 2.0 } else { w };
    let cell = |k: usize| -> R {
        if two { R::new(x + (k % 2) as f32 * (cw + 28.0), y + (k / 2) as f32 * FORM_ROW, cw, FORM_ROW - 8.0) } else { R::new(x, y + k as f32 * FORM_ROW, cw, FORM_ROW - 8.0) }
    };
    let lab = |ui: &Ui, r: R, s: &str| ui.cv.text(s, R::new(r.x, r.y, LABEL_W - 8.0, r.h), 13.0, 400, Align::Left, th.text2);
    let inner = |r: R| R::new(r.x + LABEL_W, r.y, r.w - LABEL_W, r.h);
    let mut k = 0;

    // name
    let c = cell(k);
    k += 1;
    lab(ui, c, t.name);
    if app.acts(&[i.id]).contains(&Act::Rename) {
        field(ui, app, FieldId::DetName, inner(c), FieldOpts { size: 13.5, ..Default::default() });
    } else {
        let n = model::display_name(i);
        ui.name(&n, inner(c), 13.5, 400, th.text, &[], th.text);
    }
    // limit, or for finished ones the size
    let c = cell(k);
    k += 1;
    if model::finished(st) {
        lab(ui, c, t.size);
        let s = i.total.map(|x| fmt::size(x, app.lang)).unwrap_or_else(|| fmt::size(i.downloaded, app.lang));
        ui.cv.text(&s, inner(c), 13.5, 400, Align::Left, th.text);
    } else {
        lab(ui, c, t.limit);
        let s = app.limit_text(i.speed_limit);
        let open = app.popup.as_ref().is_some_and(|p| p.owner == Hit::Det(Act::Limit) && p.leave.is_none());
        let b = inner(c);
        let dw = ui.drop_w(&s, 0).max(150.0).min(b.w);
        ui.drop(Hit::Det(Act::Limit), R::new(b.x, b.y, dw, b.h), 0, &s, open);
    }
    // link: copy, and "use" as soon as it was changed
    let c = cell(k);
    k += 1;
    lab(ui, c, t.link);
    let b = inner(c);
    let typed = app.fields.text(FieldId::DetLink);
    let changed = live && !typed.trim().is_empty() && typed.trim() != i.url;
    let o = ui.a.fade(key(("uselink", i.id)), changed, NORMAL, NORMAL);
    let uw = ui.btn_w(t.use_link, 0);
    let bw = 36.0 + (uw - 30.0) * o;
    field(ui, app, FieldId::DetLink, R::new(b.x, b.y, b.w - bw, b.h), FieldOpts { size: 13.5, ..Default::default() });
    if o > 0.5 {
        ui.btn_a(Hit::DetSaveLink, R::new(b.r() - bw + 6.0, b.y, bw - 6.0, b.h), 0, t.use_link, Btn::Primary, (o - 0.5) * 2.0);
    } else {
        ui.icon_btn(Hit::Det(Act::Copy), R::new(b.r() - 32.0, b.y + 1.0, 32.0, 32.0), ic::COPY, 14.0, th.text2.fade(1.0 - 2.0 * o), t.copy_link);
    }
    // folder
    let c = cell(k);
    k += 1;
    lab(ui, c, t.folder);
    let b = inner(c);
    let can_move = app.acts(&[i.id]).contains(&Act::Rename);
    let dir = i
        .path
        .as_ref()
        .and_then(|p| p.parent())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| app.settings.download_dir.display().to_string());
    let tw = if can_move { (b.w - 36.0).max(0.0) } else { b.w };
    let d = ui.middle(&dir, tw, 13.5, 400);
    ui.cv.text_ltr(&d, R::new(b.x, b.y, tw, b.h), 13.5, 400, Align::Left, th.text);
    if can_move {
        ui.icon_btn(Hit::DetMoveFolder, R::new(b.r() - 32.0, b.y + 1.0, 32.0, 32.0), ic::FOLDER, 14.0, th.text2, t.choose_folder);
    }
    // checksum: type it, then check
    let c = cell(k);
    k += 1;
    lab(ui, c, t.checksum);
    let b = inner(c);
    let sum = app.fields.text(FieldId::DetSum);
    let vw = ui.btn_w(t.verify, 0);
    let fresh = i.checksum.as_ref().is_none_or(|x| x.hex != sum.trim());
    let vo = ui.a.fade(key(("vbtn", i.id)), live && !sum.trim().is_empty() && (fresh || i.checksum_ok.is_none()), NORMAL, NORMAL);
    let ok = i.checksum_ok.filter(|_| !fresh);
    let oo = ui.a.fade(key(("vok", i.id)), ok.is_some(), NORMAL, NORMAL);
    let rest = ((vw + 6.0) * vo).max(28.0 * oo);
    field(ui, app, FieldId::DetSum, R::new(b.x, b.y, b.w - rest, b.h), FieldOpts { size: 13.5, hint: "SHA-256, SHA-1, MD5", ..Default::default() });
    if vo > 0.05 {
        ui.btn_a(Hit::Det(Act::Checksum), R::new(b.r() - vw, b.y, vw, b.h), 0, t.verify, Btn::Tonal, vo);
    }
    if oo > 0.02 && vo < 0.5 {
        let good = ok != Some(false);
        let ir = R::new(b.r() - 24.0, b.y, 24.0, b.h);
        ui.cv.glyph(if good { ic::CHECK } else { ic::WARN }, ir, 15.0, if good { th.good } else { th.bad }.fade(oo));
        if ir.shift(ui.shift.0, 0.0).has(ui.inp.mouse.0, ui.inp.mouse.1) && !ui.dead {
            ui.tip = Some((ir, if good { t.checksum_ok } else { t.checksum_bad }.to_string()));
        }
    }
    // who and when
    let c = cell(k);
    k += 1;
    lab(ui, c, t.added);
    let who = match i.source.kind {
        rdm_core::SourceKind::User => t.src_user.to_string(),
        rdm_core::SourceKind::Browser => t.src_browser.to_string(),
        rdm_core::SourceKind::Cli => t.src_cli.to_string(),
        rdm_core::SourceKind::Agent => format!("{} {}", t.src_agent, i.source.by.as_deref().unwrap_or("AI")),
    };
    let s = format!("{}{}{who}", fmt::when(i.added_at, app.lang), fmt::sep(app.lang));
    ui.cv.text(&s, inner(c), 13.5, 400, Align::Left, th.text);
    y += if two { k.div_ceil(2) } else { k } as f32 * FORM_ROW + 4.0;

    ui.cv.fill(R::new(x, y, w, ui.cv.hair()), th.line);
    y += 8.0;
    let (v, h) = flow(ui, app, i, w + 12.0);
    if live && (ui.a.last_flow - h).abs() > 0.5 {
        ui.a.last_flow = h;
        ui.a.keep();
    }
    for (a, b) in v {
        let (g, l, _) = app.act_look(a);
        let kind = if matches!(a, Act::Remove | Act::RemoveFile) { Btn::Danger } else { Btn::Plain };
        ui.btn(Hit::Det(a), b.shift(x - 10.0, y), g, l, kind);
    }
    let _ = kind_index;
    ui.dead = was;
}

/// The parts of the file, large: one box per connection's part.
fn parts_strip(ui: &mut Ui, id: u64, r: R, parts: &[Part], st: RowState) {
    let th = ui.th.clone();
    let still = ui.a.fade(key(("bst", id)), !card_like(st), SLOW, SLOW);
    let c = th.fill.mix(th.still, still);
    for (k, p) in parts.iter().enumerate() {
        let level = ui.a.glide(key(("lv", id, p.key)), p.level).clamp(0.0, 1.0);
        let gap = if k > 0 { 3.0 } else { 0.0 };
        let b = R::new(r.x + p.x0 * r.w + gap, r.y, (p.x1 - p.x0) * r.w - gap, r.h);
        if b.w < 0.5 {
            continue;
        }
        let rad = 4.0f32.min(b.w / 2.0);
        ui.cv.fill_round(b, rad, th.track);
        ui.cv.fill_round(R::new(b.x, b.y, (b.w * level).max(if level > 0.0 { 2.0 } else { 0.0 }), b.h), rad, c);
        let on = ui.a.fade(key(("tip", id, p.key)), p.active && st == RowState::Running, NORMAL, NORMAL);
        if on > 0.02 && level < 0.999 {
            ui.cv.fill_round(R::new((b.x + b.w * level - 2.5).max(b.x), b.y, 2.5, b.h), 1.2, th.tip.fade(on));
        }
    }
}

/// A field with the app's focus state.
pub fn field(ui: &mut Ui, app: &mut App, id: FieldId, r: R, o: FieldOpts) {
    let foc = app.focus == Some(id);
    let mut p = app.fptr;
    ui.field(id, r, o, &mut app.fields, foc, &mut p);
    if foc {
        app.fptr = p;
    }
}

// ------------------------------------------------------------------------------------------------ the alarm clock

const TABS_H: f32 = 38.0;

/// The outline of a tab that grows out of the page below it: round shoulders, and feet that flow into the page.
fn tab_shape(r: R) -> Vec<(f32, f32)> {
    const TOP: f32 = 10.0;
    const FOOT: f32 = 9.0;
    let mut v = vec![];
    // a quarter circle around (cx, cy) from angle a, clockwise when `turn` is positive
    let mut arc = |cx: f32, cy: f32, rad: f32, a: f32, turn: f32| {
        for k in 0..=10 {
            let t = (a + turn * k as f32 / 10.0) * std::f32::consts::FRAC_PI_2;
            v.push((cx + rad * t.cos(), cy + rad * t.sin()));
        }
    };
    arc(r.x - FOOT, r.b() - FOOT, FOOT, 1.0, -1.0);
    arc(r.x + TOP, r.y + TOP, TOP, 2.0, 1.0);
    arc(r.r() - TOP, r.y + TOP, TOP, 3.0, 1.0);
    arc(r.r() + FOOT, r.b() - FOOT, FOOT, 2.0, -1.0);
    v
}

/// The queues as tabs on the page `body`; a new one behind them. The open tab is one surface with the page.
fn tabs(ui: &mut Ui, app: &mut App, body: R, h: f32) {
    let th = ui.th.clone();
    let t = ui.tr;
    let cur = app.tab();
    let hair = ui.cv.hair().max(0.8);
    let page = ui.th.bg.mix(ui.th.field, 0.5);
    ui.cv.clip(R::new(body.x, body.y - h, body.w, h + 1.5));
    ui.cv.push_opacity((h / TABS_H * 1.4 - 0.4).clamp(0.0, 1.0));
    let r = R::new(body.x + PANEL_R + 8.0, body.y - TABS_H + 4.0, body.w - PANEL_R * 2.0 - 16.0, TABS_H - 4.0);

    const PAD: f32 = 14.0;
    const GEAR: f32 = 26.0;
    // the main queue stays, the others can be closed
    let closes = |id: rdm_core::QueueId| id == cur && id != rdm_core::DEFAULT_QUEUE;
    let list: Vec<(rdm_core::QueueId, String, String, bool)> = app
        .queues
        .iter()
        .map(|q| {
            let id = q.queue.id;
            let mine: Vec<Status> = app.infos.iter().filter(|i| app.queue_of(i.id) == Some(id)).map(|i| i.status).collect();
            (id, app.queue_label(id), fmt::int(mine.len() as i64, app.lang), q.running || mine.contains(&Status::Running))
        })
        .collect();
    let widths: Vec<(f32, f32, f32)> = list
        .iter()
        .map(|(id, name, n, run)| {
            let nw = ui.cv.measure(name, 13.5, 600).min(170.0) + 1.0;
            let cw = ui.cv.measure(n, 12.5, 500) + 1.0;
            let w = PAD * 2.0 + nw + 7.0 + cw + if *run { 14.0 } else { 0.0 } + if closes(*id) { GEAR - 6.0 } else { 0.0 };
            (nw, cw, ui.a.spring(key(("tabw", id)), w, Spring::Snappy))
        })
        .collect();
    let all: f32 = widths.iter().map(|w| w.2).sum();
    let room = (r.w - 40.0).max(60.0).min(all);
    app.tab_max = (all - room).max(0.0);
    if std::mem::take(&mut app.show_tab) {
        let mut x = 0.0;
        for (k, l) in list.iter().enumerate() {
            if l.0 == cur {
                app.tab_x = app.tab_x.min(x).max(x + widths[k].2 + GEAR - room);
            }
            x += widths[k].2;
        }
    }
    app.tab_x = app.tab_x.clamp(0.0, app.tab_max);
    let off = ui.a.spring(key("tabx"), app.tab_x, Spring::Snappy);
    let strip = R::new(r.x - 9.0, r.y - 2.0, room + 18.0, r.h + 4.0);
    ui.cv.clip(strip);
    let old_clip = ui.hit_clip;
    ui.hit_clip = Some(strip);
    // the open tab glides to its place
    let mut x = 0.0;
    for (k, l) in list.iter().enumerate() {
        if l.0 == cur {
            let mx = ui.a.spring(key("tabmx"), x, Spring::Snappy) + r.x - off;
            let mw = ui.a.spring(key("tabmw"), widths[k].2, Spring::Snappy);
            let shape = tab_shape(R::new(mx, r.y, mw, r.h + hair));
            ui.cv.fill_poly(&shape, page);
            ui.cv.polyline(&shape, 1.0, th.line, hair);
        }
        x += widths[k].2;
    }
    let mut x = r.x - off;
    let at = list.iter().position(|l| l.0 == cur).unwrap_or(0);
    for (k, (id, name, n, run)) in list.iter().enumerate() {
        let (nw, cw, w) = widths[k];
        let b = R::new(x, r.y, w, r.h);
        let h = Hit::QTab(*id);
        let (hv, pr) = ui.hot(h);
        let on = ui.a.fade(key(("tabon", id)), *id == cur, NORMAL, NORMAL);
        let drop = ui.a.fade(key(("tabdrop", id)), app.drop_tab == Some(*id), NORMAL, NORMAL);
        let inner = R::new(b.x + 3.0, b.y + 4.0, b.w - 6.0, b.h - 8.0);
        ui.cv.fill_round(inner, 7.0, th.text.a((0.07 * hv + 0.05 * pr) * (1.0 - on)));
        ui.cv.fill_round(inner, 7.0, th.accent.a(0.18 * drop));
        ui.cv.stroke_round(inner, 7.0, th.accent.fade(drop), 1.6);
        // a thin line between two closed tabs
        if k + 1 < list.len() && k != at && k + 1 != at {
            ui.cv.fill(R::new(b.r() - hair / 2.0, b.y + 10.0, hair, b.h - 20.0), th.line2);
        }
        let mut cx = b.x + PAD;
        if *run {
            ui.cv.circle(cx + 3.5, b.cy() + 0.5, 3.5, th.accent);
            cx += 14.0;
        }
        ui.name(name, R::new(cx, b.y, nw, b.h), 13.5, if on > 0.5 { 600 } else { 400 }, th.text2.mix(th.text, on.max(hv)), &[], th.text);
        ui.swap(key(("tabn", id)), n, R::new(cx + nw + 7.0, b.y, cw, b.h), 12.5, 500, Align::Left, th.text3.mix(th.text2, on));
        ui.ring(h, inner, 7.0);
        ui.hit(b, h);
        if closes(*id) {
            let g = R::new(b.r() - GEAR - 3.0, b.cy() - GEAR / 2.0, GEAR, GEAR);
            ui.cv.push_opacity(on);
            ui.icon_btn(Hit::QClose(cur), g, ic::X, 9.5, th.text2, t.delete_queue);
            ui.cv.pop_layer();
        }
        x += w;
    }
    ui.hit_clip = old_clip;
    ui.cv.unclip();
    ui.icon_btn(Hit::QNew, R::new(r.x + room + 8.0, r.cy() - 15.0, 30.0, 30.0), ic::ADD, 11.5, th.text2, t.new_queue);
    // one list has no heading for it: the speed of this queue stands at the end of the tabs
    if !app.prefs.sections {
        let s = queue_speed(app);
        let x = r.x + room + 46.0;
        let fits = ui.cv.measure(&s, 13.0, 400) + 8.0 < r.r() - x;
        let o = ui.a.fade(key("qspeed"), !s.is_empty() && fits, NORMAL, NORMAL);
        if o > 0.01 && fits {
            ui.cv.text_num(&s, R::new(x, r.y, r.r() - x, r.h), 13.0, 400, Align::Right, th.text2.fade(o));
        }
    }
    ui.cv.pop_layer();
    ui.cv.unclip();
}

/// Height of a queue's settings; the plan takes its lines only when it is on.
pub fn queue_panel_h(q: &rdm_core::Queue) -> f32 {
    let lines = 5.0 + if q.schedule.enabled { 3.0 } else { 0.0 };
    lines * 42.0 + 20.0
}

pub fn queue_panel(ui: &mut Ui, app: &mut App, q: &rdm_core::Queue, r: R) {
    let th = ui.th.clone();
    let t = ui.tr;
    let s = &q.schedule;
    const L: f32 = 42.0;
    let x = r.x + 18.0;
    let xr = r.r() - 16.0;
    let mut y = r.y + 10.0;
    let mut line = || {
        y += L;
        R::new(x, y - L, xr - x, L)
    };
    let label = |ui: &Ui, l: R, s: &str| ui.cv.text(s, l, 13.0, 400, Align::Left, th.text2);

    let l = line();
    label(ui, l, t.queue_name);
    field(ui, app, FieldId::QueueName, R::new(xr - 230.0, l.y + 4.0, 230.0, 34.0), FieldOpts { size: 13.5, ..Default::default() });
    let l = line();
    label(ui, l, t.queue_max);
    let n = if q.id == rdm_core::DEFAULT_QUEUE { app.settings.max_concurrent as i64 } else { q.max_active as i64 };
    ui.stepper(Hit::QMax(-1), Hit::QMax(1), R::new(xr - 124.0, l.y + 4.0, 124.0, 34.0), &fmt::int(n, app.lang));
    let l = line();
    label(ui, l, t.limit);
    field(ui, app, FieldId::QueueLimit, R::new(xr - 160.0, l.y + 4.0, 160.0, 34.0), FieldOpts { hint: t.no_limit, suffix: "MB/s", size: 13.5, ..Default::default() });

    // the plan
    let l = line();
    label(ui, l, t.schedule);
    ui.switch(Hit::SchedOn, R::new(xr - 48.0, l.y + 3.0, 48.0, 36.0), s.enabled);
    if s.enabled {
        let o = ui.a.appear(key(("qplan", q.id)), true, 0.25);
        ui.cv.push_opacity(o);
        let l = line();
        let endless = s.stop_minute.is_none();
        let mut cx = digits(ui, app, 0, x - 6.0, l.y + 3.0, 36.0, 19.0, th.text);
        ui.cv.fill_round(R::new(cx + 8.0, l.cy() - 1.0, 12.0, 2.0), 1.0, th.text3);
        cx += 28.0;
        let eo = ui.a.fade(key("endless"), endless, NORMAL, NORMAL);
        ui.cv.push_opacity(1.0 - 0.7 * eo);
        let was = ui.dead;
        ui.dead |= endless;
        digits(ui, app, 2, cx, l.y + 3.0, 36.0, 19.0, th.text);
        ui.dead = was;
        ui.cv.pop_layer();
        let l = line();
        let cr = R::new(x, l.y + 8.0, ui.cv.measure(t.until_empty, 13.0, 400) + 30.0, 24.0);
        ui.check(Hit::SchedEndless, cr, endless);
        ui.cv.text(t.until_empty, R::new(cr.x + 28.0, cr.y, cr.w, cr.h), 13.0, 400, Align::Left, th.text2);
        let l = line();
        let d = 30.0;
        let step = d + ((l.w - 7.0 * d) / 6.0).min(14.0);
        for k in 0..7u8 {
            let day = rdm_core::Weekday::ALL[k as usize];
            let sel = s.days.is_empty() || s.days.contains(&day);
            let b = R::new(x + step * k as f32, l.y + 5.0, d, d);
            let h = Hit::SchedDay(k);
            let (hv, pr) = ui.hot(h);
            let so = ui.a.fade(key(("dayo", k)), sel, NORMAL, NORMAL);
            let bb = b.scale(1.0 - 0.07 * pr);
            ui.cv.fill_round(bb, d / 2.0, th.track.a(0.55).mix(th.accent, so));
            ui.cv.fill_round(bb, d / 2.0, th.text.a(0.10 * hv));
            ui.cv.text(t.week[k as usize], b, 12.0, 600, Align::Center, th.text2.mix(th.on_accent, so));
            ui.tip(h, b, t.week_long[k as usize]);
            ui.ring(h, b, d / 2.0);
            ui.hit(b, h);
        }
        ui.cv.pop_layer();
    } else {
        ui.a.forget(key(("qplan", q.id)));
    }

    // what happens at the end; away with it
    let l = line();
    label(ui, l, t.at_end);
    let ends = crate::over::ENDS;
    let labels = ends.map(|a| app.end_label(a));
    let sel = ends.iter().position(|a| *a == q.end_action).unwrap_or(0);
    let lw = ui.cv.measure(t.at_end, 13.0, 400) + 14.0;
    ui.seg(&[Hit::QEnd(0), Hit::QEnd(1), Hit::QEnd(2), Hit::QEnd(3)], &labels, sel, R::new(x + lw, l.y + 4.0, xr - x - lw, 34.0));
}

/// Hour and minute as two numbers to turn: wheel, arrows, or typed digits.
#[allow(clippy::too_many_arguments)]
fn digits(ui: &mut Ui, app: &mut App, first: u8, x: f32, y: f32, h: f32, fs: f32, c: C) -> f32 {
    let th = ui.th.clone();
    let w = fs * 1.42;
    let mut x = x;
    for k in [first, first + 1] {
        let r = R::new(x, y, w, h);
        let hit = Hit::Clock(k);
        ui.hit(r, hit);
        let foc = ui.inp.kb_focus == Some(hit);
        let near = !ui.dead && matches!(ui.inp.hover, Some(Hit::Clock(n) | Hit::ClockStep(n, _)) if n == k);
        let o = ui.a.fade(key(("clo", k)), near || foc, NORMAL, NORMAL);
        let f = ui.a.fade(key(("clf", k)), foc, NORMAL, NORMAL);
        ui.cv.fill_round(r, 10.0, th.tint.fade((o * 0.8).max(f)));
        ui.cv.stroke_round(r, 10.0, th.accent.fade(f), 1.6);
        let v = match &app.clock_typed {
            Some((n, s)) if *n == k => fmt::digits(s, app.lang),
            _ => fmt::digits(&format!("{:02}", app.clock_value(k)), app.lang),
        };
        // the number rolls to the side it changes to
        ui.swap(key(("clk", k)), &v, r, fs, 600, Align::Center, c);
        if o > 0.02 {
            for (d, gy, g) in [(1i8, r.y + 1.0, ic::UP), (-1, r.b() - 13.0, ic::DOWN)] {
                let b = R::new(r.x, gy, r.w, 12.0);
                let sh = Hit::ClockStep(k, d);
                let (hv, _) = ui.hot(sh);
                ui.cv.glyph(g, b, 8.0, th.text3.mix(th.accent, hv).fade(o));
                ui.hit(R::new(r.x, if d > 0 { r.y } else { r.b() - 16.0 }, r.w, 16.0), sh);
            }
        }
        x += w;
        if k == first {
            ui.cv.text(":", R::new(x, y - fs * 0.06, 14.0, h), fs, 600, Align::Center, c);
            x += 14.0;
        }
    }
    x
}
