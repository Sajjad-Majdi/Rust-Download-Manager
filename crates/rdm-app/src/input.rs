//! What clicks, keys, the wheel and drags do.

use rdm_core::{Settings, StartMode};

use crate::anim;
use crate::app::{App, Drag, Item, LimitOf, Out, Pick, PickFor, PopKind, Win};
use crate::gfx::R;
use crate::model::{self, RowState, Sort};
use crate::over::PRESETS;
use crate::settings_view;
use crate::theme::ACCENTS;
use crate::ui::{Act, CardHit, FPtr, FieldId, Hit, Page, Set, ic};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

pub mod vk {
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0D;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const PRIOR: u16 = 0x21;
    pub const NEXT: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const UP: u16 = 0x26;
    pub const DOWN: u16 = 0x28;
    pub const DELETE: u16 = 0x2E;
    pub const APPS: u16 = 0x5D;
    pub const F2: u16 = 0x71;
    pub const F10: u16 = 0x79;
    pub const COMMA: u16 = 0xBC;
}


// ------------------------------------------------------------------------------------------------ pointer

/// The button went down.
pub fn press(app: &mut App, hit: Option<Hit>, x: f32, y: f32, m: Mods, double: bool) {
    let Some(h) = hit else { return };
    if !matches!(h, Hit::Clock(_) | Hit::ClockStep(..)) {
        app.clock_typed = None;
    }
    match h {
        Hit::Field(f) | Hit::FieldClear(f) | Hit::FieldEye(f) => {
            if app.focus != Some(f) {
                app.blur();
                app.focus = Some(f);
                app.fields.map.entry(f).or_default();
            }
            if matches!(h, Hit::Field(_)) {
                app.fptr = Some(FPtr::Press { x, shift: m.shift, double });
            }
        }
        Hit::PopBody | Hit::MenuRow(_) | Hit::Preset(_) | Hit::LimitSet | Hit::Det(Act::Checksum) | Hit::DetSaveLink | Hit::LimitBtn => {}
        Hit::Scrollbar if app.anchors.get(&(Win::Main, Hit::Scrollbar)).is_some_and(|v| x > v.r() - 14.0) => {
            app.drag = Some(Drag::Scroll { y0: y, s0: app.scroll[app.page.index()] });
        }
        Hit::Row(id) => {
            app.blur();
            let movable = (matches!(app.state(id), Some(RowState::Waiting | RowState::Later)) || !app.prefs.sections && app.state(id) == Some(RowState::Paused)) && !m.ctrl && !m.shift;
            if let Some(r) = app.rects.get(&id).copied().filter(|_| movable && app.query().is_empty()) {
                app.drag = Some(Drag::Row { id, dy: y - r.y, y, y0: y, moved: false });
            }
        }
        _ => {
            if !matches!(h, Hit::Card(..) | Hit::Backdrop) {
                app.blur();
            }
        }
    }
}

/// A row held at the top or bottom edge of the list scrolls it. True while it scrolls.
pub fn drag_scroll(app: &mut App, now: f64) -> bool {
    let Some(Drag::Row { y, moved: true, .. }) = &app.drag else { return false };
    let y = *y;
    let Some(v) = app.anchors.get(&(Win::Main, Hit::Scrollbar)).copied() else { return false };
    const EDGE: f32 = 44.0;
    let push = if y < v.y + EDGE { (y - v.y - EDGE) / EDGE } else if y > v.b() - EDGE { (y - v.b() + EDGE) / EDGE } else { 0.0 };
    let p = app.page.index();
    let dt = (now - app.edge_t).clamp(0.0, 0.05) as f32;
    app.edge_t = now;
    let to = (app.scroll[p] + push.clamp(-1.0, 1.0) * 620.0 * dt).clamp(0.0, app.scroll_max[p]);
    if push == 0.0 || (to - app.scroll[p]).abs() < 0.001 && dt > 0.0 {
        return false;
    }
    app.scroll[p] = to;
    app.scroll_t = now;
    drag(app, -1.0, y);
    true
}

/// The pointer moved with the button down. True when something follows it.
pub fn drag(app: &mut App, x: f32, y: f32) -> bool {
    if app.focus.is_some() && app.drag.is_none() {
        app.fptr = Some(FPtr::Drag { x });
        return true;
    }
    match &mut app.drag {
        Some(Drag::Scroll { y0, s0 }) => {
            let (y0, s0) = (*y0, *s0);
            let Some(v) = app.anchors.get(&(Win::Main, Hit::Scrollbar)).copied() else { return false };
            let p = app.page.index();
            let max = app.scroll_max[p];
            let h = (v.h * v.h / (v.h + max)).max(32.0);
            app.scroll[p] = (s0 + (y - y0) * max / (v.h - h).max(1.0)).clamp(0.0, max);
            app.scroll_t = anim::now();
            true
        }
        Some(Drag::Row { id, dy, y: py, y0, moved }) => {
            *py = y;
            if (y - *y0).abs() > 5.0 {
                *moved = true;
            }
            if !*moved {
                return false;
            }
            let (id, top) = (*id, y - *dy);
            app.open_row(None);
            // the rows of the same line, as they stand now
            let line = app.neighbours(id);
            // over the tab of another queue: it goes there when the button is let go
            app.drop_tab = app.queues.iter().map(|q| q.queue.id).find(|q| {
                app.queue_of(id) != Some(*q) && app.anchors.get(&(Win::Main, Hit::QTab(*q))).is_some_and(|r| r.has(x, y))
            });
            if app.drop_tab.is_some() {
                return true;
            }
            let Some(me) = line.iter().position(|x| *x == id) else { return true };
            let h = app.rects.get(&id).map(|r| r.h).unwrap_or(54.0);
            let mid = top + h / 2.0;
            let rect = |k: usize| -> Option<R> { app.rects.get(&line[k]).copied() };
            let target = if me > 0 && rect(me - 1).is_some_and(|r| mid < r.y + r.h * 0.55) {
                Some(line[me - 1])
            } else if me + 1 < line.len() && rect(me + 1).is_some_and(|r| mid > r.y + r.h * 0.45) {
                Some(line[me + 1])
            } else {
                None
            };
            if let Some(o) = target
                && let Some(at) = app.infos.iter().position(|i| i.id == o)
            {
                if let Err(e) = app.be.move_to(id, at) {
                    app.error(&e);
                }
                app.refresh();
            }
            true
        }
        None => false,
    }
}

