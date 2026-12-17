//! The add card: what a link is (name, size, resumable, where it goes) before it becomes a download. It hangs from
//! the omnibox, and it is the whole inside of an Add window (browser catches, the tray, `rdm add --ask`).

use std::path::PathBuf;

use crate::anim::{self, Ease, Spring, key};
use crate::app::{AddCard, App, Probe};
use crate::fmt;
use crate::gfx::{Align, R};
use crate::model;
use crate::theme::ico;
use crate::ui::{BtnKind, FieldId, FieldOpts, Hit, Ui};
use crate::view::{fit_middle, probe_meta, tile};

pub mod btn {
    pub const DOWNLOAD: u8 = 0;
    pub const LATER: u8 = 1;
    pub const CANCEL: u8 = 2;
    pub const MORE: u8 = 3;
    pub const FOLDER: u8 = 4;
    pub const ALL: u8 = 5;
    pub const PAUSED: u8 = 6;
    pub const CONN_MINUS: u8 = 7;
    pub const CONN_PLUS: u8 = 8;
    pub const DUP_OPEN: u8 = 9;
}

/// The folder a card saves into, as shown (by type: the probe's folder, else the download folder).
pub fn card_dir(app: &App, card: &AddCard) -> PathBuf {
    if let Some(d) = &card.dir {
        return d.clone();
    }
    for l in &card.links {
        if let Probe::Ok(p) = &l.probe {
            return p.folder.clone();
        }
    }
    app.settings.download_dir.clone()
}

/// Total size of the chosen links (None while one is unknown).
fn chosen_total(card: &AddCard) -> (usize, u64, bool) {
    let mut n = 0;
    let mut bytes = 0;
    let mut all_known = true;
    for l in card.links.iter().filter(|l| l.on) {
        n += 1;
        match &l.probe {
            Probe::Ok(p) if p.size.is_some() => bytes += p.size.unwrap_or(0),
            _ => all_known = false,
        }
    }
    (n, bytes, all_known)
}

