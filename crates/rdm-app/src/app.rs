//! The app's state and every action a click, a key or the engine can cause. No Win32 here: the engine is reached
//! through `Backend` and the system (files, clipboard, dialogs, notifications) through `Sys`, so the pictures tool
//! drives the same code offscreen with fakes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rdm_core::{AddRequest, DownloadId, DownloadInfo, FileProbe, Lane, LaterEndAction, ProxyConfig, Route, Settings, StartMode, Status};

use crate::anim;
use crate::fmt::{self, Lang};
use crate::gfx::R;
use crate::i18n::{T, tr};
use crate::model::{self, Main, RowState, Sort};
use crate::prefs::Prefs;
use crate::theme::{ACCENTS, Theme};
use crate::ui::{FieldId, FieldPtr, Fields, Hit, Page};

/// The engine, as the UI uses it.
pub trait Backend {
    fn list(&self) -> Vec<DownloadInfo>;
    fn settings(&self) -> Settings;
    fn later_running(&self) -> bool;
    fn update_settings(&self, s: Settings) -> Result<(), String>;
    fn pause(&self, id: DownloadId) -> Result<(), String>;
    fn resume(&self, id: DownloadId) -> Result<(), String>;
    fn start_now(&self, id: DownloadId) -> Result<(), String>;
    fn pause_all(&self);
    fn resume_all(&self);
    fn remove(&self, id: DownloadId, delete_file: bool) -> Result<(), String>;
    fn undo_remove(&self, id: DownloadId) -> Result<(), String>;
    fn set_lane(&self, id: DownloadId, lane: Lane) -> Result<(), String>;
    fn move_to(&self, id: DownloadId, index: usize) -> Result<(), String>;
    fn rename(&self, id: DownloadId, name: &str) -> Result<(), String>;
    fn set_link(&self, id: DownloadId, url: &str) -> Result<(), String>;
    fn set_speed_limit(&self, id: DownloadId, bps: u64) -> Result<(), String>;
    fn set_global_limit(&self, bps: u64) -> Result<(), String>;
    fn start_later(&self);
    fn stop_later(&self);
    fn verify(&self, id: DownloadId, checksum: &str) -> Result<(), String>;
    fn add(&self, req: AddRequest) -> Result<DownloadId, String>;
    fn find_duplicates(&self, url: &str, name: Option<&str>) -> Vec<DownloadInfo>;
    /// Ask the server about a link; the answer comes back through `App::on_probe(tag, ..)`.
    fn probe(&self, req: AddRequest, tag: u64);
    /// Reach a known page through `proxy`; the answer comes back through `App::on_proxy_test(tag, ..)`.
    fn test_proxy(&self, proxy: ProxyConfig, tag: u64);
    fn log_path(&self) -> PathBuf;
    fn check_files(&self);
}

/// What the app asks of the system.
pub trait Sys {
    fn open(&self, path: &Path);
    fn show_in_folder(&self, path: &Path);
    fn open_url(&self, url: &str);
    fn clipboard(&self) -> Option<String>;
    fn set_clipboard(&self, text: &str);
    fn pick_folder(&self, start: &Path) -> Option<PathBuf>;
    fn set_autostart(&self, on: bool);
    fn free_space(&self, dir: &Path) -> Option<u64>;
    fn bridge_state(&self) -> [bool; 2];
    fn register_bridge(&self) -> bool;
    fn extension_dir(&self) -> Option<PathBuf>;
    fn system_dark(&self) -> bool;
}

/// What the window must do after an action.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    Minimize,
    MaxToggle,
    /// The close button: to the tray or quit, by the preference.
    Close,
    Quit,
    Show,
    /// Theme, accent or language changed: repaint every window.
    Restyle,
    /// An Add window needs to be shown.
    OpenAsk(u64),
    /// An Add window answered or gave up: close it.
    CloseAsk(u64),
    Notify(String, String, Option<PathBuf>),
}

#[derive(Clone, Debug)]
pub enum Probe {
    Pending(u64),
    Ok(FileProbe),
    Err(String),
}

#[derive(Clone, Debug)]
pub struct AddLink {
    pub url: String,
    pub probe: Probe,
    pub on: bool,
    /// The name field was edited by hand.
    pub named: bool,
    pub shown_at: f64,
}

