//! What a click, a key, a typed letter or the wheel does, for every window. The windows find the hit under the
//! pointer and call in here; the app's actions live in app.rs.

use rdm_core::{Lane, LaterEndAction, StartMode};

use crate::add_view::btn;
use crate::anim;
use crate::app::{App, DropId, Out, Popup};
use crate::details::{act, sch};
use crate::fmt::Lang;
use crate::model::{self, RowState};
use crate::settings_view::{proxy_from, proxy_parts, s};
use crate::ui::{FieldId, Hit, Page};
use crate::view::{LIMITS, page_i};

#[derive(Clone, Copy, Debug, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Which window a hit came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Win {
    Main,
    /// An Add window, by its card id.
    Ask(u64),
    Tray,
    TrayMenu,
}

// virtual keys
const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_UP: u16 = 0x26;
const VK_DOWN: u16 = 0x28;
const VK_INSERT: u16 = 0x2D;
const VK_DELETE: u16 = 0x2E;
const VK_F2: u16 = 0x71;
const VK_HOME: u16 = 0x24;
const VK_END: u16 = 0x23;

/// The pointer went down on a text field: it takes the keys; the press lands on a character at the next paint.
pub fn field_press(app: &mut App, f: FieldId, x: f32, shift: bool, kind: u8) {
    if app.focus != Some(f) {
        app.focus_field(f);
        if kind == 0 && !shift && f == FieldId::Omni {
            // first click into the omnibox selects what is in it (as a browser's address bar does)
            let st = app.fields.get(f, String::new);
            if !st.f.text.is_empty() {
                st.f.select_all();
                return;
            }
        }
    }
    app.fptr = Some((x, shift, kind));
}

pub fn click(app: &mut App, hit: Hit, m: Mods, win: Win) {
    match win {
        Win::Ask(card) => return ask_click(app, hit, card),
        Win::Tray => return tray_click(app, hit),
        Win::TrayMenu => return tray_menu(app, hit),
        Win::Main => {}
    }
    if !matches!(hit, Hit::Field(_) | Hit::FieldClear(_) | Hit::FieldEye(_) | Hit::MenuItem(_) | Hit::Nothing | Hit::Set(_) | Hit::SetIdx(..) | Hit::AddBtn(_) | Hit::AddCheck(_)) {
        // a click elsewhere takes the keys from the fields (and applies settings fields)
        if app.focus.is_some() && !matches!(hit, Hit::Scrim) {
            app.blur();
        }
    }
    match hit {
        Hit::Tab(p) => app.go(p),
        Hit::Gear => {
            if app.settings_open {
                app.close_settings();
            } else {
                app.open_settings();
            }
        }
        Hit::Back => app.close_settings(),
        Hit::WinMin => app.out.push(Out::Minimize),
        Hit::WinMax => app.out.push(Out::MaxToggle),
        Hit::WinClose => app.out.push(Out::Close),
        Hit::FieldClear(f) => {
            app.fields.set(f, "");
            app.focus_field(f);
            app.field_changed(f);
            if f == FieldId::Omni {
                app.omni_add = None;
            }
        }
        Hit::FieldEye(f) => {
            let st = app.fields.get(f, String::new);
            st.shown = !st.shown;
        }
        Hit::Row(id) => app.click_row(id, m.ctrl, m.shift),
        Hit::RowMain(id) => app.main_action(id),
        Hit::RowMore(id) => app.open_popup(Popup::RowMenu(id), Hit::RowMore(id)),
        Hit::Detail(id, code) => detail(app, id, code),
        Hit::PauseAll => {
            app.be.pause_all();
            app.refresh();
        }
        Hit::ResumeAll => {
            app.be.resume_all();
            app.refresh();
        }
        Hit::LimitBtn => app.open_popup(Popup::Limit, Hit::LimitBtn),
        Hit::LaterSchedule => app.open_popup(Popup::Schedule, Hit::LaterSchedule),
        Hit::LaterRun => {
            if app.later_open {
                app.be.stop_later();
            } else {
                app.be.start_later();
            }
            app.refresh();
        }
        Hit::SortBtn => app.open_popup(Popup::Sort, Hit::SortBtn),
        Hit::ClearList => app.clear_finished(),
        Hit::MenuItem(i) => menu_item(app, i),
        Hit::Scrim => {
            app.close_popup();
            if matches!(app.focus, Some(FieldId::NewLink(_) | FieldId::Rename(_) | FieldId::CustomLimit)) {
                app.blur();
            }
        }
        Hit::SelAction(a) => match a {
            0 | 1 => {
                let ids = app.sel.clone();
                for id in ids {
                    let r = if a == 0 { app.be.pause(id) } else { app.be.resume(id) };
                    if let Err(e) = r {
                        app.error(&e);
                    }
                }
                app.refresh();
            }
            2 => {
                let ids = app.sel.clone();
                app.set_lane(&ids, Lane::Later);
            }
            3 => {
                app.remove_file = false;
                let ids = app.sel.clone();
                app.open_popup(Popup::Remove(ids), Hit::SelAction(3));
            }
            _ => app.sel.clear(),
        },
        Hit::UndoBtn => app.undo_remove(),
        Hit::EmptyAction(n) => match n {
            0 => {
                app.fields.set(FieldId::Omni, "");
                app.field_changed(FieldId::Omni);
            }
            1 => {
                app.sys.register_bridge();
                app.settings_sec = 2;
                app.open_settings();
            }
            _ => change_download_dir(app),
        },
        Hit::AddBtn(n) => match n {
            90 => app.paste_to_omni(),
            40 => app.remove_file = !app.remove_file,
            41 => {
                if let Some(Popup::Remove(ids)) = app.popup.as_ref().map(|p| p.p.clone()) {
                    let del = app.remove_file;
                    app.remove(ids, del);
                }
            }
            42 => app.close_popup(),
            _ => {
                if let Some(id) = app.omni_add.as_ref().map(|c| c.id) {
                    card_button(app, id, n);
                }
            }
        },
        Hit::AddCheck(i) => {
            if let Some(c) = app.omni_add.as_mut()
                && let Some(l) = c.links.get_mut(i)
            {
                l.on = !l.on;
            }
        }
        Hit::Set(code) => set_click(app, code),
        Hit::SetIdx(g, i) => set_idx(app, g, i as usize),
        _ => {}
    }
}

