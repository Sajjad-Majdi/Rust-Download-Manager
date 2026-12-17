//! The Settings page: an index on the left with a sliding marker, the chosen section on the right in cards. Every
//! change applies at once; text fields apply on Enter or when they lose the keys.

use rdm_core::ProxyConfig;

use crate::anim::{self, Ease, Spring, key};
use crate::app::{App, DropId, Popup};
use crate::fmt;
use crate::gfx::{Align, R};
use crate::i18n::{KIND_KEYS, kind_index};
use crate::theme::{ACCENTS, Theme, ico, kind_glyph};
use crate::ui::{BtnKind, FieldId, FieldOpts, Hit, Ui};

pub mod s {
    pub const LANG: u16 = 1;
    pub const AUTOSTART: u16 = 5;
    pub const TRAY: u16 = 6;
    pub const N_DONE: u16 = 7;
    pub const N_FAIL: u16 = 8;
    pub const N_LATER: u16 = 9;
    pub const LOG: u16 = 10;
    pub const FOLDER: u16 = 20;
    pub const BY_TYPE: u16 = 21;
    pub const AT_ONCE_M: u16 = 22;
    pub const AT_ONCE_P: u16 = 23;
    pub const CONN_M: u16 = 24;
    pub const CONN_P: u16 = 25;
    pub const RESUME: u16 = 26;
    pub const AUTO_RETRY: u16 = 27;
    pub const RETRY_M: u16 = 28;
    pub const RETRY_P: u16 = 29;
    pub const AWAKE: u16 = 30;
    pub const ASK: u16 = 40;
    pub const EXT_DIR: u16 = 41;
    pub const TEST: u16 = 50;
    pub const SMART: u16 = 51;
    pub const ADV: u16 = 52;
    pub const UA_RESET: u16 = 53;
    // SetIdx groups
    pub const G_SECTION: u16 = 0;
    pub const G_THEME: u16 = 2;
    pub const G_ACCENT: u16 = 3;
    pub const G_BROWSER: u16 = 4;
    pub const G_PROXY: u16 = 5;
}

const ROW: f32 = 52.0;

fn card_box(ui: &mut Ui, r: R) {
    let t = ui.t;
    ui.cv.fill_round(r, 14.0, t.surface);
    ui.cv.stroke_round(r, 14.0, t.line, 1.0);
}

fn label(ui: &mut Ui, r: R, text: &str) {
    let t = ui.t;
    ui.cv.text(text, R::new(r.x + 18.0, r.y, r.w * 0.6, r.h), 13.5, 500, Align::Left, t.text);
}

fn sep(ui: &mut Ui, r: R) {
    let t = ui.t;
    ui.cv.fill(R::new(r.x + 18.0, r.b(), r.w - 36.0, ui.cv.hair()), t.line);
}

fn card_title(ui: &mut Ui, x: f32, y: f32, text: &str) -> f32 {
    let t = ui.t;
    ui.cv.text(text, R::new(x + 4.0, y, 400.0, 26.0), 12.5, 600, Align::Left, t.text3);
    y + 30.0
}

