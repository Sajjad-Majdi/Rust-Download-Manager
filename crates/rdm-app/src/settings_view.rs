//! The settings: five sections, one line per setting, no texts under them.

use rdm_core::LaterEndAction;

use crate::anim::{NORMAL, Spring, key};
use crate::app::{App, Item, Pick};
use crate::fmt;
use crate::gfx::{Align, R};
use crate::theme::{ACCENTS, Theme};
use crate::ui::{Btn, FieldId, FieldOpts, Hit, Page, Set, Ui, ic};
use crate::view::{field, scrollbar};

const LINE: f32 = 50.0;

struct Pen {
    x: f32,
    w: f32,
    y: f32,
    y0: f32,
    first: bool,
}

pub fn page(ui: &mut Ui, app: &mut App, body: R) {
    let t = ui.tr;
    let th = ui.th.clone();
    let live = app.page == Page::Settings;
    let names = [(ic::TUNE, t.general), (ic::BOTTOM, t.downloads), (ic::GLOBE, t.browser), (ic::PLUG, t.network), (ic::GEAR, t.advanced)];
    // sections: a list on the left, a row of icons when the window is narrow
    let narrow = body.w < 720.0;
    let total = (body.w - 40.0).min(860.0);
    let x0 = (body.cx() - total / 2.0).round();
    let (sx, sw) = if narrow { (x0, total) } else { (x0, 176.0) };
    let cell = |k: usize| if narrow { R::new(sx + k as f32 * (sw / 5.0), body.y + 8.0, sw / 5.0, 34.0) } else { R::new(sx, body.y + 14.0 + k as f32 * 40.0, sw, 36.0) };
    let c = cell(app.section as usize);
    let tx = ui.a.spring(key("secx"), c.x, Spring::Bouncy);
    let ty = ui.a.spring(key("secy"), c.y, Spring::Bouncy);
    ui.cv.fill_round(R::new(tx, ty, c.w, c.h), 9.0, th.tint);
    for (k, (g, n)) in names.iter().enumerate() {
        let r = cell(k);
        let h = Hit::Set(Set::Section(k as u8));
        let (hv, _) = ui.hot(h);
        let on = ui.a.fade(key(("seco", k)), app.section == k as u8, NORMAL, NORMAL);
        ui.cv.fill_round(r, 9.0, th.text.a(0.05 * hv * (1.0 - on)));
        let c = th.text2.mix(th.text, on.max(hv));
        if narrow {
            ui.cv.text(n, r, 13.0, if on > 0.5 { 600 } else { 400 }, Align::Center, c);
        } else {
            ui.cv.glyph(*g, R::new(r.x + 10.0, r.y, 18.0, r.h), 15.0, th.text2.mix(th.accent, on));
            ui.cv.text(n, R::new(r.x + 38.0, r.y, r.w - 44.0, r.h), 13.5, if on > 0.5 { 600 } else { 400 }, Align::Left, c);
        }
        ui.ring(h, r, 9.0);
        ui.hit(r, h);
    }
    let view = if narrow { R::new(0.0, body.y + 48.0, body.w, body.h - 48.0) } else { R::new(x0 + sw + 20.0 - 8.0, body.y, body.w - x0 - sw - 12.0, body.h) };
    let (cx, cw) = if narrow { (x0, total) } else { (x0 + sw + 20.0, total - sw - 20.0) };
    if live {
        ui.hits.push((view, Hit::Scrollbar));
        app.anchors.insert((crate::app::Win::Main, Hit::Scrollbar), view);
    }
    let sc = ui.a.spring(key("sc_set"), app.scroll[3], Spring::Snappy);
    let fade = ui.a.appear(key(("secin", app.section)), live, 0.24);
    for k in 0..5u8 {
        if k != app.section {
            ui.a.forget(key(("secin", k)));
        }
    }
    ui.cv.clip(view);
    ui.hit_clip = Some(view);
    if fade < 0.99 {
        ui.cv.push_opacity(fade);
    }
    let mut p = Pen { x: cx, w: cw, y: view.y + 14.0 - sc + 8.0 * (1.0 - fade), y0: 0.0, first: true };
    let start = p.y;
    match app.section {
        0 => general(ui, app, &mut p),
        1 => downloads(ui, app, &mut p),
        2 => browser(ui, app, &mut p),
        3 => network(ui, app, &mut p),
        _ => advanced(ui, app, &mut p),
    }
    if fade < 0.99 {
        ui.cv.pop_layer();
    }
    ui.cv.unclip();
    ui.hit_clip = None;
    if live {
        app.scroll_max[3] = (p.y - start + 30.0 - view.h).max(0.0);
        app.scroll[3] = app.scroll[3].clamp(0.0, app.scroll_max[3]);
    }
    scrollbar(ui, app, Page::Settings, view, sc);
}