fn change_download_dir(app: &mut App) {
    let start = app.settings.download_dir.clone();
    if let Some(d) = app.sys.pick_folder(&start) {
        let mut s = app.settings.clone();
        s.download_dir = d;
        app.apply_settings(s);
    }
}

fn detail(app: &mut App, id: rdm_core::DownloadId, code: u8) {
    let Some(info) = app.info(id).cloned() else { return };
    match code {
        act::REMOVE => {
            app.remove_file = false;
            app.open_popup(Popup::Remove(vec![id]), Hit::Detail(id, act::REMOVE));
        }
        act::COPY_LINK => app.copy_link(id),
        act::FOLDER | act::OPEN_DIR => {
            if let Some(p) = &info.path {
                app.sys.show_in_folder(p);
            }
        }
        act::OPEN => {
            if let Some(p) = &info.path {
                app.sys.open(p);
            }
        }
        act::MAIN => app.main_action(id),
        act::LATER => {
            let lane = if info.lane == Lane::Now { Lane::Later } else { Lane::Now };
            app.set_lane(&[id], lane);
        }
        act::RENAME => {
            let name = model::display_name(&info);
            app.fields.set(FieldId::Rename(id), &name);
            app.open_popup(Popup::Rename(id), Hit::Detail(id, act::RENAME));
            select_stem(app, FieldId::Rename(id));
        }
        act::VERIFY => {
            let cs = app.fields.text(FieldId::Checksum(id));
            match app.be.verify(id, cs.trim()) {
                Ok(()) => app.refresh(),
                Err(e) => app.fields.error(FieldId::Checksum(id), &e, anim::now()),
            }
        }
        act::NEW_LINK => apply_new_link(app, id),
        90 => app.pause_now(id),
        91 => {
            if let Some(r) = &info.referrer {
                app.sys.open_url(r);
            }
        }
        92 => apply_rename(app, id),
        _ => {}
    }
}

/// The rename box opens with the name selected up to its extension (as Explorer does).
fn select_stem(app: &mut App, f: FieldId) {
    app.focus_field(f);
    let st = app.fields.get(f, String::new);
    let n16 = st.f.len16();
    let stem = st.f.text.rsplit_once('.').map(|(a, _)| a.encode_utf16().count()).unwrap_or(n16);
    st.f.select(0, stem);
}