pub fn paint(app: &mut App, ui: &mut Ui, body: R) {
    let t = ui.t;
    let tr = ui.tr;
    let (cx, cw) = crate::view::column(body.w);
    let idx_w = if cw > 760.0 { 190.0 } else { 150.0 };
    let names = [tr.general, tr.downloads, tr.browser, tr.network];
    let icons = [ico::SETTINGS, ico::DOWNLOAD, ico::GLOBE, ico::SHIELD];
    // the index: the marker slides to the chosen section
    let iy = body.y + 16.0;
    let my = ui.a.spring(key("set-marker"), iy + app.settings_sec as f32 * 42.0, Spring::Bouncy);
    ui.cv.fill_round(R::new(cx, my, idx_w - 12.0, 38.0), 10.0, t.accent_soft);
    ui.cv.fill_round(R::new(cx, my + 9.0, 3.0, 20.0), 1.5, t.accent);
    for (i, n) in names.iter().enumerate() {
        let r = R::new(cx, iy + i as f32 * 42.0, idx_w - 12.0, 38.0);
        let h = Hit::SetIdx(s::G_SECTION, i as u16);
        let hv = ui.hov(h);
        let on = ui.a.fade(key(("set-on", i)), app.settings_sec == i, anim::NORMAL, anim::NORMAL);
        ui.cv.fill_round(r, 10.0, t.text.a(0.05 * hv * (1.0 - on)));
        let c = t.text2.mix(t.text, on.max(hv * 0.6));
        ui.cv.glyph(icons[i], R::new(r.x + 12.0, r.y, 20.0, r.h), 13.0, c.mix(t.accent, on));
        ui.cv.text(n, R::new(r.x + 40.0, r.y, r.w - 46.0, r.h), 13.5, if app.settings_sec == i { 600 } else { 500 }, Align::Left, c);
        ui.focus_ring(h, r, 10.0);
        ui.hit(r, h);
    }
    // the section, sliding in when it changes
    let content = R::new(cx + idx_w, body.y, (cw - idx_w).min(660.0), body.h);
    let k = ui.a.tween(key("set-sec-t"), app.settings_sec as f32, anim::SLOW, Ease::Out);
    let frac = (k - app.settings_sec as f32).abs().min(1.0);
    let o = ui.cv.push_shift(0.0, frac * 14.0);
    ui.cv.push_opacity(1.0 - frac * 0.9);
    ui.cv.clip(R::new(content.x - 6.0, body.y, content.w + 12.0, body.h));
    ui.hit(R::new(content.x, body.y, content.w, body.h), Hit::Scroll);
    let sy = ui.a.spring(key("set-scroll"), app.settings_scroll, Spring::Gentle);
    let y0 = body.y + 14.0 - sy;
    let end = match app.settings_sec {
        0 => general(app, ui, content, y0),
        1 => downloads(app, ui, content, y0),
        2 => browser(app, ui, content, y0),
        _ => network(app, ui, content, y0),
    };
    let total = end - y0 + 40.0;
    app.scroll_max[1] = app.scroll_max[1].max(0.0);
    let max = (total - body.h).max(0.0);
    app.settings_scroll = app.settings_scroll.clamp(0.0, max);
    ui.cv.unclip();
    ui.cv.pop_layer();
    ui.cv.set_transform(o);
}

