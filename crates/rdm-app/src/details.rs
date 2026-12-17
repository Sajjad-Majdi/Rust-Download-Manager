//! The inside of an opened row (segment map, facts, link, own limit, checksum, actions), the schedule popover, the
//! new-link and rename popovers and the custom dropdown lists.

use rdm_core::{DownloadId, DownloadInfo, LaterEndAction, Lane, SourceKind, Weekday};

use crate::anim::{self, Ease, Spring, key};
use crate::app::{App, DropId, PopupState};
use crate::fmt;
use crate::gfx::{Align, R};
use crate::i18n::kind_index;
use crate::model::{self, Main, RowState};
use crate::theme::ico;
use crate::ui::{BtnKind, FieldId, FieldOpts, Hit, MenuRow, Page, Ui, menu_h};
use crate::view::{fit_middle, place, pop_card, state_color};

/// Detail action codes (Hit::Detail(id, code)).
pub mod act {
    pub const REMOVE: u8 = 1;
    pub const COPY_LINK: u8 = 2;
    pub const FOLDER: u8 = 3;
    pub const OPEN: u8 = 4;
    pub const MAIN: u8 = 5;
    pub const LATER: u8 = 6;
    pub const RENAME: u8 = 7;
    pub const VERIFY: u8 = 8;
    pub const NEW_LINK: u8 = 9;
    pub const OPEN_DIR: u8 = 10;
    pub const LIMIT_SET: u8 = 11;
}

fn fact(ui: &mut Ui, r: R, label: &str, value: &str, ltr: bool, tab: bool) {
    let t = ui.t;
    ui.cv.text(label, R::new(r.x, r.y, r.w, 16.0), 11.5, 500, Align::Left, t.text3);
    let vr = R::new(r.x, r.y + 17.0, r.w, 20.0);
    if ltr {
        let shown = fit_middle(ui.cv, value, 13.0, 500, r.w);
        ui.cv.text_ltr(&shown, vr, 13.0, 500, Align::Left, t.text);
    } else if tab {
        ui.cv.text_num(value, vr, 13.0, 500, Align::Left, t.text);
    } else {
        ui.cv.text(value, vr, 13.0, 500, Align::Left, t.text);
    }
}