fn apply_new_link(app: &mut App, id: rdm_core::DownloadId) {
    let f = FieldId::NewLink(id);
    let text = app.fields.text(f);
    let links = model::parse_links(&text);
    let Some(url) = links.first() else {
        let m = app.t().bad_link;
        app.fields.error(f, m, anim::now());
        return;
    };
    match app.be.set_link(id, url).and_then(|_| app.be.resume(id)) {
        Ok(()) => {
            app.fields.remove(f);
            app.close_popup();
            app.blur();
            app.refresh();
        }
        Err(e) => app.fields.error(f, &e, anim::now()),
    }
}

fn apply_rename(app: &mut App, id: rdm_core::DownloadId) {
    let f = FieldId::Rename(id);
    let name = app.fields.text(f);
    match app.be.rename(id, &name) {
        Ok(()) => {
            app.fields.remove(f);
            app.close_popup();
            app.blur();
            app.refresh();
        }
        Err(e) => app.fields.error(f, &e, anim::now()),
    }
}

fn menu_item(app: &mut App, i: u16) {
    let Some(ps) = app.popup.clone() else { return };
    match ps.p {
        Popup::RowMenu(id) => {
            app.close_popup();
            let Some(info) = app.info(id).cloned() else { return };
            match i {
                1 => detail(app, id, act::OPEN),
                2 => detail(app, id, act::FOLDER),
                3 => {
                    let name = model::display_name(&info);
                    app.fields.set(FieldId::Rename(id), &name);
                    app.popup = Some(crate::app::PopupState { p: Popup::Rename(id), anchor: ps.anchor, t0: anim::now() });
                    select_stem(app, FieldId::Rename(id));
                }
                4 => app.download_again(&info),
                5 => app.copy_link(id),
                6 => {
                    app.remove_file = false;
                    app.popup = Some(crate::app::PopupState { p: Popup::Remove(vec![id]), anchor: ps.anchor, t0: anim::now() });
                }
                10 => {
                    if let Err(e) = app.be.pause(id) {
                        app.error(&e);
                    }
                    app.refresh();
                }
                11 => {
                    if let Err(e) = app.be.resume(id) {
                        app.error(&e);
                    }
                    app.refresh();
                }
                12 => {
                    if let Err(e) = app.be.start_now(id) {
                        app.error(&e);
                    }
                    app.refresh();
                }
                13 => app.set_lane(&[id], Lane::Later),
                14 => app.set_lane(&[id], Lane::Now),
                15 => app.reorder(id, -1),
                16 => app.reorder(id, 1),
                17 => {
                    app.fields.set(FieldId::NewLink(id), "");
                    app.popup = Some(crate::app::PopupState { p: Popup::NewLink(id), anchor: ps.anchor, t0: anim::now() });
                    app.focus_field(FieldId::NewLink(id));
                }
                _ => {}
            }
        }
        Popup::Limit => {
            if i == 50 {
                app.fields.set(FieldId::CustomLimit, "");
                app.focus_field(FieldId::CustomLimit);
            } else if let Some(l) = LIMITS.get(i as usize) {
                app.set_global_limit(*l);
            }
        }
        Popup::Sort => {
            let s = [model::Sort::Newest, model::Sort::Oldest, model::Sort::Name, model::Sort::Size];
            if let Some(v) = s.get(i as usize) {
                app.set_sort(*v);
            }
        }
        Popup::EditMenu(f) => {
            app.close_popup();
            app.focus_field(f);
            let vk = match i {
                0 => (0x5A, true, false),
                1 => (0x58, true, false),
                2 => (0x43, true, false),
                3 => (0x56, true, false),
                4 => (VK_DELETE, false, false),
                _ => (0x41, true, false),
            };
            field_key(app, f, vk.0, Mods { ctrl: vk.1, shift: vk.2, alt: false });
        }
        Popup::Drop(d) => {
            app.close_popup();
            match d {
                DropId::Language => app.set_language(if i == 1 { Lang::Fa } else { Lang::En }),
                DropId::LaterEnd => {
                    let a = [LaterEndAction::Nothing, LaterEndAction::Sleep, LaterEndAction::Shutdown, LaterEndAction::Exit];
                    if let Some(a) = a.get(i as usize) {
                        app.set_later_end(*a);
                    }
                    // back to the schedule popover it came from
                    app.popup = Some(crate::app::PopupState { p: Popup::Schedule, anchor: app.anchor_rect.get(&Hit::LaterSchedule).copied().unwrap_or(ps.anchor), t0: anim::now() - 1.0 });
                }
                DropId::AddFolder(card) => {
                    let dir = match i {
                        0 => Some(None),
                        1 => {
                            let start = app.settings.download_dir.clone();
                            app.sys.pick_folder(&start).map(Some)
                        }
                        n => app.prefs.recent_dirs.get((n - 10) as usize).cloned().map(Some),
                    };
                    if let Some(d) = dir
                        && let Some(c) = app.card_by_id_mut(card)
                    {
                        c.dir = d;
                    }
                }
                _ => {}
            }
        }
        _ => app.close_popup(),
    }
}