/// Starts a card for `n` lines.
fn group(ui: &mut Ui, p: &mut Pen, h: f32) {
    if !p.first {
        p.y += 14.0;
    }
    p.first = false;
    p.y0 = p.y;
    let r = R::new(p.x, p.y, p.w, h);
    ui.cv.shadow(r, 12.0, 1.0, 4.0, if ui.th.dark { 0.2 } else { 0.05 });
    ui.cv.fill_round(r, 12.0, ui.th.card);
    ui.cv.stroke_round(r, 12.0, ui.th.line, ui.cv.hair().max(0.8));
}

/// One line: its label on the left; returns the room for the control.
fn line(ui: &mut Ui, p: &mut Pen, label: &str) -> R {
    let r = R::new(p.x + 18.0, p.y, p.w - 36.0, LINE);
    if p.y > p.y0 + 1.0 {
        ui.cv.fill(R::new(r.x, r.y, r.w, ui.cv.hair()), ui.th.line);
    }
    ui.cv.text(label, r, 13.5, 400, Align::Left, ui.th.text);
    p.y += LINE;
    r
}

fn sw(ui: &mut Ui, p: &mut Pen, label: &str, s: Set, on: bool) {
    let r = line(ui, p, label);
    ui.switch(Hit::Set(s), r, on);
}

fn dropv(ui: &mut Ui, app: &App, r: R, h: Hit, icon: u32, label: &str) {
    let w = ui.drop_w(label, icon).max(130.0).min(r.w * 0.7);
    let open = app.popup.as_ref().is_some_and(|p| p.owner == h && p.leave.is_none());
    let label = ui.middle(label, w - 38.0 - if icon != 0 { 23.0 } else { 0.0 }, 13.0, 400);
    ui.drop(h, R::new(r.r() - w, r.y + 8.0, w, 34.0), icon, &label, open);
}

fn general(ui: &mut Ui, app: &mut App, p: &mut Pen) {
    let t = ui.tr;
    group(ui, p, LINE * 3.0);
    let r = line(ui, p, t.language);
    let w = 220.0f32.min(r.w * 0.62);
    ui.seg(&[Hit::Set(Set::Lang(0)), Hit::Set(Set::Lang(1))], &["English", "فارسی"], app.lang.fa() as usize, R::new(r.r() - w, r.y + 8.0, w, 34.0));
    let r = line(ui, p, t.theme);
    let k = match app.settings.theme {
        rdm_core::Theme::System => 0,
        rdm_core::Theme::Light => 1,
        rdm_core::Theme::Dark => 2,
    };
    let w = 260.0f32.min(r.w * 0.68);
    ui.seg(&[Hit::Set(Set::Theme(0)), Hit::Set(Set::Theme(1)), Hit::Set(Set::Theme(2))], &[t.system, t.light, t.dark], k, R::new(r.r() - w, r.y + 8.0, w, 34.0));
    let r = line(ui, p, t.accent);
    let cur = crate::theme::accent_index(&app.prefs.accent);
    let step = 30.0;
    let x0 = r.r() - step * ACCENTS.len() as f32 + 4.0;
    for k in 0..ACCENTS.len() {
        let c = Theme::new(ui.th.dark, k).accent;
        let b = R::new(x0 + k as f32 * step, r.cy() - 13.0, 26.0, 26.0);
        let h = Hit::Set(Set::Accent(k as u8));
        let (hv, pr) = ui.hot(h);
        let on = ui.a.spring(key(("acc", k)), if k == cur { 100.0 } else { 0.0 }, Spring::Bouncy) / 100.0;
        ui.cv.circle(b.cx(), b.cy(), 9.0 + hv - pr + 0.5 * on, c);
        if on > 0.02 {
            ui.cv.ring_full(b.cx(), b.cy(), 9.0 + 3.5 * on, c, 2.0);
        }
        ui.ring(h, b, 13.0);
        ui.hit(b, h);
        ui.tip(h, b, t.accents[k]);
    }

    group(ui, p, LINE * 2.0);
    sw(ui, p, t.autostart, Set::Autostart, app.prefs.autostart);
    sw(ui, p, t.keep_tray, Set::KeepTray, app.prefs.keep_in_tray);

    // three choices under one name
    p.y += 14.0;
    ui.cv.text(t.notify, R::new(p.x + 4.0, p.y, p.w, 22.0), 13.0, 600, Align::Left, ui.th.text);
    p.y += 14.0;
    group(ui, p, LINE * 3.0);
    sw(ui, p, t.n_finished, Set::NotifyFinished, app.prefs.notify_finished);
    sw(ui, p, t.n_failed, Set::NotifyFailed, app.prefs.notify_failed);
    sw(ui, p, t.n_later, Set::NotifyLater, app.prefs.notify_later);
}

