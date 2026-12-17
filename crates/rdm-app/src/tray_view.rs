//! The tray panel (left click: rises from the taskbar corner) and the tray's own menu (right click).

use rdm_core::Status;

use crate::anim::{self, Ease, key};
use crate::app::App;
use crate::fmt;
use crate::gfx::{Align, R};
use crate::model::{self, Main, RowState};
use crate::theme::ico;
use crate::ui::{BtnKind, Hit, MenuRow, Ui, menu_h};
use crate::view::{fit_middle, state_color, tile};

pub const PANEL_W: f32 = 360.0;
/// Room around the panel for its shadow (the window is see-through there).
pub const MARGIN: f32 = 18.0;

/// Height the panel wants for what it shows.
pub fn panel_h(app: &App) -> f32 {
    let running = active_rows(app).len();
    let rows = if running > 0 { running.min(6) } else { finished_rows(app).len().max(1).min(3) + 1 };
    96.0 + rows as f32 * 52.0 + 64.0
}

fn active_rows(app: &App) -> Vec<rdm_core::DownloadId> {
    let (now, _) = model::queue_order(&app.infos);
    now.into_iter().filter(|id| app.info(*id).is_some_and(|i| !matches!(model::row_state(i), RowState::Failed))).collect()
}

fn finished_rows(app: &App) -> Vec<rdm_core::DownloadId> {
    model::finished_order(&app.infos, model::Sort::Newest, chrono::Local::now().timestamp()).into_iter().map(|x| x.1).take(3).collect()
}