/// A button of an add card (omnibox or Add window).
pub fn card_button(app: &mut App, card_id: u64, n: u8) {
    let in_omni = app.omni_add.as_ref().is_some_and(|c| c.id == card_id);
    match n {
        btn::DOWNLOAD | btn::LATER => {
            let later = n == btn::LATER;
            if in_omni {
                app.omni_submit(later);
            } else {
                answer_ask(app, card_id, later);
            }
        }
        btn::CANCEL => {
            if !in_omni {
                decline_ask(app, card_id);
            }
        }
        btn::MORE => {
            if let Some(c) = app.card_by_id_mut(card_id) {
                c.more = !c.more;
            }
        }
        btn::FOLDER => {
            let h = Hit::AddBtn(btn::FOLDER);
            app.open_popup(Popup::Drop(DropId::AddFolder(card_id)), h);
        }
        btn::ALL => {
            if let Some(c) = app.card_by_id_mut(card_id) {
                let all = c.links.iter().all(|l| l.on);
                for l in c.links.iter_mut() {
                    l.on = !all;
                }
            }
        }
        btn::PAUSED => {
            if let Some(c) = app.card_by_id_mut(card_id) {
                c.paused = !c.paused;
            }
        }
        btn::CONN_MINUS | btn::CONN_PLUS => {
            if let Some(c) = app.card_by_id_mut(card_id) {
                let d: i64 = if n == btn::CONN_PLUS { 1 } else { -1 };
                c.connections = (c.connections as i64 + d).clamp(1, 32) as usize;
            }
        }
        btn::DUP_OPEN => {
            let p = app.card_by_id(card_id).and_then(|c| c.dups.first()).and_then(|d| d.path.clone());
            if let Some(p) = p {
                app.sys.open(&p);
            }
        }
        _ => {}
    }
}

/// The Add window's Download / Later: the requests go back to the engine side (rdm-control adds them).
pub fn answer_ask(app: &mut App, card_id: u64, later: bool) {
    let Some(pos) = app.asks.iter().position(|a| a.0.id == card_id) else { return };
    let card = app.asks[pos].0.clone();
    if card.withdrawn.is_some() {
        app.out.push(Out::CloseAsk(card_id));
        return;
    }
    let reqs = app.add_from_card(&card, later);
    app.ask_answers.push((card_id, reqs));
    app.out.push(Out::CloseAsk(card_id));
}

pub fn decline_ask(app: &mut App, card_id: u64) {
    app.ask_answers.push((card_id, vec![]));
    app.out.push(Out::CloseAsk(card_id));
}

fn ask_click(app: &mut App, hit: Hit, card: u64) {
    match hit {
        Hit::AddBtn(n) => card_button(app, card, n),
        Hit::AddCheck(i) => {
            if let Some(c) = app.card_by_id_mut(card)
                && let Some(l) = c.links.get_mut(i)
            {
                l.on = !l.on;
            }
        }
        Hit::FieldClear(f) => {
            app.fields.set(f, "");
            app.focus_field(f);
            app.field_changed(f);
        }
        Hit::MenuItem(i) => menu_item(app, i),
        Hit::Scrim => app.close_popup(),
        _ => {}
    }
}

fn tray_click(app: &mut App, hit: Hit) {
    match hit {
        Hit::Tray(0) => {
            app.tray_open = None;
            app.out.push(Out::Show);
        }
        Hit::Tray(1) => {
            app.be.pause_all();
            app.refresh();
        }
        Hit::Tray(2) => {
            app.be.resume_all();
            app.refresh();
        }
        Hit::Tray(n) if n >= 10 => {
            let fin = model::finished_order(&app.infos, model::Sort::Newest, chrono::Local::now().timestamp());
            if let Some((_, id)) = fin.get((n - 10) as usize)
                && let Some(p) = app.info(*id).and_then(|i| i.path.clone())
            {
                app.sys.open(&p);
            }
        }
        Hit::TrayRow(id) => app.main_action(id),
        _ => {}
    }
}

