//! What lies over the pages: the bar of several selected rows, messages with undo, lists and small popups, tooltips,
//! rows that are leaving, and the frame that says "drop it here".

use crate::anim::{self, Ease, FAST, NORMAL, Spring, key};
use crate::app::{App, LimitOf, PopKind, Win};
use crate::fmt;
use crate::gfx::{Align, R};
use crate::model::{self};
use crate::ui::{Act, Btn, FieldId, FieldOpts, Hit, Page, Ui, ic};
use crate::view::{TITLE_H, field, row_h, tile};

/// Presets of the speed limit in KB/s.
pub const PRESETS: [u64; 6] = [0, 512, 1024, 2048, 5120, 10240];

pub fn ghosts(ui: &mut Ui, app: &App) {
    let th = ui.th.clone();
    let goal = app.anchors.get(&(Win::Main, Hit::Tab(Page::Finished))).copied().unwrap_or(R::new(200.0, 8.0, 80.0, 32.0));
    for g in &app.ghosts {
        // a removed row is gone before the next one slides into its place
        let dur = if g.done && !anim::reduced() { 0.55 } else { 0.1 };
        let t = (ui.a.since(g.t0, dur) / dur).clamp(0.0, 1.0);
        if t >= 1.0 {
            continue;
        }
        let st = model::row_state(&g.info);
        let base = row_h(st).min(g.r.h);
        let (r, alpha, k) = if g.done && !anim::reduced() {
            // up to the Finished tab, getting small
            let e = anim::ease(Ease::InOut, t);
            let k = 1.0 - 0.75 * e;
            let (w, h) = (g.r.w * k * (1.0 - 0.5 * e), base * k);
            let cx = g.r.cx() + (goal.cx() - g.r.cx()) * e;
            let cy = g.r.y + base / 2.0 + (goal.cy() - g.r.y - base / 2.0) * e * (0.4 + 0.6 * e);
            (R::new(cx - w / 2.0, cy - h / 2.0, w, h), 1.0 - (t - 0.75).max(0.0) * 4.0, k)
        } else {
            let e = anim::ease(Ease::Out, t);
            (R::new(g.r.x, g.r.y, g.r.w, base).scale(1.0 - 0.03 * e), 1.0 - e, 1.0)
        };
        ui.cv.shadow(r, 12.0 * k, 3.0, 10.0, 0.14 * alpha);
        ui.cv.fill_round(r, 12.0 * k, th.card_hi.fade(alpha));
        let ts = 38.0 * k;
        tile(ui, g.info.id.0 | 1 << 61, R::new(r.x + 12.0 * k, r.cy() - ts / 2.0, ts, ts), &g.info.category, st, alpha);
        let x = r.x + 64.0 * k;
        ui.name(&model::display_name(&g.info), R::new(x, r.y, r.r() - x - 10.0, r.h), (14.0 * k).max(6.0), 600, th.text.fade(alpha), &[], th.text);
    }
}

/// Several selected rows: what can be done with all of them.
pub fn bar(ui: &mut Ui, app: &mut App, c: R) {
    let (w, h) = (c.w, c.b());
    let on = app.sel.len() > 1 && app.page != Page::Settings;
    let o = ui.a.spring(key("bar"), if on { 100.0 } else { 0.0 }, Spring::Snappy) / 100.0;
    if o < 0.02 {
        return;
    }
    let th = ui.th.clone();
    let ids = app.sel.clone();
    let mut acts: Vec<Act> = app.acts(&ids).into_iter().filter(|a| !matches!(a, Act::First | Act::Last)).collect();
    if ids.len() < 2 {
        acts.clear();
    }
    let n = format!("{} {}", fmt::int(ids.len() as i64, app.lang), ui.tr.selected);
    let nw = ui.cv.measure(&n, 13.0, 600);
    // labels when there is room, icons when not
    let full: f32 = acts.iter().map(|a| ui.btn_w(app.act_look(*a).1, 1)).sum::<f32>() + nw + 84.0;
    let labels = full < w - 32.0;
    let bw = if labels { full } else { nw + 84.0 + acts.len() as f32 * 38.0 };
    let bw = ui.a.spring(key("barw"), bw, Spring::Snappy).min(w - 24.0);
    let r = R::new(c.cx() - bw / 2.0, h - 62.0 + 40.0 * (1.0 - o), bw, 46.0);
    ui.cv.push_opacity(o.clamp(0.0, 1.0));
    ui.cv.shadow(r, 14.0, 5.0, 18.0, if th.dark { 0.45 } else { 0.20 });
    ui.cv.fill_round(r, 14.0, th.raised);
    ui.cv.stroke_round(r, 14.0, th.line2, 1.0);
    let was = ui.dead;
    ui.dead |= !on;
    ui.hit(r, Hit::PopBody);
    let nk = key("barn");
    ui.swap(nk, &n, R::new(r.x + 18.0, r.y, nw + 6.0, r.h), 13.0, 600, Align::Left, th.text);
    let mut x = r.x + nw + 34.0;
    for a in acts {
        let (g, l, _) = app.act_look(a);
        let hit = Hit::Bar(a);
        if labels {
            let bw = ui.btn_w(l, g);
            ui.btn(hit, R::new(x, r.y + 6.0, bw, 34.0), g, l, if matches!(a, Act::Remove | Act::RemoveFile) { Btn::Danger } else { Btn::Plain });
            x += bw;
        } else {
            let c = if matches!(a, Act::Remove | Act::RemoveFile) { th.bad_text } else { th.text2 };
            ui.icon_btn(hit, R::new(x, r.y + 5.0, 36.0, 36.0), g, 15.0, c, l);
            x += 38.0;
        }
    }
    ui.icon_btn(Hit::BarClose, R::new(r.r() - 42.0, r.y + 6.0, 34.0, 34.0), ic::X, 11.0, th.text2, ui.tr.close);
    ui.dead = was;
    ui.cv.pop_layer();
}