/// The button went up. True when a drag ended (then it was no click).
pub fn release(app: &mut App) -> bool {
    if let Some(f) = app.focus
        && let Some(s) = app.fields.map.get_mut(&f)
    {
        s.f.end_drag();
        app.fptr = app.fptr.filter(|p| matches!(p, FPtr::Press { .. }));
    }
    match app.drag.take() {
        Some(Drag::Row { id, moved, .. }) => {
            if let Some(q) = app.drop_tab.take() {
                app.to_queue(&[id], Some(q));
            }
            moved
        }
        Some(Drag::Scroll { .. }) => true,
        None => false,
    }
}

pub fn click(app: &mut App, h: Hit, m: Mods, win: Win) {
    match h {
        Hit::WinMin => app.out.push(Out::Minimize),
        Hit::WinMax => app.out.push(Out::MaxToggle),
        Hit::WinClose => app.out.push(Out::Close),
        Hit::Tab(p) => app.go(p),
        Hit::NewVersion => app.show_update(),
        Hit::Gear => {
            let to = if app.page == Page::Settings { app.page_back } else { Page::Settings };
            app.go(to);
        }
        Hit::Nav => {
            app.prefs.nav_open = !app.prefs.nav_open;
            app.save_prefs();
        }
        Hit::FieldClear(f) => {
            if f == FieldId::Search && app.fields.text(f).is_empty() {
                close_search(app);
            } else {
                let e = app.fields.map.entry(f).or_default();
                e.f.select_all();
                e.f.delete_sel();
                app.field_changed(f);
                app.focus = Some(f);
            }
        }
        Hit::FieldEye(f) => {
            if let Some(s) = app.fields.map.get_mut(&f) {
                s.shown = !s.shown;
            }
        }
        Hit::AddClip => {
            if let Some(c) = app.clip.clone() {
                app.add_text(&c.join("\n"));
            }
        }
        Hit::AddGo => app.add_typed(),
        Hit::LimitBtn => {
            if app.popup.as_ref().is_some_and(|p| p.owner == h && p.leave.is_none()) {
                app.close_popup();
            } else {
                app.show_popup(PopKind::Limit(LimitOf::Total), h, None, win);
            }
        }
        Hit::PauseAll => {
            if app.popup_open() {
                app.close_popup();
            } else {
                app.pause_all();
            }
        }
        Hit::Row(id) => {
            if m.ctrl || m.shift {
                app.open_row(None);
                app.select(id, m.ctrl, m.shift);
            } else {
                let was = app.open == Some(id);
                app.select(id, false, false);
                app.open_row(if was { None } else { Some(id) });
            }
        }
        Hit::RowMain(id) => app.act(Act::Main, &[id]),
        Hit::RowFolder(id) => app.act(Act::Folder, &[id]),
        Hit::Bar(a) => {
            let ids = app.sel.clone();
            if a == Act::Limit && app.popup.as_ref().is_some_and(|p| p.owner == h && p.leave.is_none()) {
                app.close_popup();
            } else {
                app.act(a, &ids);
            }
        }
        Hit::BarClose => app.sel.clear(),
        Hit::Undo => app.undo_remove(),
        Hit::ToastClose => {
            if let Some(t) = app.toast.as_mut()
                && t.leave.is_none()
            {
                t.leave = Some(anim::now());
            }
        }
        Hit::MenuRow(n) => pick(app, n as usize),
        Hit::Backdrop => app.close_popup(),
        Hit::Preset(n) => app.set_limit(PRESETS[n as usize % PRESETS.len()] * 1024),
        Hit::LimitSet => app.set_own_limit(),
        Hit::PauseAnyway => {
            if let Some(PopKind::Warn(ids)) = app.popup.as_ref().map(|p| p.kind.clone()) {
                app.close_popup();
                app.pause_now(&ids);
            }
        }
        Hit::KeepGoing => app.close_popup(),
        Hit::Card(id, c) => card(app, id, c, win),
        Hit::Det(Act::Checksum) => app.save_checksum(),
        Hit::Det(Act::Limit) if app.popup.as_ref().is_some_and(|p| p.owner == h && p.leave.is_none()) => app.close_popup(),
        Hit::Det(a) => {
            if let Some(id) = app.open {
                app.act(a, &[id]);
            }
        }
        Hit::DetSaveLink => app.save_link(),
        Hit::DetMoveFolder => {
            if let Some(id) = app.open
                && app.acts(&[id]).contains(&Act::Rename)
            {
                app.out.push(Out::PickFolder(PickFor::Row(id)));
            }
        }
        Hit::QTab(q) => app.open_tab(q),
        Hit::QRun(q) => {
            if app.queue(q).is_some_and(|s| s.running) {
                app.be.stop_queue(q);
            } else {
                app.be.start_queue(q);
            }
            app.refresh();
        }
        Hit::QGear(q) => {
            if app.popup.as_ref().is_some_and(|p| p.owner == h && p.leave.is_none()) {
                app.close_popup();
            } else {
                app.show_queue(q);
            }
        }
        // the main queue goes by the general setting
        Hit::QMax(d) if app.open_queue().is_some_and(|q| q.id == rdm_core::DEFAULT_QUEUE) => set(app, Set::AtOnce(d), h, win),
        Hit::QMax(d) => app.change_queue(|q| q.max_active = (q.max_active as i32 + d as i32).clamp(1, 16) as u32),
        Hit::QClose(q) => {
            // an empty queue just goes; else the menu says where its downloads go
            if app.infos.iter().any(|i| app.queue_of(i.id) == Some(q)) {
                let v = vec![Item::new(ic::TRASH, app.t().delete_to_main, Pick::DeleteQueue(q)).danger()];
                app.toggle_menu(h, v, win);
            } else {
                app.delete_queue(q);
            }
        }
        Hit::QDone => app.fold_done(),
        Hit::QNew => {
            app.new_queue();
        }
        Hit::SchedOn => app.change_queue(|s| s.schedule.enabled = !s.schedule.enabled),
        Hit::ClockStep(k, d) => app.step_clock(k, d as i32),
        Hit::SchedDay(d) => app.toggle_day(d),
        Hit::SchedEndless => app.change_queue(|s| s.schedule.stop_minute = if s.schedule.stop_minute.is_some() { None } else { Some(8 * 60) }),
        Hit::QEnd(k) => app.change_queue(|q| q.end_action = crate::over::ENDS[k as usize % 4]),
        Hit::SortBtn => {
            let t = app.t();
            let cur = Sort::from_key(&app.prefs.sort);
            let items = [(Sort::Newest, t.by_day), (Sort::Type, t.by_type), (Sort::Size, t.by_size), (Sort::Name, t.by_name)].into_iter().map(|(s, l)| Item::new(0, l, Pick::Sort(s)).check(s == cur)).collect();
            app.toggle_menu(h, items, win);
        }
        Hit::ClearFinished => app.clear_finished(),
        Hit::ClearSearch => close_search(app),
        Hit::ConnectBrowser => {
            app.go(Page::Settings);
            app.section = 2;
        }
        Hit::Set(s) => set(app, s, h, win),
        Hit::NoteRow(id) => {
            app.leave_note();
            if app.state(id).is_some_and(model::finished) {
                app.act(Act::Open, &[id]);
            } else {
                if let Some(q) = app.queue_of(id) {
                    app.open_tab(q);
                }
                app.go(Page::Now);
                app.sel = vec![id];
                app.open_row(Some(id));
                app.out.push(Out::Show);
            }
        }
        Hit::NoteClose => app.leave_note(),
        Hit::NoteAct(id) => {
            app.act(Act::Main, &[id]);
            // a pause that would lose what is there asks first, and it asks in the main window
            if app.popup.as_ref().is_some_and(|p| p.leave.is_none() && matches!(p.kind, PopKind::Warn(_))) {
                app.leave_note();
                app.out.push(Out::Show);
            }
        }
        Hit::TrayMenu(n) => tray_menu(app, n),
        Hit::Nothing | Hit::Scrollbar | Hit::Caption => {
            if !m.ctrl && !m.shift {
                app.sel.clear();
            }
        }
        Hit::PopBody | Hit::DetBody | Hit::Clock(_) | Hit::Field(_) => {}
    }
}