fn downloads(ui: &mut Ui, app: &mut App, p: &mut Pen) {
    let t = ui.tr;
    let s = app.settings.clone();
    group(ui, p, LINE * 2.0);
    let r = line(ui, p, t.dl_folder);
    dropv(ui, app, r, Hit::Set(Set::Folder), ic::FOLDER, &s.download_dir.display().to_string());
    sw(ui, p, t.sort_type, Set::SortType, s.sort_by_type);
    group(ui, p, LINE * 2.0);
    let r = line(ui, p, t.at_once);
    ui.stepper(Hit::Set(Set::AtOnce(-1)), Hit::Set(Set::AtOnce(1)), R::new(r.r() - 124.0, r.y + 8.0, 124.0, 34.0), &fmt::int(s.max_concurrent as i64, app.lang));
    let r = line(ui, p, t.per_download);
    ui.stepper(Hit::Set(Set::Conns(-1)), Hit::Set(Set::Conns(1)), R::new(r.r() - 124.0, r.y + 8.0, 124.0, 34.0), &fmt::int(s.connections as i64, app.lang));
    let h = ui.a.spring(key("triesh"), if s.auto_retry { LINE } else { 0.0 }, Spring::Snappy);
    group(ui, p, LINE * 3.0 + h);
    sw(ui, p, t.resume_start, Set::ResumeStart, s.resume_on_start);
    sw(ui, p, t.keep_awake, Set::KeepAwake, s.keep_awake);
    sw(ui, p, t.auto_retry, Set::AutoRetry, s.auto_retry);
    if h > 1.0 {
        ui.cv.push_opacity(h / LINE);
        let y = p.y;
        let r = line(ui, p, t.tries);
        dropv(ui, app, r, Hit::Set(Set::Tries), 0, &tries_label(app, s.auto_retry_max));
        p.y = y + h;
        ui.cv.pop_layer();
    }
}

pub fn tries_label(app: &App, n: u32) -> String {
    if n == 0 { app.t().unlimited.into() } else { fmt::int(n as i64, app.lang) }
}