fn tray_menu(app: &mut App, hit: Hit) {
    let Hit::MenuItem(i) = hit else { return };
    match i {
        0 => {
            if let Some(l) = app.clipboard_link() {
                app.open_ask_local(vec![l]);
            }
        }
        1 => {
            app.be.pause_all();
            app.refresh();
        }
        2 => {
            app.be.resume_all();
            app.refresh();
        }
        3 => app.out.push(Out::Show),
        4 => app.out.push(Out::Quit),
        n @ 10..=13 => {
            let l = [0u64, 1 << 20, 2 << 20, 5 << 20][(n - 10) as usize];
            app.set_global_limit(l);
        }
        _ => {}
    }
}

fn set_click(app: &mut App, code: u16) {
    let mut st = app.settings.clone();
    match code {
        s::LANG => app.open_popup(Popup::Drop(DropId::Language), Hit::Set(s::LANG)),
        s::AUTOSTART => {
            app.prefs.autostart = !app.prefs.autostart;
            app.sys.set_autostart(app.prefs.autostart);
            app.save_prefs();
        }
        s::TRAY => {
            app.prefs.keep_in_tray = !app.prefs.keep_in_tray;
            app.save_prefs();
        }
        s::N_DONE => {
            app.prefs.notify_finished = !app.prefs.notify_finished;
            app.save_prefs();
        }
        s::N_FAIL => {
            app.prefs.notify_failed = !app.prefs.notify_failed;
            app.save_prefs();
        }
        s::N_LATER => {
            app.prefs.notify_later = !app.prefs.notify_later;
            app.save_prefs();
        }
        s::LOG => {
            let p = app.be.log_path();
            app.sys.open(&p);
        }
        s::FOLDER => change_download_dir(app),
        s::BY_TYPE => {
            st.sort_by_type = !st.sort_by_type;
            app.apply_settings(st);
        }
        s::AT_ONCE_M | s::AT_ONCE_P => {
            st.max_concurrent = (st.max_concurrent as i64 + if code == s::AT_ONCE_P { 1 } else { -1 }).clamp(1, 32) as usize;
            app.apply_settings(st);
        }
        s::CONN_M | s::CONN_P => {
            st.connections = (st.connections as i64 + if code == s::CONN_P { 1 } else { -1 }).clamp(1, 32) as usize;
            app.apply_settings(st);
        }
        s::RESUME => {
            st.resume_on_start = !st.resume_on_start;
            app.apply_settings(st);
        }
        s::AUTO_RETRY => {
            st.auto_retry = !st.auto_retry;
            app.apply_settings(st);
        }
        s::RETRY_M | s::RETRY_P => {
            st.auto_retry_max = (st.auto_retry_max as i64 + if code == s::RETRY_P { 1 } else { -1 }).clamp(0, 999) as u32;
            app.apply_settings(st);
        }
        s::AWAKE => {
            st.keep_awake = !st.keep_awake;
            app.apply_settings(st);
        }
        s::ASK => {
            app.prefs.ask_each = !app.prefs.ask_each;
            app.save_prefs();
        }
        s::EXT_DIR => {
            if let Some(d) = app.sys.extension_dir() {
                app.sys.open(&d);
            }
        }
        s::TEST => {
            let tag = app.tag();
            app.proxy_test = Some((tag, None));
            let p = app.settings.proxy.clone();
            app.be.test_proxy(p, tag);
        }
        s::SMART => {
            st.smart_route = !st.smart_route;
            app.apply_settings(st);
        }
        s::ADV => app.adv_open = !app.adv_open,
        s::UA_RESET => {
            st.user_agent = rdm_core::Settings::default().user_agent;
            let ua = st.user_agent.clone();
            app.apply_settings(st);
            app.fields.set(FieldId::UserAgent, &ua);
        }
        // the schedule popover
        sch::ON => {
            st.schedule.enabled = !st.schedule.enabled;
            app.apply_settings(st);
        }
        sch::START_MINUS | sch::START_PLUS => {
            let d: i32 = if code == sch::START_PLUS { 15 } else { -15 };
            st.schedule.start_minute = ((st.schedule.start_minute as i32 + d).rem_euclid(1440)) as u16;
            app.apply_settings(st);
        }
        sch::STOP_ON => {
            st.schedule.stop_minute = match st.schedule.stop_minute {
                Some(_) => None,
                None => Some((st.schedule.start_minute + 360) % 1440),
            };
            app.apply_settings(st);
        }
        sch::STOP_MINUS | sch::STOP_PLUS => {
            let d: i32 = if code == sch::STOP_PLUS { 15 } else { -15 };
            let cur = st.schedule.stop_minute.unwrap_or((st.schedule.start_minute + 360) % 1440);
            st.schedule.stop_minute = Some(((cur as i32 + d).rem_euclid(1440)) as u16);
            app.apply_settings(st);
        }
        c if (sch::DAY0..sch::DAY0 + 7).contains(&c) => {
            let d = rdm_core::Weekday::ALL[(c - sch::DAY0) as usize];
            let mut days = if st.schedule.days.is_empty() { rdm_core::Weekday::ALL.to_vec() } else { st.schedule.days.clone() };
            if let Some(p) = days.iter().position(|x| *x == d) {
                if days.len() > 1 {
                    days.remove(p);
                }
            } else {
                days.push(d);
            }
            days.sort_by_key(|x| rdm_core::Weekday::ALL.iter().position(|y| y == x));
            st.schedule.days = if days.len() == 7 { vec![] } else { days };
            app.apply_settings(st);
        }
        sch::END => {
            let anchor = app.anchor_rect.get(&Hit::Set(sch::END)).copied();
            app.popup = Some(crate::app::PopupState { p: Popup::Drop(DropId::LaterEnd), anchor: anchor.unwrap_or_default(), t0: anim::now() });
        }
        _ => {}
    }
}