/// Rows of the tray icon's right-click menu: (what, icon, label).
pub fn tray_items(app: &App) -> Vec<(u8, u32, String)> {
    let t = app.t();
    let mut v = vec![(0, ic::OPEN, t.open_rdm.to_string())];
    if app.sys.clipboard().is_some_and(|c| c.len() < 64 * 1024 && !model::parse_links(&c).is_empty()) {
        v.push((1, ic::LINK, t.paste_link.to_string()));
    }
    if app.anything_runs() {
        v.push((2, ic::PAUSE, t.pause_all.to_string()));
    } else if app.infos.iter().any(|i| matches!(i.status, rdm_core::Status::Paused | rdm_core::Status::Failed)) {
        v.push((2, ic::PLAY, t.resume_all.to_string()));
    }
    v.push((3, ic::GEAR, t.settings.to_string()));
    v.push((4, ic::POWER, t.quit.to_string()));
    v
}

fn tray_menu(app: &mut App, what: u8) {
    match what {
        1 => {
            if let Some(c) = app.sys.clipboard() {
                app.out.push(Out::Show);
                app.add_text(&c);
            }
        }
        2 => {
            if app.anything_runs() {
                app.be.pause_all();
            } else {
                app.be.resume_all();
            }
            app.refresh();
        }
        3 => {
            app.go(Page::Settings);
            app.out.push(Out::Show);
        }
        4 => app.out.push(Out::Quit),
        _ => app.out.push(Out::Show),
    }
    app.out.push(Out::CloseTray);
}