/// The add card: the omnibox's drop-down, or the inside of an Add window.
#[derive(Clone, Debug)]
pub struct AddCard {
    pub id: u64,
    pub links: Vec<AddLink>,
    /// None: the folder for the file type.
    pub dir: Option<PathBuf>,
    pub more: bool,
    pub connections: usize,
    pub paused: bool,
    pub dups: Vec<DownloadInfo>,
    pub t0: f64,
    /// From the browser (offer): Cancel reads "Use browser".
    pub browser: bool,
    /// The sender gave up: shows a line, then closes.
    pub withdrawn: Option<f64>,
    pub referrer: Option<String>,
    pub headers: Vec<(String, String)>,
    /// The many-links list scrolled by the wheel.
    pub scroll: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Popup {
    RowMenu(DownloadId),
    Limit,
    Schedule,
    Sort,
    Remove(Vec<DownloadId>),
    PauseWarn(DownloadId),
    EditMenu(FieldId),
    NewLink(DownloadId),
    Rename(DownloadId),
    Drop(DropId),
    Tray,
}

/// Custom dropdowns of Settings and the add card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropId {
    Language,
    LaterEnd,
    AddFolder(u64),
    StartTime,
    StopTime,
}

#[derive(Clone, Debug)]
pub struct PopupState {
    pub p: Popup,
    pub anchor: R,
    pub t0: f64,
}

#[derive(Clone, Debug)]
pub struct Undo {
    pub ids: Vec<DownloadId>,
    pub label: String,
    pub t0: f64,
}

pub const UNDO_SECS: f32 = 8.0;

/// A transient line ("Copied", an error) shown at the bottom.
#[derive(Clone, Debug)]
pub struct Note {
    pub text: String,
    pub bad: bool,
    pub t0: f64,
}

pub struct App {
    pub be: Box<dyn Backend>,
    pub sys: Box<dyn Sys>,
    pub data_dir: PathBuf,
    pub infos: Vec<DownloadInfo>,
    pub idx: HashMap<DownloadId, usize>,
    pub settings: Settings,
    pub later_open: bool,
    pub prefs: Prefs,
    pub lang: Lang,
    pub theme: Theme,
    /// The theme before a change, and when it changed (every colour cross-fades).
    pub theme_from: Option<(Theme, f64)>,
    pub lang_t: f64,
    pub page: Page,
    pub page_t: f64,
    pub settings_open: bool,
    pub settings_t: f64,
    pub settings_sec: usize,
    pub fields: Fields,
    pub focus: Option<FieldId>,
    pub fptr: Option<FieldPtr>,
    pub expanded: Option<DownloadId>,
    pub sel: Vec<DownloadId>,
    pub anchor: Option<DownloadId>,
    pub popup: Option<PopupState>,
    pub undo: Option<Undo>,
    pub note: Option<Note>,
    pub scroll: [f32; 2],
    pub scroll_max: [f32; 2],
    pub scroll_t: f64,
    pub settings_scroll: f32,
    pub omni_add: Option<AddCard>,
    pub omni_changed: f64,
    pub asks: Vec<(AddCard, u64)>,
    /// Rows that just finished: (when) - they stay in the Queue a moment with a drawn check.
    pub just_done: HashMap<DownloadId, f64>,
    /// Rows that left a page: they collapse out (page, info, when, last y).
    pub ghosts: Vec<(Page, DownloadInfo, f64, f32)>,
    pub proxy_test: Option<(u64, Option<Result<u64, String>>)>,
    pub drop_t: Option<f64>,
    pub out: Vec<Out>,
    pub next_tag: u64,
    pub maximized: bool,
    pub tray_open: Option<f64>,
    pub speed_hist: Vec<f32>,
    pub first_paint: f64,
    pub sort: Sort,
    pub finished_seen: HashSet<DownloadId>,
    pub anchor_rect: HashMap<Hit, R>,
    pub mouse: (f32, f32),
    /// The Remove popover's "also delete the file" tick.
    pub remove_file: bool,
    /// Settings > Network > Advanced is open.
    pub adv_open: bool,
    /// Answers of Add windows waiting to go back to the engine side: (card id, requests; empty = declined).
    pub ask_answers: Vec<(u64, Vec<AddRequest>)>,
    /// Add windows the app opened itself (tray "Paste link"): their answers are added here, not sent back.
    pub ask_local: Vec<u64>,
}