pub fn paint(app: &mut App, ui: &mut Ui, info: &DownloadInfo, s: RowState, r: R, p: Page, op: f32) {
    let t = ui.t;
    let tr = ui.tr;
    let lang = app.lang;
    let id = info.id;
    let x0 = r.x + 62.0;
    let x1 = r.r() - 20.0;
    let w = x1 - x0;
    // parts come in one after another
    let part = |i: usize| ((op - i as f32 * 0.08) / 0.7).clamp(0.0, 1.0);
    let mut y = r.y + 2.0;
    if p == Page::Queue {
        // the segment map: the file as cells; working connections pulse
        let a = part(0);
        let cols = ((w + 2.0) / 9.0).floor().max(8.0) as usize;
        let n = cols * 3;
        let cells = model::cells(info, n);
        let c = ui.color(key(("cellc", id)), state_color(&t, s));
        let ph = if s == RowState::Running { ui.a.phase(1.2) } else { 0.0 };
        let cw = (w + 2.0) / cols as f32 - 2.0;
        for (i, (f, act)) in cells.iter().enumerate() {
            let (cx, cy) = (i % cols, i / cols);
            let cr = R::new(x0 + cx as f32 * (cw + 2.0), y + cy as f32 * 9.0, cw, 7.0);
            let gf = ui.a.tween(key(("cell", id, i)), *f, anim::GLIDE, Ease::Out);
            let mut col = t.track.mix(c, gf);
            if *act {
                let pulse = 0.5 + 0.5 * ((ph + i as f32 * 0.07) * std::f32::consts::TAU).sin();
                col = col.mix(t.accent_hi, 0.4 + 0.5 * pulse);
            }
            ui.cv.fill_round(cr, 2.0, col.fade(a));
        }
        y += 34.0;
        let working = info.segments.iter().filter(|g| g.active).count();
        let line = if matches!(s, RowState::Running | RowState::Connecting) {
            format!("{} {}{}{} {}", fmt::int(info.connections as i64, lang), tr.connections_n, fmt::sep(lang), fmt::int(working as i64, lang), tr.working_n)
        } else if info.total.is_some() {
            format!("{}{}{}", fmt::size(info.downloaded, lang), fmt::sep(lang), fmt::percent(info.progress().unwrap_or(0.0), lang))
        } else {
            String::new()
        };
        ui.cv.text_num(&line, R::new(x0, y, w, 18.0), 12.0, 400, Align::Left, t.text3.fade(a));
        y += 26.0;
        // facts
        let a = part(1);
        ui.cv.push_opacity(a);
        let cols5 = w / 5.0;
        let total = info.total.map(|v| fmt::size(v, lang)).unwrap_or_else(|| tr.size_unknown.into());
        let speed = if s == RowState::Running { fmt::speed(info.speed, lang) } else { "—".into() };
        let left = match (s, info.eta) {
            (RowState::Running, Some(e)) => fmt::eta(e, lang),
            _ => "—".into(),
        };
        let facts = [
            (tr.size, total),
            (tr.downloaded, fmt::size(info.downloaded, lang)),
            (tr.speed, speed),
            (tr.time_left, left),
            (tr.resumable, if info.resumable { tr.yes.into() } else { tr.no.into() }),
        ];
        for (i, (l, v)) in facts.iter().enumerate() {
            fact(ui, R::new(x0 + cols5 * i as f32, y, cols5 - 12.0, 40.0), l, v, false, true);
        }
        ui.cv.pop_layer();
        y += 44.0;
        // link, folder, who added, own limit
        let a = part(2);
        ui.cv.push_opacity(a);
        let lw = w * 0.42;
        fact(ui, R::new(x0, y, lw - 40.0, 40.0), tr.link, &info.url, true, false);
        let cr = R::new(x0 + lw - 36.0, y + 10.0, 28.0, 28.0);
        ui.icon_button(cr, Hit::Detail(id, act::COPY_LINK), ico::COPY, 12.0, t.text2, 0.0);
        ui.tooltip(Hit::Detail(id, act::COPY_LINK), tr.copy_link, cr);
        let who = match (info.source.kind, info.source.by.as_deref()) {
            (SourceKind::Agent, Some(b)) => b.to_string(),
            (SourceKind::Browser, _) => tr.src_browser.into(),
            (SourceKind::Cli, _) | (SourceKind::Agent, None) => tr.src_cli.into(),
            _ => tr.src_user.into(),
        };
        let fx = x0 + lw;
        let fw = w * 0.22;
        fact(ui, R::new(fx, y, fw - 12.0, 40.0), tr.added_by, &who, false, false);
        // own speed limit: a small field + MB/s, applied on Enter or when it loses the keys
        let lx = fx + fw;
        ui.cv.text(tr.own_limit, R::new(lx, y, w - (lx - x0), 16.0), 11.5, 500, Align::Left, t.text3);
        let fid = FieldId::OwnLimit(id);
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let init = if info.speed_limit > 0 { format!("{:.1}", info.speed_limit as f64 / 1048576.0).trim_end_matches(".0").to_string() } else { String::new() };
        let st = app.fields.get(fid, || init);
        ui.field(fid, R::new(lx, y + 17.0, 92.0, 26.0), st, focused, ptr, FieldOpts { placeholder: "—", size: 12.5, clear: false, ..Default::default() });
        ui.cv.text_ltr("MB/s", R::new(lx + 98.0, y + 17.0, 50.0, 26.0), 12.0, 500, Align::Left, t.text2);
        ui.cv.pop_layer();
        y += 52.0;
        // actions: the main one rightmost
        let a = part(3);
        ui.cv.push_opacity(a);
        actions_row(app, ui, info, s, R::new(x0, y, w, 34.0));
        ui.cv.pop_layer();
    } else {
        let a = part(0);
        ui.cv.push_opacity(a);
        let cols4 = w / 4.0;
        let total = info.total.map(|v| fmt::size(v, lang)).unwrap_or_else(|| fmt::size(info.downloaded, lang));
        let kind = tr.kinds[kind_index(&info.category)].to_string();
        let when = info.completed_at.map(|c| fmt::when(c, lang)).unwrap_or_default();
        fact(ui, R::new(x0, y, cols4 - 12.0, 40.0), tr.size, &total, false, true);
        fact(ui, R::new(x0 + cols4, y, cols4 - 12.0, 40.0), tr.file_type, &kind, false, false);
        fact(ui, R::new(x0 + cols4 * 2.0, y, cols4 - 12.0, 40.0), tr.finished_at, &when, false, true);
        let folder = info.path.as_ref().and_then(|p| p.parent()).map(|p| p.display().to_string()).unwrap_or_default();
        fact(ui, R::new(x0 + cols4 * 3.0, y, cols4 - 44.0, 40.0), tr.folder, &folder, true, false);
        let fr = R::new(x0 + cols4 * 4.0 - 36.0, y + 10.0, 28.0, 28.0);
        ui.icon_button(fr, Hit::Detail(id, act::OPEN_DIR), ico::FOLDER, 12.0, t.text2, 0.0);
        ui.tooltip(Hit::Detail(id, act::OPEN_DIR), tr.show_in_folder, fr);
        ui.cv.pop_layer();
        y += 48.0;
        let a = part(1);
        ui.cv.push_opacity(a);
        let lw = w * 0.45;
        fact(ui, R::new(x0, y, lw - 40.0, 40.0), tr.link, &info.url, true, false);
        let cr = R::new(x0 + lw - 36.0, y + 10.0, 28.0, 28.0);
        ui.icon_button(cr, Hit::Detail(id, act::COPY_LINK), ico::COPY, 12.0, t.text2, 0.0);
        ui.tooltip(Hit::Detail(id, act::COPY_LINK), tr.copy_link, cr);
        // checksum: paste and Verify; the result in green or coral
        let cx = x0 + lw;
        let cwid = w - lw;
        ui.cv.text(tr.checksum, R::new(cx, y, 120.0, 16.0), 11.5, 500, Align::Left, t.text3);
        if let Some(ok) = info.checksum_ok {
            let (msg, c) = if ok { (tr.checksum_ok, t.done) } else { (tr.checksum_bad, t.fail) };
            let tw = ui.cv.measure(tr.checksum, 11.5, 500);
            ui.cv.text(msg, R::new(cx + tw + 10.0, y, cwid - tw - 10.0, 16.0), 11.5, 600, Align::Left, c);
        }
        let fid = FieldId::Checksum(id);
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let init = info.checksum.as_ref().map(|c| format!("{}:{}", c.kind.name(), c.hex)).unwrap_or_default();
        let st = app.fields.get(fid, || init);
        let vw = ui.button_w(tr.verify, false);
        ui.field(fid, R::new(cx, y + 17.0, cwid - vw - 8.0, 28.0), st, focused, ptr, FieldOpts { placeholder: tr.checksum_hint, size: 12.5, ..Default::default() });
        ui.button(R::new(cx + cwid - vw, y + 16.0, vw, 30.0), Hit::Detail(id, act::VERIFY), tr.verify, BtnKind::Secondary, None);
        ui.cv.pop_layer();
        y += 62.0;
        let a = part(2);
        ui.cv.push_opacity(a);
        actions_row(app, ui, info, s, R::new(x0, y, w, 34.0));
        ui.cv.pop_layer();
    }
}