/// The panel at `r` (its card); `t0` = when it opened (it rises 12 px and fades in).
pub fn panel(app: &mut App, ui: &mut Ui, r: R, t0: f64) {
    let t = ui.t;
    let tr = ui.tr;
    let lang = app.lang;
    let k = (ui.a.since(t0, 0.22) / 0.22).clamp(0.0, 1.0);
    let e = if ui.a.instant { 1.0 } else { anim::ease(Ease::Out, k) };
    if e < 1.0 {
        ui.a.keep();
    }
    let r = r.shift(0.0, (1.0 - e) * 12.0);
    ui.cv.push_opacity(e);
    ui.cv.shadow(r, 16.0, 8.0, MARGIN - 2.0, t.shadow * 0.9);
    ui.cv.fill_round(r, 16.0, t.surface2);
    // a darker rim in light mode so the panel reads on a dark taskbar
    ui.cv.stroke_round(r, 16.0, if t.dark { t.line2 } else { t.line2.mix(t.text, 0.15) }, 1.0);
    ui.hit(r, Hit::Nothing);
    ui.cv.push_clip_round(r, 16.0);
    // header: total speed over a live line of the last minute
    let (n, speed, _, eta) = model::totals(&app.infos);
    let hr = R::new(r.x, r.y, r.w, 92.0);
    let hist: Vec<f32> = app.speed_hist.clone();
    if hist.len() > 2 {
        let max = hist.iter().cloned().fold(1.0, f32::max);
        let gw = hr.w;
        let pts: Vec<(f32, f32)> = hist
            .iter()
            .enumerate()
            .map(|(i, v)| (hr.x + gw * i as f32 / (hist.len() - 1) as f32, hr.b() - 8.0 - (hr.h - 30.0) * (v / max)))
            .collect();
        let mut area = pts.clone();
        area.push((hr.r(), hr.b()));
        area.push((hr.x, hr.b()));
        ui.cv.fill_poly(&area, t.accent.a(0.10));
        ui.cv.polyline(&pts, 1.0, t.accent.fade(0.55), 1.5);
    }
    let sv = ui.a.tween(key("tray-speed"), speed as f32, anim::GLIDE, Ease::Out);
    let big = if n > 0 { fmt::speed(sv as f64, lang) } else { tr.nothing_running.to_string() };
    ui.cv.text_num(&big, R::new(hr.x + 18.0, hr.y + 14.0, hr.w - 36.0, 34.0), if n > 0 { 24.0 } else { 16.0 }, 600, Align::Left, t.text);
    if n > 0 {
        let mut s = format!("{} {}", fmt::int(n as i64, lang), tr.downloading_n);
        if let Some(e) = eta {
            s.push_str(&format!("{}{}", fmt::sep(lang), fmt::eta(e, lang)));
        }
        ui.cv.text_num(&s, R::new(hr.x + 18.0, hr.y + 50.0, hr.w - 36.0, 20.0), 12.5, 500, Align::Left, t.text2);
    }
    let mut y = hr.b() + 4.0;
    let rows = active_rows(app);
    if !rows.is_empty() {
        for (i, id) in rows.iter().take(6).enumerate() {
            let Some(info) = app.info(*id).cloned() else { continue };
            let s = model::row_state(&info);
            let a = ui.a.tween_from(key(("tray-row", *id)), 0.0, 1.0, anim::NORMAL + i as f32 * 0.03, Ease::Out);
            let rr = R::new(r.x + 8.0, y + (1.0 - a) * 6.0, r.w - 16.0, 50.0);
            ui.cv.push_opacity(a);
            tile(ui, R::new(rr.x + 8.0, rr.y + 11.0, 28.0, 28.0), &info.category, 1.0);
            let name = fit_middle(ui.cv, &model::display_name(&info), 13.0, 600, rr.w - 100.0);
            ui.cv.text_ltr(&name, R::new(rr.x + 46.0, rr.y + 5.0, rr.w - 100.0, 20.0), 13.0, 600, Align::Left, t.text);
            let p = ui.a.tween(key(("tray-p", *id)), info.progress().unwrap_or(0.0) as f32, anim::GLIDE, Ease::Out);
            let bar = R::new(rr.x + 46.0, rr.y + 28.0, rr.w - 100.0, 3.0);
            ui.cv.fill_round(bar, 1.5, t.track);
            let c = state_color(&t, s);
            if info.total.is_some() {
                ui.cv.fill_round(R::new(bar.x, bar.y, (bar.w * p).max(3.0), bar.h), 1.5, c);
            }
            let line = match (s, info.eta) {
                (RowState::Running, Some(e)) if info.total.is_some() => format!("{}{}{}", fmt::percent(p as f64, lang), fmt::sep(lang), fmt::eta(e, lang)),
                _ => model::status_line(&info, s, lang, None, &app.settings.schedule, app.later_open),
            };
            ui.cv.text_num(&line, R::new(rr.x + 46.0, rr.y + 32.0, rr.w - 100.0, 16.0), 11.5, 400, Align::Left, t.text2);
            let m = model::main_action(&info, s);
            let g = match m {
                Main::Pause => ico::PAUSE,
                Main::Retry => ico::RETRY,
                Main::NewLink => ico::LINK,
                _ => ico::PLAY,
            };
            if m != Main::Busy {
                ui.icon_button(R::new(rr.r() - 42.0, rr.y + 9.0, 32.0, 32.0), Hit::TrayRow(*id), g, 12.0, c, 0.0);
            } else {
                ui.spinner(rr.r() - 26.0, rr.cy(), 7.0, c);
            }
            ui.cv.pop_layer();
            y += 52.0;
        }
    } else {
        let fin = finished_rows(app);
        ui.cv.text(tr.finished, R::new(r.x + 18.0, y, r.w - 36.0, 24.0), 12.0, 600, Align::Left, t.text3);
        y += 28.0;
        for (i, id) in fin.iter().enumerate() {
            let Some(info) = app.info(*id).cloned() else { continue };
            let rr = R::new(r.x + 8.0, y, r.w - 16.0, 48.0);
            tile(ui, R::new(rr.x + 8.0, rr.y + 10.0, 28.0, 28.0), &info.category, 1.0);
            let name = fit_middle(ui.cv, &model::display_name(&info), 13.0, 600, rr.w - 100.0);
            ui.cv.text_ltr(&name, R::new(rr.x + 46.0, rr.y + 5.0, rr.w - 100.0, 20.0), 13.0, 600, Align::Left, t.text);
            let meta = info.completed_at.map(|c| fmt::when(c, lang)).unwrap_or_default();
            ui.cv.text_num(&meta, R::new(rr.x + 46.0, rr.y + 26.0, rr.w - 100.0, 16.0), 11.5, 400, Align::Left, t.text2);
            ui.icon_button(R::new(rr.r() - 42.0, rr.y + 8.0, 32.0, 32.0), Hit::Tray(10 + i as u8), ico::OPEN_FILE, 12.0, t.done, 0.0);
            y += 50.0;
        }
    }
    // footer: Open RDM rightmost
    let fy = r.b() - 56.0;
    ui.cv.fill(R::new(r.x, fy, r.w, ui.cv.hair()), t.line);
    let ow = ui.button_w(tr.open_rdm, false);
    ui.button(R::new(r.r() - 14.0 - ow, fy + 11.0, ow, 34.0), Hit::Tray(0), tr.open_rdm, BtnKind::Primary, None);
    let any_run = app.infos.iter().any(|i| matches!(i.status, Status::Running | Status::Queued));
    let any_stopped = app.infos.iter().any(|i| matches!(i.status, Status::Paused | Status::Failed));
    let mut x = r.r() - 14.0 - ow - 8.0;
    if any_run {
        let bw = ui.button_w(tr.pause_all, true);
        ui.button(R::new(x - bw, fy + 11.0, bw, 34.0), Hit::Tray(1), tr.pause_all, BtnKind::Ghost, Some(ico::PAUSE));
        x -= bw + 6.0;
    }
    if any_stopped {
        let bw = ui.button_w(tr.resume_all, true);
        ui.button(R::new(x - bw, fy + 11.0, bw, 34.0), Hit::Tray(2), tr.resume_all, BtnKind::Ghost, Some(ico::PLAY));
    }
    ui.cv.pop_layer();
    ui.cv.pop_layer();
}