pub fn toast(ui: &mut Ui, app: &mut App, c: R) {
    let (w, h) = (c.w, c.b());
    let Some(t) = app.toast.as_ref() else { return };
    let (text, undo, bad, t0, dur, leaving) = (t.text.clone(), t.undo, t.bad, t.t0, t.dur, t.leave);
    let th = ui.th.clone();
    let up = if app.sel.len() > 1 { 56.0 } else { 0.0 };
    let up = ui.a.spring(key("toastup"), up, Spring::Snappy);
    let k = match leaving {
        Some(l) => 1.0 - (ui.a.since(l, 0.2) / 0.2).clamp(0.0, 1.0),
        None => anim::ease(Ease::Out, (ui.a.since(t0, 0.3) / 0.3).clamp(0.0, 1.0)),
    };
    if leaving.is_none() {
        ui.a.wake_at(t0 + dur + 0.01);
    }
    let uw = if undo { ui.btn_w(ui.tr.undo, ic::UNDO) } else { 0.0 };
    let max = w - 60.0 - uw;
    let s = ui.middle(&text, max.min(520.0), 13.0, 500);
    let tw = ui.cv.measure(&s, 13.0, 500);
    let bw = tw + 36.0 + if undo { uw + 6.0 } else { 0.0 } + if bad { 26.0 } else { 0.0 };
    let r = R::new(c.cx() - bw / 2.0, h - 62.0 - up + 26.0 * (1.0 - k), bw, 44.0);
    ui.cv.push_opacity(k);
    ui.cv.shadow(r, 12.0, 5.0, 16.0, if th.dark { 0.45 } else { 0.18 });
    ui.cv.fill_round(r, 12.0, if bad { th.bad_bg } else { th.raised });
    ui.cv.stroke_round(r, 12.0, if bad { th.bad.a(0.5) } else { th.line2 }, 1.0);
    let was = ui.dead;
    ui.dead |= leaving.is_some();
    ui.hit(r, Hit::ToastClose);
    let mut x = r.x + 18.0;
    if bad {
        ui.cv.glyph(ic::WARN, R::new(x - 2.0, r.y, 18.0, r.h), 14.0, th.bad_text);
        x += 26.0;
    }
    ui.cv.text(&s, R::new(x, r.y, tw + 4.0, r.h), 13.0, 500, Align::Left, if bad { th.bad_text } else { th.text });
    if undo {
        let b = R::new(r.r() - uw - 6.0, r.y + 5.0, uw, 34.0);
        ui.btn(Hit::Undo, b, ic::UNDO, ui.tr.undo, Btn::Tonal);
        // the time left to take it back
        if leaving.is_none() {
            let p = 1.0 - ((ui.a.now - t0) / dur).clamp(0.0, 1.0) as f32;
            ui.a.wake_at(ui.a.now + 0.05);
            ui.cv.fill_round(R::new(b.x + 8.0, b.b() - 4.0, (b.w - 16.0) * p, 2.0), 1.0, th.accent);
        }
    }
    ui.dead = was;
    ui.cv.pop_layer();
}