fn actions_row(app: &mut App, ui: &mut Ui, info: &DownloadInfo, s: RowState, r: R) {
    let tr = ui.tr;
    let id = info.id;
    let mut x = r.x;
    let mut left = |ui: &mut Ui, code: u8, label: &str, g: u32| {
        let bw = ui.button_w(label, true);
        ui.button(R::new(x, r.y, bw, r.h), Hit::Detail(id, code), label, BtnKind::Ghost, Some(g));
        x += bw + 6.0;
    };
    left(ui, act::REMOVE, tr.remove, ico::DELETE);
    if !model::finished(s) {
        if info.lane == Lane::Now {
            left(ui, act::LATER, tr.move_to_later, ico::MOON);
        } else {
            left(ui, act::LATER, tr.move_to_now, ico::LIST);
        }
    }
    if !matches!(s, RowState::Running | RowState::Connecting | RowState::Verifying) && s != RowState::Missing {
        left(ui, act::RENAME, tr.rename, ico::RENAME);
    }
    // right side: Show in folder, then the main action (rightmost)
    let m = model::main_action(info, s);
    let (label, g) = match m {
        Main::Pause => (tr.pause, ico::PAUSE),
        Main::Resume => (tr.resume, ico::PLAY),
        Main::StartNow => (tr.start_now, ico::PLAY),
        Main::Retry => (tr.retry, ico::RETRY),
        Main::NewLink => (tr.new_link, ico::LINK),
        Main::Open => (tr.open, ico::OPEN_FILE),
        Main::Again => (tr.download_again, ico::DOWNLOAD),
        Main::Busy => (tr.checking, ico::CLOCK),
    };
    let mut rx = r.r();
    if m != Main::Busy {
        let bw = ui.button_w(label, true);
        ui.button(R::new(rx - bw, r.y, bw, r.h), Hit::Detail(id, act::MAIN), label, BtnKind::Primary, Some(g));
        rx -= bw + 8.0;
    }
    if info.path.is_some() && s != RowState::Missing {
        let bw = ui.button_w(tr.show_in_folder, true);
        ui.button(R::new(rx - bw, r.y, bw, r.h), Hit::Detail(id, act::FOLDER), tr.show_in_folder, BtnKind::Secondary, Some(ico::FOLDER));
    }
    let _ = app;
}