fn card(app: &mut App, id: u64, c: CardHit, win: Win) {
    let owner = Hit::Card(id, c);
    match c {
        CardHit::Close if matches!(win, Win::Ask(_)) => app.cancel_ask(id),
        CardHit::Close => app.close_card(),
        CardHit::Start => app.finish_card(id, StartMode::Now),
        CardHit::Queue => {
            let now = app.card_ref(id).filter(|c| !c.new_queue).map(|c| c.queue);
            let mut items = app.queue_menu(None, |q| Pick::CardQueue(id, q));
            for i in &mut items {
                i.checked = Some(matches!(i.pick, Pick::CardQueue(_, Some(q)) if Some(q) == now));
            }
            app.toggle_menu(owner, items, win);
        }
        CardHit::Later => app.finish_card(id, StartMode::Later),
        CardHit::QueueBack => {
            if let Some(c) = app.card_mut(id) {
                c.new_queue = false;
            }
            if app.focus == Some(FieldId::CardQueue(id)) {
                app.focus = None;
            }
        }
        CardHit::ToBrowser => app.decline(id),
        CardHit::More => {
            if let Some(c) = app.card_mut(id) {
                c.more = !c.more;
            }
        }
        CardHit::Conns(d) => {
            let max = app.settings.connections;
            if let Some(c) = app.card_mut(id) {
                c.conns = Some((c.conns.unwrap_or(max) as i32 + d as i32).clamp(1, 32) as usize);
            }
        }
        CardHit::Link(k) => {
            if let Some(l) = app.card_mut(id).and_then(|c| c.links.get_mut(k as usize)) {
                l.on = !l.on;
            }
        }
        CardHit::AllLinks => {
            if let Some(c) = app.card_mut(id) {
                let on = c.picked() < c.links.len();
                c.links.iter_mut().for_each(|l| l.on = on);
            }
        }
        CardHit::ShowDup => {
            let Some(d) = app.card_ref(id).and_then(|c| c.dups.first()).map(|d| d.id) else { return };
            let page = match app.state(d) {
                Some(s) if model::finished(s) => Page::Finished,
                _ => Page::Now,
            };
            app.close_card();
            app.go(page);
            if let Some(q) = app.queue_of(d) {
                app.open_tab(q);
            }
            app.sel = vec![d];
            app.sel_anchor = Some(d);
            app.open_row(Some(d));
        }
        CardHit::Folder => {
            let t = app.t();
            let Some(c) = app.card_ref(id) else { return };
            let auto = c.auto_dir().filter(|_| !c.many());
            let auto_label = auto.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| if app.settings.sort_by_type { t.by_type.to_string() } else { app.settings.download_dir.display().to_string() });
            let cur = c.dir.clone();
            let mut v = vec![Item::new(ic::FOLDER, &auto_label, Pick::Dir(id, None)).check(cur.is_none())];
            for d in app.prefs.recent_dirs.iter().filter(|d| Some(*d) != auto.as_ref()).take(4) {
                v.push(Item::new(ic::FOLDER, &d.display().to_string(), Pick::Dir(id, Some(d.clone()))).check(cur.as_ref() == Some(d)));
            }
            if let Some(d) = cur.filter(|d| !app.prefs.recent_dirs.contains(d)) {
                v.push(Item::new(ic::FOLDER, &d.display().to_string(), Pick::Dir(id, Some(d.clone()))).check(true));
            }
            v.push(Item::new(ic::FOLDER_OPEN, t.choose_folder, Pick::ChooseDir(id)).line());
            app.toggle_menu(owner, v, win);
        }
        CardHit::Body => {}
    }
}

