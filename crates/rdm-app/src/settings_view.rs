//! The settings: six sections, one line per setting, no texts under them.


use crate::anim::{NORMAL, Spring, key};
use crate::app::{App, Item, Pick};
use crate::fmt;
use crate::gfx::{Align, C, R};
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
    let names = [t.general, t.downloads, t.browser, t.agents, t.network, t.advanced];
    // the sections: a row on top (the pages have the side bar)
    let total = (body.w - 40.0).min(860.0);
    let x0 = (body.cx() - total / 2.0).round();
    let cw = (total / 6.0).min(124.0);
    let cell = |k: usize| R::new(x0 + k as f32 * cw, body.y + 10.0, cw, 34.0);
    let c = cell(app.section as usize);
    let tx = ui.a.spring(key("secx"), c.x, Spring::Bouncy);
    let ty = ui.a.spring(key("secy"), c.y, Spring::Bouncy);
    ui.cv.fill_round(R::new(tx, ty, c.w, c.h), 9.0, th.tint);
    for (k, n) in names.iter().enumerate() {
        let r = cell(k);
        let h = Hit::Set(Set::Section(k as u8));
        let (hv, pr) = ui.hot(h);
        let on = ui.a.fade(key(("seco", k)), app.section == k as u8, NORMAL, NORMAL);
        ui.cv.fill_round(r, 9.0, th.text.a((0.05 * hv + 0.05 * pr) * (1.0 - on)));
        let old = ui.cv.push_scale(1.0 - 0.04 * pr, r.cx(), r.cy());
        let c = th.text2.mix(th.text, on.max(hv));
        ui.cv.text(n, r, 13.0, if on > 0.5 { 600 } else { 400 }, Align::Center, c);
        ui.cv.set_transform(old);
        ui.ring(h, r, 9.0);
        ui.hit(r, h);
    }
    let view = R::new(body.x, body.y + 50.0, body.w, body.h - 50.0);
    let (cx, cw) = (x0, total);
    if live {
        ui.hits.push((view, Hit::Scrollbar));
        app.anchors.insert((crate::app::Win::Main, Hit::Scrollbar), view);
    }
    let sc = ui.a.spring(key("sc_set"), app.scroll[3], Spring::Snappy);
    let fade = ui.a.appear(key(("secin", app.section)), live, 0.24);
    for k in 0..6u8 {
        if k != app.section {
            ui.a.forget(key(("secin", k)));
        }
    }
    ui.cv.clip(view);
    ui.hit_clip = Some(view);
    // the new section glides up into place; fading it in from nothing would blink
    let mut p = Pen { x: cx, w: cw, y: view.y + 14.0 - sc + 14.0 * (1.0 - fade), y0: 0.0, first: true };
    let start = p.y;
    match app.section {
        0 => general(ui, app, &mut p),
        1 => downloads(ui, app, &mut p),
        2 => browser(ui, app, &mut p),
        3 => agents(ui, app, &mut p),
        4 => network(ui, app, &mut p),
        _ => advanced(ui, app, &mut p),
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

    group(ui, p, LINE * 3.0);
    sw(ui, p, t.autostart, Set::Autostart, app.prefs.autostart);
    sw(ui, p, t.keep_tray, Set::KeepTray, app.prefs.keep_in_tray);
    sw(ui, p, t.sections, Set::Sections, app.prefs.sections);

    // the choices under one name
    p.y += 14.0;
    ui.cv.text(t.notify, R::new(p.x + 4.0, p.y, p.w, 22.0), 13.0, 600, Align::Left, ui.th.text);
    p.y += 14.0;
    group(ui, p, LINE * 4.0);
    sw(ui, p, t.n_caught, Set::NotifyCaught, app.prefs.notify_caught);
    sw(ui, p, t.n_finished, Set::NotifyFinished, app.prefs.notify_finished);
    sw(ui, p, t.n_failed, Set::NotifyFailed, app.prefs.notify_failed);
    sw(ui, p, t.n_later, Set::NotifyLater, app.prefs.notify_later);
    version(ui, app, p);
}