// -------------------------------------------------------------------------------------------------------------
// schedule popover (from the Later header)

/// Hit codes inside the schedule popover (Hit::Set).
pub mod sch {
    pub const ON: u16 = 100;
    pub const START_MINUS: u16 = 101;
    pub const START_PLUS: u16 = 102;
    pub const STOP_ON: u16 = 103;
    pub const STOP_MINUS: u16 = 104;
    pub const STOP_PLUS: u16 = 105;
    pub const DAY0: u16 = 110;
    pub const END: u16 = 120;
}

pub fn schedule_popover(app: &mut App, ui: &mut Ui, ps: &PopupState) {
    let t = ui.t;
    let tr = ui.tr;
    let lang = app.lang;
    let s = app.settings.schedule.clone();
    let card = place(ui, ps.anchor, 360.0, 238.0, false);
    pop_card(ui, card, ps.t0);
    let x = card.x + 18.0;
    let w = card.w - 36.0;
    let mut y = card.y + 12.0;
    ui.cv.text(tr.run_by_schedule, R::new(x, y, w - 50.0, 34.0), 13.5, 600, Align::Left, t.text);
    ui.switch(R::new(x, y, w, 34.0), Hit::Set(sch::ON), s.enabled);
    y += 44.0;
    let dim = ui.a.fade(key("sched-dim"), !s.enabled, anim::NORMAL, anim::NORMAL);
    ui.cv.push_opacity(1.0 - 0.5 * dim);
    // start time
    ui.cv.text(tr.start_time, R::new(x, y, 120.0, 32.0), 13.0, 500, Align::Left, t.text2);
    time_stepper(ui, R::new(x + w - 140.0, y, 140.0, 32.0), sch::START_MINUS, sch::START_PLUS, s.start_minute as i64, lang);
    y += 40.0;
    // stop time (optional)
    ui.checkbox(R::new(x, y, 140.0, 32.0), Hit::Set(sch::STOP_ON), s.stop_minute.is_some(), tr.stop_time);
    let sa = ui.a.fade(key("sched-stop"), s.stop_minute.is_some(), anim::NORMAL, anim::NORMAL);
    if sa > 0.01 {
        ui.cv.push_opacity(sa);
        time_stepper(ui, R::new(x + w - 140.0, y, 140.0, 32.0), sch::STOP_MINUS, sch::STOP_PLUS, s.stop_minute.unwrap_or(s.start_minute + 360) as i64, lang);
        ui.cv.pop_layer();
    }
    y += 44.0;
    // days (Persian week order: Saturday first)
    let cw = (w - 6.0 * 6.0) / 7.0;
    for (i, d) in Weekday::ALL.iter().enumerate() {
        let on = s.days.is_empty() || s.days.contains(d);
        let h = Hit::Set(sch::DAY0 + i as u16);
        let k = ui.a.fade(key(("day", i)), on, anim::NORMAL, anim::NORMAL);
        let hv = ui.hov(h);
        let pr = ui.prs(h);
        let r = R::new(x + i as f32 * (cw + 6.0), y, cw, 30.0).scale(1.0 - 0.05 * pr);
        ui.cv.fill_round(r, 15.0, t.later.a(0.18 * k + 0.06 * hv));
        ui.cv.stroke_round(r, 15.0, t.later.fade(0.25 + 0.5 * k), 1.0);
        ui.cv.text(tr.week[i], r, 12.0, 600, Align::Center, t.text2.mix(t.later, k));
        ui.focus_ring(h, r, 15.0);
        ui.hit(r, h);
    }
    y += 42.0;
    ui.cv.text(tr.when_done, R::new(x, y, 140.0, 32.0), 13.0, 500, Align::Left, t.text2);
    let end = later_end_label(app.settings.later_end_action, tr);
    let open = matches!(app.popup.as_ref().map(|p| &p.p), Some(crate::app::Popup::Drop(DropId::LaterEnd)));
    ui.dropdown(R::new(x + w - 170.0, y, 170.0, 32.0), Hit::Set(sch::END), end, open, None);
    ui.cv.pop_layer();
}