fn set_idx(app: &mut App, g: u16, i: usize) {
    match g {
        s::G_SECTION => {
            app.blur();
            app.settings_sec = i.min(3);
            app.settings_scroll = 0.0;
        }
        s::G_THEME => app.set_theme_mode([rdm_core::Theme::System, rdm_core::Theme::Light, rdm_core::Theme::Dark][i.min(2)]),
        s::G_ACCENT => app.set_accent(i),
        s::G_BROWSER => {
            if !app.sys.register_bridge() {
                let m = if app.lang.fa() { "پل مرورگر پیدا نشد؛ RDM را دوباره نصب کنید" } else { "The browser bridge is missing; reinstall RDM" };
                app.error(m);
            } else if let Some(d) = app.sys.extension_dir() {
                let sub = d.join(if i == 1 { "edge" } else { "chrome" });
                app.sys.open(if sub.exists() { &sub } else { &d });
            }
        }
        s::G_PROXY => {
            let (_, host, user, pass) = proxy_parts(&app.settings.proxy);
            let mut st = app.settings.clone();
            let host = if i >= 2 && host.is_empty() { app.fields.text(FieldId::ProxyHost) } else { host };
            st.proxy = if i >= 2 && host.trim().is_empty() {
                // nothing to connect to yet: keep the choice, the address comes next
                proxy_from(i, "127.0.0.1:10809", &user, &pass)
            } else {
                proxy_from(i, &host, &user, &pass)
            };
            let (_, h2, ..) = proxy_parts(&st.proxy);
            app.apply_settings(st);
            app.fields.set(FieldId::ProxyHost, &h2);
            app.proxy_test = None;
        }
        _ => {}
    }
}

pub fn double_click(app: &mut App, hit: Hit) {
    if let Hit::Row(id) = hit {
        app.double_click_row(id);
    }
}

pub fn right_click(app: &mut App, hit: Hit, x: f32, y: f32) {
    let anchor = crate::gfx::R::new(x, y, 1.0, 1.0);
    match hit {
        Hit::Row(id) | Hit::RowMain(id) | Hit::RowMore(id) => {
            if !app.sel.contains(&id) {
                app.sel = vec![id];
            }
            app.popup = Some(crate::app::PopupState { p: Popup::RowMenu(id), anchor, t0: anim::now() });
        }
        Hit::Field(f) => {
            app.focus_field(f);
            app.popup = Some(crate::app::PopupState { p: Popup::EditMenu(f), anchor, t0: anim::now() });
        }
        _ => {}
    }
}

pub fn wheel(app: &mut App, hit: Option<Hit>, delta: f32) {
    app.scroll_t = anim::now();
    if app.settings_open {
        app.settings_scroll = (app.settings_scroll - delta).max(0.0);
        return;
    }
    if matches!(hit, Some(Hit::Scroll | Hit::Row(_) | Hit::RowMain(_) | Hit::RowMore(_) | Hit::Detail(..) | Hit::Field(_))) || hit.is_none() {
        let i = page_i(app.page);
        app.scroll[i] = (app.scroll[i] - delta).clamp(0.0, app.scroll_max[i]);
    }
}