fn general(app: &mut App, ui: &mut Ui, c: R, y: f32) -> f32 {
    let t = ui.t;
    let tr = ui.tr;
    let mut y = card_title(ui, c.x, y, tr.general);
    let card = R::new(c.x, y, c.w, ROW * 5.0);
    card_box(ui, card);
    // language
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.language);
    let open = matches!(app.popup.as_ref().map(|p| &p.p), Some(Popup::Drop(DropId::Language)));
    ui.dropdown(R::new(r.r() - 18.0 - 170.0, r.cy() - 16.0, 170.0, 32.0), Hit::Set(s::LANG), if app.lang.fa() { "فارسی" } else { "English" }, open, None);
    sep(ui, r);
    y += ROW;
    // theme
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.theme);
    let sel = match app.settings.theme {
        rdm_core::Theme::System => 0,
        rdm_core::Theme::Light => 1,
        rdm_core::Theme::Dark => 2,
    };
    ui.segmented(R::new(r.r() - 18.0 - 250.0, r.cy() - 16.0, 250.0, 32.0), &[tr.theme_system, tr.theme_light, tr.theme_dark], sel, |i| Hit::SetIdx(s::G_THEME, i as u16));
    sep(ui, r);
    y += ROW;
    // accent: the whole window takes its tint
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.accent);
    let cur = crate::theme::accent_index(&app.prefs.accent);
    for i in 0..ACCENTS.len() {
        let th = Theme::new(t.dark, i);
        let h = Hit::SetIdx(s::G_ACCENT, i as u16);
        let hv = ui.hov(h);
        let on = ui.a.fade(key(("acc-on", i)), i == cur, anim::NORMAL, anim::NORMAL);
        let cx = r.r() - 18.0 - 14.0 - (ACCENTS.len() - 1 - i) as f32 * 34.0;
        let cr = R::new(cx - 14.0, r.cy() - 14.0, 28.0, 28.0);
        ui.cv.circle(cr.cx(), cr.cy(), 11.0 + 1.5 * hv, th.accent);
        if on > 0.01 {
            ui.cv.ring_full(cr.cx(), cr.cy(), 14.0, th.accent.fade(on), 2.0);
            ui.cv.polyline(&[(cr.cx() - 4.5, cr.cy()), (cr.cx() - 1.0, cr.cy() + 3.5), (cr.cx() + 5.0, cr.cy() - 3.5)], on, th.on_accent, 1.8);
        }
        ui.focus_ring(h, cr, 14.0);
        ui.hit(cr, h);
    }
    sep(ui, r);
    y += ROW;
    let rows = [(tr.start_with_windows, s::AUTOSTART, app.prefs.autostart), (tr.close_to_tray, s::TRAY, app.prefs.keep_in_tray)];
    for (i, (l, code, on)) in rows.into_iter().enumerate() {
        let r = R::new(c.x, y, c.w, ROW);
        label(ui, r, l);
        ui.switch(R::new(r.x, r.y, r.w - 18.0, r.h), Hit::Set(code), on);
        if i == 0 {
            sep(ui, r);
        }
        y += ROW;
    }
    y += 18.0;
    y = card_title(ui, c.x, y, tr.notifications);
    let rows = [(tr.notify_finished, s::N_DONE, app.prefs.notify_finished), (tr.notify_failed, s::N_FAIL, app.prefs.notify_failed), (tr.notify_later, s::N_LATER, app.prefs.notify_later)];
    card_box(ui, R::new(c.x, y, c.w, ROW * 3.0));
    for (i, (l, code, on)) in rows.into_iter().enumerate() {
        let r = R::new(c.x, y, c.w, ROW);
        label(ui, r, l);
        ui.switch(R::new(r.x, r.y, r.w - 18.0, r.h), Hit::Set(code), on);
        if i < 2 {
            sep(ui, r);
        }
        y += ROW;
    }
    y += 18.0;
    let r = R::new(c.x, y, c.w, ROW);
    card_box(ui, r);
    label(ui, r, tr.engine_log);
    let bw = ui.button_w(tr.open, true);
    ui.button(R::new(r.r() - 18.0 - bw, r.cy() - 16.0, bw, 32.0), Hit::Set(s::LOG), tr.open, BtnKind::Secondary, Some(ico::OPEN_FILE));
    y + ROW
}