pub fn later_end_label(a: LaterEndAction, tr: &crate::i18n::T) -> &'static str {
    match a {
        LaterEndAction::Nothing => tr.end_nothing,
        LaterEndAction::Sleep => tr.end_sleep,
        LaterEndAction::Shutdown => tr.end_shutdown,
        LaterEndAction::Exit => tr.end_exit,
    }
}

fn time_stepper(ui: &mut Ui, r: R, minus: u16, plus: u16, minutes: i64, lang: fmt::Lang) {
    let t = ui.t;
    ui.cv.fill_round(r, r.h / 2.0, t.field);
    ui.cv.stroke_round(r, r.h / 2.0, t.line2, 1.0);
    ui.icon_button(R::new(r.x, r.y, r.h, r.h), Hit::Set(minus), ico::MINUS, 10.0, t.text2, 0.0);
    ui.icon_button(R::new(r.r() - r.h, r.y, r.h, r.h), Hit::Set(plus), ico::ADD, 10.0, t.text2, 0.0);
    // the time glides when it changes
    let v = ui.a.tween(key(("tstep", minus)), minutes as f32, anim::NORMAL, Ease::Out);
    ui.cv.text_num(&fmt::clock(v.round() as i64, lang), R::new(r.x + r.h, r.y, r.w - 2.0 * r.h, r.h), 13.5, 600, Align::Center, t.text);
}

// -------------------------------------------------------------------------------------------------------------
// new link and rename popovers

pub fn new_link_popover(app: &mut App, ui: &mut Ui, ps: &PopupState, id: DownloadId) {
    let t = ui.t;
    let tr = ui.tr;
    let has_ref = app.info(id).and_then(|i| i.referrer.clone()).is_some();
    let card = place(ui, ps.anchor, 420.0, 132.0, true);
    pop_card(ui, card, ps.t0);
    let name = app.info(id).map(model::display_name).unwrap_or_default();
    let title = fit_middle(ui.cv, &name, 13.0, 600, card.w - 36.0);
    ui.cv.text_ltr(&title, R::new(card.x + 18.0, card.y + 12.0, card.w - 36.0, 22.0), 13.0, 600, Align::Left, t.text);
    let fid = FieldId::NewLink(id);
    let focused = app.focus == Some(fid);
    let ptr = if focused { app.fptr.take() } else { None };
    let st = app.fields.get(fid, String::new);
    ui.field(fid, R::new(card.x + 18.0, card.y + 40.0, card.w - 36.0, 34.0), st, focused, ptr, FieldOpts { placeholder: tr.paste_new_link, icon: Some(ico::LINK), pad_l: 34.0, ..Default::default() });
    let bw = ui.button_w(tr.resume, true);
    let by = card.b() - 46.0;
    ui.button(R::new(card.r() - 18.0 - bw, by, bw, 32.0), Hit::Detail(id, act::NEW_LINK), tr.resume, BtnKind::Primary, Some(ico::PLAY));
    if has_ref {
        let ow = ui.button_w(tr.open_source_page, true);
        ui.button(R::new(card.x + 18.0, by, ow, 32.0), Hit::Detail(id, 91), tr.open_source_page, BtnKind::Ghost, Some(ico::GLOBE));
    }
}