impl App {
    pub fn new(be: Box<dyn Backend>, sys: Box<dyn Sys>, data_dir: PathBuf) -> App {
        let prefs = Prefs::load(&data_dir);
        let settings = be.settings();
        let lang = if settings.language.is_empty() {
            if crate::prefs::system_is_persian() { Lang::Fa } else { Lang::En }
        } else {
            Lang::from_code(&settings.language)
        };
        let dark = match settings.theme {
            rdm_core::Theme::Dark => true,
            rdm_core::Theme::Light => false,
            rdm_core::Theme::System => sys.system_dark(),
        };
        let theme = Theme::new(dark, crate::theme::accent_index(&prefs.accent));
        let sort = match prefs.sort.as_str() {
            "oldest" => Sort::Oldest,
            "name" => Sort::Name,
            "size" => Sort::Size,
            _ => Sort::Newest,
        };
        let mut app = App {
            be,
            sys,
            data_dir,
            infos: vec![],
            idx: HashMap::new(),
            later_open: false,
            settings,
            prefs,
            lang,
            theme,
            theme_from: None,
            lang_t: 0.0,
            page: Page::Queue,
            page_t: 0.0,
            settings_open: false,
            settings_t: 0.0,
            settings_sec: 0,
            fields: Fields::default(),
            focus: None,
            fptr: None,
            expanded: None,
            sel: vec![],
            anchor: None,
            popup: None,
            undo: None,
            note: None,
            scroll: [0.0; 2],
            scroll_max: [0.0; 2],
            scroll_t: 0.0,
            settings_scroll: 0.0,
            omni_add: None,
            omni_changed: 0.0,
            asks: vec![],
            just_done: HashMap::new(),
            ghosts: vec![],
            proxy_test: None,
            drop_t: None,
            out: vec![],
            next_tag: 1,
            maximized: false,
            tray_open: None,
            speed_hist: vec![],
            first_paint: anim::now(),
            sort,
            finished_seen: HashSet::new(),
            anchor_rect: HashMap::new(),
            mouse: (0.0, 0.0),
            remove_file: false,
            adv_open: false,
            ask_answers: vec![],
            ask_local: vec![],
        };
        app.refresh();
        app.finished_seen = app.infos.iter().filter(|i| i.status == Status::Completed).map(|i| i.id).collect();
        app
    }