/// The version of the app in small letters under everything, with the way to a newer one.
fn version(ui: &mut Ui, app: &App, p: &mut Pen) {
    use crate::update::{State, VERSION};
    let t = ui.tr;
    let th = ui.th.clone();
    let l = app.lang;
    let st = &app.update;
    // the points of a version are no decimal points
    let digits = |v: &str| v.split('.').map(|n| fmt::digits(n, l)).collect::<Vec<_>>().join(".");
    p.y += 10.0;
    let own = format!("RDM {}", digits(VERSION));
    let (say, c) = match st {
        State::Quiet => (String::new(), th.text2),
        State::Checking => (t.up_checking.to_string(), th.text2),
        State::Newest => (t.up_newest.to_string(), th.good),
        State::CheckFailed => (t.up_unreachable.to_string(), th.bad_text),
        State::Unverified => (t.up_unverified.to_string(), th.bad_text),
        State::Ready(o) => (format!("{} {} {}", t.version, digits(&o.version), t.up_ready), th.accent),
        State::Getting(_, n) => (format!("{} {}", t.up_getting, fmt::percent(*n as f64, l)), th.text2),
        State::Installing(_) => (t.up_installing.to_string(), th.text2),
        State::GetFailed(_) => (t.up_failed.to_string(), th.bad_text),
    };
    let r = R::new(p.x + 4.0, p.y, p.w - 8.0, 34.0);
    let (label, kind) = if st.offer().is_some() { (t.up_get, Btn::Primary) } else { (t.up_check, Btn::Plain) };
    let bw = ui.btn_w(label, 0);
    let dead = ui.dead;
    ui.dead |= st.busy();
    if st.busy() {
        ui.spinner(r.r() - 17.0, r.cy(), 7.0, th.accent, 2.0);
    } else {
        ui.btn(Hit::Set(Set::Update), R::new(r.r() - bw, r.y, bw, r.h), 0, label, kind);
    }
    ui.dead = dead;
    let own_w = ui.cv.measure(&own, 12.5, 500);
    ui.cv.text(&own, r, 12.5, 500, Align::Left, th.text2);
    ui.swap(key("upd"), &say, R::new(r.x + own_w + 14.0, r.y, r.w - own_w - bw - 24.0, r.h), 12.5, 500, Align::Left, c);
    p.y += r.h;
    // what the newer one brings
    if let State::Ready(o) = st {
        for n in &o.notes {
            ui.cv.circle(r.x + 5.0, p.y + 11.0, 1.8, th.text3);
            ui.cv.text(n, R::new(r.x + 14.0, p.y, r.w - 14.0, 22.0), 12.5, 400, Align::Left, th.text2);
            p.y += 22.0;
        }
    }
}

const TYPE_LINE: f32 = 42.0;

/// The folders files are sorted into, each with its endings; `h` of its full height is open.
fn types(ui: &mut Ui, app: &mut App, p: &mut Pen, s: &rdm_core::Settings, h: f32, full: f32) {
    let t = ui.tr;
    let th = ui.th.clone();
    let area = R::new(p.x, p.y, p.w, h);
    ui.cv.clip(area);
    let clip = ui.hit_clip;
    ui.hit_clip = clip.map(|c| {
        let (y0, y1) = (c.y.max(area.y), c.b().min(area.b()));
        R::new(c.x, y0, c.w, (y1 - y0).max(0.0))
    });
    ui.cv.push_opacity((h / full).clamp(0.0, 1.0));
    let was = ui.dead;
    ui.dead |= !s.sort_by_type;
    let (x, x1) = (p.x + 18.0, p.x + p.w - 18.0);
    let head = R::new(x, p.y, x1 - x, TYPE_LINE);
    let aw = ui.btn_w(t.type_add, ic::ADD);
    let dw = ui.btn_w(t.type_default, 0);
    ui.cv.text(t.types, R::new(x, head.y, head.w - aw - dw - 16.0, head.h), 12.5, 500, Align::Left, th.text2);
    ui.btn(Hit::Set(Set::TypeDefaults), R::new(x1 - aw - 6.0 - dw, head.y + 4.0, dw, 34.0), 0, t.type_default, Btn::Plain);
    ui.btn(Hit::Set(Set::TypeAdd), R::new(x1 - aw, head.y + 4.0, aw, 34.0), ic::ADD, t.type_add, Btn::Tonal);
    let nw = ((x1 - x) * 0.27).clamp(120.0, 200.0);
    for (k, c) in s.categories.iter().enumerate() {
        // a new one comes in on top and the others make room; the rows below a deleted one close up
        let y = ui.a.spring(key(("typey", &c.key)), (k + 1) as f32 * TYPE_LINE, Spring::Snappy);
        let o = ui.a.appear(key(("typein", &c.key)), true, NORMAL);
        let r = R::new(x, p.y + y, x1 - x, TYPE_LINE);
        ui.cv.push_opacity(o);
        ui.cv.glyph(ic::kind(&c.key), R::new(r.x, r.y, 18.0, r.h), 15.0, th.text2);
        field(ui, app, FieldId::TypeName(k as u8), R::new(r.x + 30.0, r.y + 4.0, nw, 34.0), FieldOpts { size: 13.0, ..Default::default() });
        let ex = r.x + 38.0 + nw;
        field(ui, app, FieldId::TypeExt(k as u8), R::new(ex, r.y + 4.0, x1 - 38.0 - ex, 34.0), FieldOpts { size: 13.0, hint: ".mp3, .wav", ..Default::default() });
        ui.icon_btn(Hit::Set(Set::TypeDel(k as u8)), R::new(x1 - 32.0, r.y + 5.0, 32.0, 32.0), ic::TRASH, 13.0, th.text2, t.type_del);
        ui.cv.pop_layer();
    }
    // deleted ones fade out where they stood
    let now = ui.a.now;
    const OUT: f32 = 0.16;
    app.type_ghosts.retain(|g| ((now - g.2) as f32) < OUT);
    for (c, k, t0) in &app.type_ghosts {
        let o = 1.0 - (ui.a.since(*t0, OUT) / OUT).clamp(0.0, 1.0);
        let r = R::new(x - 14.0 * (1.0 - o), p.y + (*k + 1) as f32 * TYPE_LINE, x1 - x, TYPE_LINE);
        let ex = r.x + 38.0 + nw;
        let ext = c.extensions.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ");
        ui.cv.push_opacity(o);
        ui.cv.glyph(ic::kind(&c.key), R::new(r.x, r.y, 18.0, r.h), 15.0, th.text2);
        for (b, s) in [(R::new(r.x + 30.0, r.y + 4.0, nw, 34.0), &c.folder), (R::new(ex, r.y + 4.0, r.r() - 38.0 - ex, 34.0), &ext)] {
            ui.cv.fill_round(b, 8.0, th.field);
            ui.cv.stroke_round(b, 8.0, th.line2, 1.0);
            ui.cv.text_ltr(s, b.inset(11.0, 0.0), 13.0, 400, Align::Left, th.text);
        }
        ui.cv.pop_layer();
    }
    ui.dead = was;
    ui.cv.pop_layer();
    ui.hit_clip = clip;
    ui.cv.unclip();
    p.y += h;
}