pub fn drop_hint(ui: &mut Ui, app: &App, w: f32, h: f32) {
    let o = ui.a.fade(key("drop"), app.drop_on, NORMAL, NORMAL);
    if o < 0.01 {
        return;
    }
    let th = ui.th.clone();
    ui.cv.push_opacity(o);
    ui.cv.fill(R::new(0.0, 0.0, w, h), th.bg.a(0.78));
    let r = R::new(14.0, TITLE_H + 6.0, w - 28.0, h - TITLE_H - 20.0).scale(0.985 + 0.015 * o);
    let p = ui.a.phase(1.2);
    ui.cv.fill_round(r, 18.0, th.tint.a(0.55));
    ui.cv.stroke_round_dashed(r, 18.0, th.accent, 2.0, 4.0, -p * 7.2);
    let d = 4.0 * (p * std::f32::consts::TAU).sin();
    ui.cv.glyph(ic::BOTTOM, R::new(r.cx() - 30.0, r.cy() - 60.0 + d, 60.0, 60.0), 30.0, th.accent);
    ui.cv.text(ui.tr.drop_here, R::new(r.x, r.cy() + 4.0, r.w, 30.0), 18.0, 600, Align::Center, th.text);
    ui.cv.pop_layer();
}

pub const ROW: f32 = 34.0;

/// What a queue can do when it is done, in the order it is shown.
pub const ENDS: [rdm_core::LaterEndAction; 4] =
    [rdm_core::LaterEndAction::Nothing, rdm_core::LaterEndAction::Sleep, rdm_core::LaterEndAction::Shutdown, rdm_core::LaterEndAction::Exit];

/// Size of a popup's content.
fn pop_size(ui: &Ui, app: &App, k: &PopKind) -> (f32, f32) {
    match k {
        PopKind::Menu(items) => {
            let keys = items.iter().map(|i| ui.cv.measure(i.keys, 12.0, 400)).fold(0.0, f32::max);
            let checks = items.iter().any(|i| i.checked.is_some());
            let w = items.iter().map(|i| ui.cv.measure(&i.label, 13.5, 600)).fold(0.0, f32::max);
            let w = w + 58.0 + if keys > 0.0 { keys + 24.0 } else { 0.0 } + if checks { 20.0 } else { 0.0 };
            (w.clamp(150.0, 460.0), items.iter().map(|i| ROW + if i.line { 9.0 } else { 0.0 }).sum::<f32>() + 12.0)
        }
        PopKind::Limit(_) => (272.0, 176.0),
        PopKind::Queue(id) => (436.0, app.queue(*id).map_or(200.0, |q| crate::view::queue_panel_h(&q.queue))),
        PopKind::Warn(_) => {
            let _ = app;
            (336.0, 122.0)
        }
    }
}