fn browser(ui: &mut Ui, app: &mut App, p: &mut Pen) {
    let t = ui.tr;
    let th = ui.th.clone();
    let ok = app.prefs.browser_seen > 0;
    group(ui, p, LINE * 3.0);
    let r = line(ui, p, "Chrome, Edge");
    let c = if ok { th.good } else { th.text3 };
    let s = if ok { t.connected } else { t.not_connected };
    let w = ui.cv.measure(s, 13.5, 500);
    ui.cv.circle(r.r() - w - 14.0, r.cy(), 4.0, c);
    ui.swap(key("brs"), s, R::new(r.r() - w - 2.0, r.y, w + 2.0, r.h), 13.5, 500, Align::Left, th.text2);
    sw(ui, p, t.catch_on, Set::Catch, app.settings.catch.on);
    sw(ui, p, t.ask_each, Set::AskEach, app.settings.catch.ask_each);

    // the way to connect: three steps, each with its own button
    p.y += 14.0;
    ui.cv.text(t.connect, R::new(p.x + 4.0, p.y, p.w - 200.0, 34.0), 13.0, 600, Align::Left, th.text);
    ui.seg(&[Hit::Set(Set::Browser(0)), Hit::Set(Set::Browser(1))], &["Chrome", "Edge"], app.ext_browser as usize, R::new(p.x + p.w - 170.0, p.y, 170.0, 34.0));
    p.y += 28.0;
    let have = app.sys.extension_dir().is_some();
    if !have {
        group(ui, p, LINE);
        let r = R::new(p.x + 18.0, p.y, p.w - 36.0, LINE);
        ui.cv.glyph(ic::WARN, R::new(r.x, r.y, 18.0, r.h), 15.0, th.warn_text);
        ui.cv.text(t.ext_missing, R::new(r.x + 28.0, r.y, r.w - 28.0, r.h), 13.5, 400, Align::Left, th.text);
        p.y += LINE;
        return;
    }
    group(ui, p, LINE * 3.0);
    for (k, s) in [t.step1, t.step2, t.step3].iter().enumerate() {
        let r = line(ui, p, "");
        ui.cv.circle(r.x + 11.0, r.cy(), 11.0, th.tint);
        ui.cv.text(&fmt::int(k as i64 + 1, app.lang), R::new(r.x, r.y, 22.0, r.h), 12.5, 600, Align::Center, th.text);
        let btn = match k {
            0 => Some((Hit::Set(Set::CopyAddress), if app.ext_browser == 0 { "chrome://extensions" } else { "edge://extensions" }, ic::COPY)),
            2 => Some((Hit::Set(Set::OpenExt), t.open_folder, ic::FOLDER_OPEN)),
            _ => None,
        };
        let mut w = r.w - 34.0;
        if let Some((h, l, g)) = btn {
            let bw = ui.btn_w(l, g);
            ui.btn(h, R::new(r.r() - bw, r.y + 8.0, bw, 34.0), g, l, Btn::Tonal);
            w -= bw + 10.0;
        }
        let lines = if ui.cv.measure(s, 13.5, 400) > w { 2 } else { 1 };
        if lines == 1 {
            ui.cv.text(s, R::new(r.x + 34.0, r.y, w, r.h), 13.5, 400, Align::Left, th.text);
        } else {
            ui.cv.text_wrap(s, R::new(r.x + 34.0, r.y + 6.0, w, r.h - 6.0), 13.0, 400, Align::Left, th.text, 2);
        }
    }
}

fn network(ui: &mut Ui, app: &mut App, p: &mut Pen) {
    let t = ui.tr;
    let th = ui.th.clone();
    let own = app.proxy_kind >= 2;
    let o = ui.a.spring(key("pxo"), if own { 100.0 } else { 0.0 }, Spring::Snappy) / 100.0;
    let extra = 112.0 * o;
    group(ui, p, LINE * 2.0 + extra);
    let r = line(ui, p, t.proxy);
    let w = 330.0f32.min(r.w - 70.0);
    ui.seg(&[Hit::Set(Set::Proxy(0)), Hit::Set(Set::Proxy(1)), Hit::Set(Set::Proxy(2)), Hit::Set(Set::Proxy(3))], &[t.system, t.direct, "HTTP", "SOCKS5"], app.proxy_kind as usize, R::new(r.r() - w, r.y + 8.0, w, 34.0));
    if o > 0.02 {
        ui.cv.push_opacity(o.clamp(0.0, 1.0));
        let was = ui.dead;
        ui.dead |= !own;
        let x = p.x + 18.0;
        let w = p.w - 36.0;
        let y = p.y + 2.0;
        let pw = 110.0;
        let half = (w - 10.0) / 2.0;
        field(ui, app, FieldId::ProxyHost, R::new(x, y, w - pw - 10.0, 36.0), FieldOpts { hint: t.host, ..Default::default() });
        field(ui, app, FieldId::ProxyPort, R::new(x + w - pw, y, pw, 36.0), FieldOpts { hint: t.port, ..Default::default() });
        field(ui, app, FieldId::ProxyUser, R::new(x, y + 50.0, half, 36.0), FieldOpts { hint: t.user, ..Default::default() });
        field(ui, app, FieldId::ProxyPass, R::new(x + half + 10.0, y + 50.0, half, 36.0), FieldOpts { hint: t.password, secret: true, ..Default::default() });
        ui.dead = was;
        ui.cv.pop_layer();
    }
    p.y += extra;
    // the test and its answer on one line
    let r = R::new(p.x + 18.0, p.y, p.w - 36.0, LINE);
    ui.cv.fill(R::new(r.x, r.y, r.w, ui.cv.hair()), th.line);
    p.y += LINE;
    let bw = ui.btn_w(t.test, 0).max(90.0);
    ui.btn(Hit::Set(Set::ProxyTest), R::new(r.r() - bw, r.y + 8.0, bw, 34.0), 0, t.test, Btn::Tonal);
    let (s, c) = match &app.proxy_test {
        None => (String::new(), th.text2),
        Some((_, None)) => (t.testing.to_string(), th.text2),
        Some((_, Some(Ok(ms)))) => (format!("{}{}{} ms", t.test_ok, fmt::sep(app.lang), fmt::int(*ms as i64, app.lang)), th.good),
        Some((_, Some(Err(_)))) => (t.test_bad.to_string(), th.bad_text),
    };
    let mut tx = r.x;
    if matches!(app.proxy_test, Some((_, None))) {
        ui.spinner(tx + 7.0, r.cy(), 6.0, th.accent, 2.0);
        tx += 24.0;
    }
    ui.swap(key("pxt"), &s, R::new(tx, r.y, r.w - bw - 30.0, r.h), 13.5, 500, Align::Left, c);

    group(ui, p, LINE);
    sw(ui, p, t.smart_route, Set::SmartRoute, app.settings.smart_route);
}

