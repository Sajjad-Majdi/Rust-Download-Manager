//! The add form: everything the server said about a link, filled in and ready. It stands where the new row will be;
//! the browser's question shows the same form in a small window of its own.

use std::path::PathBuf;

use rdm_core::DownloadId;

use crate::anim::{NORMAL, Spring, key};
use crate::app::{App, Card, Probe};
use crate::fmt;
use crate::gfx::{Align, R};
use crate::model::{self, RowState};
use crate::ui::{Btn, CardHit, FieldId, FieldOpts, Hit, Ui, ic};
use crate::view::{LABEL_W, field, tile};

const PAD: f32 = 14.0;
const LINE: f32 = 42.0;
const LINK_H: f32 = 34.0;

/// Height of the head over a list of links.
const HEAD_MANY: f32 = 40.0 + 12.0;

/// How many links the tick list shows at once.
fn list_rows(c: &Card) -> usize {
    c.links.len().min(6)
}

pub fn list_h(c: &Card) -> f32 {
    list_rows(c) as f32 * LINK_H
}

pub fn list_max(c: &Card) -> f32 {
    c.links.len() as f32 * LINK_H - list_h(c)
}

pub fn height(_ui: &Ui, app: &App, id: u64, _w: f32) -> f32 {
    let Some(c) = app.card_ref(id) else { return 0.0 };
    let mut h = PAD + if c.many() { HEAD_MANY } else { 40.0 + 32.0 };
    if c.many() {
        h += list_h(c) + 8.0;
    }
    if warn(app, c).is_some() {
        h += 42.0;
    }
    h += 2.0 * LINE;
    if c.more {
        h += LINE * if c.many() { 2.0 } else { 3.0 };
    }
    h + 6.0 + 36.0 + PAD
}

enum Warn {
    Here(DownloadId, String),
    Space,
}

fn warn(app: &App, c: &Card) -> Option<Warn> {
    if let Some(d) = c.dups.first() {
        let st = model::row_state(d);
        let what = match st {
            RowState::Done => app.t().done,
            RowState::Missing => app.t().file_missing,
            RowState::Failed => app.t().n_failed,
            RowState::Paused => app.t().paused,
            RowState::Waiting => app.t().waiting,
            RowState::Later => app.t().queue,
            _ => app.t().downloading,
        };
        return Some(Warn::Here(d.id, what.to_string()));
    }
    let need = c.size()?;
    let free = c.free.as_ref()?.1?;
    (need > free).then_some(Warn::Space)
}