fn downloads(app: &mut App, ui: &mut Ui, c: R, y: f32) -> f32 {
    let t = ui.t;
    let tr = ui.tr;
    let st = app.settings.clone();
    let mut y = card_title(ui, c.x, y, tr.downloads);
    // folder + sort by type, with the six folder names sliding open under it
    let open = ui.a.fade(key("by-type"), st.sort_by_type, anim::NORMAL, anim::NORMAL);
    let kinds_h = 6.0 * 44.0 + 8.0;
    card_box(ui, R::new(c.x, y, c.w, ROW * 2.0 + kinds_h * open));
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.download_folder);
    let bw = ui.button_w(tr.change, false);
    ui.button(R::new(r.r() - 18.0 - bw, r.cy() - 16.0, bw, 32.0), Hit::Set(s::FOLDER), tr.change, BtnKind::Secondary, None);
    let path = st.download_dir.display().to_string();
    let lw = ui.cv.measure(tr.download_folder, 13.5, 500) + 30.0;
    let pw = r.w - lw - bw - 50.0;
    let shown = crate::view::fit_middle(ui.cv, &path, 12.5, 400, pw);
    ui.cv.text_ltr(&shown, R::new(r.x + lw, r.y, pw, r.h), 12.5, 400, Align::Right, t.text2);
    sep(ui, r);
    y += ROW;
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.sort_by_type);
    ui.switch(R::new(r.x, r.y, r.w - 18.0, r.h), Hit::Set(s::BY_TYPE), st.sort_by_type);
    y += ROW;
    if open > 0.01 {
        ui.cv.clip(R::new(c.x, y, c.w, kinds_h * open));
        ui.cv.push_opacity(open);
        for (i, k) in KIND_KEYS.iter().enumerate() {
            let rr = R::new(c.x + 18.0, y + 4.0 + i as f32 * 44.0, c.w - 36.0, 40.0);
            crate::view::tile(ui, R::new(rr.x, rr.y + 6.0, 28.0, 28.0), k, 1.0);
            ui.cv.text(tr.kinds[kind_index(k)], R::new(rr.x + 40.0, rr.y, 140.0, rr.h), 13.0, 500, Align::Left, t.text);
            let fid = FieldId::KindFolder(i);
            let focused = app.focus == Some(fid);
            let ptr = if focused { app.fptr.take() } else { None };
            let cur = st.categories.iter().find(|c| c.key == *k).map(|c| c.folder.clone()).unwrap_or_default();
            let fst = app.fields.get(fid, || cur);
            ui.field(fid, R::new(rr.r() - 240.0, rr.y + 4.0, 240.0, 32.0), fst, focused, ptr, FieldOpts { icon: Some(kind_glyph(k)), pad_l: 34.0, ..Default::default() });
        }
        ui.cv.pop_layer();
        ui.cv.unclip();
        y += kinds_h * open;
    }
    y += 18.0;
    y = card_title(ui, c.x, y, tr.connections);
    card_box(ui, R::new(c.x, y, c.w, ROW * 2.0));
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.at_once);
    ui.stepper(R::new(r.r() - 18.0 - 124.0, r.cy() - 16.0, 124.0, 32.0), Hit::Set(s::AT_ONCE_M), Hit::Set(s::AT_ONCE_P), st.max_concurrent as i64);
    sep(ui, r);
    y += ROW;
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.per_download);
    ui.stepper(R::new(r.r() - 18.0 - 124.0, r.cy() - 16.0, 124.0, 32.0), Hit::Set(s::CONN_M), Hit::Set(s::CONN_P), st.connections as i64);
    y += ROW + 18.0;
    y = card_title(ui, c.x, y, tr.advanced);
    let ra = ui.a.fade(key("auto-retry"), st.auto_retry, anim::NORMAL, anim::NORMAL);
    card_box(ui, R::new(c.x, y, c.w, ROW * 3.0 + ROW * ra));
    let rows = [(tr.continue_on_start, s::RESUME, st.resume_on_start), (tr.keep_awake, s::AWAKE, st.keep_awake), (tr.auto_retry, s::AUTO_RETRY, st.auto_retry)];
    for (l, code, on) in rows {
        let r = R::new(c.x, y, c.w, ROW);
        label(ui, r, l);
        ui.switch(R::new(r.x, r.y, r.w - 18.0, r.h), Hit::Set(code), on);
        sep(ui, r);
        y += ROW;
    }
    if ra > 0.01 {
        ui.cv.push_opacity(ra);
        let r = R::new(c.x, y, c.w, ROW * ra);
        ui.cv.text(tr.auto_retry_max, R::new(r.x + 34.0, r.y, 200.0, ROW), 13.0, 500, Align::Left, t.text2);
        ui.stepper(R::new(r.r() - 18.0 - 124.0, r.y + ROW / 2.0 - 16.0, 124.0, 32.0), Hit::Set(s::RETRY_M), Hit::Set(s::RETRY_P), st.auto_retry_max as i64);
        ui.cv.pop_layer();
        y += ROW * ra;
    }
    y
}