/// Draws the card from `r.x, r.y` at width `r.w`; its height follows its content with a spring. `window`: the
/// card is the Add window (its own title line and Cancel).
pub fn card(app: &mut App, ui: &mut Ui, card: &AddCard, r: R, window: bool) -> f32 {
    let t = ui.t;
    let tr = ui.tr;
    let lang = app.lang;
    let many = card.links.len() > 1;
    let pad = 16.0;
    // target height from the parts shown
    let title_h = if window { 44.0 } else { 0.0 };
    let dup_h = if !many && !card.dups.is_empty() { 48.0 } else { 0.0 };
    let more_h = if card.more { 132.0 } else { 0.0 };
    let list_rows = card.links.len().min(6) as f32;
    let body_h = if many { 40.0 + list_rows * 40.0 + 8.0 } else { 74.0 };
    let wd = if card.withdrawn.is_some() { 40.0 } else { 0.0 };
    let target = title_h + pad + body_h + dup_h + 48.0 + 36.0 + more_h + 58.0 + wd;
    let hh = ui.a.spring_from(key(("card-h", card.id)), target * 0.6, target, Spring::Snappy);
    let open = ui.a.tween_from(key(("card-open", card.id)), 0.0, 1.0, anim::NORMAL, Ease::Out);
    let cr = R::new(r.x, r.y, r.w, hh);
    let o = ui.cv.push_scale(0.97 + 0.03 * open, cr.cx(), cr.y);
    ui.cv.push_opacity(open);
    if !window {
        ui.cv.shadow(cr, 16.0, 8.0, 22.0, t.shadow * 0.9);
    }
    ui.cv.fill_round(cr, 16.0, t.surface2);
    ui.cv.stroke_round(cr, 16.0, t.line, 1.0);
    ui.hit(cr, Hit::Nothing);
    ui.cv.push_clip_round(cr, 16.0);
    let x = cr.x + pad;
    let w = cr.w - pad * 2.0;
    let mut y = cr.y + 4.0;
    if window {
        // own title line: the window is dragged by it; close on the right
        ui.hit(R::new(cr.x, cr.y, cr.w - 52.0, 44.0), Hit::Caption);
        ui.cv.glyph(ico::DOWNLOAD, R::new(x - 2.0, y, 22.0, 40.0), 14.0, t.accent);
        let title = if card.browser { tr.from_browser } else { tr.new_download };
        ui.cv.text(title, R::new(x + 26.0, y, w - 80.0, 40.0), 13.5, 600, Align::Left, t.text);
        ui.icon_button(R::new(cr.r() - 46.0, cr.y + 6.0, 36.0, 32.0), Hit::AddBtn(btn::CANCEL), ico::CLOSE, 11.0, t.text2, 0.0);
        y += 40.0;
    }
    y += pad - 4.0;
    if let Some(t0) = card.withdrawn {
        let a = ui.a.tween_from(key(("wd", card.id)), 0.0, 1.0, anim::NORMAL, Ease::Out);
        let _ = t0;
        ui.cv.push_opacity(a);
        ui.cv.fill_round(R::new(x, y, w, 32.0), 8.0, t.warn.a(0.14));
        ui.cv.text(tr.browser_kept, R::new(x + 12.0, y, w - 24.0, 32.0), 12.5, 600, Align::Left, t.warn);
        ui.cv.pop_layer();
        y += 40.0;
    }
    if !many {
        let l = card.links[0].clone();
        let cat = match &l.probe {
            Probe::Ok(p) => p.category.clone(),
            _ => crate::model::name_from_url(&l.url).rsplit_once('.').map(|(_, e)| cat_of_ext(e)).unwrap_or("other").to_string(),
        };
        tile(ui, R::new(x, y + 2.0, 40.0, 40.0), &cat, 1.0);
        let fid = FieldId::AddName(card.id, 0);
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let st = app.fields.get(fid, String::new);
        ui.field(fid, R::new(x + 52.0, y, w - 52.0, 34.0), st, focused, ptr, FieldOpts { placeholder: tr.file_name, ..Default::default() });
        let (meta, mc, pending) = probe_meta(app, &l.probe);
        let mr = R::new(x + 56.0, y + 40.0, w - 56.0, 20.0);
        if pending {
            // a shimmer runs over the meta line while the engine asks the server
            let ph = ui.a.phase(1.3);
            ui.cv.fill_round(R::new(mr.x, mr.y + 4.0, 160.0, 12.0), 6.0, t.text.a(0.06));
            let sx = mr.x - 60.0 + 280.0 * ph;
            ui.cv.clip(R::new(mr.x, mr.y + 4.0, 160.0, 12.0));
            ui.cv.fill_round_grad(R::new(sx, mr.y + 4.0, 60.0, 12.0), 6.0, (sx, 0.0), (sx + 60.0, 0.0), &[(0.0, t.text.a(0.0)), (0.5, t.text.a(0.12)), (1.0, t.text.a(0.0))]);
            ui.cv.unclip();
            ui.cv.text(&meta, R::new(mr.x + 170.0, mr.y, mr.w - 170.0, mr.h), 12.0, 400, Align::Left, t.text3);
        } else {
            let a = ui.a.tween_from(key(("meta", card.id, l.shown_at.to_bits())), 0.0, 1.0, anim::NORMAL, Ease::Out);
            ui.cv.text_num(&meta, mr.shift((1.0 - a) * 6.0, 0.0), 12.5, 500, Align::Left, mc.fade(a));
        }
        y += body_h;
        if dup_h > 0.0 {
            let d = &card.dups[0];
            let done = d.status == rdm_core::Status::Completed;
            let msg = if done {
                format!("{}{}{}", tr.already_downloaded, fmt::sep(lang), d.completed_at.map(|c| fmt::date(c, lang)).unwrap_or_default())
            } else {
                tr.already_in_queue.to_string()
            };
            let br = R::new(x, y, w, 38.0);
            ui.cv.fill_round(br, 10.0, t.warn.a(0.13));
            ui.cv.glyph(ico::WARN, R::new(br.x + 10.0, br.y, 20.0, br.h), 13.0, t.warn);
            ui.cv.text(&msg, R::new(br.x + 36.0, br.y, br.w - 140.0, br.h), 12.5, 600, Align::Left, t.warn.mix(t.text, 0.25));
            if done && d.path.is_some() {
                let bw = ui.button_w(tr.open, false);
                ui.button(R::new(br.r() - bw - 4.0, br.y + 3.0, bw, 32.0), Hit::AddBtn(btn::DUP_OPEN), tr.open, BtnKind::Ghost, None);
            }
            y += dup_h;
        }
    } else {
        // many links: a check list with select all and a running total
        let (n, bytes, known) = chosen_total(card);
        let all = card.links.iter().all(|l| l.on);
        ui.checkbox(R::new(x, y, 200.0, 32.0), Hit::AddBtn(btn::ALL), all, tr.select_all);
        let total = format!(
            "{} / {} {}{}",
            fmt::int(n as i64, lang),
            fmt::int(card.links.len() as i64, lang),
            tr.links_n,
            if bytes > 0 { format!("{}{}{}", fmt::sep(lang), fmt::size(bytes, lang), if known { "" } else { "+" }) } else { String::new() }
        );
        ui.cv.text_num(&total, R::new(x + 200.0, y, w - 200.0, 32.0), 12.5, 500, Align::Right, t.text2);
        y += 40.0;
        let lr = R::new(x - 6.0, y, w + 12.0, list_rows * 40.0);
        let max_scroll = (card.links.len() as f32 * 40.0 - lr.h).max(0.0);
        let sy = ui.a.spring(key(("card-scroll", card.id)), card_scroll(card).clamp(0.0, max_scroll), Spring::Gentle);
        ui.cv.clip(lr);
        ui.hit(lr, Hit::Scroll);
        for (i, l) in card.links.iter().enumerate() {
            let ry = lr.y + i as f32 * 40.0 - sy;
            if ry + 40.0 < lr.y || ry > lr.b() {
                continue;
            }
            let row = R::new(lr.x, ry, lr.w, 40.0);
            let h = Hit::AddCheck(i);
            let hv = ui.hov(h);
            let a = ui.a.tween_from(key(("lrow", card.id, i)), 0.0, 1.0, anim::NORMAL + i.min(12) as f32 * 0.02, Ease::Out);
            ui.cv.push_opacity(a);
            ui.cv.fill_round(row, 8.0, t.text.a(0.05 * hv));
            ui.checkbox(R::new(row.x + 6.0, row.y, 24.0, 40.0), h, l.on, "");
            let cat = match &l.probe {
                Probe::Ok(p) => p.category.clone(),
                _ => "other".into(),
            };
            tile(ui, R::new(row.x + 36.0, row.y + 7.0, 26.0, 26.0), &cat, 1.0);
            let name = app.fields.text(FieldId::AddName(card.id, i));
            let (meta, mc, pending) = probe_meta(app, &l.probe);
            let mw = if pending { 70.0 } else { ui.cv.measure(&meta, 12.0, 500) + 8.0 };
            let nm = fit_middle(ui.cv, &name, 13.0, 500, row.w - 80.0 - mw);
            ui.cv.text_ltr(&nm, R::new(row.x + 70.0, row.y, row.w - 80.0 - mw, 40.0), 13.0, 500, Align::Left, t.text.fade(if l.on { 1.0 } else { 0.55 }));
            if pending {
                let ph = ui.a.phase(1.3);
                let br = R::new(row.r() - 66.0, row.cy() - 5.0, 56.0, 10.0);
                ui.cv.fill_round(br, 5.0, t.text.a(0.06 + 0.06 * (ph * std::f32::consts::TAU).sin().abs()));
            } else {
                let size_only = meta.split(fmt::sep(lang)).next().unwrap_or("").to_string();
                ui.cv.text_num(&size_only, R::new(row.r() - mw - 6.0, row.y, mw, 40.0), 12.0, 500, Align::Right, mc);
            }
            ui.hit(row, h);
            ui.cv.pop_layer();
        }
        ui.cv.unclip();
        y += list_rows * 40.0 + 8.0;
    }
    // folder: by type, a recent one, or Browse; free space on the right (coral when it does not fit)
    let dir = card_dir(app, card);
    ui.cv.text(tr.save_to, R::new(x, y, 90.0, 36.0), 12.5, 500, Align::Left, t.text2);
    let free = app.sys.free_space(&dir);
    let (_, need, _) = chosen_total(card);
    let short = free.is_some_and(|f| need > f);
    let free_txt = free.map(|f| format!("{} {}", fmt::size(f, lang), tr.free_space)).unwrap_or_default();
    let fw = if free_txt.is_empty() { 0.0 } else { ui.cv.measure_tab(&free_txt, 12.0, 500).max(ui.cv.measure(&free_txt, 12.0, 500)) + 14.0 };
    let dd = R::new(x + 90.0, y + 2.0, w - 90.0 - fw, 32.0);
    let label = if card.dir.is_none() { format!("{}{}{}", tr.by_type, fmt::sep(lang), dir.display()) } else { dir.display().to_string() };
    let open = matches!(app.popup.as_ref().map(|p| &p.p), Some(crate::app::Popup::Drop(crate::app::DropId::AddFolder(c))) if *c == card.id);
    let lbl = fit_middle(ui.cv, &label, 13.0, 500, dd.w - 50.0);
    ui.dropdown(dd, Hit::AddBtn(btn::FOLDER), &lbl, open, Some((ico::FOLDER, t.text2)));
    if fw > 0.0 {
        let c = ui.color(key(("free", card.id)), if short { t.fail } else { t.text3 });
        ui.cv.text_num(&free_txt, R::new(dd.r() + 6.0, y, fw - 6.0, 36.0), 12.0, 500, Align::Right, c);
    }
    y += 48.0;
    // options: open and close with a slide
    let mh = Hit::AddBtn(btn::MORE);
    let hv = ui.hov(mh);
    let turn = ui.a.spring(key(("more-turn", card.id)), if card.more { 90.0 } else { 0.0 }, Spring::Snappy);
    let mr = R::new(x - 6.0, y, 140.0, 30.0);
    ui.cv.fill_round(mr, 8.0, t.text.a(0.05 * hv));
    let o2 = ui.cv.push_rotate(turn, mr.x + 16.0, mr.cy());
    ui.cv.glyph(ico::RIGHT, R::new(mr.x + 6.0, mr.y, 20.0, mr.h), 10.0, t.text2);
    ui.cv.set_transform(o2);
    ui.cv.text(tr.options, R::new(mr.x + 28.0, mr.y, 110.0, mr.h), 12.5, 600, Align::Left, t.text2);
    ui.focus_ring(mh, mr, 8.0);
    ui.hit(mr, mh);
    y += 36.0;
    let mo = ui.a.fade(key(("more-o", card.id)), card.more, anim::NORMAL, anim::FAST);
    if mo > 0.01 {
        ui.cv.push_opacity(mo);
        let well = R::new(x, y, w, 124.0 * mo);
        ui.cv.fill_round(well, 10.0, t.bg.fade(0.6));
        ui.cv.clip(well);
        let ix = x + 12.0;
        let iw = w - 24.0;
        // connections
        ui.cv.text(tr.connections, R::new(ix, y + 6.0, 150.0, 32.0), 12.5, 500, Align::Left, t.text2);
        ui.stepper(R::new(ix + iw - 120.0, y + 6.0, 120.0, 30.0), Hit::AddBtn(btn::CONN_MINUS), Hit::AddBtn(btn::CONN_PLUS), card.connections as i64);
        // own speed limit
        ui.cv.text(tr.own_limit, R::new(ix, y + 44.0, 200.0, 32.0), 12.5, 500, Align::Left, t.text2);
        let fid = FieldId::AddLimit(card.id);
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let st = app.fields.get(fid, String::new);
        ui.field(fid, R::new(ix + iw - 170.0, y + 45.0, 116.0, 30.0), st, focused, ptr, FieldOpts { placeholder: "—", size: 12.5, ..Default::default() });
        ui.cv.text_ltr("MB/s", R::new(ix + iw - 48.0, y + 45.0, 48.0, 30.0), 12.0, 500, Align::Left, t.text2);
        // checksum and start paused
        let fid = FieldId::AddChecksum(card.id);
        let focused = app.focus == Some(fid);
        let ptr = if focused { app.fptr.take() } else { None };
        let st = app.fields.get(fid, String::new);
        ui.field(fid, R::new(ix, y + 84.0, iw - 160.0, 30.0), st, focused, ptr, FieldOpts { placeholder: tr.checksum_hint, size: 12.5, ..Default::default() });
        ui.checkbox(R::new(ix + iw - 150.0, y + 83.0, 150.0, 32.0), Hit::AddBtn(btn::PAUSED), card.paused, tr.start_paused);
        ui.cv.unclip();
        ui.cv.pop_layer();
        y += 132.0 * mo;
    }
    // buttons: Download rightmost, Later before it; Cancel / Use browser on the left in a window
    let by = y + 6.0;
    let (n, _, _) = chosen_total(card);
    let dl = if many { format!("{} {}", tr.download, fmt::int(n as i64, lang)) } else { tr.download.to_string() };
    let dw = ui.button_w(&dl, true);
    ui.button(R::new(x + w - dw, by, dw, 36.0), Hit::AddBtn(btn::DOWNLOAD), &dl, BtnKind::Primary, Some(ico::DOWNLOAD));
    let lw = ui.button_w(tr.later, true);
    ui.button(R::new(x + w - dw - 8.0 - lw, by, lw, 36.0), Hit::AddBtn(btn::LATER), tr.later, BtnKind::Secondary, Some(ico::MOON));
    ui.tooltip(Hit::AddBtn(btn::DOWNLOAD), "Enter", R::new(x + w - dw, by, dw, 36.0));
    ui.tooltip(Hit::AddBtn(btn::LATER), "Shift+Enter", R::new(x + w - dw - 8.0 - lw, by, lw, 36.0));
    if window {
        let cl = if card.browser { tr.use_browser } else { tr.cancel };
        let cw = ui.button_w(cl, false);
        ui.button(R::new(x, by, cw, 36.0), Hit::AddBtn(btn::CANCEL), cl, BtnKind::Ghost, None);
    }
    ui.cv.pop_layer();
    ui.cv.pop_layer();
    ui.cv.set_transform(o);
    let _ = model::is_links("");
    target
}

fn card_scroll(card: &AddCard) -> f32 {
    card.scroll
}

/// A file-type key from an extension (before the probe answers).
pub fn cat_of_ext(e: &str) -> &'static str {
    let cats = rdm_core::default_categories();
    let name = format!("x.{e}");
    match rdm_core::category_for(&cats, &name).map(|c| c.key.as_str()) {
        Some("video") => "video",
        Some("music") => "music",
        Some("document") => "document",
        Some("archive") => "archive",
        Some("program") => "program",
        Some("image") => "image",
        _ => "other",
    }
}