pub fn draw(ui: &mut Ui, app: &mut App, id: u64, r: R) {
    let th = ui.th.clone();
    let t = ui.tr;
    let lang = app.lang;
    let ask = app.card.as_ref().is_none_or(|c| c.id != id);
    // free space of the folder it goes to, asked once per folder
    let dir = {
        let Some(c) = app.card_ref(id) else { return };
        c.dir.clone().or_else(|| if c.many() { None } else { c.auto_dir() }).unwrap_or_else(|| app.settings.download_dir.clone())
    };
    if app.card_ref(id).is_some_and(|c| c.free.as_ref().is_none_or(|f| f.0 != dir)) {
        let f = app.sys.free_space(&dir);
        if let Some(c) = app.card_mut(id) {
            c.free = Some((dir.clone(), f));
        }
    }
    let Some(c) = app.card_ref(id) else { return };
    let (many, more, asking, picked, n, chosen, conns, withdrawn, new_queue, caught) = (c.many(), c.more, c.asking(), c.picked(), c.links.len(), c.dir.is_some(), c.conns, c.withdrawn.is_some(), c.new_queue, c.caught);
    let free = c.free.as_ref().and_then(|f| f.1);
    let size = c.size();
    let failed = c.links.iter().filter(|l| matches!(l.probe, Probe::Failed)).count();
    let host = model::host_of(&c.links[0].url);
    let first = match &c.links[0].probe {
        Probe::Ok(p) => Some(p.clone()),
        _ => None,
    };
    let w_ = warn(app, c);

    // surface
    if !ask {
        ui.cv.shadow(r, 14.0, 3.0, 12.0, if th.dark { 0.34 } else { 0.13 });
        ui.cv.fill_round(r, 14.0, th.raised);
        ui.cv.stroke_round(r, 14.0, th.accent.fade(0.55), 1.2);
    }
    // the small window is moved by its free space
    ui.hit(r, if ask { Hit::Caption } else { Hit::Card(id, CardHit::Body) });
    ui.cv.clip(r);
    let x = r.x + PAD;
    let w = r.w - 2.0 * PAD;
    let mut y = r.y + PAD;
    let label = |ui: &Ui, y: f32, s: &str| ui.cv.text(s, R::new(x, y, LABEL_W - 8.0, 34.0), 13.0, 400, Align::Left, th.text2);
    let ix = x + LABEL_W;
    let iw = w - LABEL_W;

    // what it is
    let cat = first.as_ref().map(|p| p.category.clone()).unwrap_or_else(|| {
        let n = app.fields.text(FieldId::CardName(id));
        model::cat_of_ext(n.rsplit_once('.').map(|x| x.1).unwrap_or("")).to_string()
    });
    let close = 40.0;
    tile(ui, id | 1 << 60, R::new(x, y, 40.0, 40.0), if many { "other" } else { &cat }, RowState::Running, 1.0);
    // several links: the count and the size stand together beside the picture
    let tx0 = x + 53.0;
    if many {
        let s = format!("{} {}", fmt::int(n as i64, lang), t.links);
        ui.cv.text(&s, R::new(tx0, y - 1.0, iw, 23.0), 16.0, 600, Align::Left, th.text);
        let aw = ui.cv.measure(t.all_links, 13.0, 500) + 30.0;
        let ar = R::new(x + w - close - aw, y, aw, 40.0);
        let (hv, pr) = ui.hot(Hit::Card(id, CardHit::AllLinks));
        ui.cv.fill_round(R::new(ar.x - 8.0, ar.y + 5.0, ar.w + 12.0, 30.0), 7.0, th.text.a(0.045 * hv + 0.04 * pr));
        ui.check(Hit::Card(id, CardHit::AllLinks), ar, picked == n);
        ui.cv.text(t.all_links, R::new(ar.x + 26.0, y, aw, 40.0), 13.0, 500, Align::Left, th.text2);
    } else {
        field(ui, app, FieldId::CardName(id), R::new(ix, y + 2.0, iw - close, 36.0), FieldOpts { size: 14.5, ..Default::default() });
    }
    ui.icon_btn(Hit::Card(id, CardHit::Close), R::new(x + w - 34.0, y + 3.0, 34.0, 34.0), ic::X, 12.0, th.text2, if ask { t.cancel } else { t.close });
    // what the server says
    let mr = if many { R::new(tx0, y + 21.0, w - 53.0 - 120.0, 20.0) } else { R::new(ix + 2.0, y + 40.0, iw - 2.0, 26.0) };
    let sep = fmt::sep(lang);
    let ko = ui.a.fade(key(("ask", id)), asking, NORMAL, NORMAL);
    let mut tx = mr.x;
    if asking {
        ui.spinner(mr.x + 7.0, mr.cy(), 5.5, th.accent.fade(ko), 1.8);
        tx += 22.0;
    }
    let (s, col) = if withdrawn {
        (t.browser_gave_up.to_string(), th.warn_text)
    } else if asking {
        (t.asking.to_string(), th.text2)
    } else if failed == n {
        (t.no_answer.to_string(), th.bad_text)
    } else {
        let mut v = vec![size.map(|s| fmt::size(s, lang)).unwrap_or_else(|| t.unknown_size.to_string())];
        if let Some(p) = first.as_ref().filter(|_| !many) {
            v.push(if p.resumable { t.can_resume } else { t.no_resume }.to_string());
        }
        if failed > 0 {
            v.push(format!("{} {}", fmt::int(failed as i64, lang), t.failed_n));
        }
        if !many {
            v.push(format!("{} {host}", t.from));
        }
        (v.join(sep), th.text2)
    };
    ui.swap(key(("cs", id)), &s, R::new(tx, mr.y, mr.r() - tx, mr.h), 13.0, 400, Align::Left, col);
    y += if many { HEAD_MANY } else { 40.0 + 32.0 };

    if many {
        let Some(c) = app.card_ref(id) else { return };
        let lh = list_h(c);
        let lv = R::new(x, y, w, lh);
        let sc = ui.a.spring(key(("lsc", id)), c.scroll, Spring::Snappy);
        let rows: Vec<(usize, String, Option<String>, bool, bool)> = c
            .links
            .iter()
            .enumerate()
            .map(|(k, l)| {
                let (name, size, bad) = match &l.probe {
                    Probe::Ok(p) => (p.file_name.clone(), p.size.map(|s| fmt::size(s, lang)), false),
                    Probe::Asking => (model::name_from_url(&l.url), None, false),
                    Probe::Failed => (model::name_from_url(&l.url), Some(t.no_answer.to_string()), true),
                };
                (k, name, size, l.on, bad)
            })
            .collect();
        ui.cv.clip(lv);
        let old = ui.hit_clip;
        ui.hit_clip = Some(match old {
            Some(o) => R::new(lv.x, lv.y.max(o.y), lv.w, (lv.b().min(o.b()) - lv.y.max(o.y)).max(0.0)),
            None => lv,
        });
        for (k, name, size, on, bad) in rows {
            let rr = R::new(x, y + k as f32 * LINK_H - sc, w, LINK_H);
            if !rr.intersects(&lv) {
                continue;
            }
            let h = Hit::Card(id, CardHit::Link(k as u16));
            let (hv, _) = ui.hot(h);
            ui.cv.fill_round(rr, 7.0, th.text.a(0.045 * hv));
            ui.check(h, R::new(rr.x + 8.0, rr.y, rr.w - 8.0, rr.h), on);
            let sw = 130.0;
            ui.name(&name, R::new(rr.x + 40.0, rr.y, rr.w - 50.0 - sw, rr.h), 13.5, 400, if on { th.text } else { th.text3 }, &[], th.text);
            ui.swap(key(("cls", id, k)), &size.unwrap_or_default(), R::new(rr.r() - sw - 8.0, rr.y, sw, rr.h), 12.5, 400, Align::Right, if bad { th.bad_text } else { th.text3 });
        }
        ui.hit_clip = old;
        ui.cv.unclip();
        let max = app.card_ref(id).map(list_max).unwrap_or(0.0);
        if max > 1.0 {
            let bh = lh * lh / (lh + max);
            ui.cv.fill_round(R::new(lv.r() - 4.0, lv.y + (lh - bh) * (sc / max), 3.0, bh), 1.5, th.text3.a(0.5));
        }
        y += lh + 8.0;
    }

    // it is here already, or there is no room
    if let Some(k) = w_ {
        let o = ui.a.appear(key(("warn", id)), true, 0.25);
        let b = R::new(x, y, w, 34.0);
        ui.cv.fill_round(b, 8.0, th.warn_bg.fade(o));
        ui.cv.glyph(ic::WARN, R::new(b.x + 10.0, b.y, 18.0, b.h), 14.0, th.warn_text.fade(o));
        let (s, show) = match k {
            Warn::Here(d, st) => (format!("{}{sep}{st}", t.here_already), Some(d)),
            Warn::Space => (t.not_enough.to_string(), None),
        };
        ui.cv.text(&s, R::new(b.x + 38.0, b.y, b.w - 130.0, b.h), 13.0, 500, Align::Left, th.warn_text.fade(o));
        if show.is_some() && !ask {
            let bw = ui.btn_w(t.show_it, 0);
            ui.btn_a(Hit::Card(id, CardHit::ShowDup), R::new(b.r() - bw - 3.0, b.y + 3.0, bw, 28.0), 0, t.show_it, Btn::Plain, o);
        }
        y += 42.0;
    }

    // folder and the room left there
    label(ui, y, t.folder);
    let fs = free.map(|f| format!("{} {}", fmt::size(f, lang), t.free)).unwrap_or_default();
    let fw = ui.cv.measure(&fs, 12.5, 400) + 14.0;
    // files of one kind all go to one folder: name it; else each kind has its own
    let mut dirs: Vec<PathBuf> = app.card_ref(id).map(|c| c.links.iter().filter(|l| l.on).filter_map(|l| if let Probe::Ok(p) = &l.probe { Some(p.folder.clone()) } else { None }).collect()).unwrap_or_default();
    dirs.dedup();
    let ds = if many && !chosen && app.settings.sort_by_type {
        if let [one] = &dirs[..] { one.display().to_string() } else { t.by_folder.to_string() }
    } else {
        dir.display().to_string()
    };
    let dw = (iw - fw).max(120.0);
    let ds = ui.middle(&ds, dw - 66.0, 13.0, 400);
    let fh = Hit::Card(id, CardHit::Folder);
    let open = app.popup.as_ref().is_some_and(|p| p.owner == fh && p.leave.is_none());
    ui.drop(fh, R::new(ix, y, dw, 34.0), ic::FOLDER, &ds, open);
    let short = size.zip(free).is_some_and(|(a, b)| a > b);
    ui.swap(key(("free", id)), &fs, R::new(ix + dw + 12.0, y, fw, 34.0), 12.5, 400, Align::Left, if short { th.bad_text } else { th.text3 });
    y += LINE;

    // the queue it goes into, or the name of a new one
    label(ui, y, t.queue);
    let no = ui.a.fade(key(("newq", id)), new_queue, NORMAL, NORMAL);
    if new_queue {
        ui.cv.push_opacity(no.max(0.05));
        let w = (dw - 38.0).min(300.0);
        field(ui, app, FieldId::CardQueue(id), R::new(ix, y, w, 34.0), FieldOpts { size: 13.5, ..Default::default() });
        ui.icon_btn(Hit::Card(id, CardHit::QueueBack), R::new(ix + w + 4.0, y, 34.0, 34.0), ic::BACK, 13.0, th.text2, t.cancel);
    } else {
        ui.cv.push_opacity(1.0 - no);
        let qh = Hit::Card(id, CardHit::Queue);
        let open = app.popup.as_ref().is_some_and(|p| p.owner == qh && p.leave.is_none());
        let name = app.card_ref(id).map(|c| app.queue_label(c.queue)).unwrap_or_default();
        let w = ui.drop_w(&name, ic::LIST).clamp(170.0, dw);
        let name = ui.middle(&name, w - 66.0, 13.0, 400);
        ui.drop(qh, R::new(ix, y, w, 34.0), ic::LIST, &name, open);
    }
    ui.cv.pop_layer();
    y += LINE;

    // The buttons stand where the full form ends, so an opening form is uncovered from above and nothing is drawn over
    // its lines; when "More" is pressed they glide down and uncover the new lines.
    let want = if ask { r.h } else { height(ui, app, id, r.w) };
    let end = if ask { want } else { ui.a.spring(key(("cby", id)), want, Spring::Snappy) };
    let by = r.y + end - PAD - 36.0;

    // what is rarely changed
    if more {
        ui.cv.clip(R::new(r.x, y - 4.0, r.w, (by - y).max(0.0)));
        let o = ui.a.appear(key(("more", id)), true, 0.25);
        ui.cv.push_opacity(o);
        label(ui, y, t.connections);
        let cur = conns.unwrap_or(app.settings.connections);
        ui.stepper(Hit::Card(id, CardHit::Conns(-1)), Hit::Card(id, CardHit::Conns(1)), R::new(ix, y, 124.0, 34.0), &fmt::int(cur as i64, lang));
        y += LINE;
        label(ui, y, t.limit);
        field(ui, app, FieldId::CardLimit(id), R::new(ix, y, 170.0f32.min(iw), 34.0), FieldOpts { hint: t.no_limit, suffix: "MB/s", size: 13.5, ..Default::default() });
        y += LINE;
        if !many {
            label(ui, y, t.checksum);
            field(ui, app, FieldId::CardSum(id), R::new(ix, y, iw, 34.0), FieldOpts { hint: "SHA-256, SHA-1, MD5", size: 13.5, ..Default::default() });
        }
        ui.cv.pop_layer();
        ui.cv.unclip();
    } else {
        let k = key(("more", id));
        ui.a.forget(k);
    }

    // the answer
    if caught {
        let bw = ui.btn_w(t.to_browser, 0);
        ui.btn(Hit::Card(id, CardHit::ToBrowser), R::new(x - 6.0, by, bw, 36.0), 0, t.to_browser, Btn::Plain);
    } else {
        let bw = ui.btn_w(t.more, ic::TUNE);
        let mh = Hit::Card(id, CardHit::More);
        ui.btn(mh, R::new(x - 6.0, by, bw, 36.0), ic::TUNE, t.more, if more { Btn::Tonal } else { Btn::Plain });
    }
    let mut xr = x + w;
    let sl = if many { format!("{} {}", t.start, fmt::int(picked as i64, lang)) } else { t.start.to_string() };
    let dim = if picked == 0 || withdrawn { 0.45 } else { 1.0 };
    // the two answers
    let bw = ui.btn_w(&sl, 0).max(96.0);
    xr -= bw;
    ui.btn_a(Hit::Card(id, CardHit::Start), R::new(xr, by, bw, 36.0), 0, &sl, Btn::Primary, dim);
    xr -= 8.0;
    let bw = ui.btn_w(t.later, 0).max(84.0);
    xr -= bw;
    ui.btn_a(Hit::Card(id, CardHit::Later), R::new(xr, by, bw, 36.0), 0, t.later, Btn::Tonal, dim);
    if caught {
        xr -= 44.0;
        ui.icon_btn(Hit::Card(id, CardHit::More), R::new(xr, by, 36.0, 36.0), ic::TUNE, 15.0, th.text2, t.more);
    }
    ui.cv.unclip();
}