fn browser(app: &mut App, ui: &mut Ui, c: R, y: f32) -> f32 {
    let t = ui.t;
    let tr = ui.tr;
    let mut y = card_title(ui, c.x, y, tr.browser);
    let state = app.sys.bridge_state();
    let names = ["Chrome", "Edge"];
    card_box(ui, R::new(c.x, y, c.w, ROW * 2.0));
    for (i, n) in names.iter().enumerate() {
        let r = R::new(c.x, y, c.w, ROW);
        ui.cv.glyph(ico::GLOBE, R::new(r.x + 16.0, r.y, 22.0, r.h), 14.0, t.text2);
        ui.cv.text_ltr(n, R::new(r.x + 46.0, r.y, 160.0, r.h), 13.5, 600, Align::Left, t.text);
        let ok = state[i];
        let a = ui.a.fade(key(("bridge", i)), ok, anim::NORMAL, anim::NORMAL);
        if a > 0.01 {
            let lw = ui.cv.measure(tr.bridge_ready, 12.5, 600) + 30.0;
            let pr = R::new(r.r() - 18.0 - lw, r.cy() - 13.0, lw, 26.0);
            ui.cv.push_opacity(a);
            ui.cv.fill_round(pr, 13.0, t.done.a(0.14));
            ui.cv.circle(pr.x + 12.0, pr.cy(), 3.5, t.done);
            ui.cv.text(tr.bridge_ready, R::new(pr.x + 20.0, pr.y, lw - 22.0, pr.h), 12.5, 600, Align::Left, t.done);
            ui.cv.pop_layer();
        }
        if a < 0.99 {
            let bw = ui.button_w(tr.set_up, false);
            ui.cv.push_opacity(1.0 - a);
            ui.button(R::new(r.r() - 18.0 - bw, r.cy() - 16.0, bw, 32.0), Hit::SetIdx(s::G_BROWSER, i as u16), tr.set_up, BtnKind::Secondary, None);
            ui.cv.pop_layer();
        }
        if i < 1 {
            sep(ui, r);
        }
        y += ROW;
    }
    y += 18.0;
    card_box(ui, R::new(c.x, y, c.w, ROW * 2.0));
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.ask_each);
    ui.switch(R::new(r.x, r.y, r.w - 18.0, r.h), Hit::Set(s::ASK), app.prefs.ask_each);
    sep(ui, r);
    y += ROW;
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.open_extension_folder);
    let bw = ui.button_w(tr.open, true);
    ui.button(R::new(r.r() - 18.0 - bw, r.cy() - 16.0, bw, 32.0), Hit::Set(s::EXT_DIR), tr.open, BtnKind::Secondary, Some(ico::FOLDER));
    y + ROW
}

/// (kind 0 system, 1 direct, 2 http, 3 socks5; host:port; user; password) of a proxy setting.
pub fn proxy_parts(p: &ProxyConfig) -> (usize, String, String, String) {
    let (k, url) = match p {
        ProxyConfig::System => (0, ""),
        ProxyConfig::None => (1, ""),
        ProxyConfig::Http { url } => (2, url.as_str()),
        ProxyConfig::Socks5 { url } => (3, url.as_str()),
    };
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let (cred, host) = match rest.rsplit_once('@') {
        Some((c, h)) => (c, h),
        None => ("", rest),
    };
    let (u, pw) = cred.split_once(':').unwrap_or((cred, ""));
    (k, host.trim_end_matches('/').to_string(), crate::model::percent_decode(u), crate::model::percent_decode(pw))
}

