//! The small windows: the note about a taken download, the menu of the tray icon, and the browser's question.

use crate::anim::{self, Anims, Ease, FAST, NORMAL, SLOW, Spring, key};
use crate::app::{App, Out, Win};
use crate::fmt;
use crate::gfx::{Align, C, Canvas, R};
use crate::model::{self, RowState};
use crate::ui::{Hit, Input, Ui, ic};
use crate::view::{Painted, bar, finish, tile};
use crate::{card, input, over};

/// Room for the shadow around the small windows.
pub const MARGIN: f32 = 16.0;
pub const PANEL_W: f32 = 340.0;
const ROW: f32 = 58.0;

/// The line with the app's name over the rows.
const HEAD: f32 = 40.0;

/// The size of the note for this many downloads.
pub fn note_size(rows: usize) -> (f32, f32) {
    (PANEL_W, HEAD + rows as f32 * ROW + 6.0)
}

fn surface(ui: &mut Ui, r: R, t: f32) {
    let th = ui.th.clone();
    ui.cv.shadow(r, 14.0, 4.0, 14.0, (if th.dark { 0.45 } else { 0.22 }) * t);
    ui.cv.fill_round(r, 14.0, th.bg);
    ui.cv.stroke_round(r, 14.0, th.line2, 1.0);
}