fn downloads(ui: &mut Ui, app: &mut App, p: &mut Pen) {
    let t = ui.tr;
    let s = app.settings.clone();
    let types_h = TYPE_LINE * (s.categories.len() + 1) as f32 + 12.0;
    let open = ui.a.spring(key("typesh"), if s.sort_by_type { types_h } else { 0.0 }, Spring::Snappy).max(0.0);
    group(ui, p, LINE * 2.0 + open);
    let r = line(ui, p, t.dl_folder);
    dropv(ui, app, r, Hit::Set(Set::Folder), ic::FOLDER, &s.download_dir.display().to_string());
    sw(ui, p, t.sort_type, Set::SortType, s.sort_by_type);
    if open > 1.0 {
        types(ui, app, p, &s, open, types_h);
    }
    group(ui, p, LINE * 3.0);
    let r = line(ui, p, t.at_once);
    ui.stepper(Hit::Set(Set::AtOnce(-1)), Hit::Set(Set::AtOnce(1)), R::new(r.r() - 124.0, r.y + 8.0, 124.0, 34.0), &fmt::int(s.max_concurrent as i64, app.lang));
    let r = line(ui, p, t.per_download);
    ui.stepper(Hit::Set(Set::Conns(-1)), Hit::Set(Set::Conns(1)), R::new(r.r() - 124.0, r.y + 8.0, 124.0, 34.0), &fmt::int(s.connections as i64, app.lang));
    // all queues together
    let r = line(ui, p, t.total_limit);
    let l = app.limit_text(s.speed_limit);
    dropv(ui, app, r, Hit::LimitBtn, ic::SPEED, &l);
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

/// What an AI agent has to know to download with RDM; the user copies it into any agent.
pub fn agent_prompt(app: &App) -> String {
    let rdm = app.sys.cli_path().map_or("rdm.exe".to_string(), |p| p.display().to_string());
    include_str!("agent_prompt.txt").replace("\r\n", "\n").replace("{rdm}", &rdm).trim_end().to_string()
}

fn agents(ui: &mut Ui, app: &mut App, p: &mut Pen) {
    let t = ui.tr;
    let th = ui.th.clone();
    // a narrow card in the middle: the text is there to be copied, not to be read
    let full = p.w;
    let x0 = p.x;
    p.w = p.w.min(580.0);
    p.x += ((full - p.w) / 2.0).round();
    p.y += 10.0;
    let bw = ui.btn_w(t.copy, ic::COPY);
    ui.cv.text(t.agent_give, R::new(p.x + 4.0, p.y, p.w - bw - 16.0, 36.0), 13.5, 600, Align::Left, th.text);
    ui.btn(Hit::Set(Set::CopyPrompt), R::new(p.x + p.w - bw, p.y, bw, 36.0), ic::COPY, t.copy, Btn::Primary);
    p.y += 36.0 + 12.0;
    // the text itself, its commands on a ground of their own
    const PAD: f32 = 18.0;
    let text = agent_prompt(app);
    let (x, w) = (p.x + PAD, p.w - 2.0 * PAD);
    let mut rows: Vec<(&str, bool, f32, f32)> = vec![];
    let mut y = PAD - 4.0;
    for l in text.split('\n') {
        let cmd = l.starts_with("  ");
        let l = l.trim();
        if l.is_empty() {
            y += 10.0;
            continue;
        }
        if !cmd && rows.last().is_some_and(|r| r.1) {
            y += 5.0;
        }
        let (tw, pad) = if cmd { (w - 24.0, 5.0) } else { (w, 1.0) };
        let h = ui.cv.text_wrap(l, R::new(0.0, 0.0, tw, 0.0), 13.0, 400, Align::Left, C(0.0, 0.0, 0.0, 0.0), 12).max(18.0) + 2.0 * pad;
        rows.push((l, cmd, y, h));
        y += h;
    }
    const SHORT: f32 = 128.0;
    const FOOT: f32 = 38.0;
    let k_open = ui.a.spring(key("prompt"), if app.prompt_open { 100.0 } else { 0.0 }, Spring::Snappy).clamp(0.0, 100.0) / 100.0;
    let all = y + PAD - 4.0;
    let seen = SHORT + (all - SHORT) * k_open;
    let h = Hit::Set(Set::Prompt);
    group(ui, p, seen + FOOT);
    let card = R::new(p.x, p.y, p.w, seen + FOOT);
    let (hv, pr) = ui.hot(h);
    ui.cv.fill_round(card, 12.0, th.text.a(0.025 * hv + 0.03 * pr));
    let text_r = R::new(card.x + 1.0, card.y, card.w - 2.0, seen);
    ui.cv.clip(text_r);
    for (k, (l, cmd, ry, h)) in rows.iter().enumerate() {
        let r = R::new(x, p.y + ry, w, *h);
        if *cmd {
            let first = k == 0 || !rows[k - 1].1;
            let last = k + 1 == rows.len() || !rows[k + 1].1;
            let g = R::new(r.x, r.y + if first { 2.0 } else { 0.0 }, r.w, r.h - if first { 2.0 } else { 0.0 } - if last { 2.0 } else { 0.0 });
            if first && last {
                ui.cv.fill_round(g, 6.0, th.field);
            } else {
                // neighbours are one block
                ui.cv.clip(g);
                ui.cv.fill_round(R::new(g.x, g.y - if first { 0.0 } else { 8.0 }, g.w, g.h + if first { 0.0 } else { 8.0 } + if last { 0.0 } else { 8.0 }), 6.0, th.field);
                ui.cv.unclip();
            }
            ui.cv.text_wrap(l, R::new(r.x + 12.0, r.y + 5.0, r.w - 24.0, r.h), 13.0, 400, Align::Left, th.text, 12);
        } else {
            ui.cv.text_wrap(l, R::new(r.x, r.y + 1.0, r.w, r.h), 13.0, if l.ends_with(':') && l.len() < 60 { 600 } else { 400 }, Align::Left, th.text2, 12);
        }
    }
    // the lines sink into the card
    let ground = th.card.mix(th.text, 0.025 * hv);
    let fade = R::new(text_r.x, card.y + seen - 92.0, text_r.w, 92.0);
    ui.cv.fill_round_grad(fade, 0.0, (0.0, fade.y), (0.0, fade.b()), &[(0.0, ground.a(0.0)), (0.85, ground.a(1.0 - k_open)), (1.0, ground.a(1.0 - k_open))]);
    ui.cv.unclip();
    // the whole card opens and closes it
    let label = if app.prompt_open { t.show_less } else { t.show_all };
    let lw = ui.cv.measure(label, 13.0, 500);
    let f = R::new(card.cx() - (lw + 20.0) / 2.0, card.b() - FOOT, lw + 20.0, FOOT - 4.0);
    let c = th.accent.mix(th.text, 0.25 * hv);
    ui.swap(key("promptl"), label, R::new(f.x, f.y, lw + 2.0, f.h), 13.0, 500, Align::Left, c);
    let g = R::new(f.r() - 14.0, f.y, 14.0, f.h);
    let old = ui.cv.push_rotate(180.0 * k_open, g.cx(), g.cy());
    ui.cv.glyph(ic::DOWN, g, 10.0, c);
    ui.cv.set_transform(old);
    ui.ring(h, card, 12.0);
    ui.hit(card, h);
    p.y += seen + FOOT;
    (p.x, p.w) = (x0, full);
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