/// A typed character (WM_CHAR). True when a field took it.
pub fn char_in(app: &mut App, c: char) -> bool {
    let Some(f) = app.focus else { return false };
    let st = app.fields.get(f, String::new);
    let before = st.f.text.clone();
    match c {
        '\u{8}' => {
            st.f.key(VK_BACK, false, false);
        }
        '\u{7f}' => {
            st.f.key(VK_BACK, true, false);
        }
        c if !c.is_control() => {
            st.f.type_in(&c.to_string(), f.max());
        }
        _ => return false,
    }
    st.last_input = anim::now();
    if st.f.text != before {
        app.field_changed(f);
    }
    true
}

/// An editing key in the focused field (the EDIT rules plus the clipboard). None when it is not one.
fn field_key(app: &mut App, f: FieldId, vk: u16, m: Mods) -> Option<bool> {
    let copy = m.ctrl && !m.shift && (vk == 0x43 || vk == VK_INSERT);
    let cut = (m.ctrl && !m.shift && vk == 0x58) || (m.shift && !m.ctrl && vk == VK_DELETE && app.fields.map.get(&f).is_some_and(|s| s.f.has_sel()));
    let paste = (m.ctrl && !m.shift && vk == 0x56) || (m.shift && !m.ctrl && vk == VK_INSERT);
    let clip = if paste { app.sys.clipboard() } else { None };
    let st = app.fields.get(f, String::new);
    let before = st.f.text.clone();
    if copy || cut {
        if f.secret() || !st.f.has_sel() {
            return Some(false);
        }
        let sel = st.f.selected();
        if cut {
            st.f.delete_sel();
        }
        app.sys.set_clipboard(&sel);
    } else if paste {
        let t = clip.unwrap_or_default();
        // the omnibox keeps every pasted link (one per line); others take the first line, as a one-line EDIT does
        let text = if f == FieldId::Omni { t.split(['\r', '\n']).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join(" ") } else { t.split(['\r', '\n']).next().unwrap_or_default().to_string() };
        st.f.type_in(&text, f.max());
    } else if !st.f.key(vk, m.ctrl, m.shift) {
        return None;
    }
    let st = app.fields.get(f, String::new);
    st.last_input = anim::now();
    let changed = st.f.text != before;
    if changed {
        app.field_changed(f);
        if paste && f == FieldId::Omni {
            app.omni_changed = 0.0;
            app.omni_links_changed();
        }
    }
    Some(changed)
}