fn advanced(ui: &mut Ui, app: &mut App, p: &mut Pen) {
    let t = ui.tr;
    let s = app.settings.clone();
    let l = app.lang;
    let secs = |n: u64| if l.fa() { format!("{} {}", fmt::int(n as i64, l), t.seconds) } else { format!("{n} s") };
    group(ui, p, LINE * 4.0);
    let r = line(ui, p, t.min_part);
    dropv(ui, app, r, Hit::Set(Set::MinPart), 0, &fmt::size(s.min_segment_size, l));
    let r = line(ui, p, t.net_tries);
    dropv(ui, app, r, Hit::Set(Set::NetTries), 0, &fmt::int(s.max_retries as i64, l));
    let r = line(ui, p, t.timeout);
    dropv(ui, app, r, Hit::Set(Set::Timeout), 0, &secs(s.read_timeout_secs));
    let r = line(ui, p, t.save_every);
    dropv(ui, app, r, Hit::Set(Set::SaveEvery), 0, &secs(s.checkpoint_secs));
    group(ui, p, LINE * 2.0);
    let r = line(ui, p, t.user_agent);
    let w = r.w - 130.0;
    field(ui, app, FieldId::Agent, R::new(r.r() - w, r.y + 8.0, w, 34.0), FieldOpts { size: 13.0, ..Default::default() });
    let r = line(ui, p, t.log_file);
    let bw = ui.btn_w(t.open, 0);
    ui.btn(Hit::Set(Set::Log), R::new(r.r() - bw, r.y + 8.0, bw, 34.0), 0, t.open, Btn::Tonal);
    p.y += 14.0;
    let bw = ui.btn_w(t.restore_def, ic::UNDO);
    ui.btn(Hit::Set(Set::Defaults), R::new(p.x + p.w - bw, p.y, bw, 34.0), ic::UNDO, t.restore_def, Btn::Plain);
    p.y += 40.0;
}

/// The list a settings button opens.
pub fn menu(app: &App, s: Set) -> Vec<Item> {
    let st = &app.settings;
    let l = app.lang;
    let secs = |n: u64| if l.fa() { format!("{} {}", fmt::int(n as i64, l), app.t().seconds) } else { format!("{n} s") };
    match s {
        Set::Tries => [3u32, 10, 30, 100, 0].iter().map(|n| Item::new(0, &tries_label(app, *n), Pick::Tries(*n)).check(st.auto_retry_max == *n)).collect(),
        Set::MinPart => [1u64, 2, 5, 10, 25].iter().map(|n| n * 1024 * 1024).map(|n| Item::new(0, &fmt::size(n, l), Pick::MinPart(n)).check(st.min_segment_size == n)).collect(),
        Set::NetTries => [3u32, 5, 8, 15, 30].iter().map(|n| Item::new(0, &fmt::int(*n as i64, l), Pick::NetTries(*n)).check(st.max_retries == *n)).collect(),
        Set::Timeout => [10u64, 30, 60, 120].iter().map(|n| Item::new(0, &secs(*n), Pick::Timeout(*n)).check(st.read_timeout_secs == *n)).collect(),
        Set::SaveEvery => [5u64, 15, 30, 60].iter().map(|n| Item::new(0, &secs(*n), Pick::SaveEvery(*n)).check(st.checkpoint_secs == *n)).collect(),
        _ => vec![],
    }
}

pub fn end_menu(app: &App) -> Vec<Item> {
    [LaterEndAction::Nothing, LaterEndAction::Sleep, LaterEndAction::Shutdown, LaterEndAction::Exit].into_iter().map(|a| Item::new(0, app.end_label(a), Pick::EndAction(a)).check(app.settings.later_end_action == a)).collect()
}