fn percent_encode_userinfo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub fn proxy_from(kind: usize, host: &str, user: &str, pass: &str) -> ProxyConfig {
    let scheme = if kind == 3 { "socks5h" } else { "http" };
    let u = percent_encode_userinfo(user);
    let pw = percent_encode_userinfo(pass);
    let cred = if u.is_empty() { String::new() } else if pw.is_empty() { format!("{u}@") } else { format!("{u}:{pw}@") };
    let url = format!("{scheme}://{cred}{}", host.trim());
    match kind {
        0 => ProxyConfig::System,
        1 => ProxyConfig::None,
        2 => ProxyConfig::Http { url },
        _ => ProxyConfig::Socks5 { url },
    }
}

fn network(app: &mut App, ui: &mut Ui, c: R, y: f32) -> f32 {
    let t = ui.t;
    let tr = ui.tr;
    let st = app.settings.clone();
    let (kind, host, user, pass) = proxy_parts(&st.proxy);
    let mut y = card_title(ui, c.x, y, tr.proxy);
    let custom = ui.a.fade(key("proxy-custom"), kind >= 2, anim::NORMAL, anim::NORMAL);
    let ch = ROW * 2.0 + (ROW * 2.0 + 8.0) * custom;
    card_box(ui, R::new(c.x, y, c.w, ch));
    let r = R::new(c.x, y, c.w, ROW);
    ui.segmented(R::new(r.x + 18.0, r.cy() - 16.0, r.w - 36.0, 32.0), &[tr.proxy_system, tr.proxy_direct, "HTTP", "SOCKS5"], kind, |i| Hit::SetIdx(s::G_PROXY, i as u16));
    y += ROW;
    if custom > 0.01 {
        ui.cv.clip(R::new(c.x, y, c.w, (ROW * 2.0 + 8.0) * custom));
        ui.cv.push_opacity(custom);
        let fx = c.x + 18.0;
        let fw = c.w - 36.0;
        let fields = [(FieldId::ProxyHost, tr.host_port, host.clone(), R::new(fx, y + 6.0, fw, 34.0))];
        for (fid, ph, init, fr) in fields {
            let focused = app.focus == Some(fid);
            let ptr = if focused { app.fptr.take() } else { None };
            let fs = app.fields.get(fid, || init);
            ui.field(fid, fr, fs, focused, ptr, FieldOpts { placeholder: ph, icon: Some(ico::SHIELD), pad_l: 34.0, ..Default::default() });
        }
        let half = (fw - 10.0) / 2.0;
        let fid = FieldId::ProxyUser;
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let fs = app.fields.get(fid, || user);
        ui.field(fid, R::new(fx, y + 50.0, half, 34.0), fs, focused, ptr, FieldOpts { placeholder: tr.user, ..Default::default() });
        let fid = FieldId::ProxyPass;
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let fs = app.fields.get(fid, || pass);
        ui.field(fid, R::new(fx + half + 10.0, y + 50.0, half, 34.0), fs, focused, ptr, FieldOpts { placeholder: tr.password, eye: true, ..Default::default() });
        ui.cv.pop_layer();
        ui.cv.unclip();
        y += (ROW * 2.0 + 8.0) * custom;
    }
    // Test, with the result inline
    let r = R::new(c.x, y, c.w, ROW);
    let bw = ui.button_w(tr.test, true);
    ui.button(R::new(r.r() - 18.0 - bw, r.cy() - 16.0, bw, 32.0), Hit::Set(s::TEST), tr.test, BtnKind::Secondary, Some(ico::GLOBE));
    match &app.proxy_test {
        Some((_, None)) => {
            ui.spinner(r.x + 30.0, r.cy(), 7.0, t.accent);
            ui.cv.text(tr.testing, R::new(r.x + 46.0, r.y, 200.0, r.h), 13.0, 500, Align::Left, t.text2);
        }
        Some((tag, Some(res))) => {
            let a = ui.a.tween_from(key(("ptest", *tag)), 0.0, 1.0, anim::NORMAL, Ease::Out);
            let (msg, c2, g) = match res {
                Ok(ms) => (format!("{}{}{} ms", tr.works, fmt::sep(app.lang), fmt::int(*ms as i64, app.lang)), t.done, ico::CHECK),
                Err(_) => (tr.no_answer.to_string(), t.fail, ico::WARN),
            };
            ui.cv.push_opacity(a);
            ui.cv.glyph(g, R::new(r.x + 18.0, r.y, 22.0, r.h), 13.0, c2);
            ui.cv.text(&msg, R::new(r.x + 44.0 + (1.0 - a) * 6.0, r.y, r.w - bw - 80.0, r.h), 13.0, 600, Align::Left, c2);
            ui.cv.pop_layer();
        }
        None => {}
    }
    y += ROW + 18.0;
    card_box(ui, R::new(c.x, y, c.w, ROW));
    let r = R::new(c.x, y, c.w, ROW);
    label(ui, r, tr.smart_route);
    ui.switch(R::new(r.x, r.y, r.w - 18.0, r.h), Hit::Set(s::SMART), st.smart_route);
    y += ROW + 18.0;
    // advanced, collapsed
    let adv = app.adv_open;
    let open = ui.a.fade(key("adv"), adv, anim::NORMAL, anim::NORMAL);
    let inner_h = ROW * 4.0;
    card_box(ui, R::new(c.x, y, c.w, ROW + inner_h * open));
    let r = R::new(c.x, y, c.w, ROW);
    let h = Hit::Set(s::ADV);
    let hv = ui.hov(h);
    ui.cv.fill_round(r.inset(4.0, 4.0), 10.0, t.text.a(0.04 * hv));
    label(ui, r, tr.advanced);
    let turn = ui.a.spring(key("adv-turn"), if adv { 180.0 } else { 0.0 }, Spring::Snappy);
    let gr = R::new(r.r() - 44.0, r.y, 24.0, r.h);
    let o = ui.cv.push_rotate(turn, gr.cx(), gr.cy());
    ui.cv.glyph(ico::DOWN, gr, 11.0, t.text2);
    ui.cv.set_transform(o);
    ui.focus_ring(h, r.inset(4.0, 4.0), 10.0);
    ui.hit(r, h);
    y += ROW;
    if open > 0.01 {
        ui.cv.clip(R::new(c.x, y, c.w, inner_h * open));
        ui.cv.push_opacity(open);
        let nums = [
            (FieldId::Retries, tr.retries, st.max_retries.to_string()),
            (FieldId::Timeout, tr.timeout_s, st.read_timeout_secs.to_string()),
            (FieldId::MinPart, tr.smallest_part, (st.min_segment_size / 1024).to_string()),
        ];
        for (fid, l, init) in nums {
            let r = R::new(c.x, y, c.w, ROW);
            label(ui, r, l);
            let focused = app.focus == Some(fid);
            let ptr = if focused { app.fptr.take() } else { None };
            let init = fmt::digits(&init, app.lang);
            let fs = app.fields.get(fid, || init);
            ui.field(fid, R::new(r.r() - 18.0 - 110.0, r.cy() - 16.0, 110.0, 32.0), fs, focused, ptr, FieldOpts { clear: false, ..Default::default() });
            sep(ui, r);
            y += ROW;
        }
        let r = R::new(c.x, y, c.w, ROW);
        let fid = FieldId::UserAgent;
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let ua = st.user_agent.clone();
        let fs = app.fields.get(fid, || ua);
        let bw = ui.button_w(tr.reset, false);
        ui.cv.text(tr.user_agent, R::new(r.x + 18.0, r.y, 120.0, r.h), 13.5, 500, Align::Left, t.text);
        ui.field(fid, R::new(r.x + 150.0, r.cy() - 16.0, r.w - 150.0 - bw - 28.0, 32.0), fs, focused, ptr, FieldOpts { size: 12.0, ..Default::default() });
        ui.button(R::new(r.r() - 18.0 - bw, r.cy() - 16.0, bw, 32.0), Hit::Set(s::UA_RESET), tr.reset, BtnKind::Ghost, None);
        ui.cv.pop_layer();
        ui.cv.unclip();
        y += ROW * open;
    }
    y
}