fn set(app: &mut App, s: Set, h: Hit, win: Win) {
    match s {
        Set::Section(k) => {
            app.save_proxy();
            app.section = k;
            app.load_types();
            app.prompt_open = false;
            app.scroll[3] = 0.0;
        }
        Set::Lang(k) => {
            app.change(|s| s.language = if k == 1 { "fa" } else { "en" }.into());
            app.restyle();
        }
        Set::Theme(k) => {
            app.change(|s| s.theme = [rdm_core::Theme::System, rdm_core::Theme::Light, rdm_core::Theme::Dark][k as usize % 3]);
            app.restyle();
        }
        Set::Accent(k) => {
            app.prefs.accent = ACCENTS[k as usize % ACCENTS.len()].0.into();
            app.save_prefs();
            app.restyle();
        }
        Set::Autostart => {
            app.prefs.autostart = !app.prefs.autostart;
            app.sys.set_autostart(app.prefs.autostart);
            app.save_prefs();
        }
        Set::KeepTray => flip(app, |p| &mut p.keep_in_tray),
        Set::NotifyFinished => flip(app, |p| &mut p.notify_finished),
        Set::NotifyFailed => flip(app, |p| &mut p.notify_failed),
        Set::NotifyLater => flip(app, |p| &mut p.notify_later),
        Set::NotifyCaught => flip(app, |p| &mut p.notify_caught),
        Set::Sections => flip(app, |p| &mut p.sections),
        Set::Catch => app.change(|s| s.catch.on = !s.catch.on),
        Set::AskEach => app.change(|s| s.catch.ask_each = !s.catch.ask_each),
        Set::Folder => app.out.push(Out::PickFolder(PickFor::Setting)),
        Set::SortType => app.change(|s| s.sort_by_type = !s.sort_by_type),
        Set::TypeAdd => app.add_type(),
        Set::TypeDel(k) => app.delete_type(k as usize),
        Set::TypeDefaults => app.default_types(),
        Set::AtOnce(d) => app.change(|s| s.max_concurrent = (s.max_concurrent as i32 + d as i32).clamp(1, 32) as usize),
        Set::Conns(d) => app.change(|s| s.connections = (s.connections as i32 + d as i32).clamp(1, 32) as usize),
        Set::ResumeStart => app.change(|s| s.resume_on_start = !s.resume_on_start),
        Set::AutoRetry => app.change(|s| s.auto_retry = !s.auto_retry),
        Set::KeepAwake => app.change(|s| s.keep_awake = !s.keep_awake),
        Set::SmartRoute => app.change(|s| s.smart_route = !s.smart_route),
        Set::Tries | Set::MinPart | Set::NetTries | Set::Timeout | Set::SaveEvery => {
            let items = settings_view::menu(app, s);
            app.toggle_menu(h, items, win);
        }
        Set::Browser(k) => app.ext_browser = k,
        Set::CopyAddress => {
            app.sys.set_clipboard(if app.ext_browser == 0 { "chrome://extensions" } else { "edge://extensions" });
            let t = app.t().copied_plain;
            app.say(t, false);
        }
        Set::Prompt => app.prompt_open = !app.prompt_open,
        Set::CopyPrompt => {
            let text = settings_view::agent_prompt(app).replace('\n', "\r\n");
            // it holds no link to offer
            app.clip_seen = text.clone();
            app.sys.set_clipboard(&text);
            let t = app.t().copied_plain;
            app.say(t, false);
        }
        Set::OpenExt => {
            if let Some(d) = app.sys.extension_dir() {
                // the folder itself is dragged, so it is shown inside its parent
                app.sys.show_in_folder(&d);
            }
            if !app.sys.register_bridge() {
                let t = app.t().why_other;
                app.error(t);
            }
        }
        Set::Proxy(k) => {
            app.blur();
            app.proxy_kind = k;
            app.proxy_test = None;
            app.save_proxy();
            if k >= 2 && app.fields.text(FieldId::ProxyHost).is_empty() {
                app.focus_field(FieldId::ProxyHost);
            }
        }
        Set::ProxyTest => app.test_proxy(),
        Set::Update => app.update_btn(),
        Set::Log => {
            let p = app.be.log_path();
            app.sys.open(&p);
        }
        Set::Defaults => {
            let d = Settings::default();
            app.change(|s| {
                s.min_segment_size = d.min_segment_size;
                s.max_retries = d.max_retries;
                s.read_timeout_secs = d.read_timeout_secs;
                s.checkpoint_secs = d.checkpoint_secs;
                s.user_agent = d.user_agent.clone();
            });
            app.fields.set(FieldId::Agent, &app.settings.user_agent.clone());
        }
    }
}

fn flip(app: &mut App, f: impl Fn(&mut crate::prefs::Prefs) -> &mut bool) {
    let b = f(&mut app.prefs);
    *b = !*b;
    app.save_prefs();
}

/// A row of the open list was chosen.
fn pick(app: &mut App, n: usize) {
    let Some(PopKind::Menu(items)) = app.popup.as_ref().map(|p| p.kind.clone()) else { return };
    let Some(i) = items.get(n) else { return };
    let focus = app.focus;
    app.close_popup();
    match i.pick.clone() {
        Pick::Act(a) => {
            let ids = app.sel.clone();
            if a == Act::Details {
                if let Some(id) = ids.first() {
                    app.open_row(Some(*id));
                }
            } else {
                app.act(a, &ids);
            }
        }
        Pick::Edit(k) => {
            app.focus = focus;
            edit(app, k);
        }
        Pick::Sort(s) => {
            app.prefs.sort = s.key().into();
            app.save_prefs();
        }
        Pick::Dir(id, d) => {
            if let Some(c) = app.card_mut(id) {
                c.dir = d;
            }
        }
        Pick::ChooseDir(id) => app.out.push(Out::PickFolder(PickFor::Card(id))),
        Pick::CardQueue(id, q) => {
            if let Some(c) = app.card_mut(id) {
                c.queue = q.unwrap_or(c.queue);
                c.new_queue = q.is_none();
            }
            if q.is_none() {
                let n = app.free_queue_name();
                app.fields.set(FieldId::CardQueue(id), &n);
                app.focus_field(FieldId::CardQueue(id));
            }
        }
        Pick::ToQueue(ids, q) => app.to_queue(&ids, q),
        Pick::DeleteQueue(q) => app.delete_queue(q),
        Pick::Tries(v) => app.change(|s| s.auto_retry_max = v),
        Pick::MinPart(v) => app.change(|s| s.min_segment_size = v),
        Pick::NetTries(v) => app.change(|s| s.max_retries = v),
        Pick::Timeout(v) => app.change(|s| s.read_timeout_secs = v),
        Pick::SaveEvery(v) => app.change(|s| s.checkpoint_secs = v),
    }
}