pub fn popup(ui: &mut Ui, app: &mut App, win: Win, w: f32, h: f32) {
    let Some(p) = app.popup.as_ref().filter(|p| p.win == win) else { return };
    let th = ui.th.clone();
    let kind = p.kind.clone();
    let (t0, leaving, owner, at, cur) = (p.t0, p.leave, p.owner, p.at, p.cur);
    let k = match leaving {
        Some(l) => 1.0 - (ui.a.since(l, 0.14) / 0.14).clamp(0.0, 1.0),
        None => anim::ease(Ease::Out, (ui.a.since(t0, 0.18) / 0.18).clamp(0.0, 1.0)),
    };
    let (mut pw, mut ph) = pop_size(ui, app, &kind);
    if matches!(kind, PopKind::Queue(_)) {
        ph = ui.a.spring(key(("poph", t0.to_bits())), ph, Spring::Snappy);
    }
    // where its button stands in this very frame, else where it was
    let anchor = ui.hits.iter().rev().find(|(_, h)| *h == owner).map(|(r, _)| *r).or(app.anchors.get(&(win, owner)).copied());
    if at.is_none() && let (Some(a), PopKind::Menu(_)) = (anchor, &kind) {
        pw = pw.max(a.w.min(460.0));
    }
    pw = pw.min(w - 16.0);
    let (x, mut y, oy) = match (at, anchor) {
        (Some((x, y)), _) => (if x + pw > w - 8.0 { x - pw } else { x }, y, y),
        (None, Some(a)) => {
            let x = if a.x + pw > w - 8.0 { a.r() - pw } else { a.x };
            (x, a.b() + 6.0, a.b())
        }
        _ => ((w - pw) / 2.0, 100.0, 100.0),
    };
    let mut grow_up = false;
    if y + ph > h - 8.0 {
        let above = at.map(|a| a.1).or(anchor.map(|a| a.y - 6.0)).unwrap_or(y) - ph;
        if above >= 8.0 {
            y = above;
            grow_up = true;
        } else {
            y = (h - 8.0 - ph).max(8.0);
        }
    }
    let r = R::new(x.max(8.0), y, pw, ph);
    if leaving.is_none() {
        ui.hits.push((R::new(0.0, 0.0, w, h), Hit::Backdrop));
        // its own button stays reachable: a second click closes
        if let Some(a) = anchor.filter(|_| at.is_none()) {
            ui.hits.push((a, owner));
        }
    }
    let _ = oy;
    ui.cv.push_opacity(k);
    let s = 0.94 + 0.06 * k;
    let old = ui.cv.push_scale(s, if at.is_some() { r.x } else { r.cx() }, if grow_up { r.b() } else { r.y });
    ui.cv.shadow(r, 12.0, 6.0, 20.0, if th.dark { 0.5 } else { 0.2 });
    ui.cv.fill_round(r, 12.0, th.raised);
    ui.cv.stroke_round(r, 12.0, th.line2.a(0.8), ui.cv.hair().max(0.8));
    let was = ui.dead;
    ui.dead = leaving.is_some();
    ui.hit(r, Hit::PopBody);
    match kind {
        PopKind::Menu(items) => {
            let checks = items.iter().any(|i| i.checked.is_some());
            let mut y = r.y + 6.0;
            // one highlight that glides from row to row
            let mut hot = None;
            let mut yy = y;
            for (n, i) in items.iter().enumerate() {
                if i.line {
                    yy += 9.0;
                }
                if ui.inp.hover == Some(Hit::MenuRow(n as u8)) || (cur == Some(n) && !matches!(ui.inp.hover, Some(Hit::MenuRow(_)))) {
                    hot = Some((yy, i.danger));
                }
                yy += ROW;
            }
            let ho = ui.a.fade(key(("mh", t0.to_bits())), hot.is_some(), FAST, NORMAL);
            if let Some((hy, danger)) = hot {
                let hy = ui.a.spring(key(("mhy", t0.to_bits())), hy, Spring::Snappy);
                let c = if danger { th.bad.a(0.14) } else { th.tint };
                ui.cv.fill_round(R::new(r.x + 6.0, hy, r.w - 12.0, ROW), 7.0, c.fade(ho));
            }
            for (n, i) in items.iter().enumerate() {
                if i.line {
                    ui.cv.fill(R::new(r.x + 14.0, y + 4.0, r.w - 28.0, ui.cv.hair()), th.line2);
                    y += 9.0;
                }
                let b = R::new(r.x + 6.0, y, r.w - 12.0, ROW);
                let c = if i.danger { th.bad_text } else { th.text };
                let mut tx = b.x + 12.0;
                if i.icon != 0 {
                    ui.cv.glyph(i.icon, R::new(tx - 2.0, b.y, 20.0, b.h), 14.0, if i.danger { th.bad_text } else { th.text2 });
                    tx += 28.0;
                }
                let on = i.checked == Some(true);
                let room = b.r() - tx - 8.0 - if checks { 22.0 } else { 0.0 };
                let s = ui.middle(&i.label, room, 13.5, if on { 600 } else { 400 });
                ui.cv.text(&s, R::new(tx, b.y, room, b.h), 13.5, if on { 600 } else { 400 }, Align::Left, c);
                if !i.keys.is_empty() {
                    ui.cv.text_ltr(i.keys, R::new(b.x, b.y, b.w - 10.0, b.h), 12.0, 400, Align::Right, th.text3);
                }
                if on {
                    ui.cv.glyph(ic::CHECK, R::new(b.r() - 26.0, b.y, 18.0, b.h), 13.0, th.accent);
                }
                ui.hit(b, Hit::MenuRow(n as u8));
                y += ROW;
            }
        }
        PopKind::Limit(of) => {
            let now = match &of {
                LimitOf::Total => app.settings.speed_limit,
                LimitOf::Rows(v) => v.first().and_then(|id| app.info(*id)).map(|i| i.speed_limit).unwrap_or(0),
            };
            let cw = (r.w - 24.0 - 12.0) / 3.0;
            for (n, kb) in PRESETS.iter().enumerate() {
                let b = R::new(r.x + 12.0 + (n % 3) as f32 * (cw + 6.0), r.y + 12.0 + (n / 3) as f32 * 40.0, cw, 34.0);
                let hit = Hit::Preset(n as u8);
                let (hv, pr) = ui.hot(hit);
                let on = ui.a.fade(key(("pson", n)), now == kb * 1024, NORMAL, NORMAL);
                let bb = b.scale(1.0 - 0.03 * pr);
                ui.cv.fill_round(bb, 8.0, th.tint.mix(th.tint_hi, hv).mix(th.accent, on));
                let l = if *kb == 0 { ui.tr.none.to_string() } else { fmt::speed(*kb as f64 * 1024.0, app.lang) };
                ui.cv.text(&l, b, 12.5, 600, Align::Center, th.text.mix(th.on_accent, on));
                ui.ring(hit, b, 8.0);
                ui.hit(b, hit);
            }
            let y = r.y + 12.0 + 88.0;
            ui.cv.text(ui.tr.own_value, R::new(r.x + 14.0, y, 200.0, 18.0), 12.5, 400, Align::Left, th.text2);
            let gw = ui.btn_w(ui.tr.set, 0);
            field(ui, app, FieldId::Limit, R::new(r.x + 12.0, y + 22.0, r.w - 24.0 - gw - 6.0, 34.0), FieldOpts { suffix: "MB/s", size: 13.5, ..Default::default() });
            ui.btn(Hit::LimitSet, R::new(r.r() - 12.0 - gw, y + 22.0, gw, 34.0), 0, ui.tr.set, Btn::Primary);
        }
        PopKind::Queue(id) => {
            if let Some(q) = app.queue(id).map(|q| q.queue.clone()) {
                ui.cv.clip(r);
                crate::view::queue_panel(ui, app, &q, r);
                ui.cv.unclip();
            }
        }
        PopKind::Warn(_) => {
            ui.cv.text_wrap(ui.tr.pause_warn, R::new(r.x + 16.0, r.y + 14.0, r.w - 32.0, 48.0), 13.5, 400, Align::Left, th.text, 2);
            let a = ui.btn_w(ui.tr.keep_going, 0);
            let b = ui.btn_w(ui.tr.pause_anyway, 0);
            let y = r.b() - 46.0;
            ui.btn(Hit::KeepGoing, R::new(r.r() - 12.0 - a, y, a, 34.0), 0, ui.tr.keep_going, Btn::Primary);
            ui.btn(Hit::PauseAnyway, R::new(r.r() - 20.0 - a - b, y, b, 34.0), 0, ui.tr.pause_anyway, Btn::Tonal);
        }
    }
    ui.dead = was;
    ui.cv.set_transform(old);
    ui.cv.pop_layer();
}