/// Downloads the browser just handed over. It comes and leaves by itself and never takes the keyboard.
pub fn note(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, inp: &Input) -> Painted {
    a.begin();
    let (th, moving) = app.theme_now(a.now);
    if moving {
        a.keep();
    }
    let now = a.now;
    let mut ui = Ui::new(cv, a, th, app.lang, *inp);
    cv.clear(C(0.0, 0.0, 0.0, 0.0));
    let ids = match app.note.as_mut() {
        Some(n) => {
            // it waits while the pointer rests on it
            if inp.hover.is_some() {
                n.until = n.until.max(now + 1.5);
            }
            if n.leave.is_none() && now >= n.until {
                n.leave = Some(now);
            }
            ui.a.wake_at(n.until);
            n.ids.clone()
        }
        None => return finish(ui, app, Win::Note),
    };
    let (t0, leave) = app.note.as_ref().map(|n| (n.t0, n.leave)).unwrap_or_default();
    const OUT: f32 = 0.18;
    let t = match leave {
        Some(l) => 1.0 - anim::ease(Ease::InOut, (ui.a.since(l, OUT) / OUT).clamp(0.0, 1.0)),
        None => anim::ease(Ease::Out, (ui.a.since(t0, 0.2) / 0.2).clamp(0.0, 1.0)),
    };
    if leave.is_some_and(|l| ui.a.since(l, OUT) >= OUT) {
        app.note = None;
        app.out.push(Out::CloseNote);
        return finish(ui, app, Win::Note);
    }
    let want = note_size(ids.len()).1;
    let h = ui.a.spring(key("nh"), want, Spring::Snappy).min(inp.size.1 - 2.0 * MARGIN);
    let r = R::new(MARGIN + 28.0 * (1.0 - t), inp.size.1 - MARGIN - h, inp.size.0 - 2.0 * MARGIN, h);
    cv.push_opacity(t);
    surface(&mut ui, r, t);
    let th = ui.th.clone();
    let tr = ui.tr;
    ui.hit(r, Hit::PopBody);
    crate::marks::logo(ui.cv, R::new(r.x + 14.0, r.y + 11.0, 18.0, 18.0));
    ui.cv.text(tr.note_head, R::new(r.x + 41.0, r.y, r.w - 90.0, HEAD), 13.0, 600, Align::Left, th.text2);
    ui.icon_btn(Hit::NoteClose, R::new(r.r() - 38.0, r.y + 5.0, 30.0, 30.0), ic::X, 11.0, th.text2, "");
    const GO: f32 = 0.15;
    if let Some((id, since)) = app.note.as_ref().and_then(|n| n.gone)
        && let Some(i) = app.info(id).cloned()
    {
        // the oldest one made room: it fades while the others move up over it
        let o = 1.0 - (ui.a.since(since, GO) / GO).clamp(0.0, 1.0);
        if o > 0.0 {
            let b = R::new(r.x + 8.0 + 20.0 * (1.0 - o), r.y + HEAD, r.w - 16.0, ROW - 2.0);
            tile(&mut ui, id.0 | 1 << 62, R::new(b.x + 8.0, b.y + 10.0, 36.0, 36.0), &i.category, model::row_state(&i), o);
            ui.name(&model::display_name(&i), R::new(b.x + 54.0, b.y + 6.0, b.w - 102.0, 20.0), 13.5, 600, th.text.fade(o), &[], th.text);
        }
    }
    let mut y = r.y + HEAD;
    for id in ids {
        let Some(i) = app.info(id).cloned() else { continue };
        let st = model::row_state(&i);
        let ry = ui.a.spring(key(("ty", id)), y - r.y, Spring::Snappy) + r.y;
        let fade = ui.a.appear(key(("ta", id)), true, SLOW);
        let b = R::new(r.x + 8.0, ry, r.w - 16.0, ROW - 2.0);
        let hit = Hit::NoteRow(id);
        let on = matches!(inp.hover, Some(Hit::NoteRow(x) | Hit::NoteAct(x)) if x == id);
        let hv = ui.a.fade(key(("trh", id)), on, FAST, NORMAL);
        let (_, pr) = ui.hot(hit);
        ui.cv.fill_round(b, 10.0, th.text.a(0.055 * hv + 0.05 * pr));
        ui.hit(b, hit);
        tile(&mut ui, id.0 | 1 << 62, R::new(b.x + 8.0, b.y + 10.0, 36.0, 36.0), &i.category, st, fade);
        let x = b.x + 54.0;
        let x1 = b.r() - 48.0;
        ui.name(&model::display_name(&i), R::new(x, b.y + 6.0, x1 - x, 20.0), 13.5, 600, th.text.fade(fade), &[], th.text);
        if i.status.is_active() {
            let parts = model::parts(&i);
            bar(&mut ui, id.0 | 1 << 62, R::new(x, b.y + 30.0, x1 - x, 5.0), &parts, st);
            let s = if st == RowState::Running { fmt::speed(i.speed, app.lang) } else { app.still(&i, st, None) };
            ui.cv.text_num(&s, R::new(x, b.y + 37.0, x1 - x, 16.0), 12.0, 400, Align::Left, th.text2.fade(fade));
            if let Some(e) = i.eta.filter(|_| st == RowState::Running) {
                ui.cv.text_num(&fmt::eta(e, app.lang), R::new(x, b.y + 37.0, x1 - x, 16.0), 12.0, 400, Align::Right, th.text2.fade(fade));
            }
        } else {
            let s = app.still(&i, st, None);
            ui.swap(key(("ts", id)), &s, R::new(x, b.y + 28.0, x1 - x, 18.0), 12.0, 400, Align::Left, if st == RowState::Failed { th.bad_text } else { th.text3 }.fade(fade));
        }
        if let Some(a) = App::main_act(&i) {
            let (g, l, _) = app.act_look(a);
            ui.icon_btn(Hit::NoteAct(id), R::new(b.r() - 42.0, b.y + 10.0, 36.0, 36.0), g, 15.0, th.text2, l);
        }
        y += ROW;
    }
    over::tooltip(&mut ui, inp.size.0, inp.size.1);
    cv.pop_layer();
    finish(ui, app, Win::Note)
}

pub fn menu_size(app: &App) -> (f32, f32) {
    (220.0, input::tray_items(app).len() as f32 * 36.0 + 12.0)
}