    pub fn t(&self) -> &'static T {
        tr(self.lang)
    }

    pub fn tag(&mut self) -> u64 {
        self.next_tag += 1;
        self.next_tag
    }

    pub fn info(&self, id: DownloadId) -> Option<&DownloadInfo> {
        self.idx.get(&id).and_then(|i| self.infos.get(*i))
    }

    /// Reads the engine again (after an event). Detects downloads that just finished or left.
    pub fn refresh(&mut self) {
        let now = anim::now();
        let new = self.be.list();
        let old: HashMap<DownloadId, DownloadInfo> = self.infos.drain(..).map(|i| (i.id, i)).collect();
        for i in &new {
            if i.status == Status::Completed && !self.finished_seen.contains(&i.id) {
                self.finished_seen.insert(i.id);
                if old.get(&i.id).is_some_and(|o| o.status != Status::Completed) {
                    self.just_done.insert(i.id, now);
                }
            }
        }
        let ids: HashSet<DownloadId> = new.iter().map(|i| i.id).collect();
        for (id, o) in old {
            if !ids.contains(&id) {
                let page = if o.status == Status::Completed { Page::Finished } else { Page::Queue };
                self.ghosts.push((page, o, now, f32::NAN));
                self.sel.retain(|s| *s != id);
                if self.expanded == Some(id) {
                    self.expanded = None;
                }
            }
        }
        self.infos = new;
        self.idx = self.infos.iter().enumerate().map(|(n, i)| (i.id, n)).collect();
        self.settings = self.be.settings();
        self.later_open = self.be.later_running();
        let (_, speed, _, _) = model::totals(&self.infos);
        self.speed_hist.push(speed as f32);
        if self.speed_hist.len() > 120 {
            self.speed_hist.remove(0);
        }
    }

    /// Per-frame housekeeping: retire old ghosts, finished flashes, the undo pill, notes; start debounced probes.
    pub fn tick(&mut self) {
        let now = anim::now();
        self.ghosts.retain(|g| now - g.2 < 0.5);
        self.just_done.retain(|_, t| now - *t < 1.6);
        if self.undo.as_ref().is_some_and(|u| now - u.t0 > UNDO_SECS as f64 + 0.4) {
            self.undo = None;
        }
        if self.note.as_ref().is_some_and(|n| now - n.t0 > 3.2) {
            self.note = None;
        }
        if let Some(w) = self.asks.iter().find(|a| a.0.withdrawn.is_some_and(|t| now - t > 2.4)).map(|a| a.1) {
            self.out.push(Out::CloseAsk(w));
        }
        if self.omni_changed > 0.0 && now - self.omni_changed > 0.35 {
            self.omni_changed = 0.0;
            self.omni_links_changed();
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // look and language

    pub fn resolve_dark(&self) -> bool {
        match self.settings.theme {
            rdm_core::Theme::Dark => true,
            rdm_core::Theme::Light => false,
            rdm_core::Theme::System => self.sys.system_dark(),
        }
    }

    pub fn restyle(&mut self) {
        let want = Theme::new(self.resolve_dark(), crate::theme::accent_index(&self.prefs.accent));
        if want != self.theme {
            self.theme_from = Some((self.current_theme(), anim::now()));
            self.theme = want;
            self.out.push(Out::Restyle);
        }
    }

    /// The theme of this frame (mid cross-fade after a change).
    pub fn current_theme(&self) -> Theme {
        match self.theme_from {
            Some((from, t0)) => {
                let k = ((anim::now() - t0) as f32 / 0.28).clamp(0.0, 1.0);
                from.mix(&self.theme, anim::ease(anim::Ease::InOut, k))
            }
            None => self.theme,
        }
    }

    pub fn set_language(&mut self, lang: Lang) {
        if lang == self.lang {
            return;
        }
        self.lang = lang;
        self.lang_t = anim::now();
        let mut s = self.settings.clone();
        s.language = lang.code().into();
        self.apply_settings(s);
        self.out.push(Out::Restyle);
    }

    pub fn save_prefs(&mut self) {
        if let Err(e) = self.prefs.save(&self.data_dir) {
            self.error(&format!("{}: {e}", self.t().error_prefix));
        }
    }

    pub fn apply_settings(&mut self, s: Settings) {
        match self.be.update_settings(s) {
            Ok(()) => self.settings = self.be.settings(),
            Err(e) => self.error(&e),
        }
    }

    pub fn error(&mut self, msg: &str) {
        self.note = Some(Note { text: msg.to_string(), bad: true, t0: anim::now() });
    }

    pub fn say(&mut self, msg: &str) {
        self.note = Some(Note { text: msg.to_string(), bad: false, t0: anim::now() });
    }

    fn check<E: std::fmt::Display>(&mut self, r: Result<(), E>) {
        if let Err(e) = r {
            let p = self.t().error_prefix;
            self.error(&format!("{p}: {e}"));
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // pages and selection

    pub fn go(&mut self, p: Page) {
        if self.settings_open {
            self.close_settings();
        }
        if p != self.page {
            self.page = p;
            self.page_t = anim::now();
            self.sel.clear();
            self.expanded = None;
            self.popup = None;
        }
    }

    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.settings_t = anim::now();
        self.popup = None;
        self.blur();
    }

    pub fn close_settings(&mut self) {
        if self.settings_open {
            self.settings_open = false;
            self.settings_t = anim::now();
            self.popup = None;
            self.blur();
        }
    }

    /// The rows of the current page in their shown order.
    pub fn page_ids(&self) -> Vec<DownloadId> {
        match self.page {
            Page::Queue => {
                let (a, b) = model::queue_order(&self.infos);
                a.into_iter().chain(b).filter(|id| self.visible(*id)).collect()
            }
            Page::Finished => model::finished_order(&self.infos, self.sort, chrono::Local::now().timestamp()).into_iter().map(|x| x.1).filter(|id| self.visible(*id)).collect(),
        }
    }

    /// The search words of the omnibox (empty when it holds links).
    pub fn query(&self) -> String {
        let q = self.fields.text(FieldId::Omni);
        if model::is_links(&q) { String::new() } else { q.trim().to_string() }
    }

    pub fn visible(&self, id: DownloadId) -> bool {
        let q = self.query();
        q.is_empty() || self.info(id).is_some_and(|i| model::find(&model::display_name(i), &i.url, &q).is_some())
    }

    pub fn click_row(&mut self, id: DownloadId, ctrl: bool, shift: bool) {
        self.popup = None;
        if ctrl {
            if let Some(p) = self.sel.iter().position(|x| *x == id) {
                self.sel.remove(p);
            } else {
                self.sel.push(id);
            }
            self.anchor = Some(id);
            self.expanded = None;
            return;
        }
        if shift && let Some(a) = self.anchor {
            let ids = self.page_ids();
            if let (Some(i), Some(j)) = (ids.iter().position(|x| *x == a), ids.iter().position(|x| *x == id)) {
                let (lo, hi) = (i.min(j), i.max(j));
                self.sel = ids[lo..=hi].to_vec();
                self.expanded = None;
                return;
            }
        }
        // a plain click: select it alone and open it in place (a second click closes it)
        self.anchor = Some(id);
        if self.expanded == Some(id) {
            self.expanded = None;
        } else {
            self.expanded = Some(id);
        }
        self.sel = vec![id];
        self.blur();
    }

    pub fn double_click_row(&mut self, id: DownloadId) {
        if let Some(i) = self.info(id).cloned()
            && model::row_state(&i) == RowState::Done
            && let Some(p) = &i.path
        {
            self.sys.open(p);
        }
    }

    pub fn select_all(&mut self) {
        self.sel = self.page_ids();
        self.expanded = None;
    }

    pub fn move_sel(&mut self, d: i32) {
        let ids = self.page_ids();
        if ids.is_empty() {
            return;
        }
        let cur = self.sel.last().and_then(|s| ids.iter().position(|x| x == s));
        let n = match cur {
            Some(c) => (c as i32 + d).clamp(0, ids.len() as i32 - 1) as usize,
            None => 0,
        };
        let had = self.expanded.is_some();
        self.sel = vec![ids[n]];
        self.anchor = Some(ids[n]);
        if had {
            self.expanded = Some(ids[n]);
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // row actions

    pub fn main_action(&mut self, id: DownloadId) {
        let Some(i) = self.info(id).cloned() else { return };
        let s = model::row_state(&i);
        match model::main_action(&i, s) {
            Main::Pause => {
                if !i.resumable && i.downloaded > 0 && i.total.is_some() {
                    self.popup = None;
                    self.open_popup(Popup::PauseWarn(id), Hit::RowMain(id));
                } else {
                    let r = self.be.pause(id);
                    self.check(r);
                }
            }
            Main::Resume | Main::Retry => {
                let r = self.be.resume(id);
                self.check(r);
            }
            Main::StartNow => {
                let r = self.be.start_now(id);
                self.check(r);
            }
            Main::NewLink => self.open_popup(Popup::NewLink(id), Hit::RowMain(id)),
            Main::Open => {
                if let Some(p) = &i.path {
                    self.sys.open(p);
                }
            }
            Main::Again => self.download_again(&i),
            Main::Busy => {}
        }
        self.refresh();
    }

    pub fn download_again(&mut self, i: &DownloadInfo) {
        let req = AddRequest {
            file_name: i.file_name.clone(),
            dir: i.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf),
            referrer: i.referrer.clone(),
            ..AddRequest::new(i.url.clone())
        };
        match self.be.add(req) {
            Ok(_) => {
                let _ = self.be.remove(i.id, false);
                self.go(Page::Queue);
            }
            Err(e) => self.error(&e),
        }
        self.refresh();
    }

    pub fn pause_now(&mut self, id: DownloadId) {
        let r = self.be.pause(id);
        self.check(r);
        self.popup = None;
        self.refresh();
    }

    /// Removes rows (the popover decided about the files) and offers Undo.
    pub fn remove(&mut self, ids: Vec<DownloadId>, delete_file: bool) {
        let mut done = vec![];
        let mut last = String::new();
        for id in ids {
            if let Some(i) = self.info(id) {
                last = model::display_name(i);
            }
            match self.be.remove(id, delete_file) {
                Ok(()) => done.push(id),
                Err(e) => self.error(&e),
            }
        }
        if !done.is_empty() {
            let label = if done.len() == 1 { last } else { format!("{} {}", fmt::int(done.len() as i64, self.lang), self.t().files_n) };
            self.undo = Some(Undo { ids: done, label, t0: anim::now() });
        }
        self.popup = None;
        self.sel.clear();
        self.expanded = None;
        self.refresh();
    }

    pub fn undo_remove(&mut self) {
        let Some(u) = self.undo.take() else { return };
        for id in u.ids {
            let r = self.be.undo_remove(id);
            self.check(r);
        }
        self.refresh();
    }

    pub fn clear_finished(&mut self) {
        let ids: Vec<DownloadId> = self.infos.iter().filter(|i| i.status == Status::Completed).map(|i| i.id).collect();
        if ids.is_empty() {
            return;
        }
        let n = ids.len();
        self.remove(ids, false);
        let label = format!("{}{}{} {}", self.t().cleared, fmt::sep(self.lang), fmt::int(n as i64, self.lang), self.t().files_n);
        if let Some(u) = &mut self.undo {
            u.label = label;
        }
    }

    pub fn set_lane(&mut self, ids: &[DownloadId], lane: Lane) {
        for id in ids {
            let r = self.be.set_lane(*id, lane);
            self.check(r);
        }
        self.popup = None;
        self.refresh();
    }

    /// Alt+Up / Alt+Down: move a waiting row in the engine's queue.
    pub fn reorder(&mut self, id: DownloadId, d: i32) {
        let Some(pos) = self.infos.iter().position(|i| i.id == id) else { return };
        let same_lane = |i: &DownloadInfo| i.lane == self.infos[pos].lane && i.status != Status::Completed;
        let mut to = pos as i32;
        loop {
            to += d;
            if to < 0 || to >= self.infos.len() as i32 {
                return;
            }
            if same_lane(&self.infos[to as usize]) {
                break;
            }
        }
        let r = self.be.move_to(id, to as usize);
        self.check(r);
        self.refresh();
    }

    pub fn copy_link(&mut self, id: DownloadId) {
        if let Some(u) = self.info(id).map(|i| i.url.clone()) {
            self.sys.set_clipboard(&u);
            let c = self.t().copied;
            self.say(c);
        }
    }

    pub fn pause_or_resume_sel(&mut self) {
        for id in self.sel.clone() {
            let Some(i) = self.info(id).cloned() else { continue };
            let r = match model::row_state(&i) {
                RowState::Running | RowState::Connecting | RowState::Retrying | RowState::Waiting => self.be.pause(id),
                RowState::Paused | RowState::Failed | RowState::Later => self.be.resume(id),
                _ => Ok(()),
            };
            self.check(r);
        }
        self.refresh();
    }

    // ---------------------------------------------------------------------------------------------------------
    // popups

    pub fn open_popup(&mut self, p: Popup, anchor_hit: Hit) {
        let fallback = match anchor_hit {
            Hit::RowMore(id) | Hit::Detail(id, _) => self.anchor_rect.get(&Hit::RowMain(id)).copied(),
            _ => None,
        };
        let anchor = self.anchor_rect.get(&anchor_hit).copied().or(fallback).unwrap_or(R::new(self.mouse.0, self.mouse.1, 1.0, 1.0));
        if self.popup.as_ref().is_some_and(|s| s.p == p) {
            // a second click on the same button closes it
            self.popup = None;
            return;
        }
        self.popup = Some(PopupState { p, anchor, t0: anim::now() });
    }

    pub fn close_popup(&mut self) {
        self.popup = None;
    }

    // ---------------------------------------------------------------------------------------------------------
    // fields and keys

    pub fn focus_field(&mut self, id: FieldId) {
        if self.focus != Some(id) {
            self.commit_field();
            self.focus = Some(id);
        }
        let now = anim::now();
        if let Some(st) = self.fields.map.get_mut(&id) {
            st.last_input = now;
        } else {
            self.fields.get(id, String::new).last_input = now;
        }
    }

    pub fn blur(&mut self) {
        self.commit_field();
        self.focus = None;
        self.fptr = None;
    }

    /// A field lost the keys: settings fields apply what was typed.
    fn commit_field(&mut self) {
        let Some(id) = self.focus else { return };
        crate::settings_view::commit(self, id);
    }

    /// Text in a field changed (typing, paste, clear).
    pub fn field_changed(&mut self, id: FieldId) {
        self.fields.clear_error(id);
        if let Some(st) = self.fields.map.get_mut(&id) {
            st.last_input = anim::now();
        }
        match id {
            FieldId::Omni => {
                self.omni_changed = anim::now();
                let q = self.query();
                if !q.is_empty() {
                    self.scroll = [0.0; 2];
                }
                if !model::is_links(&self.fields.text(FieldId::Omni)) {
                    self.omni_add = None;
                }
            }
            FieldId::AddName(cid, i) => {
                if let Some(c) = self.card_by_id_mut(cid) {
                    if let Some(l) = c.links.get_mut(i) {
                        l.named = true;
                    }
                }
            }
            _ => {}
        }
    }

    /// The omnibox's links changed: a new add card with a probe per link.
    pub fn omni_links_changed(&mut self) {
        let links = model::parse_links(&self.fields.text(FieldId::Omni));
        if links.is_empty() {
            self.omni_add = None;
            return;
        }
        let same = self.omni_add.as_ref().is_some_and(|c| c.links.iter().map(|l| &l.url).eq(links.iter()));
        if same {
            return;
        }
        let card = self.new_card(links, None, vec![], false);
        self.omni_add = Some(card);
    }

    pub fn new_card(&mut self, links: Vec<String>, referrer: Option<String>, headers: Vec<(String, String)>, browser: bool) -> AddCard {
        self.new_card_with_probe(links, referrer, headers, browser, false)
    }

    pub fn new_card_with_probe(
        &mut self,
        links: Vec<String>,
        referrer: Option<String>,
        headers: Vec<(String, String)>,
        browser: bool,
        skip_first_probe: bool,
    ) -> AddCard {
        let now = anim::now();
        let id = self.tag();
        let mut out = vec![];
        for (n, url) in links.into_iter().take(200).enumerate() {
            let tag = self.tag();
            if !(skip_first_probe && n == 0) {
                let req = AddRequest { referrer: referrer.clone(), headers: headers.clone(), ..AddRequest::new(url.clone()) };
                self.be.probe(req, tag);
            }
            self.fields.set(FieldId::AddName(id, n), &model::name_from_url(&url));
            out.push(AddLink { url, probe: Probe::Pending(tag), on: true, named: false, shown_at: now });
        }
        let dups = out.first().map(|l| self.be.find_duplicates(&l.url, None)).unwrap_or_default();
        self.fields.set(FieldId::AddChecksum(id), "");
        self.fields.set(FieldId::AddLimit(id), "");
        AddCard {
            id,
            links: out,
            dir: None,
            more: false,
            connections: self.settings.connections,
            paused: false,
            dups,
            t0: now,
            browser,
            withdrawn: None,
            referrer,
            headers,
            scroll: 0.0,
        }
    }

    pub fn on_probe(&mut self, tag: u64, r: Result<FileProbe, String>) {
        let mut dup_names = vec![];
        for c in self.omni_add.iter_mut().chain(self.asks.iter_mut().map(|a| &mut a.0)) {
            let cid = c.id;
            let mut matched = false;
            for (n, l) in c.links.iter_mut().enumerate() {
                if matches!(l.probe, Probe::Pending(t) if t == tag) {
                    matched = true;
                    match r {
                        Ok(ref p) => {
                            if !l.named {
                                let name = p.file_name.clone();
                                self.fields.set(FieldId::AddName(cid, n), &name);
                            }
                            l.probe = Probe::Ok(p.clone());
                        }
                        Err(ref e) => l.probe = Probe::Err(e.clone()),
                    }
                    l.shown_at = anim::now();
                }
            }
            if matched
                && c.links.len() == 1
                && let Probe::Ok(p) = &c.links[0].probe
            {
                dup_names.push((cid, c.links[0].url.clone(), p.file_name.clone()));
            }
        }
        // a finished file with the same name counts as a duplicate too
        for (cid, url, name) in dup_names {
            let d = self.be.find_duplicates(&url, Some(&name));
            if let Some(c) = self.card_by_id_mut(cid) {
                c.dups = d;
            }
        }
    }

    /// Download (or put on the Later list) what the card holds. `ask`: the card of an Add window.
    pub fn add_from_card(&mut self, card: &AddCard, later: bool) -> Vec<AddRequest> {
        let mut reqs = vec![];
        let limit = fmt::parse_amount(&self.fields.text(FieldId::AddLimit(card.id))).map(|v| (v * 1024.0 * 1024.0) as u64).filter(|v| *v > 0);
        let checksum = Some(self.fields.text(FieldId::AddChecksum(card.id))).filter(|s| !s.trim().is_empty());
        for (n, l) in card.links.iter().enumerate() {
            if !l.on {
                continue;
            }
            let name = self.fields.text(FieldId::AddName(card.id, n));
            reqs.push(AddRequest {
                file_name: Some(name).filter(|s| !s.trim().is_empty()),
                dir: card.dir.clone(),
                referrer: card.referrer.clone(),
                headers: card.headers.clone(),
                checksum: checksum.clone(),
                start: if later {
                    StartMode::Later
                } else if card.paused {
                    StartMode::Paused
                } else {
                    StartMode::Now
                },
                connections: (card.connections != self.settings.connections).then_some(card.connections),
                speed_limit: limit,
                route: Route::Default,
                ..AddRequest::new(l.url.clone())
            });
        }
        if let Some(d) = &card.dir {
            self.prefs.remember_dir(d);
            self.save_prefs();
        }
        reqs
    }

    /// Enter in the omnibox, or its Download / Later button.
    pub fn omni_submit(&mut self, later: bool) {
        if self.omni_changed > 0.0 {
            self.omni_changed = 0.0;
            self.omni_links_changed();
        }
        let Some(card) = self.omni_add.clone() else {
            let text = self.fields.text(FieldId::Omni);
            if !text.trim().is_empty() && text.contains('/') && !model::is_links(&text) {
                let m = self.t().bad_link;
                self.fields.error(FieldId::Omni, m, anim::now());
            }
            return;
        };
        let reqs = self.add_from_card(&card, later);
        let mut ok = 0;
        for r in reqs {
            match self.be.add(AddRequest { source: rdm_core::Source { kind: rdm_core::SourceKind::User, by: None }, ..r }) {
                Ok(_) => ok += 1,
                Err(e) => {
                    self.fields.error(FieldId::Omni, &e, anim::now());
                }
            }
        }
        if ok > 0 {
            self.fields.set(FieldId::Omni, "");
            self.omni_add = None;
            self.blur();
            self.go(Page::Queue);
            self.scroll[0] = 0.0;
        }
        self.refresh();
    }

    /// Paste into the omnibox from anywhere (Ctrl+V outside a field).
    pub fn paste_to_omni(&mut self) {
        let Some(text) = self.sys.clipboard() else { return };
        self.focus_field(FieldId::Omni);
        let st = self.fields.get(FieldId::Omni, String::new);
        st.f.select_all();
        st.f.type_in(&text.replace(['\r', '\n'], " "), FieldId::Omni.max());
        self.field_changed(FieldId::Omni);
        self.omni_changed = 0.0;
        self.omni_links_changed();
    }

    /// A link in the clipboard that is not in the list yet (for the omnibox's suggestion).
    pub fn clipboard_link(&self) -> Option<String> {
        let text = self.sys.clipboard()?;
        let links = model::parse_links(&text);
        let l = links.first()?.clone();
        (!self.infos.iter().any(|i| i.url == l)).then_some(l)
    }

    // ---------------------------------------------------------------------------------------------------------
    // settings helpers

    pub fn set_theme_mode(&mut self, m: rdm_core::Theme) {
        let mut s = self.settings.clone();
        s.theme = m;
        self.apply_settings(s);
        self.restyle();
    }

    pub fn set_accent(&mut self, i: usize) {
        self.prefs.accent = ACCENTS[i.min(ACCENTS.len() - 1)].0.into();
        self.save_prefs();
        self.restyle();
    }

    pub fn set_global_limit(&mut self, bps: u64) {
        let r = self.be.set_global_limit(bps);
        self.check(r);
        self.popup = None;
        self.refresh();
    }

    pub fn set_later_end(&mut self, a: LaterEndAction) {
        let mut s = self.settings.clone();
        s.later_end_action = a;
        self.apply_settings(s);
    }

    pub fn set_sort(&mut self, s: Sort) {
        self.sort = s;
        self.prefs.sort = match s {
            Sort::Newest => "newest",
            Sort::Oldest => "oldest",
            Sort::Name => "name",
            Sort::Size => "size",
        }
        .into();
        self.save_prefs();
        self.popup = None;
    }

    pub fn note_browser(&mut self) {
        self.prefs.browser_seen = chrono::Local::now().timestamp();
        self.save_prefs();
    }
}

// rects of hits from the last frame (anchors for popups) and the pointer, kept on the app for actions
impl App {
    pub fn set_frame_hits(&mut self, hits: &[(R, Hit)], mouse: (f32, f32)) {
        self.anchor_rect.clear();
        for (r, h) in hits {
            self.anchor_rect.insert(*h, *r);
        }
        self.mouse = mouse;
    }
}