pub fn menu_rows(app: &App) -> Vec<MenuRow> {
    let tr = app.t();
    let mut v = vec![];
    if let Some(l) = app.clipboard_link() {
        let name = model::name_from_url(&l);
        v.push(MenuRow::new(0, &format!("{} · {}", tr.paste_from_clipboard, name), Some(ico::PASTE)));
        v.push(MenuRow::sep());
    }
    let any_run = app.infos.iter().any(|i| matches!(i.status, Status::Running | Status::Queued));
    let any_stopped = app.infos.iter().any(|i| matches!(i.status, Status::Paused | Status::Failed));
    if any_run {
        v.push(MenuRow::new(1, tr.pause_all, Some(ico::PAUSE)));
    }
    if any_stopped {
        v.push(MenuRow::new(2, tr.resume_all, Some(ico::PLAY)));
    }
    if any_run || any_stopped {
        v.push(MenuRow::sep());
    }
    let cur = app.settings.speed_limit;
    for (i, l) in [0u64, 1 << 20, 2 << 20, 5 << 20].iter().enumerate() {
        let label = if *l == 0 { tr.no_limit.to_string() } else { format!("{} {}", tr.limit, fmt::speed(*l as f64, app.lang)) };
        v.push(MenuRow::new(10 + i as u16, &label, Some(ico::SPEED)).check(cur == *l));
    }
    v.push(MenuRow::sep());
    v.push(MenuRow::new(3, tr.open_rdm, Some(ico::OPEN_FILE)));
    v.push(MenuRow::new(4, tr.quit, Some(ico::POWER)));
    v
}

pub fn menu_size(app: &App) -> (f32, f32) {
    (260.0, menu_h(&menu_rows(app)))
}

pub fn menu(app: &mut App, ui: &mut Ui, r: R, t0: f64) {
    let rows = menu_rows(app);
    ui.menu(r, t0, &rows, key("tray-menu"));
}