/// A key press (WM_KEYDOWN) in the main window. True when used.
pub fn key(app: &mut App, vk: u16, m: Mods) -> bool {
    // a field holds the keys
    if let Some(f) = app.focus {
        match vk {
            VK_RETURN => {
                enter_in_field(app, f, m);
                return true;
            }
            VK_ESCAPE => {
                if app.popup.is_some() {
                    app.close_popup();
                    if matches!(f, FieldId::NewLink(_) | FieldId::Rename(_) | FieldId::CustomLimit) {
                        app.blur();
                    }
                } else if f == FieldId::Omni && !app.fields.text(f).is_empty() {
                    app.fields.set(f, "");
                    app.field_changed(f);
                    app.omni_add = None;
                } else {
                    app.blur();
                }
                return true;
            }
            VK_TAB => return false,
            _ => {}
        }
        if m.alt {
            return false;
        }
        if field_key(app, f, vk, m).is_some() {
            return true;
        }
        // the field takes every plain key (letters come as WM_CHAR)
        if !m.ctrl {
            return matches!(vk, 0x30..=0x5A | VK_SPACE);
        }
    }
    let t_ctrl = m.ctrl && !m.alt;
    match (vk, t_ctrl, m.shift, m.alt) {
        (0x31, true, _, _) => app.go(Page::Queue),
        (0x32, true, _, _) => app.go(Page::Finished),
        (0xBC, true, _, _) => {
            if app.settings_open {
                app.close_settings()
            } else {
                app.open_settings()
            }
        }
        (0x56, true, false, _) | (VK_INSERT, false, true, _) => {
            if app.settings_open {
                app.close_settings();
            }
            app.paste_to_omni();
        }
        (0x46, true, _, _) | (0x4C, true, _, _) => {
            if app.settings_open {
                app.close_settings();
            }
            app.focus_field(FieldId::Omni);
            app.fields.get(FieldId::Omni, String::new).f.select_all();
        }
        (0x41, true, _, _) => app.select_all(),
        (0x43, true, _, _) => {
            if let Some(id) = app.sel.last().copied() {
                app.copy_link(id);
            }
        }
        (0x5A, true, _, _) => app.undo_remove(),
        (VK_ESCAPE, ..) => {
            if app.popup.is_some() {
                app.close_popup();
            } else if app.expanded.is_some() {
                app.expanded = None;
            } else if !app.sel.is_empty() {
                app.sel.clear();
            } else if app.settings_open {
                app.close_settings();
            } else if !app.query().is_empty() {
                app.fields.set(FieldId::Omni, "");
                app.field_changed(FieldId::Omni);
            } else {
                return false;
            }
        }
        (VK_DELETE, false, shift, false) => {
            if !app.sel.is_empty() && !app.settings_open {
                app.remove_file = shift;
                let ids = app.sel.clone();
                let anchor = ids.last().map(|id| Hit::RowMore(*id)).unwrap_or(Hit::Nothing);
                app.open_popup(Popup::Remove(ids), anchor);
            }
        }
        (VK_SPACE, false, _, false) => {
            if !app.sel.is_empty() {
                app.pause_or_resume_sel();
            }
        }
        (VK_RETURN, ctrl, _, false) => {
            if let Some(id) = app.sel.last().copied()
                && let Some(i) = app.info(id).cloned()
            {
                if ctrl {
                    if let Some(p) = &i.path {
                        app.sys.show_in_folder(p);
                    }
                } else if model::row_state(&i) == RowState::Done {
                    if let Some(p) = &i.path {
                        app.sys.open(p);
                    }
                } else {
                    app.expanded = if app.expanded == Some(id) { None } else { Some(id) };
                }
            }
        }
        (VK_F2, false, _, _) => {
            if let Some(id) = app.sel.last().copied() {
                detail(app, id, act::RENAME);
            }
        }
        (VK_UP, false, _, true) | (VK_DOWN, false, _, true) => {
            if let Some(id) = app.sel.last().copied() {
                app.reorder(id, if vk == VK_UP { -1 } else { 1 });
            }
        }
        (VK_UP, false, _, false) => app.move_sel(-1),
        (VK_DOWN, false, _, false) => app.move_sel(1),
        (VK_HOME, false, _, false) => {
            let i = page_i(app.page);
            app.scroll[i] = 0.0;
            app.scroll_t = anim::now();
        }
        (VK_END, false, _, false) => {
            let i = page_i(app.page);
            app.scroll[i] = app.scroll_max[i];
            app.scroll_t = anim::now();
        }
        _ => return false,
    }
    true
}

fn enter_in_field(app: &mut App, f: FieldId, m: Mods) {
    match f {
        FieldId::Omni => app.omni_submit(m.shift),
        FieldId::NewLink(id) => apply_new_link(app, id),
        FieldId::Rename(id) => apply_rename(app, id),
        FieldId::AddName(cid, _) | FieldId::AddChecksum(cid) | FieldId::AddLimit(cid) => {
            card_button(app, cid, if m.shift { btn::LATER } else { btn::DOWNLOAD });
        }
        FieldId::CustomLimit => {
            crate::settings_view::commit(app, f);
            app.close_popup();
            app.blur();
        }
        _ => {
            crate::settings_view::commit(app, f);
            app.blur();
        }
    }
}

/// Keys in an Add window: Enter downloads, Shift+Enter puts it on the Later list, Esc cancels.
pub fn ask_key(app: &mut App, card: u64, vk: u16, m: Mods) -> bool {
    if app.popup.is_some() && vk == VK_ESCAPE {
        app.close_popup();
        return true;
    }
    match vk {
        VK_RETURN => {
            card_button(app, card, if m.shift { btn::LATER } else { btn::DOWNLOAD });
            true
        }
        VK_ESCAPE => {
            decline_ask(app, card);
            true
        }
        _ => {
            if let Some(f) = app.focus {
                if field_key(app, f, vk, m).is_some() {
                    return true;
                }
                return !m.ctrl && matches!(vk, 0x30..=0x5A | VK_SPACE);
            }
            false
        }
    }
}

impl App {
    /// An Add window for links from inside the app (tray "Paste link").
    pub fn open_ask_local(&mut self, links: Vec<String>) {
        if links.is_empty() {
            return;
        }
        let card = self.new_card(links, None, vec![], false);
        let id = card.id;
        self.asks.push((card, id));
        self.ask_local.push(id);
        self.out.push(Out::OpenAsk(id));
    }
}

pub fn start_mode(later: bool, paused: bool) -> StartMode {
    if later {
        StartMode::Later
    } else if paused {
        StartMode::Paused
    } else {
        StartMode::Now
    }
}