/// The edit commands of the focused box: 0 undo, 1 cut, 2 copy, 3 paste, 4 delete, 5 select all.
pub fn edit(app: &mut App, what: u8) {
    let Some(f) = app.focus else { return };
    let secret = f == FieldId::ProxyPass && !app.fields.map.get(&f).is_some_and(|s| s.shown);
    let mut changed = false;
    match what {
        0 => changed = app.fields.map.get_mut(&f).is_some_and(|s| s.f.undo()),
        1 | 2 => {
            let text = app.fields.map.get(&f).map(|s| s.f.selected()).unwrap_or_default();
            if !text.is_empty() && !secret {
                app.sys.set_clipboard(&text);
                if what == 1 {
                    if let Some(s) = app.fields.map.get_mut(&f) {
                        s.f.delete_sel();
                    }
                    changed = true;
                }
            }
        }
        3 => {
            if let Some(text) = app.sys.clipboard() {
                // a link pasted into the box needs no Enter
                if f == FieldId::Add && app.add_text(&text) {
                    return;
                }
                let text = if matches!(f, FieldId::CardSum(_) | FieldId::DetSum | FieldId::DetLink) { text.trim().to_string() } else { text };
                changed = app.fields.map.get_mut(&f).is_some_and(|s| s.f.type_in(&text, 4000));
            }
        }
        4 => {
            if let Some(s) = app.fields.map.get_mut(&f) {
                s.f.delete_sel();
            }
            changed = true;
        }
        _ => {
            if let Some(s) = app.fields.map.get_mut(&f) {
                s.f.select_all();
            }
        }
    }
    if changed {
        app.field_changed(f);
    }
}

pub fn right_click(app: &mut App, h: Hit, x: f32, y: f32, win: Win) {
    let t = app.t();
    match h {
        Hit::Field(f) | Hit::FieldClear(f) => {
            if app.focus != Some(f) {
                app.focus_field(f);
            }
            let (sel, undo, empty) = app.fields.map.get(&f).map(|s| (s.f.has_sel(), s.f.can_undo(), s.f.text.is_empty())).unwrap_or_default();
            let secret = f == FieldId::ProxyPass && !app.fields.map.get(&f).is_some_and(|s| s.shown);
            let clip = app.sys.clipboard().is_some();
            let mut v = vec![];
            // only what can be done now
            if undo {
                v.push(Item::new(ic::UNDO, t.m_undo, Pick::Edit(0)).keys("Ctrl+Z"));
            }
            if sel && !secret {
                v.push(Item::new(ic::CUT, t.m_cut, Pick::Edit(1)).keys("Ctrl+X"));
                v.push(Item::new(ic::COPY, t.m_copy, Pick::Edit(2)).keys("Ctrl+C"));
            }
            if clip {
                v.push(Item::new(ic::PASTE, t.m_paste, Pick::Edit(3)).keys("Ctrl+V"));
            }
            if sel {
                v.push(Item::new(ic::TRASH, t.m_delete, Pick::Edit(4)).keys("Del"));
            }
            if !empty {
                v.push(Item::new(ic::ALL, t.m_all, Pick::Edit(5)).keys("Ctrl+A"));
            }
            if !v.is_empty() {
                let foc = app.focus;
                app.show_popup(PopKind::Menu(v), h, Some((x, y)), win);
                app.focus = foc;
            }
        }
        Hit::Row(id) | Hit::RowMain(id) | Hit::RowFolder(id) => {
            app.blur();
            if !app.sel.contains(&id) {
                app.sel = vec![id];
                app.sel_anchor = Some(id);
            }
            let ids = app.sel.clone();
            let mut v = vec![];
            if ids.len() == 1 && app.open != Some(id) {
                v.push(Item::new(ic::INFO, t.details, Pick::Act(Act::Details)));
            }
            for a in app.acts(&ids) {
                let (g, l, k) = app.act_look(a);
                let mut i = Item::new(g, l, Pick::Act(a)).keys(k);
                if matches!(a, Act::Remove | Act::RemoveFile) {
                    i = i.danger();
                }
                if matches!(a, Act::Copy | Act::First | Act::Remove) {
                    i = i.line();
                }
                v.push(i);
            }
            app.show_popup(PopKind::Menu(v), h, Some((x, y)), win);
        }
        _ => {}
    }
}

pub fn wheel(app: &mut App, hit: Option<Hit>, by: f32) {
    if let Some(Hit::Clock(k) | Hit::ClockStep(k, _)) = hit {
        app.step_clock(k, if by > 0.0 { 1 } else { -1 });
        return;
    }
    if let Some(Hit::Card(id, _)) = hit
        && let Some(c) = app.card_mut(id)
        && c.many()
        && crate::card::list_max(c) > 1.0
    {
        c.scroll = (c.scroll - by).clamp(0.0, crate::card::list_max(c));
        return;
    }
    if app.popup_open() {
        return;
    }
    if matches!(hit, Some(Hit::QTab(_) | Hit::QNew)) && app.tab_max > 1.0 {
        app.tab_x = (app.tab_x - by).clamp(0.0, app.tab_max);
        return;
    }
    let p = app.page.index();
    app.scroll[p] = (app.scroll[p] - by).clamp(0.0, app.scroll_max[p]);
    app.scroll_t = anim::now();
}

// ------------------------------------------------------------------------------------------------ keys

pub fn open_search(app: &mut App) {
    if app.page == Page::Settings {
        app.go(app.page_back);
    }
    app.focus_field(FieldId::Search);
}

pub fn close_search(app: &mut App) {
    if app.focus == Some(FieldId::Search) {
        app.focus = None;
    }
    app.fields.set(FieldId::Search, "");
}