pub fn menu(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, inp: &Input, t0: f64) -> Painted {
    a.begin();
    let (th, moving) = app.theme_now(a.now);
    if moving {
        a.keep();
    }
    let mut ui = Ui::new(cv, a, th, app.lang, *inp);
    cv.clear(C(0.0, 0.0, 0.0, 0.0));
    let t = anim::ease(Ease::Out, (ui.a.since(t0, 0.18) / 0.18).clamp(0.0, 1.0));
    let (w, h) = menu_size(app);
    let r = R::new(MARGIN, inp.size.1 - MARGIN - h + 10.0 * (1.0 - t), w, h);
    cv.push_opacity(t);
    surface(&mut ui, r, t);
    let th = ui.th.clone();
    let mut y = r.y + 6.0;
    let items = input::tray_items(app);
    let hot = items.iter().position(|i| inp.hover == Some(Hit::TrayMenu(i.0)) || inp.kb_focus == Some(Hit::TrayMenu(i.0)));
    let ho = ui.a.fade(key("tmh"), hot.is_some(), FAST, NORMAL);
    if let Some(k) = hot {
        let hy = ui.a.spring(key("tmy"), k as f32 * 36.0, Spring::Snappy);
        ui.cv.fill_round(R::new(r.x + 6.0, r.y + 6.0 + hy, r.w - 12.0, 36.0), 8.0, th.tint.fade(ho));
    }
    for (what, g, label) in items {
        let b = R::new(r.x + 6.0, y, r.w - 12.0, 36.0);
        ui.cv.glyph(g, R::new(b.x + 10.0, b.y, 20.0, b.h), 14.0, th.text2);
        ui.cv.text(&label, R::new(b.x + 40.0, b.y, b.w - 48.0, b.h), 13.5, if what == 0 { 600 } else { 400 }, Align::Left, th.text);
        ui.hit(b, Hit::TrayMenu(what));
        y += 36.0;
    }
    cv.pop_layer();
    finish(ui, app, Win::TrayMenu)
}

/// The browser's question. Returns the height its form wants, too.
pub fn ask(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, inp: &Input, id: u64) -> (Painted, f32) {
    a.begin();
    app.tick();
    let (th, moving) = app.theme_now(a.now);
    if moving {
        a.keep();
    }
    let mut ui = Ui::new(cv, a, th, app.lang, *inp);
    cv.clear(C(0.0, 0.0, 0.0, 0.0));
    let Some((t0, leave)) = app.card_ref(id).map(|c| (c.t0, c.leave)) else { return (finish(ui, app, Win::Ask(id)), 0.0) };
    let w = inp.size.0 - 2.0 * MARGIN;
    let want = card::height(&ui, app, id, w);
    let h = ui.a.spring(key("askh"), want, Spring::Snappy);
    let k = match leave {
        Some(l) => 1.0 - (ui.a.since(l, 0.16) / 0.16).clamp(0.0, 1.0),
        None => anim::ease(Ease::Out, (ui.a.since(t0, 0.13) / 0.13).clamp(0.0, 1.0)),
    };
    let r = R::new(MARGIN, MARGIN + 10.0 * (1.0 - k), w, h);
    cv.push_opacity(k);
    let old = cv.push_scale(0.97 + 0.03 * k, r.cx(), r.cy());
    let th = ui.th.clone();
    ui.cv.shadow(r, 14.0, 4.0, 13.0, if th.dark { 0.45 } else { 0.24 });
    ui.cv.fill_round(r, 14.0, th.raised);
    ui.cv.stroke_round(r, 14.0, th.line2, 1.0);
    ui.dead = leave.is_some();
    card::draw(&mut ui, app, id, r);
    ui.dead = false;
    over::popup(&mut ui, app, Win::Ask(id), inp.size.0, inp.size.1);
    over::tooltip(&mut ui, inp.size.0, inp.size.1);
    cv.set_transform(old);
    cv.pop_layer();
    // each window keeps its own anchors so menus always open under the right control
    (finish(ui, app, Win::Ask(id)), want)
}