/// A settings (or row) field lost the keys or got Enter: apply what was typed. Bad values shake the field.
pub fn commit(app: &mut App, id: FieldId) {
    let now = anim::now();
    let text = app.fields.text(id);
    let mut s = app.settings.clone();
    let num = |t: &str| fmt::latin_digits(t.trim()).parse::<u64>().ok();
    match id {
        FieldId::KindFolder(i) => {
            let name = rdm_core::sanitize_file_name(text.trim());
            let key = KIND_KEYS[i.min(5)];
            if name.is_empty() {
                let cur = s.categories.iter().find(|c| c.key == key).map(|c| c.folder.clone()).unwrap_or_default();
                app.fields.set(id, &cur);
                return;
            }
            if let Some(c) = s.categories.iter_mut().find(|c| c.key == key)
                && c.folder != name
            {
                c.folder = name;
                app.apply_settings(s);
            }
        }
        FieldId::ProxyHost | FieldId::ProxyUser | FieldId::ProxyPass => {
            let (kind, ..) = proxy_parts(&s.proxy);
            if kind < 2 {
                return;
            }
            let host = app.fields.text(FieldId::ProxyHost);
            if !host.trim().is_empty() && !host.contains(':') {
                let m = if app.lang.fa() { "درگاه را هم بنویسید، مثل 127.0.0.1:10809" } else { "Add the port, like 127.0.0.1:10809" };
                app.fields.error(FieldId::ProxyHost, m, now);
                return;
            }
            let p = proxy_from(kind, &host, &app.fields.text(FieldId::ProxyUser), &app.fields.text(FieldId::ProxyPass));
            if p != s.proxy {
                s.proxy = p;
                app.apply_settings(s);
            }
        }
        FieldId::UserAgent => {
            let v = text.trim().to_string();
            if !v.is_empty() && v != s.user_agent {
                s.user_agent = v;
                app.apply_settings(s);
            }
        }
        FieldId::Retries | FieldId::Timeout | FieldId::MinPart => match num(&text) {
            Some(v) => {
                match id {
                    FieldId::Retries => s.max_retries = v.clamp(0, 100) as u32,
                    FieldId::Timeout => s.read_timeout_secs = v.clamp(5, 600),
                    _ => s.min_segment_size = v.clamp(64, 1024 * 1024) * 1024,
                }
                app.apply_settings(s);
                let shown = match id {
                    FieldId::Retries => app.settings.max_retries.to_string(),
                    FieldId::Timeout => app.settings.read_timeout_secs.to_string(),
                    _ => (app.settings.min_segment_size / 1024).to_string(),
                };
                app.fields.set(id, &fmt::digits(&shown, app.lang));
            }
            None => {
                let m = if app.lang.fa() { "یک عدد بنویسید" } else { "Type a number" };
                app.fields.error(id, m, now);
            }
        },
        FieldId::OwnLimit(d) => {
            let v = fmt::parse_amount(&text);
            if text.trim().is_empty() || text.trim() == "—" {
                let _ = app.be.set_speed_limit(d, 0);
            } else if let Some(v) = v {
                let r = app.be.set_speed_limit(d, (v * 1048576.0) as u64);
                if let Err(e) = r {
                    app.error(&e);
                }
            } else {
                let m = if app.lang.fa() { "یک عدد بنویسید" } else { "Type a number" };
                app.fields.error(id, m, now);
            }
            app.refresh();
        }
        FieldId::CustomLimit => {
            if let Some(v) = fmt::parse_amount(&text).filter(|v| *v > 0.0) {
                app.set_global_limit((v * 1048576.0) as u64);
            }
        }
        _ => {}
    }
}