/// A key in the main window or in a question window. True when it was used.
pub fn key(app: &mut App, k: u16, m: Mods, win: Win) -> bool {
    // an open list takes the arrows
    if app.popup_open() {
        match k {
            vk::ESCAPE => {
                app.close_popup();
                return true;
            }
            vk::UP | vk::DOWN | vk::RETURN => {
                let p = app.popup.as_mut().unwrap_or_else(|| unreachable!());
                if let PopKind::Menu(v) = &p.kind {
                    let n = v.len();
                    if n == 0 {
                        return true;
                    }
                    if k == vk::RETURN {
                        if let Some(c) = p.cur {
                            pick(app, c);
                        }
                    } else {
                        p.cur = Some(match (p.cur, k == vk::DOWN) {
                            (None, true) => 0,
                            (None, false) => n - 1,
                            (Some(c), true) => (c + 1) % n,
                            (Some(c), false) => (c + n - 1) % n,
                        });
                    }
                    return true;
                }
            }
            _ => {}
        }
    }
    // everywhere
    if m.ctrl && !m.alt && k == vk::TAB && win == Win::Main && app.page == Page::Now {
        app.step_tab(if m.shift { -1 } else { 1 });
        return true;
    }
    if m.ctrl && !m.alt && !m.shift {
        let page = match k {
            0x31 => Some(Page::Now),
            0x32 => Some(Page::Finished),
            vk::COMMA => Some(Page::Settings),
            _ => None,
        };
        if win == Win::Main {
            if let Some(p) = page {
                app.go(p);
                return true;
            }
            match k {
                0x46 => {
                    open_search(app);
                    return true;
                }
                0x4E => {
                    if matches!(app.page, Page::Settings | Page::Finished) {
                        app.go(Page::Now);
                    }
                    if app.card.is_none() {
                        app.focus_field(FieldId::Add);
                    }
                    return true;
                }
                _ => {}
            }
        }
    }
    if let Some(f) = app.focus {
        return field_key(app, f, k, m, win);
    }
    if let Win::Ask(id) = win {
        return match k {
            vk::RETURN => {
                app.finish_card(id, StartMode::Now);
                true
            }
            vk::ESCAPE => {
                app.cancel_ask(id);
                true
            }
            _ => false,
        };
    }
    let sel = app.sel.clone();
    let one = sel.last().copied();
    match k {
        0x56 if m.ctrl => {
            // paste anywhere adds
            let ok = app.sys.clipboard().is_some_and(|c| app.add_text(&c));
            if !ok {
                if matches!(app.page, Page::Settings | Page::Finished) {
                    app.go(Page::Now);
                }
                app.focus_field(FieldId::Add);
                let e = app.t().not_link;
                app.fields.fail(FieldId::Add, e);
            }
        }
        0x41 if m.ctrl => {
            app.open_row(None);
            app.sel = app.order();
        }
        0x43 if m.ctrl => app.act(Act::Copy, &sel),
        0x5A if m.ctrl => app.undo_remove(),
        vk::UP | vk::DOWN if m.alt => move_in_line(app, if k == vk::UP { -1 } else { 1 }),
        vk::HOME if m.alt => app.act(Act::First, &sel),
        vk::END if m.alt => app.act(Act::Last, &sel),
        vk::UP => app.move_cursor(-1, m.shift),
        vk::DOWN => app.move_cursor(1, m.shift),
        vk::PRIOR => app.move_cursor(-8, m.shift),
        vk::NEXT => app.move_cursor(8, m.shift),
        vk::HOME => app.move_cursor(i32::MIN / 2, m.shift),
        vk::END => app.move_cursor(i32::MAX / 2, m.shift),
        vk::SPACE if app.page != Page::Finished && !sel.iter().any(|id| app.state(*id).is_some_and(model::finished)) => app.act(Act::Main, &sel),
        vk::RETURN => {
            if let Some(c) = app.card.as_ref().filter(|c| c.leave.is_none()).map(|c| c.id) {
                app.finish_card(c, StartMode::Now);
                return true;
            }
            let Some(id) = one else { return false };
            if app.state(id) == Some(RowState::Done) {
                app.act(Act::Open, &[id]);
            } else {
                app.open_row(if app.open == Some(id) { None } else { Some(id) });
            }
        }
        vk::F2 => {
            let Some(id) = one else { return false };
            if app.acts(&[id]).contains(&Act::Rename) {
                app.act(Act::Rename, &[id]);
            }
        }
        vk::DELETE => app.act(if m.shift { Act::RemoveFile } else { Act::Remove }, &sel),
        vk::APPS => return menu_key(app),
        vk::F10 if m.shift => return menu_key(app),
        vk::ESCAPE => {
            if app.card.as_ref().is_some_and(|c| c.leave.is_none()) {
                app.close_card();
            } else if app.open.is_some() {
                app.open_row(None);
            } else if !app.sel.is_empty() {
                app.sel.clear();
            } else if !app.query().is_empty() {
                close_search(app);
            } else if app.page == Page::Settings {
                app.go(app.page_back);
            } else {
                return false;
            }
        }
        _ => return false,
    }
    true
}

fn menu_key(app: &mut App) -> bool {
    let Some((id, r)) = app.cursor().and_then(|id| app.rects.get(&id).map(|r| (id, *r))) else { return false };
    right_click(app, Hit::Row(id), r.x + 70.0, r.y + 40.0, Win::Main);
    true
}

