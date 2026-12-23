//! The small windows: the panel behind the tray icon, its right-click menu, and the browser's question.

use rdm_core::{DownloadId, Status};

use crate::anim::{self, Anims, Ease, FAST, NORMAL, SLOW, Spring, key};
use crate::app::{App, Win};
use crate::fmt;
use crate::gfx::{Align, C, Canvas, R};
use crate::model::{self, RowState};
use crate::ui::{Btn, Hit, Input, Ui, ic};
use crate::view::{Painted, bar, finish, tile};
use crate::{card, input, over};

/// Room for the shadow around the small windows.
pub const MARGIN: f32 = 16.0;
pub const PANEL_W: f32 = 340.0;
const ROW: f32 = 58.0;

/// What the panel shows: what runs (else what waits or is paused), then the newest finished ones.
fn panel_rows(app: &App) -> (Vec<DownloadId>, Vec<DownloadId>) {
    let (now, _) = model::queue_order(&app.infos);
    let mut a: Vec<DownloadId> = now.iter().copied().filter(|id| app.info(*id).is_some_and(|i| i.status.is_active())).collect();
    if a.is_empty() {
        a = now;
    }
    a.truncate(4);
    let f = model::finished_order(&app.infos, model::Sort::Newest, app.unix()).into_iter().map(|x| x.1).filter(|id| app.state(*id) == Some(RowState::Done)).take(2).collect();
    (a, f)
}

pub fn panel_h(app: &App) -> f32 {
    let (a, f) = panel_rows(app);
    let body = if a.is_empty() && f.is_empty() { 60.0 } else { (a.len() + f.len()) as f32 * ROW + if !a.is_empty() && !f.is_empty() { 9.0 } else { 0.0 } };
    8.0 + body + 58.0
}

fn surface(ui: &mut Ui, r: R, t: f32) {
    let th = ui.th.clone();
    ui.cv.shadow(r, 14.0, 4.0, 14.0, (if th.dark { 0.45 } else { 0.22 }) * t);
    ui.cv.fill_round(r, 14.0, th.bg);
    ui.cv.stroke_round(r, 14.0, th.line2, 1.0);
}

pub fn panel(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, inp: &Input, t0: f64) -> Painted {
    a.begin();
    let (th, moving) = app.theme_now(a.now);
    if moving {
        a.keep();
    }
    let mut ui = Ui::new(cv, a, th, app.lang, *inp);
    cv.clear(C(0.0, 0.0, 0.0, 0.0));
    let t = anim::ease(Ease::Out, (ui.a.since(t0, 0.22) / 0.22).clamp(0.0, 1.0));
    let want = panel_h(app);
    let h = ui.a.spring(key("ph"), want, Spring::Snappy);
    let r = R::new(MARGIN, inp.size.1 - MARGIN - h + 24.0 * (1.0 - t), inp.size.0 - 2.0 * MARGIN, h);
    cv.push_opacity(t);
    surface(&mut ui, r, t);
    let th = ui.th.clone();
    let tr = ui.tr;
    let (act, fin) = panel_rows(app);
    let mut y = r.y + 8.0;
    if act.is_empty() && fin.is_empty() {
        ui.cv.text(tr.nothing_runs, R::new(r.x, y, r.w, 60.0), 13.5, 400, Align::Center, th.text2);
    }
    let split = !act.is_empty() && !fin.is_empty();
    let n = act.len();
    for (k, id) in act.into_iter().chain(fin).enumerate() {
        if split && k == n {
            ui.cv.fill(R::new(r.x + 16.0, y + 4.0, r.w - 32.0, ui.cv.hair()), th.line2);
            y += 9.0;
        }
        let Some(i) = app.info(id).cloned() else { continue };
        let st = model::row_state(&i);
        let ry = ui.a.spring(key(("ty", id)), y - r.y, Spring::Snappy) + r.y;
        let fade = ui.a.appear(key(("ta", id)), true, SLOW);
        let b = R::new(r.x + 8.0, ry, r.w - 16.0, ROW - 2.0);
        let hit = Hit::TrayRow(id);
        let on = matches!(inp.hover, Some(Hit::TrayRow(x) | Hit::TrayAct(x)) if x == id);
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
            let s = if st == RowState::Running { fmt::speed(i.speed, app.lang) } else { model::still_text(&i, st, app.lang, None, &app.settings.schedule, app.later_running) };
            ui.cv.text_num(&s, R::new(x, b.y + 37.0, x1 - x, 16.0), 12.0, 400, Align::Left, th.text2.fade(fade));
            if let Some(e) = i.eta.filter(|_| st == RowState::Running) {
                ui.cv.text_num(&fmt::eta(e, app.lang), R::new(x, b.y + 37.0, x1 - x, 16.0), 12.0, 400, Align::Right, th.text2.fade(fade));
            }
        } else {
            let s = model::still_text(&i, st, app.lang, None, &app.settings.schedule, app.later_running);
            ui.swap(key(("ts", id)), &s, R::new(x, b.y + 28.0, x1 - x, 18.0), 12.0, 400, Align::Left, if st == RowState::Failed { th.bad_text } else { th.text3 }.fade(fade));
        }
        if let Some(a) = App::main_act(&i) {
            let (g, l, _) = app.act_look(a);
            ui.icon_btn(Hit::TrayAct(id), R::new(b.r() - 42.0, b.y + 10.0, 36.0, 36.0), g, 15.0, th.text2, l);
        }
        y += ROW;
    }
    // the last line: pause all, open
    let by = r.b() - 46.0;
    let runs = app.anything_runs();
    let can = runs || app.infos.iter().any(|i| matches!(i.status, Status::Paused | Status::Failed));
    if can {
        let l = if runs { tr.pause_all } else { tr.resume_all };
        let g = if runs { ic::PAUSE } else { ic::PLAY };
        let w = ui.btn_w(l, g);
        ui.btn(Hit::PauseAll, R::new(r.x + 8.0, by, w, 36.0), g, l, Btn::Plain);
    }
    let w = ui.btn_w(tr.open_rdm, 0);
    ui.btn(Hit::TrayOpen, R::new(r.r() - w - 10.0, by, w, 36.0), 0, tr.open_rdm, Btn::Tonal);
    over::tooltip(&mut ui, inp.size.0, inp.size.1);
    cv.pop_layer();
    finish(ui, app, Win::Tray)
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
        None => anim::ease(Ease::Out, (ui.a.since(t0, 0.24) / 0.24).clamp(0.0, 1.0)),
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