pub fn rename_popover(app: &mut App, ui: &mut Ui, ps: &PopupState, id: DownloadId) {
    let tr = ui.tr;
    let card = place(ui, ps.anchor, 380.0, 104.0, true);
    pop_card(ui, card, ps.t0);
    let fid = FieldId::Rename(id);
    let focused = app.focus == Some(fid);
    let ptr = if focused { app.fptr.take() } else { None };
    let name = app.info(id).map(model::display_name).unwrap_or_default();
    let st = app.fields.get(fid, || name);
    ui.field(fid, R::new(card.x + 18.0, card.y + 16.0, card.w - 36.0, 34.0), st, focused, ptr, FieldOpts { placeholder: tr.file_name, ..Default::default() });
    let bw = ui.button_w(tr.rename, false);
    ui.button(R::new(card.r() - 18.0 - bw, card.b() - 46.0, bw, 32.0), Hit::Detail(id, 92), tr.rename, BtnKind::Primary, None);
}

// -------------------------------------------------------------------------------------------------------------
// dropdown lists

pub fn drop_rows(app: &App, d: DropId) -> Vec<MenuRow> {
    let tr = app.t();
    match d {
        DropId::Language => vec![MenuRow::new(0, "English", None).check(!app.lang.fa()), MenuRow::new(1, "فارسی", None).check(app.lang.fa())],
        DropId::LaterEnd => [LaterEndAction::Nothing, LaterEndAction::Sleep, LaterEndAction::Shutdown, LaterEndAction::Exit]
            .iter()
            .enumerate()
            .map(|(i, a)| MenuRow::new(i as u16, later_end_label(*a, tr), None).check(app.settings.later_end_action == *a))
            .collect(),
        DropId::AddFolder(card) => {
            let cur = app.card_by_id(card).and_then(|c| c.dir.clone());
            let mut v = vec![MenuRow::new(0, tr.by_type, Some(ico::LIST)).check(cur.is_none())];
            for (i, d) in app.prefs.recent_dirs.iter().enumerate() {
                v.push(MenuRow::new(10 + i as u16, &d.display().to_string(), Some(ico::FOLDER)).check(cur.as_ref() == Some(d)));
            }
            v.push(MenuRow::sep());
            v.push(MenuRow::new(1, tr.browse, Some(ico::FOLDER)));
            v
        }
        DropId::StartTime | DropId::StopTime => vec![],
    }
}

pub fn dropdown_popup(app: &mut App, ui: &mut Ui, ps: &PopupState, d: DropId) {
    let rows = drop_rows(app, d);
    let w = match d {
        DropId::AddFolder(_) => ps.anchor.w.max(320.0),
        _ => ps.anchor.w.max(170.0),
    };
    let r = place(ui, ps.anchor, w, menu_h(&rows), false);
    ui.menu(r, ps.t0, &rows, key(("drop", format!("{d:?}"))));
}

/// The rest of the app asks "is this the add folder dropdown of that card".
impl App {
    pub fn card_by_id(&self, id: u64) -> Option<&crate::app::AddCard> {
        self.omni_add.iter().chain(self.asks.iter().map(|a| &a.0)).find(|c| c.id == id)
    }
    pub fn card_by_id_mut(&mut self, id: u64) -> Option<&mut crate::app::AddCard> {
        if self.omni_add.as_ref().is_some_and(|c| c.id == id) {
            return self.omni_add.as_mut();
        }
        self.asks.iter_mut().map(|a| &mut a.0).find(|c| c.id == id)
    }
}

/// The opened row's open/close spring, for layout code that needs it without a Ui.
pub fn _open_amount(ui: &mut Ui, id: DownloadId, open: bool) -> f32 {
    ui.a.spring(key(("open", id)), if open { 1.0 } else { 0.0 }, Spring::Gentle)
}