/// Alt+arrows: one place up or down in the line.
fn move_in_line(app: &mut App, by: i32) {
    let Some(id) = app.cursor() else { return };
    let st = app.state(id);
    if !matches!(st, Some(RowState::Waiting | RowState::Later)) {
        return;
    }
    let line = app.neighbours(id);
    let Some(me) = line.iter().position(|x| *x == id) else { return };
    let to = me as i32 + by;
    if to < 0 || to as usize >= line.len() {
        return;
    }
    let other = line[to as usize];
    if let Some(at) = app.infos.iter().position(|i| i.id == other) {
        if let Err(e) = app.be.move_to(id, at) {
            app.error(&e);
        }
        app.refresh();
        app.reveal(id);
    }
}

fn field_key(app: &mut App, f: FieldId, k: u16, m: Mods, win: Win) -> bool {
    if m.ctrl && !m.alt {
        let what = match k {
            0x58 => Some(1),
            0x43 => Some(2),
            0x56 => Some(3),
            _ => None,
        };
        if let Some(w) = what {
            edit(app, w);
            return true;
        }
    }
    if m.shift && k == vk::DELETE && app.fields.map.get(&f).is_some_and(|s| s.f.has_sel()) {
        edit(app, 1);
        return true;
    }
    match k {
        vk::RETURN => {
            match f {
                FieldId::Add => app.add_typed(),
                FieldId::Search => {
                    app.focus = None;
                    app.move_cursor(0, false);
                }
                FieldId::CardName(id) | FieldId::CardLimit(id) | FieldId::CardSum(id) | FieldId::CardQueue(id) => {
                    app.finish_card(id, StartMode::Now);
                }
                FieldId::DetName | FieldId::QueueName | FieldId::QueueLimit => app.blur(),
                FieldId::DetLink => app.save_link(),
                FieldId::DetSum => app.save_checksum(),
                FieldId::Limit => app.set_own_limit(),
                FieldId::ProxyHost | FieldId::ProxyPort | FieldId::ProxyUser | FieldId::ProxyPass => app.test_proxy(),
                FieldId::Agent | FieldId::TypeName(_) | FieldId::TypeExt(_) => app.blur(),
            }
            return true;
        }
        vk::ESCAPE => {
            match f {
                FieldId::Search => close_search(app),
                FieldId::CardQueue(id) => card(app, id, CardHit::QueueBack, win),
                FieldId::QueueName | FieldId::QueueLimit => app.close_popup(),
                FieldId::Add => {
                    app.fields.set(f, "");
                    app.focus = None;
                }
                FieldId::CardName(id) | FieldId::CardLimit(id) | FieldId::CardSum(id) => {
                    if matches!(win, Win::Ask(_)) { app.cancel_ask(id) } else { app.close_card() }
                }
                FieldId::DetName | FieldId::DetLink | FieldId::DetSum => {
                    // what was typed is given up
                    if let Some(id) = app.open {
                        app.focus = None;
                        app.open = None;
                        app.open_row(Some(id));
                    }
                }
                FieldId::Limit => app.close_popup(),
                FieldId::TypeName(_) | FieldId::TypeExt(_) => {
                    // what was typed is given up
                    app.focus = None;
                    app.load_types();
                }
                _ => app.blur(),
            }
            return true;
        }
        // from the search box straight into the list
        vk::DOWN if f == FieldId::Search => {
            app.focus = None;
            app.move_cursor(0, false);
            return true;
        }
        _ => {}
    }
    let Some(s) = app.fields.map.get_mut(&f) else { return false };
    let before = s.f.text.clone();
    let used = s.f.key(k, m.ctrl, m.shift);
    if s.f.text != before {
        app.field_changed(f);
    }
    // other letters come as text; the list must not act on them
    used || !(m.ctrl || m.alt)
}

/// A typed character.
pub fn char_in(app: &mut App, c: char, kb: Option<Hit>) -> bool {
    if c.is_control() {
        return false;
    }
    if let Some(f) = app.focus {
        let max = match f {
            FieldId::ProxyPort => 5,
            FieldId::TypeName(_) => 60,
            _ => 4000,
        };
        let ok = app.fields.map.get_mut(&f).is_some_and(|s| s.f.type_in(&c.to_string(), max));
        if ok {
            app.field_changed(f);
        }
        return ok;
    }
    // digits on the clock: two of them set the number
    if let Some(Hit::Clock(k)) = kb
        && let Some(d) = crate::fmt::latin_digits(&c.to_string()).parse::<u8>().ok()
    {
        let top = if k % 2 == 0 { 23 } else { 59 };
        let old = app.clock_typed.take().filter(|x| x.0 == k).map(|x| x.1).unwrap_or_default();
        let s = format!("{old}{d}");
        let v: i32 = s.parse().unwrap_or(0);
        if v <= top {
            app.set_clock(k, v);
            if s.len() < 2 {
                app.clock_typed = Some((k, s));
            }
        }
        return true;
    }
    false
}

/// Keys on a focused clock number.
pub fn clock_key(app: &mut App, which: u8, k: u16) -> bool {
    match k {
        vk::UP => app.step_clock(which, 1),
        vk::DOWN => app.step_clock(which, -1),
        _ => return false,
    }
    true
}

pub fn double_click(app: &mut App, h: Hit) {
    if let Hit::Row(id) = h
        && app.state(id) == Some(RowState::Done)
    {
        app.act(Act::Open, &[id]);
    }
}