pub fn tooltip(ui: &mut Ui, w: f32, h: f32) {
    let ready = ui.inp.hover_t + 0.55;
    let on = ui.tip.is_some() && ui.a.now >= ready;
    if ui.tip.is_some() && !on {
        ui.a.wake_at(ready + 0.001);
    }
    let Some((r, s)) = ui.tip.clone() else {
        ui.a.snap(key("tip"), 0.0);
        return;
    };
    let k = ui.a.fade(key("tip"), on, NORMAL, FAST);
    if k < 0.02 {
        return;
    }
    let th = ui.th.clone();
    let tw = ui.cv.measure(&s, 12.5, 400) + 18.0;
    let x = (r.cx() - tw / 2.0).clamp(6.0, (w - tw - 6.0).max(6.0));
    let mut y = r.b() + 6.0;
    if y + 26.0 > h - 4.0 {
        y = r.y - 32.0;
    }
    // the closed side bar: the name stands beside its icon
    let (x, y) = if r.r() <= crate::view::NAV_W && r.y >= TITLE_H { (r.r() + 8.0, r.cy() - 13.0) } else { (x, y) };
    let b = R::new(x, y + 3.0 * (1.0 - k), tw, 26.0);
    ui.cv.shadow(b, 7.0, 2.0, 8.0, 0.18 * k);
    ui.cv.fill_round(b, 7.0, th.raised.fade(k));
    ui.cv.stroke_round(b, 7.0, th.line2.fade(k), ui.cv.hair().max(0.8));
    ui.cv.text(&s, b, 12.5, 400, Align::Center, th.text.fade(k));
}
