//! The state of the app and everything that can be done with it. No drawing and no Win32 here: view.rs draws it,
//! input.rs turns clicks and keys into these calls, win.rs carries out what lands in `out`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rdm_control::Answer;
use rdm_core::{AddRequest, DownloadId, DownloadInfo, FileProbe, LaterEndAction, Lane, ProxyConfig, Queue, QueueId, QueueState, Settings, Source, SourceKind, StartMode, Status};

use crate::anim;
use crate::api::{Backend, Sys};
use crate::fmt::{self, Lang};
use crate::gfx::R;
use crate::i18n::{T, tr};
use crate::model::{self, RowState, Sort};
use crate::prefs::Prefs;
use crate::theme::{self, Theme};
use crate::update;
use crate::ui::{Act, FPtr, FieldId, Fields, Hit, Page, ic};

pub const MB: f64 = 1024.0 * 1024.0;

/// Which window something belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Win {
    Main,
    Ask(u64),
    Note,
    TrayMenu,
}

/// What the window code has to do.
pub enum Out {
    Minimize,
    MaxToggle,
    Close,
    Quit,
    Show,
    Restyle,
    OpenAsk(u64),
    CloseAsk(u64),
    PickFolder(PickFor),
    CloseTray,
    CloseNote,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PickFor {
    Card(u64),
    Row(DownloadId),
    Setting,
}

#[derive(Clone, Debug)]
pub enum Probe {
    Asking,
    Ok(FileProbe),
    Failed,
}

pub struct CardLink {
    pub url: String,
    /// The request as the browser made it: each link keeps its own headers, body, media choice and route.
    pub base: AddRequest,
    pub tag: u64,
    pub probe: Probe,
    pub on: bool,
}

/// The add form: one link or many. The same card serves the browser's question in its own window.
pub struct Card {
    pub id: u64,
    pub links: Vec<CardLink>,
    pub dir: Option<PathBuf>,
    pub conns: Option<usize>,
    pub more: bool,
    /// The user typed a name: what the server says does not change it any more.
    pub named: bool,
    pub from_browser: bool,
    /// The browser stopped this download to ask: it can have it back. Other links are only a wish so far.
    pub caught: bool,
    pub source: Source,
    pub dups: Vec<DownloadInfo>,
    pub free: Option<(PathBuf, Option<u64>)>,
    pub t0: f64,
    pub leave: Option<f64>,
    /// The browser gave up waiting.
    pub withdrawn: Option<f64>,
    pub scroll: f32,
    /// The queue the links go into.
    pub queue: QueueId,
    /// The line for the name of a new queue is open.
    pub new_queue: bool,
}

impl Card {
    pub fn many(&self) -> bool {
        self.links.len() > 1
    }
    pub fn picked(&self) -> usize {
        self.links.iter().filter(|l| l.on).count()
    }
    pub fn asking(&self) -> bool {
        self.links.iter().any(|l| matches!(l.probe, Probe::Asking))
    }
    pub fn size(&self) -> Option<u64> {
        let mut n = 0;
        for l in self.links.iter().filter(|l| l.on) {
            match &l.probe {
                Probe::Ok(p) => n += p.size?,
                _ => return None,
            }
        }
        Some(n)
    }
    /// The folder the first file goes to when nothing else is chosen.
    pub fn auto_dir(&self) -> Option<PathBuf> {
        match &self.links.first()?.probe {
            Probe::Ok(p) => Some(p.folder.clone()),
            _ => None,
        }
    }
}

/// What a row of a menu does.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Act(Act),
    Edit(u8),
    Sort(Sort),
    Dir(u64, Option<PathBuf>),
    ChooseDir(u64),
    /// The links of a form go into this queue (None = a new one).
    CardQueue(u64, Option<QueueId>),
    /// The chosen rows go into this queue (None = a new one).
    ToQueue(Vec<DownloadId>, Option<QueueId>),
    /// This queue goes, its downloads move to the main queue.
    DeleteQueue(QueueId),
    Tries(u32),
    MinPart(u64),
    NetTries(u32),
    Timeout(u64),
    SaveEvery(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub icon: u32,
    pub label: String,
    pub keys: &'static str,
    pub checked: Option<bool>,
    pub danger: bool,
    pub line: bool,
    pub pick: Pick,
}

impl Item {
    pub fn new(icon: u32, label: &str, pick: Pick) -> Item {
        Item { icon, label: label.into(), keys: "", checked: None, danger: false, line: false, pick }
    }
    pub fn keys(mut self, k: &'static str) -> Item {
        self.keys = k;
        self
    }
    pub fn check(mut self, on: bool) -> Item {
        self.checked = Some(on);
        self
    }
    pub fn danger(mut self) -> Item {
        self.danger = true;
        self
    }
    /// A line above this row.
    pub fn line(mut self) -> Item {
        self.line = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LimitOf {
    Total,
    Rows(Vec<DownloadId>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PopKind {
    Menu(Vec<Item>),
    Limit(LimitOf),
    /// The settings of a queue.
    Queue(QueueId),
    /// Pausing these starts them from zero later.
    Warn(Vec<DownloadId>),
}

pub struct Popup {
    pub kind: PopKind,
    /// The control it belongs to (a second click on it closes).
    pub owner: Hit,
    /// At the pointer, else under its owner.
    pub at: Option<(f32, f32)>,
    pub win: Win,
    pub t0: f64,
    pub leave: Option<f64>,
    /// The row the keyboard is on.
    pub cur: Option<usize>,
}

/// The small window that tells which downloads were just taken from the browser. It leaves by itself.
pub struct Note {
    pub ids: Vec<DownloadId>,
    /// The oldest one that made room for a new one, fading away.
    pub gone: Option<(DownloadId, f64)>,
    pub t0: f64,
    pub until: f64,
    pub leave: Option<f64>,
}

/// How many downloads the note shows, and for how long.
const NOTE_ROWS: usize = 3;
const NOTE_SECS: f64 = 5.0;

pub struct Toast {
    pub text: String,
    pub undo: bool,
    pub bad: bool,
    pub t0: f64,
    pub dur: f64,
    pub leave: Option<f64>,
}

/// A row that is leaving: it fades and shrinks where it stood.
pub struct Ghost {
    pub info: DownloadInfo,
    pub r: R,
    pub t0: f64,
    /// It finished: it flies to the Finished tab instead.
    pub done: bool,
}

pub enum Drag {
    /// A waiting row moves in the line: the grab point inside it, and the pointer.
    Row { id: DownloadId, dy: f32, y: f32, y0: f32, moved: bool },
    Scroll { y0: f32, s0: f32 },
}

pub struct App {
    pub be: Box<dyn Backend>,
    pub sys: Box<dyn Sys>,
    pub data: PathBuf,
    pub prefs: Prefs,
    pub settings: Settings,
    pub infos: Vec<DownloadInfo>,
    pub queues: Vec<QueueState>,
    pub lang: Lang,
    pub dark: bool,
    pub theme: Theme,
    theme_from: Theme,
    theme_t0: f64,
    pub page: Page,
    /// The pages on the screen, the current one last (two while they slide).
    pub shown: Vec<Page>,
    /// The page to go back to from the settings.
    pub page_back: Page,
    pub section: u8,
    /// The whole prompt for agents is in sight.
    pub prompt_open: bool,
    pub ext_browser: u8,
    pub sel: Vec<DownloadId>,
    pub sel_anchor: Option<DownloadId>,
    /// The row that is open.
    pub open: Option<DownloadId>,
    pub fields: Fields,
    pub focus: Option<FieldId>,
    pub fptr: Option<FPtr>,
    /// Where things were in the last frame (window coordinates, per window).
    pub anchors: HashMap<(Win, Hit), R>,
    pub rects: HashMap<DownloadId, R>,
    pub scroll: [f32; 4],
    pub scroll_max: [f32; 4],
    pub scroll_t: f64,
    /// The row that was just opened still has to be scrolled into view.
    pub show_open: bool,
    /// The strip of queue tabs: how far it is scrolled, how far it can be, and whether the open tab must come into view.
    pub tab_x: f32,
    pub tab_max: f32,
    pub show_tab: bool,
    /// The last change of tab: when, and to which side.
    pub tab_t0: f64,
    pub tab_dir: f32,
    /// A row in the hand is over this tab.
    pub drop_tab: Option<QueueId>,
    /// Last frame of a drag that scrolls the list at its edge.
    pub edge_t: f64,
    pub drag: Option<Drag>,
    pub popup: Option<Popup>,
    pub card: Option<Card>,
    pub asks: Vec<Card>,
    pub ask_answers: Vec<(u64, Answer)>,
    pub ask_local: Vec<u64>,
    pub toast: Option<Toast>,
    pub note: Option<Note>,
    pub undo: Vec<DownloadId>,
    /// The folders by type as they were before the last delete or reset.
    pub undo_types: Option<Vec<rdm_core::Category>>,
    /// Folder rows that are fading away: the row, its place in the list, since when.
    pub type_ghosts: Vec<(rdm_core::Category, usize, f64)>,
    pub ghosts: Vec<Ghost>,
    pub proxy_test: Option<(u64, Option<Result<u64, String>>)>,
    pub update: update::State,
    pub proxy_kind: u8,
    pub drop_on: bool,
    /// A link in the clipboard that is not in the list yet.
    pub clip: Option<Vec<String>>,
    pub(crate) clip_seen: String,
    pub clock_typed: Option<(u8, String)>,
    pub maximized: bool,
    pub out: Vec<Out>,
    pub started: f64,
    /// The Finished tab swells when a file lands in it.
    pub landed: f64,
    tags: u64,
    pub now_unix: Option<i64>,
}

impl App {
    pub fn new(be: Box<dyn Backend>, sys: Box<dyn Sys>, data: PathBuf) -> App {
        let mut prefs = Prefs::load(&data);
        let mut settings = be.settings();
        // "ask before each download" lives with the engine now: the extension reads and sets the same switch
        if std::mem::take(&mut prefs.ask_each) {
            settings.catch.ask_each = true;
            if be.update_settings(settings.clone()).is_ok() {
                let _ = prefs.save(&data);
            }
        }
        if settings.language.is_empty() {
            settings.language = if crate::prefs::system_is_persian() { "fa" } else { "en" }.into();
            let _ = be.update_settings(settings.clone());
        }
        let lang = Lang::from_code(&settings.language);
        let dark = match settings.theme {
            rdm_core::Theme::System => sys.system_dark(),
            t => t == rdm_core::Theme::Dark,
        };
        theme::set_accent_now(theme::accent_index(&prefs.accent));
        let theme = Theme::new(dark, theme::accent_index(&prefs.accent));
        let mut a = App {
            be,
            sys,
            data,
            prefs,
            settings,
            infos: vec![],
            queues: vec![],
            lang,
            dark,
            theme_from: theme.clone(),
            theme,
            theme_t0: f64::MIN,
            page: Page::Now,
            shown: Vec::new(),
            page_back: Page::Now,
            section: 0,
            prompt_open: false,
            ext_browser: 0,
            sel: vec![],
            sel_anchor: None,
            open: None,
            fields: Fields::default(),
            focus: None,
            fptr: None,
            anchors: HashMap::new(),
            rects: HashMap::new(),
            scroll: [0.0; 4],
            scroll_max: [0.0; 4],
            scroll_t: f64::MIN,
            show_open: false,
            tab_x: 0.0,
            tab_max: 0.0,
            show_tab: true,
            tab_t0: 0.0,
            tab_dir: 1.0,
            drop_tab: None,
            edge_t: 0.0,
            drag: None,
            popup: None,
            card: None,
            asks: vec![],
            ask_answers: vec![],
            ask_local: vec![],
            toast: None,
            note: None,
            undo: vec![],
            undo_types: None,
            type_ghosts: vec![],
            ghosts: vec![],
            proxy_test: None,
            update: update::State::Quiet,
            proxy_kind: 0,
            drop_on: false,
            clip: None,
            clip_seen: String::new(),
            clock_typed: None,
            maximized: false,
            out: vec![],
            started: anim::now(),
            landed: f64::MIN,
            tags: 0,
            now_unix: None,
        };
        a.read_proxy();
        a.refresh();
        a
    }

    pub fn t(&self) -> &'static T {
        tr(self.lang)
    }

    pub fn unix(&self) -> i64 {
        self.now_unix.unwrap_or_else(|| chrono::Local::now().timestamp())
    }

    /// The colours of this moment (they blend after a change); true while they still move.
    pub fn theme_now(&self, now: f64) -> (Theme, bool) {
        let t = ((now - self.theme_t0) / 0.24) as f32;
        if t >= 1.0 { (self.theme.clone(), false) } else { (self.theme_from.mix(&self.theme, anim::ease(anim::Ease::InOut, t)), true) }
    }

    pub fn restyle(&mut self) {
        self.lang = Lang::from_code(&self.settings.language);
        self.dark = match self.settings.theme {
            rdm_core::Theme::System => self.sys.system_dark(),
            t => t == rdm_core::Theme::Dark,
        };
        theme::set_accent_now(theme::accent_index(&self.prefs.accent));
        let new = Theme::new(self.dark, theme::accent_index(&self.prefs.accent));
        if new != self.theme {
            let now = anim::now();
            self.theme_from = self.theme_now(now).0;
            self.theme = new;
            self.theme_t0 = now;
        }
        self.out.push(Out::Restyle);
    }

    pub fn save_prefs(&mut self) {
        if let Err(e) = self.prefs.save(&self.data) {
            self.error(&e.to_string());
        }
    }

    pub fn change(&mut self, f: impl FnOnce(&mut Settings)) {
        let mut s = self.be.settings();
        f(&mut s);
        if let Err(e) = self.be.update_settings(s) {
            self.error(&e);
        }
        self.settings = self.be.settings();
    }

    // ---- the list

    pub fn info(&self, id: DownloadId) -> Option<&DownloadInfo> {
        self.infos.iter().find(|i| i.id == id)
    }

    pub fn state(&self, id: DownloadId) -> Option<RowState> {
        self.info(id).map(model::row_state)
    }

    /// Reads the engine's list again and notices what changed: finished rows fly to their page, removed ones fade.
    pub fn refresh(&mut self) {
        let old = std::mem::replace(&mut self.infos, self.be.list());
        self.settings = self.be.settings();
        self.queues = self.be.queues();
        let now = anim::now();
        for o in old {
            let was_done = model::finished(model::row_state(&o));
            let Some(r) = self.rects.get(&o.id).copied() else { continue };
            let new = self.infos.iter().find(|i| i.id == o.id);
            let gone = new.is_none();
            let done = !was_done && new.is_some_and(|n| model::finished(model::row_state(n)));
            // the finished ones of the open tab are in sight: the row just moves down to them
            let stays = done && self.query().is_empty() && !self.done_folded() && new.is_some_and(|n| self.home_of(n) == self.tab());
            if gone || (done && self.page == Page::Now && !stays) {
                self.rects.remove(&o.id);
                self.ghosts.push(Ghost { info: o, r, t0: now, done });
                if done {
                    self.landed = now + 0.45;
                }
            }
        }
        let has = |id: &DownloadId, v: &[DownloadInfo]| v.iter().any(|i| i.id == *id);
        self.sel.retain(|id| has(id, &self.infos));
        if self.open.is_some_and(|id| !has(&id, &self.infos)) {
            self.open = None;
        }
    }

    pub fn query(&self) -> String {
        self.fields.text(FieldId::Search).trim().to_string()
    }

    pub fn matches(&self, i: &DownloadInfo) -> Option<Vec<(usize, usize)>> {
        model::find(&model::display_name(i), &i.url, &self.query())
    }

    /// The rows of a page from top to bottom, as groups with their heading.
    pub fn groups(&self, page: Page) -> Vec<(String, Vec<DownloadId>)> {
        let t = self.t();
        let ok: Vec<DownloadInfo> = self.infos.iter().filter(|i| self.matches(i).is_some()).cloned().collect();
        match page {
            Page::Now => {
                // the open tab; a search looks into all of them
                let tab = Some(self.tab()).filter(|_| self.query().is_empty());
                let ok: Vec<DownloadInfo> = ok.into_iter().filter(|i| tab.is_none() || self.queue_of(i.id) == tab).collect();
                if !self.prefs.sections {
                    // one list: a row starts, stops and fails where it stands
                    let line = ok.iter().filter(|i| !model::finished(model::row_state(i))).map(|i| i.id).collect();
                    let mut g: Vec<(String, Vec<DownloadId>)> = vec![(String::new(), line)];
                    g.retain(|g| !g.1.is_empty());
                    if !self.done_folded() {
                        g.extend(Some((t.done_here.to_string(), self.done_here())).filter(|d| !d.1.is_empty()));
                    }
                    return g;
                }
                let (now, later) = model::queue_order(&ok);
                let mut g: [(String, Vec<DownloadId>); 5] =
                    [(t.attention.into(), vec![]), (t.downloading.into(), vec![]), (t.waiting_g.into(), vec![]), (t.paused.into(), vec![]), (t.later.into(), vec![])];
                for id in now.into_iter().chain(later) {
                    let k = match self.state(id) {
                        Some(RowState::Failed) => 0,
                        Some(RowState::Waiting) => 2,
                        Some(RowState::Paused) => 3,
                        Some(RowState::Later) => 4,
                        _ => 1,
                    };
                    g[k].1.push(id);
                }
                let mut g: Vec<_> = g.into_iter().filter(|g| !g.1.is_empty()).collect();
                if !self.done_folded() {
                    g.extend(Some((t.done_here.to_string(), self.done_here())).filter(|d| !d.1.is_empty()));
                }
                g
            }
            Page::Finished => {
                let mut v: Vec<(String, Vec<DownloadId>)> = vec![];
                let mut last = None;
                for (g, id) in model::finished_order(&ok, Sort::from_key(&self.prefs.sort), self.unix()) {
                    if v.is_empty() || last != Some(g) {
                        v.push((g.map(|g| model::group_label(g, t).to_string()).unwrap_or_default(), vec![]));
                        last = Some(g);
                    }
                    if let Some(l) = v.last_mut() {
                        l.1.push(id);
                    }
                }
                v
            }
            Page::Settings => vec![],
        }
    }

    /// The rows a row can change places with: with sections only those of its own.
    pub fn neighbours(&self, id: DownloadId) -> Vec<DownloadId> {
        let st = self.state(id);
        self.order().into_iter().filter(|x| if self.prefs.sections { self.state(*x) == st } else { !self.state(*x).is_some_and(model::finished) }).collect()
    }

    pub fn order(&self) -> Vec<DownloadId> {
        self.groups(self.page).into_iter().flat_map(|g| g.1).collect()
    }

    pub fn count(&self, page: Page) -> usize {
        if page == Page::Now {
            // the queues of the other tabs too
            return self.infos.iter().filter(|i| !model::finished(model::row_state(i)) && self.matches(i).is_some()).count();
        }
        self.groups(page).iter().map(|g| g.1.len()).sum()
    }

    // ---- moving around

    pub fn go(&mut self, p: Page) {
        if p == self.page {
            return;
        }
        self.blur();
        if p == Page::Settings {
            self.page_back = self.page;
            self.read_proxy();
            self.fields.set(FieldId::Agent, &self.settings.user_agent.clone());
            self.load_types();
        }
        if self.page == Page::Settings {
            self.save_proxy();
        }
        self.page = p;
        self.close_popup();
        self.sel.clear();
        self.sel_anchor = None;
        self.open = None;
    }

    pub fn open_row(&mut self, id: Option<DownloadId>) {
        if self.open == id {
            return;
        }
        self.commit_details();
        if matches!(self.focus, Some(FieldId::DetName | FieldId::DetLink | FieldId::DetSum)) {
            self.focus = None;
        }
        self.open = id;
        self.show_open = id.is_some();
        if let Some(i) = id.and_then(|id| self.info(id)).cloned() {
            self.fields.set(FieldId::DetName, &model::display_name(&i));
            self.fields.set(FieldId::DetLink, &i.url);
            self.fields.set(FieldId::DetSum, &i.checksum.as_ref().map(|c| c.hex.clone()).unwrap_or_default());
        }
    }

    /// What was typed in the opened row takes effect when its box is left.
    pub fn commit_details(&mut self) {
        let Some(i) = self.open.and_then(|id| self.info(id)).cloned() else { return };
        let name = self.fields.text(FieldId::DetName).trim().to_string();
        if !name.is_empty() && name != model::display_name(&i) {
            match self.be.rename(i.id, &name) {
                Ok(()) => self.refresh(),
                Err(e) => {
                    self.error(&e);
                    self.fields.set(FieldId::DetName, &model::display_name(&i));
                }
            }
        }
    }

    pub fn save_link(&mut self) {
        let Some(i) = self.open.and_then(|id| self.info(id)).cloned() else { return };
        let text = self.fields.text(FieldId::DetLink);
        let Some(url) = model::parse_links(&text).into_iter().next() else {
            let e = self.t().not_link;
            self.fields.fail(FieldId::DetLink, e);
            return;
        };
        if url == i.url {
            return;
        }
        if let Err(e) = self.be.set_link(i.id, &url) {
            return self.fields.fail(FieldId::DetLink, &e);
        }
        self.fields.set(FieldId::DetLink, &url);
        self.focus = None;
        if matches!(i.status, Status::Failed) {
            if let Err(e) = self.be.resume(i.id) {
                self.error(&e);
            }
            self.open = None;
        }
        self.refresh();
    }

    pub fn save_checksum(&mut self) {
        let Some(id) = self.open else { return };
        let text = self.fields.text(FieldId::DetSum);
        if text.trim().is_empty() {
            return;
        }
        match rdm_core::Checksum::parse(text.trim()) {
            None => {
                let e = self.t().checksum_form;
                self.fields.fail(FieldId::DetSum, e);
            }
            Some(_) => {
                if let Err(e) = self.be.verify(id, text.trim()) {
                    self.fields.fail(FieldId::DetSum, &e);
                }
                self.refresh();
            }
        }
    }

    pub fn select(&mut self, id: DownloadId, ctrl: bool, shift: bool) {
        if shift && let Some(a) = self.sel_anchor {
            let o = self.order();
            if let (Some(x), Some(y)) = (o.iter().position(|i| *i == a), o.iter().position(|i| *i == id)) {
                self.sel = o[x.min(y)..=x.max(y)].to_vec();
                return;
            }
        }
        if ctrl {
            if let Some(p) = self.sel.iter().position(|x| *x == id) {
                self.sel.remove(p);
            } else {
                self.sel.push(id);
            }
        } else {
            self.sel = vec![id];
        }
        self.sel_anchor = Some(id);
    }

    /// The last row the keyboard or the pointer was on.
    pub fn cursor(&self) -> Option<DownloadId> {
        self.sel.last().copied()
    }

    pub fn move_cursor(&mut self, by: i32, shift: bool) {
        let o = self.order();
        if o.is_empty() {
            return;
        }
        let cur = self.cursor().and_then(|c| o.iter().position(|x| *x == c));
        let n = match cur {
            None => 0,
            Some(c) => (c as i32 + by).clamp(0, o.len() as i32 - 1) as usize,
        };
        if shift && self.sel_anchor.is_some() {
            let a = self.sel_anchor.and_then(|a| o.iter().position(|x| *x == a)).unwrap_or(n);
            self.sel = if a <= n { o[a..=n].to_vec() } else { o[n..=a].iter().rev().copied().collect() };
        } else {
            self.sel = vec![o[n]];
            self.sel_anchor = Some(o[n]);
        }
        if self.open.is_some() && !shift {
            self.open_row(None);
        }
        self.reveal(o[n]);
    }

    /// Scrolls so the row can be seen.
    pub fn reveal(&mut self, id: DownloadId) {
        let Some(r) = self.rects.get(&id).copied() else { return };
        let p = self.page.index();
        let (top, bottom) = self.anchors.get(&(Win::Main, Hit::Scrollbar)).map(|v| (v.y, v.b())).unwrap_or((60.0, 600.0));
        if r.y < top + 8.0 {
            self.scroll[p] = (self.scroll[p] - (top + 40.0 - r.y)).max(0.0);
        } else if r.b() > bottom - 8.0 {
            self.scroll[p] = (self.scroll[p] + r.b() - bottom + 16.0).min(self.scroll_max[p].max(0.0));
        }
        self.scroll_t = anim::now();
    }

    // ---- acting on downloads

    /// The acts that make sense for these rows, in the order menus show them.
    pub fn acts(&self, ids: &[DownloadId]) -> Vec<Act> {
        let st: Vec<(RowState, &DownloadInfo)> = ids.iter().filter_map(|id| self.info(*id)).map(|i| (model::row_state(i), i)).collect();
        let one = st.len() == 1;
        let any = |f: &dyn Fn(RowState) -> bool| st.iter().any(|s| f(s.0));
        let mut v = vec![];
        let active = |s: RowState| matches!(s, RowState::Running | RowState::Connecting | RowState::Retrying);
        if any(&|s| s == RowState::Done) && one {
            v.push(Act::Open);
        }
        if any(&|s| s == RowState::Paused) {
            v.push(Act::Resume);
        }
        if any(&|s| matches!(s, RowState::Waiting | RowState::Later)) {
            v.push(Act::StartNow);
        }
        if any(&active) || any(&|s| s == RowState::Waiting) {
            v.push(Act::Pause);
        }
        if st.iter().any(|(s, i)| *s == RowState::Failed && !i.error_kind.is_some_and(|k| k.needs_new_link())) || any(&|s| s == RowState::Retrying) {
            v.push(Act::Retry);
        }
        if one && !any(&model::finished) {
            v.push(Act::NewLink);
        }
        if one && !any(&|s| s == RowState::Missing) {
            v.push(Act::Folder);
        }
        v.push(Act::Copy);
        if any(&model::finished) {
            v.push(Act::Again);
        }
        // (the engine renames only what stands still)
        if one && !any(&active) && !any(&|s| s == RowState::Verifying) {
            v.push(Act::Rename);
        }
        if !any(&model::finished) {
            v.push(Act::Limit);
        }
        if one && !any(&|s| s == RowState::Missing) {
            v.push(Act::Checksum);
        }
        if any(&|s| matches!(s, RowState::Waiting | RowState::Later)) {
            v.push(Act::First);
            v.push(Act::Last);
        }
        if st.iter().any(|(s, i)| i.lane == Lane::Now && !model::finished(*s) && *s != RowState::Verifying) {
            v.push(Act::ToLater);
        }
        if !any(&model::finished) {
            v.push(Act::ToQueue);
        }
        v.push(Act::Remove);
        if st.iter().any(|(s, i)| *s != RowState::Missing && i.downloaded > 0) {
            v.push(Act::RemoveFile);
        }
        v
    }

    pub fn act_look(&self, a: Act) -> (u32, &'static str, &'static str) {
        let t = self.t();
        match a {
            Act::Main => (ic::PLAY, t.start_now, ""),
            Act::Pause => (ic::PAUSE, t.pause, "Space"),
            Act::Resume => (ic::PLAY, t.resume, "Space"),
            Act::StartNow => (ic::PLAY, t.start_now, "Space"),
            Act::Retry => (ic::RETRY, t.retry, "Space"),
            Act::NewLink => (ic::LINK, t.new_link, ""),
            Act::Open => (ic::OPEN, t.open, "Enter"),
            Act::Folder => (ic::FOLDER_OPEN, t.folder_show, ""),
            Act::Again => (ic::RETRY, t.again, ""),
            Act::Details => (ic::INFO, t.details, "Enter"),
            Act::Rename => (ic::EDIT, t.rename, "F2"),
            Act::Limit => (ic::SPEED, t.limit, ""),
            Act::Checksum => (ic::SHIELD, t.checksum, ""),
            Act::Copy => (ic::COPY, t.copy_link, "Ctrl+C"),
            Act::ToQueue => (ic::LIST, t.to_queue, ""),
            Act::ToLater => (ic::CLOCK, t.later, ""),
            Act::First => (ic::TOP, t.first, "Alt+Home"),
            Act::Last => (ic::BOTTOM, t.last, "Alt+End"),
            Act::Remove => (ic::TAKE_OUT, t.remove, "Del"),
            Act::RemoveFile => (ic::TRASH, t.remove_file, "Shift+Del"),
        }
    }

    /// The one right action of a row.
    pub fn main_act(i: &DownloadInfo) -> Option<Act> {
        Some(match model::main_action(i, model::row_state(i)) {
            model::Main::Pause => Act::Pause,
            model::Main::Resume => Act::Resume,
            model::Main::StartNow => Act::StartNow,
            model::Main::Retry => Act::Retry,
            model::Main::NewLink => Act::NewLink,
            model::Main::Open => Act::Open,
            model::Main::Again => Act::Again,
            model::Main::Busy => return None,
        })
    }

    pub fn act(&mut self, a: Act, ids: &[DownloadId]) {
        if ids.is_empty() {
            return;
        }
        let infos: Vec<DownloadInfo> = ids.iter().filter_map(|id| self.info(*id)).cloned().collect();
        let mut err = None;
        let mut each = |f: &dyn Fn(&DownloadInfo) -> Option<Result<(), String>>| {
            for i in &infos {
                if let Some(Err(e)) = f(i) {
                    err = Some(e);
                }
            }
        };
        let st = model::row_state;
        match a {
            Act::Main => {
                // the same act for all: pause when anything works, else set everything going
                if infos.len() == 1 {
                    if let Some(m) = Self::main_act(&infos[0]) {
                        self.act(m, ids);
                    }
                    return;
                }
                let works = infos.iter().any(|i| i.status == Status::Running);
                if works {
                    return self.act(Act::Pause, ids);
                }
                each(&|i| (!model::finished(st(i)) && i.status != Status::Verifying).then(|| self.be.resume(i.id)));
            }
            Act::Pause => {
                let lose: Vec<DownloadId> = infos.iter().filter(|i| !i.resumable && i.downloaded > 0 && i.status == Status::Running).map(|i| i.id).collect();
                if !lose.is_empty() {
                    let owner = Hit::RowMain(lose[0]);
                    self.show_popup(PopKind::Warn(ids.to_vec()), owner, None, Win::Main);
                    return;
                }
                self.pause_now(ids);
                return;
            }
            Act::Resume | Act::Retry => {
                each(&|i| matches!(i.status, Status::Paused | Status::Failed | Status::Running).then(|| self.be.resume(i.id)));
            }
            // several at once keep to the number that may run together
            Act::StartNow if ids.len() > 1 => each(&|i| (st(i) == RowState::Later).then(|| self.be.set_lane(i.id, Lane::Now))),
            Act::StartNow => each(&|i| matches!(st(i), RowState::Waiting | RowState::Later).then(|| self.be.start_now(i.id))),
            Act::Open => {
                for i in &infos {
                    if let Some(p) = &i.path {
                        self.sys.open(p);
                    }
                }
            }
            Act::Folder => {
                if let Some(p) = infos.first().and_then(|i| i.path.clone()) {
                    self.sys.show_in_folder(&p);
                }
            }
            Act::Again => {
                for i in infos.iter().filter(|i| model::finished(st(i))) {
                    let req = AddRequest {
                        file_name: i.file_name.clone(),
                        dir: i.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf),
                        referrer: i.referrer.clone(),
                        source: Source { kind: SourceKind::User, by: None },
                        ..AddRequest::new(i.url.clone())
                    };
                    let r = self.be.add(req).and_then(|_| if i.file_missing { self.be.remove(i.id, false) } else { Ok(()) });
                    if let Err(e) = r {
                        err = Some(e);
                    }
                }
                self.refresh();
                self.go(Page::Now);
            }
            Act::Details => return self.open_row(Some(ids[0])),
            Act::Rename | Act::NewLink | Act::Checksum => {
                self.sel = vec![ids[0]];
                self.sel_anchor = Some(ids[0]);
                self.open_row(Some(ids[0]));
                let f = match a {
                    Act::Rename => FieldId::DetName,
                    Act::NewLink => FieldId::DetLink,
                    _ => FieldId::DetSum,
                };
                self.focus_field(f);
                return;
            }
            Act::Limit => {
                let owner = if self.open == Some(ids[0]) { Hit::Det(Act::Limit) } else { Hit::Bar(Act::Limit) };
                let at = if self.anchors.contains_key(&(Win::Main, owner)) { None } else { self.rects.get(&ids[0]).map(|r| (r.r() - 300.0, r.cy())) };
                self.show_popup(PopKind::Limit(LimitOf::Rows(ids.to_vec())), owner, at, Win::Main);
                return;
            }
            Act::Copy => {
                let v: Vec<String> = infos.iter().map(|i| i.url.clone()).collect();
                let text = v.join("\r\n");
                self.clip_seen = text.clone();
                self.sys.set_clipboard(&text);
                let t = self.t().copied;
                return self.say(t, false);
            }
            Act::ToQueue => {
                let owner = if self.open == Some(ids[0]) { Hit::Det(Act::ToQueue) } else { Hit::Bar(Act::ToQueue) };
                let at = if self.anchors.contains_key(&(Win::Main, owner)) { None } else { self.rects.get(&ids[0]).map(|r| (r.r() - 260.0, r.cy())) };
                // the queue they all stand in already is left out
                let from = self.queue_of(ids[0]).filter(|q| ids.iter().all(|i| self.queue_of(*i) == Some(*q)));
                let v = ids.to_vec();
                let items = self.queue_menu(from, |q| Pick::ToQueue(v.clone(), q));
                self.show_popup(PopKind::Menu(items), owner, at, Win::Main);
                return;
            }
            Act::ToLater => each(&|i| (i.lane == Lane::Now && !model::finished(st(i))).then(|| self.be.set_lane(i.id, Lane::Later))),
            Act::First => {
                for i in infos.iter().rev() {
                    if let Err(e) = self.be.move_to(i.id, 0) {
                        err = Some(e);
                    }
                }
            }
            Act::Last => {
                for i in &infos {
                    if let Err(e) = self.be.move_to(i.id, usize::MAX >> 1) {
                        err = Some(e);
                    }
                }
            }
            Act::Remove | Act::RemoveFile => {
                let mut gone = vec![];
                for i in &infos {
                    match self.be.remove(i.id, a == Act::RemoveFile) {
                        Ok(()) => gone.push(i.id),
                        Err(e) => err = Some(e),
                    }
                }
                if !gone.is_empty() {
                    let t = self.t();
                    let text = if gone.len() == 1 { format!("{}: {}", t.removed, model::display_name(&infos[0])) } else { format!("{} {}", fmt::int(gone.len() as i64, self.lang), t.removed_n) };
                    self.undo = gone;
                    self.say(&text, true);
                }
            }
        }
        self.refresh();
        if let Some(e) = err {
            self.error(&e);
        }
    }

    pub fn pause_now(&mut self, ids: &[DownloadId]) {
        let mut err = None;
        for id in ids {
            if self.info(*id).is_some_and(|i| matches!(i.status, Status::Running | Status::Queued))
                && let Err(e) = self.be.pause(*id)
            {
                err = Some(e);
            }
        }
        self.refresh();
        if let Some(e) = err {
            self.error(&e);
        }
    }

    pub fn undo_remove(&mut self) {
        if let Some(old) = self.undo_types.take() {
            self.blur();
            self.set_types(old);
            if let Some(t) = self.toast.as_mut().filter(|t| t.undo) {
                t.leave = Some(anim::now());
            }
            return;
        }
        for id in std::mem::take(&mut self.undo) {
            if let Err(e) = self.be.undo_remove(id) {
                self.error(&e);
            }
        }
        if let Some(t) = self.toast.as_mut().filter(|t| t.undo) {
            t.leave = Some(anim::now());
        }
        self.refresh();
    }

    pub fn anything_runs(&self) -> bool {
        self.infos.iter().any(|i| i.status == Status::Running || (i.status == Status::Queued && i.lane == Lane::Now))
    }

    /// Something runs in this queue, or comes as soon as a place is free.
    pub fn queue_busy(&self, q: QueueId) -> bool {
        self.queue(q).is_some_and(|s| s.running)
            || self.infos.iter().any(|i| (i.status == Status::Running || i.retry.is_some() || (i.status == Status::Queued && i.lane == Lane::Now)) && self.queue_of(i.id) == Some(q))
    }

    /// The one button of a queue: starts all that is left in it, or stops all that runs in it.
    pub fn run_queue(&mut self, q: QueueId) {
        if !self.queue_busy(q) {
            self.be.start_queue(q);
        } else {
            let runs: Vec<&DownloadInfo> = self.infos.iter().filter(|i| i.status == Status::Running && self.queue_of(i.id) == Some(q)).collect();
            if runs.iter().any(|i| !i.resumable && i.downloaded > 0) {
                let ids = runs.iter().map(|i| i.id).collect();
                return self.show_popup(PopKind::Warn(ids), Hit::QRun(q), None, Win::Main);
            }
            self.be.stop_queue(q);
        }
        self.refresh();
    }

    pub fn clear_finished(&mut self) {
        let ids: Vec<DownloadId> = self.groups(Page::Finished).into_iter().flat_map(|g| g.1).collect();
        let mut gone = vec![];
        for id in ids {
            match self.be.remove(id, false) {
                Ok(()) => gone.push(id),
                Err(e) => self.error(&e),
            }
        }
        if !gone.is_empty() {
            self.undo = gone;
            let t = self.t().cleared;
            self.say(t, true);
        }
        self.refresh();
    }

    pub fn say(&mut self, text: &str, undo: bool) {
        self.undo_types = None;
        self.toast = Some(Toast { text: text.into(), undo, bad: false, t0: anim::now(), dur: if undo { 8.0 } else { 2.2 }, leave: None });
    }

    pub fn error(&mut self, text: &str) {
        self.toast = Some(Toast { text: text.into(), undo: false, bad: true, t0: anim::now(), dur: 5.0, leave: None });
    }

    /// This download was taken from the browser without a question: the note tells it.
    pub fn tell_caught(&mut self, id: DownloadId) {
        let now = anim::now();
        match self.note.as_mut().filter(|n| n.leave.is_none()) {
            Some(n) => {
                n.ids.retain(|x| *x != id);
                n.ids.push(id);
                if n.ids.len() > NOTE_ROWS {
                    n.gone = Some((n.ids.remove(0), now));
                }
                n.until = now + NOTE_SECS;
            }
            None => self.note = Some(Note { ids: vec![id], gone: None, t0: now, until: now + NOTE_SECS, leave: None }),
        }
    }

    pub fn leave_note(&mut self) {
        if let Some(n) = self.note.as_mut()
            && n.leave.is_none()
        {
            n.leave = Some(anim::now());
        }
    }

    // ---- folders by file type

    /// Puts the types into their boxes.
    pub fn load_types(&mut self) {
        for (k, c) in self.settings.categories.iter().enumerate() {
            let ext = c.extensions.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ");
            self.fields.set(FieldId::TypeName(k as u8), &c.folder);
            self.fields.set(FieldId::TypeExt(k as u8), &ext);
        }
    }

    /// What was typed for a type takes effect. An ending belongs to one folder: the one it was typed for last.
    fn save_type(&mut self, k: usize) {
        let Some(old) = self.settings.categories.get(k).cloned() else { return };
        let typed = self.fields.text(FieldId::TypeName(k as u8));
        let folder = if typed.trim().is_empty() { old.folder.clone() } else { rdm_core::sanitize_file_name(typed.trim()) };
        let extensions = rdm_core::parse_extensions(&self.fields.text(FieldId::TypeExt(k as u8)));
        if folder != old.folder || extensions != old.extensions {
            self.change(|s| {
                for (n, c) in s.categories.iter_mut().enumerate() {
                    if n == k {
                        c.folder = folder.clone();
                        c.extensions = extensions.clone();
                    } else {
                        c.extensions.retain(|e| !extensions.contains(e));
                    }
                }
            });
        }
        self.load_types();
    }

    pub fn add_type(&mut self) {
        self.blur();
        if self.settings.categories.len() >= 40 {
            return;
        }
        let base = self.t().type_add;
        let cats = &self.settings.categories;
        let folder = (1..).map(|n| if n == 1 { base.to_string() } else { format!("{base} {n}") }).find(|f| !cats.iter().any(|c| c.folder.eq_ignore_ascii_case(f))).unwrap_or_default();
        let key = (1..).map(|n| format!("own-{n}")).find(|k| !cats.iter().any(|c| c.key == *k)).unwrap_or_default();
        self.change(|s| s.categories.insert(0, rdm_core::Category { key, folder, extensions: vec![] }));
        self.load_types();
        self.focus_field(FieldId::TypeName(0));
    }

    pub fn delete_type(&mut self, k: usize) {
        self.blur();
        let old = self.settings.categories.clone();
        if k < old.len() {
            let mut new = old.clone();
            let gone = new.remove(k);
            self.set_types(new);
            self.say(&format!("{}: {}", self.t().removed, gone.folder), true);
            self.undo_types = Some(old);
        }
    }

    pub fn default_types(&mut self) {
        self.blur();
        let old = self.settings.categories.clone();
        if old != rdm_core::default_categories() {
            self.set_types(rdm_core::default_categories());
            self.say(self.t().type_reset, true);
            self.undo_types = Some(old);
        }
    }

    /// Another list of folders: what is not in it any more fades out where it stood.
    fn set_types(&mut self, new: Vec<rdm_core::Category>) {
        let now = anim::now();
        for (k, c) in self.settings.categories.iter().enumerate() {
            if !new.iter().any(|n| n.key == c.key) {
                self.type_ghosts.push((c.clone(), k, now));
            }
        }
        self.change(|s| s.categories = new);
        self.load_types();
    }

    // ---- fields

    pub fn focus_field(&mut self, f: FieldId) {
        if self.focus != Some(f) {
            self.blur();
        }
        self.focus = Some(f);
        let name = matches!(f, FieldId::CardName(_) | FieldId::DetName);
        let st = self.fields.map.entry(f).or_default();
        if name {
            // the name without its extension, as in Explorer
            let text = st.f.text.clone();
            let stem = text.rfind('.').filter(|p| *p > 0 && text.len() - p <= 8).unwrap_or(text.len());
            let n = text[..stem].encode_utf16().count();
            st.f.select(0, n);
        } else {
            st.f.select_all();
        }
    }

    /// The box loses the keys; what it holds takes effect.
    pub fn blur(&mut self) {
        let Some(f) = self.focus.take() else { return };
        self.fptr = None;
        match f {
            FieldId::DetName => self.commit_details(),
            FieldId::QueueName => self.save_queue_name(),
            FieldId::QueueLimit => self.save_queue_limit(),
            FieldId::ProxyHost | FieldId::ProxyPort | FieldId::ProxyUser | FieldId::ProxyPass => self.save_proxy(),
            FieldId::Agent => self.save_agent(),
            FieldId::TypeName(k) | FieldId::TypeExt(k) => self.save_type(k as usize),
            FieldId::Add => {
                if let Some(s) = self.fields.map.get_mut(&f) {
                    s.err = None;
                }
            }
            _ => {}
        }
    }

    pub fn field_changed(&mut self, f: FieldId) {
        if let Some(s) = self.fields.map.get_mut(&f) {
            s.err = None;
        }
        match f {
            FieldId::CardName(id) => {
                if let Some(c) = self.card_mut(id) {
                    c.named = true;
                }
            }
            FieldId::Search => {
                self.scroll = [0.0; 4];
                // typing in the search leads back to the list
                if self.page == Page::Settings && !self.query().is_empty() {
                    let (f, back) = (self.focus, self.page_back);
                    self.go(back);
                    self.focus = f;
                }
            }
            _ => {}
        }
    }

    // ---- adding

    pub fn card_ref(&self, id: u64) -> Option<&Card> {
        self.card.iter().chain(self.asks.iter()).find(|c| c.id == id)
    }
    pub fn card_mut(&mut self, id: u64) -> Option<&mut Card> {
        self.card.iter_mut().chain(self.asks.iter_mut()).find(|c| c.id == id)
    }

    /// A form for these links; it asks the server about each one, except where the answer is `known` already.
    pub fn new_card(&mut self, links: Vec<(AddRequest, Option<FileProbe>)>) -> Card {
        self.tags += 1;
        let id = self.tags;
        let mut v = vec![];
        for (base, known) in links {
            self.tags += 1;
            let tag = self.tags;
            let probe = match known {
                Some(p) => Probe::Ok(p),
                None => {
                    self.be.probe(base.clone(), tag);
                    Probe::Asking
                }
            };
            v.push(CardLink { url: base.url.clone(), base, tag, probe, on: true });
        }
        let name = v.first().map(|l| model::name_from_url(&l.url)).unwrap_or_default();
        self.fields.set(FieldId::CardName(id), &name);
        self.fields.set(FieldId::CardLimit(id), "");
        self.fields.set(FieldId::CardSum(id), "");
        let dups = if v.len() == 1 { self.be.find_duplicates(&v[0].url, None) } else { vec![] };
        Card {
            id,
            links: v,
            dir: None,
            conns: None,
            more: false,
            named: false,
            from_browser: false,
            caught: false,
            source: Source::default(),
            dups,
            free: None,
            t0: anim::now(),
            leave: None,
            withdrawn: None,
            scroll: 0.0,
            queue: if self.query().is_empty() { self.tab() } else { rdm_core::DEFAULT_QUEUE },
            new_queue: false,
        }
    }

    /// Pasted, dropped or typed text: opens the form for its links. False when it holds none.
    pub fn add_text(&mut self, text: &str) -> bool {
        let links = model::parse_links(text);
        if links.is_empty() {
            return false;
        }
        if matches!(self.page, Page::Finished | Page::Settings) {
            self.go(Page::Now);
        }
        self.blur();
        self.close_popup();
        self.open_row(None);
        self.scroll[self.page.index()] = 0.0;
        let c = self.new_card(links.into_iter().map(|u| (AddRequest::new(u), None)).collect());
        self.clip = None;
        self.clip_seen = text.to_string();
        self.fields.set(FieldId::Add, "");
        self.card = Some(c);
        true
    }

    /// Enter in the "Paste a link" box.
    pub fn add_typed(&mut self) {
        let text = self.fields.text(FieldId::Add);
        if text.trim().is_empty() {
            if let Some(c) = self.clip.clone() {
                self.add_text(&c.join("\n"));
            }
            return;
        }
        if !self.add_text(&text) {
            let e = self.t().not_link;
            self.fields.fail(FieldId::Add, e);
        }
    }

    /// The window came to the front: is there a new link in the clipboard?
    pub fn look_at_clipboard(&mut self) {
        let text = self.sys.clipboard().unwrap_or_default();
        if text == self.clip_seen {
            return;
        }
        let links = if text.len() < 64 * 1024 { model::parse_links(&text) } else { vec![] };
        let new: Vec<String> = links.into_iter().filter(|l| !self.infos.iter().any(|i| i.url == *l)).collect();
        self.clip = (!new.is_empty()).then_some(new);
        self.clip_seen = text;
    }

    pub fn on_probe(&mut self, tag: u64, r: Result<FileProbe, String>) {
        let mut name = None;
        let mut dup = None;
        for c in self.card.iter_mut().chain(self.asks.iter_mut()) {
            let one = c.links.len() == 1;
            let Some(l) = c.links.iter_mut().find(|l| l.tag == tag) else { continue };
            match r {
                Ok(p) => {
                    if one {
                        if !c.named {
                            name = Some((c.id, p.file_name.clone()));
                        }
                        dup = Some((c.id, l.url.clone(), p.file_name.clone()));
                    }
                    l.probe = Probe::Ok(p);
                }
                Err(_) => l.probe = Probe::Failed,
            }
            break;
        }
        if let Some((id, n)) = name {
            let f = FieldId::CardName(id);
            self.fields.set(f, &n);
            if self.focus == Some(f) {
                self.focus_field(f);
            }
        }
        if let Some((id, url, n)) = dup {
            let d = self.be.find_duplicates(&url, Some(&n));
            if let Some(c) = self.card_mut(id) {
                c.dups = d;
            }
        }
    }

    /// The downloads the form asks for; None (and the reason on the box) when something typed is wrong.
    pub fn requests(&mut self, id: u64, start: StartMode) -> Option<Vec<AddRequest>> {
        let t = self.t();
        let sum = self.fields.text(FieldId::CardSum(id)).trim().to_string();
        if !sum.is_empty() && rdm_core::Checksum::parse(&sum).is_none() {
            self.fields.fail(FieldId::CardSum(id), t.checksum_form);
            return None;
        }
        let lim = self.fields.text(FieldId::CardLimit(id));
        let limit = if lim.trim().is_empty() {
            None
        } else {
            match fmt::parse_amount(&lim) {
                Some(v) => Some((v * MB) as u64),
                None => {
                    self.fields.fail(FieldId::CardLimit(id), "");
                    return None;
                }
            }
        };
        let name = self.fields.text(FieldId::CardName(id)).trim().to_string();
        let c = self.card_ref(id)?;
        let one = c.links.len() == 1;
        if one && name.is_empty() {
            self.fields.fail(FieldId::CardName(id), t.err_empty_name);
            return None;
        }
        let c = self.card_ref(id)?;
        let known = matches!(c.links[0].probe, Probe::Ok(_)) || c.named;
        Some(
            c.links
                .iter()
                .filter(|l| l.on)
                .map(|l| AddRequest {
                    file_name: if one && known { Some(name.clone()) } else { l.base.file_name.clone() },
                    dir: c.dir.clone(),
                    checksum: (one && !sum.is_empty()).then(|| sum.clone()),
                    start,
                    queue: Some(c.queue),
                    connections: c.conns,
                    speed_limit: limit,
                    source: c.source.clone(),
                    ..l.base.clone()
                })
                .collect(),
        )
    }

    /// A button of the form (or Enter).
    pub fn finish_card(&mut self, id: u64, start: StartMode) {
        if self.requests(id, start).is_none_or(|r| r.is_empty()) || self.card_ref(id).is_some_and(|c| c.new_queue) && !self.make_card_queue(id) {
            return;
        }
        let Some(reqs) = self.requests(id, start) else { return };
        let into = self.card_ref(id).map(|c| c.queue);
        if let Some(d) = self.card_ref(id).and_then(|c| c.dir.clone()) {
            self.prefs.remember_dir(&d);
            self.save_prefs();
        }
        if self.card.as_ref().is_some_and(|c| c.id == id) {
            for r in reqs {
                if let Err(e) = self.be.add(r) {
                    self.error(&e);
                    return;
                }
            }
            self.close_card();
            self.refresh();
            self.go(Page::Now);
            self.open_tab(into.unwrap_or(rdm_core::DEFAULT_QUEUE));
        } else {
            self.ask_answers.push((id, Answer::Take(reqs)));
            self.close_ask(id);
        }
    }

    pub fn close_card(&mut self) {
        if matches!(self.focus, Some(FieldId::CardName(_) | FieldId::CardLimit(_) | FieldId::CardSum(_) | FieldId::CardQueue(_))) {
            self.focus = None;
        }
        self.close_popup();
        if let Some(c) = self.card.as_mut()
            && c.leave.is_none()
        {
            c.leave = Some(anim::now());
        }
    }

    pub fn close_ask(&mut self, id: u64) {
        if let Some(c) = self.asks.iter_mut().find(|c| c.id == id)
            && c.leave.is_none()
        {
            c.leave = Some(anim::now());
        }
        self.focus = None;
    }

    /// The question of the browser is answered with "you take it".
    pub fn decline(&mut self, id: u64) {
        self.ask_answers.push((id, Answer::Browser));
        self.close_ask(id);
    }

    /// No download at all, neither here nor in the browser.
    pub fn cancel_ask(&mut self, id: u64) {
        self.ask_answers.push((id, Answer::Cancel));
        self.close_ask(id);
    }

    /// Links given to RDM.exe: their own small window.
    pub fn open_ask_local(&mut self, urls: Vec<String>) {
        let links = model::parse_links(&urls.join("\n"));
        if links.is_empty() {
            return;
        }
        let mut c = self.new_card(links.into_iter().map(|u| (AddRequest::new(u), None)).collect());
        self.ask_local.push(c.id);
        c.queue = rdm_core::DEFAULT_QUEUE;
        self.asks.push(c);
    }

    pub fn note_browser(&mut self) {
        let now = self.unix();
        if now - self.prefs.browser_seen > 60 {
            self.prefs.browser_seen = now;
            self.save_prefs();
        }
    }

    pub fn picked(&mut self, f: PickFor, p: Option<PathBuf>) {
        let Some(p) = p else { return };
        match f {
            PickFor::Card(id) => {
                if let Some(c) = self.card_mut(id) {
                    c.dir = Some(p);
                }
            }
            PickFor::Row(id) => {
                self.prefs.remember_dir(&p);
                self.save_prefs();
                self.be.move_to_folder(id, p);
                self.refresh();
            }
            PickFor::Setting => self.change(|s| s.download_dir = p),
        }
    }

    // ---- popups

    pub fn show_popup(&mut self, kind: PopKind, owner: Hit, at: Option<(f32, f32)>, win: Win) {
        if matches!(self.focus, Some(FieldId::QueueName | FieldId::QueueLimit)) {
            self.blur();
        }
        if let PopKind::Limit(of) = &kind {
            let now = match of {
                LimitOf::Total => self.settings.speed_limit,
                LimitOf::Rows(v) => v.first().and_then(|id| self.info(*id)).map(|i| i.speed_limit).unwrap_or(0),
            };
            let text = if now == 0 { String::new() } else { amount(now as f64 / MB, self.lang) };
            self.blur();
            self.fields.set(FieldId::Limit, &text);
        }
        self.popup = Some(Popup { kind, owner, at, win, t0: anim::now(), leave: None, cur: None });
    }

    pub fn popup_open(&self) -> bool {
        self.popup.as_ref().is_some_and(|p| p.leave.is_none())
    }

    pub fn close_popup(&mut self) {
        if matches!(self.focus, Some(FieldId::QueueName | FieldId::QueueLimit)) {
            self.blur();
        }
        if let Some(p) = self.popup.as_mut()
            && p.leave.is_none()
        {
            p.leave = Some(anim::now());
        }
        if self.focus == Some(FieldId::Limit) {
            self.focus = None;
        }
    }

    /// Opens a list under its button, or closes it when it is open already.
    pub fn toggle_menu(&mut self, owner: Hit, items: Vec<Item>, win: Win) {
        if self.popup.as_ref().is_some_and(|p| p.owner == owner && p.leave.is_none()) {
            self.close_popup();
        } else {
            self.show_popup(PopKind::Menu(items), owner, None, win);
        }
    }

    pub fn set_limit(&mut self, bps: u64) {
        let Some(PopKind::Limit(of)) = self.popup.as_ref().map(|p| p.kind.clone()) else { return };
        let mut err = None;
        match of {
            LimitOf::Total => err = self.be.set_global_limit(bps).err(),
            LimitOf::Rows(v) => {
                for id in v {
                    if let Err(e) = self.be.set_speed_limit(id, bps) {
                        err = Some(e);
                    }
                }
            }
        }
        self.close_popup();
        self.refresh();
        if let Some(e) = err {
            self.error(&e);
        }
    }

    pub fn set_own_limit(&mut self) {
        match fmt::parse_amount(&self.fields.text(FieldId::Limit)) {
            Some(v) => self.set_limit((v * MB) as u64),
            None => self.fields.fail(FieldId::Limit, ""),
        }
    }

    pub fn limit_text(&self, bps: u64) -> String {
        if bps == 0 { self.t().no_limit.into() } else { fmt::speed(bps as f64, self.lang) }
    }

    // ---- queues

    pub fn queue(&self, id: QueueId) -> Option<&QueueState> {
        self.queues.iter().find(|q| q.queue.id == id)
    }

    /// The queue a download stands in.
    pub fn queue_of(&self, id: DownloadId) -> Option<QueueId> {
        let i = self.info(id).filter(|i| !model::finished(model::row_state(i)))?;
        Some(i.queue.filter(|q| self.queue(*q).is_some()).unwrap_or(rdm_core::DEFAULT_QUEUE))
    }

    /// The queue a download stands in, or stood in until it was finished.
    pub fn home_of(&self, i: &DownloadInfo) -> QueueId {
        i.queue.filter(|q| self.queue(*q).is_some()).unwrap_or(rdm_core::DEFAULT_QUEUE)
    }

    /// The finished ones of the open tab, newest first. A search leaves them to the history.
    pub fn done_here(&self) -> Vec<DownloadId> {
        if !self.query().is_empty() {
            return vec![];
        }
        let tab = self.tab();
        let mine: Vec<DownloadInfo> = self.infos.iter().filter(|i| self.home_of(i) == tab).cloned().collect();
        model::finished_order(&mine, Sort::Newest, self.unix()).into_iter().map(|x| x.1).collect()
    }

    pub fn done_folded(&self) -> bool {
        self.prefs.done_folded.contains(&self.tab())
    }

    pub fn fold_done(&mut self) {
        let tab = self.tab();
        if self.done_folded() {
            self.prefs.done_folded.retain(|q| *q != tab);
        } else {
            self.prefs.done_folded.push(tab);
            // what is hidden is not chosen any more
            let done = self.done_here();
            self.sel.retain(|id| !done.contains(id));
            if self.open.is_some_and(|id| done.contains(&id)) {
                self.open_row(None);
            }
        }
        self.save_prefs();
    }

    pub fn queue_label(&self, id: QueueId) -> String {
        match self.queue(id) {
            Some(q) if !q.queue.name.is_empty() => q.queue.name.clone(),
            _ => self.t().main_queue.into(),
        }
    }

    /// The queue whose tab is open.
    pub fn tab(&self) -> QueueId {
        if self.queue(self.prefs.queue).is_some() { self.prefs.queue } else { rdm_core::DEFAULT_QUEUE }
    }

    pub fn open_tab(&mut self, id: QueueId) {
        let at = |q: QueueId| self.queues.iter().position(|x| x.queue.id == q).unwrap_or(0);
        let old = self.tab();
        self.show_tab = true;
        if id == old {
            return;
        }
        self.tab_dir = if at(id) > at(old) { 1.0 } else { -1.0 };
        self.tab_t0 = anim::now();
        self.close_popup();
        self.prefs.queue = id;
        self.save_prefs();
        self.sel.clear();
        self.sel_anchor = None;
        self.open_row(None);
        self.scroll[Page::Now.index()] = 0.0;
    }

    /// The next tab, or the one before.
    pub fn step_tab(&mut self, by: i32) {
        let n = self.queues.len() as i32;
        let me = self.queues.iter().position(|x| x.queue.id == self.tab()).unwrap_or(0) as i32;
        if n > 1 {
            self.open_tab(self.queues[(me + by).rem_euclid(n) as usize].queue.id);
        }
    }

    /// The queue whose settings are open.
    pub fn open_queue(&self) -> Option<Queue> {
        let Some(PopKind::Queue(id)) = self.popup.as_ref().map(|p| &p.kind) else { return None };
        self.queue(*id).map(|q| q.queue.clone())
    }

    pub fn change_queue(&mut self, f: impl FnOnce(&mut Queue)) {
        let Some(mut q) = self.open_queue() else { return };
        f(&mut q);
        if let Err(e) = self.be.update_queue(q) {
            self.error(&e);
        }
        self.queues = self.be.queues();
    }

    /// Opens the settings of a queue under their button.
    pub fn show_queue(&mut self, id: QueueId) {
        self.open_tab(id);
        self.clock_typed = None;
        self.show_popup(PopKind::Queue(id), Hit::QGear(id), None, Win::Main);
        let n = self.queue_label(id);
        self.fields.set(FieldId::QueueName, &n);
        self.show_queue_limit();
    }

    fn show_queue_limit(&mut self) {
        let v = self.open_queue().map_or(0, |q| q.speed_limit);
        let text = if v == 0 { String::new() } else { amount(v as f64 / MB, self.lang) };
        self.fields.set(FieldId::QueueLimit, &text);
    }

    pub fn save_queue_limit(&mut self) {
        let text = self.fields.text(FieldId::QueueLimit);
        let v = if text.trim().is_empty() { Some(0.0) } else { fmt::parse_amount(&text) };
        if let Some(v) = v {
            self.change_queue(|q| q.speed_limit = (v * MB) as u64);
        }
        self.show_queue_limit();
    }

    pub fn save_queue_name(&mut self) {
        let Some(id) = self.open_queue().map(|q| q.id) else { return };
        let old = self.queue_label(id);
        let name = self.fields.text(FieldId::QueueName).trim().to_string();
        if name.is_empty() || name == old {
            self.fields.set(FieldId::QueueName, &old);
            return;
        }
        if self.name_taken(&name, Some(id)) {
            let e = self.t().queue_name_taken;
            self.error(e);
            self.fields.set(FieldId::QueueName, &old);
            return;
        }
        self.change_queue(|q| q.name = name);
    }

    pub fn name_taken(&self, name: &str, but: Option<QueueId>) -> bool {
        self.queues.iter().any(|q| Some(q.queue.id) != but && self.queue_label(q.queue.id).to_lowercase() == name.to_lowercase())
    }

    /// "Queue 2", the first number that is free.
    pub fn free_queue_name(&self) -> String {
        (self.queues.len() + 1..).map(|n| format!("{} {}", self.t().queue, fmt::int(n as i64, self.lang))).find(|n| !self.name_taken(n, None)).unwrap_or_default()
    }

    /// A new queue with a number for a name; its settings open with the name marked, ready to be typed over.
    pub fn new_queue(&mut self) -> Option<QueueId> {
        let name = self.free_queue_name();
        match self.be.add_queue(&name) {
            Ok(id) => {
                self.queues = self.be.queues();
                self.go(Page::Now);
                self.show_queue(id);
                self.focus_field(FieldId::QueueName);
                Some(id)
            }
            Err(e) => {
                self.error(&e);
                None
            }
        }
    }

    pub fn delete_queue(&mut self, id: QueueId) {
        self.focus = None;
        self.close_popup();
        match self.be.remove_queue(id) {
            Ok(()) => {
                self.prefs.done_folded.retain(|q| *q != id);
                let t = self.t().queue_gone;
                self.say(t, false);
            }
            Err(e) => self.error(&e),
        }
        self.open_tab(rdm_core::DEFAULT_QUEUE);
        self.refresh();
    }

    /// Rows go into a queue; None makes a new one for them.
    pub fn to_queue(&mut self, ids: &[DownloadId], queue: Option<QueueId>) {
        let Some(q) = queue.or_else(|| self.new_queue()) else { return };
        for id in ids {
            if self.state(*id).is_some_and(|s| !model::finished(s))
                && let Err(e) = self.be.set_queue(*id, q)
            {
                self.error(&e);
            }
        }
        self.refresh();
    }

    /// The queues as a menu, "new queue" last.
    pub fn queue_menu(&self, but: Option<QueueId>, pick: impl Fn(Option<QueueId>) -> Pick) -> Vec<Item> {
        let mut v: Vec<Item> = self.queues.iter().filter(|q| Some(q.queue.id) != but).map(|q| Item::new(ic::LIST, &self.queue_label(q.queue.id), pick(Some(q.queue.id)))).collect();
        let new = Item::new(ic::ADD, self.t().new_queue, pick(None));
        v.push(if v.is_empty() { new } else { new.line() });
        v
    }

    /// Makes the queue whose name was typed in the form. False: the name is no good, the form says so.
    fn make_card_queue(&mut self, id: u64) -> bool {
        let f = FieldId::CardQueue(id);
        let name = self.fields.text(f).trim().to_string();
        let taken = self.name_taken(&name, None);
        if name.is_empty() || taken {
            let e = if taken { self.t().queue_name_taken } else { self.t().err_empty_name };
            self.fields.fail(f, e);
            return false;
        }
        match self.be.add_queue(&name) {
            Ok(q) => {
                self.queues = self.be.queues();
                if let Some(c) = self.card_mut(id) {
                    c.queue = q;
                    c.new_queue = false;
                }
                true
            }
            Err(e) => {
                self.fields.fail(f, &e);
                false
            }
        }
    }

    /// The still line of a row, with the plan of its queue.
    pub fn still(&self, i: &DownloadInfo, st: RowState, line: Option<usize>) -> String {
        let q = self.queue_of(i.id).filter(|_| i.lane == Lane::Later).and_then(|q| self.queue(q));
        model::still_text(i, st, self.lang, line, q.map(|q| &q.queue.schedule), q.is_some_and(|q| q.running))
    }


    pub fn set_clock(&mut self, which: u8, value: i32) {
        self.change_queue(|s| {
            let sc = &mut s.schedule;
            let stop = sc.stop_minute.unwrap_or(8 * 60);
            let turn = |m: u16| -> u16 {
                let (h, mi) = ((m / 60) as i32, (m % 60) as i32);
                if which % 2 == 0 { (value.rem_euclid(24) * 60 + mi) as u16 } else { (h * 60 + value.rem_euclid(60)) as u16 }
            };
            if which < 2 {
                sc.start_minute = turn(sc.start_minute);
            } else {
                sc.stop_minute = Some(turn(stop));
            }
        });
    }

    pub fn clock_value(&self, which: u8) -> i32 {
        let Some(s) = self.open_queue().map(|q| q.schedule) else { return 0 };
        let m = if which < 2 { s.start_minute } else { s.stop_minute.unwrap_or(8 * 60) } as i32;
        if which % 2 == 0 { m / 60 } else { m % 60 }
    }

    pub fn step_clock(&mut self, which: u8, by: i32) {
        let k = if which % 2 == 0 { 1 } else { 5 };
        let v = self.clock_value(which);
        let v = if which % 2 == 1 && v % 5 != 0 { if by > 0 { v - v % 5 + 5 } else { v - v % 5 } } else { v + by * k };
        self.clock_typed = None;
        self.set_clock(which, v);
    }

    pub fn toggle_day(&mut self, d: u8) {
        self.change_queue(|s| {
            let all = rdm_core::Weekday::ALL;
            let days = &mut s.schedule.days;
            if days.is_empty() {
                *days = all.to_vec();
            }
            let w = all[d as usize % 7];
            if let Some(p) = days.iter().position(|x| *x == w) {
                if days.len() > 1 {
                    days.remove(p);
                }
            } else {
                days.push(w);
                days.sort_by_key(|x| all.iter().position(|y| y == x));
            }
            if days.len() == 7 {
                days.clear();
            }
        });
    }

    pub fn end_label(&self, a: LaterEndAction) -> &'static str {
        let t = self.t();
        match a {
            LaterEndAction::Nothing => t.end_nothing,
            LaterEndAction::Sleep => t.end_sleep,
            LaterEndAction::Shutdown => t.end_shutdown,
            LaterEndAction::Exit => t.end_exit,
        }
    }

    // ---- proxy and other typed settings

    pub fn read_proxy(&mut self) {
        let p = self.settings.proxy.clone();
        self.proxy_kind = match p {
            ProxyConfig::System => 0,
            ProxyConfig::None => 1,
            ProxyConfig::Http { .. } => 2,
            ProxyConfig::Socks5 { .. } => 3,
        };
        if let ProxyConfig::Http { url } | ProxyConfig::Socks5 { url } = p {
            let (user, pass, host, port) = split_proxy(&url);
            self.fields.set(FieldId::ProxyHost, &host);
            self.fields.set(FieldId::ProxyPort, &port);
            self.fields.set(FieldId::ProxyUser, &user);
            self.fields.set(FieldId::ProxyPass, &pass);
        }
    }

    /// The proxy the boxes describe; an error lands on its box when `strict`.
    pub fn typed_proxy(&mut self, strict: bool) -> Option<ProxyConfig> {
        match self.proxy_kind {
            0 => return Some(ProxyConfig::System),
            1 => return Some(ProxyConfig::None),
            _ => {}
        }
        let t = self.t();
        let host = self.fields.text(FieldId::ProxyHost).trim().to_string();
        let port = fmt::latin_digits(self.fields.text(FieldId::ProxyPort).trim());
        if host.is_empty() {
            if strict {
                self.fields.fail(FieldId::ProxyHost, t.host_bad);
            }
            return None;
        }
        let Some(port) = port.parse::<u16>().ok().filter(|p| *p > 0) else {
            if strict {
                self.fields.fail(FieldId::ProxyPort, t.port_bad);
            }
            return None;
        };
        let (user, pass) = (self.fields.text(FieldId::ProxyUser), self.fields.text(FieldId::ProxyPass));
        let auth = if user.is_empty() { String::new() } else { format!("{}:{}@", percent_encode(&user), percent_encode(&pass)) };
        Some(if self.proxy_kind == 2 { ProxyConfig::Http { url: format!("http://{auth}{host}:{port}") } } else { ProxyConfig::Socks5 { url: format!("socks5://{auth}{host}:{port}") } })
    }

    pub fn save_proxy(&mut self) {
        if let Some(p) = self.typed_proxy(false)
            && p != self.settings.proxy
        {
            self.change(|s| s.proxy = p);
        }
    }

    pub fn test_proxy(&mut self) {
        let Some(p) = self.typed_proxy(true) else { return };
        self.save_proxy();
        self.tags += 1;
        self.proxy_test = Some((self.tags, None));
        self.be.test_proxy(p, self.tags);
    }

    // ---- a newer RDM

    /// The one button: looks for a newer version, or gets the one that was found.
    pub fn update_btn(&mut self) {
        if self.update.busy() {
            return;
        }
        match self.update.offer().cloned() {
            Some(o) => {
                self.update = update::State::Getting(o.clone(), 0.0);
                self.be.get_update(o);
            }
            None => {
                self.update = update::State::Checking;
                self.be.check_update();
            }
        }
    }

    pub fn on_update(&mut self, s: update::State) {
        // the daily look does not disturb an update that is under way
        if matches!(s, update::State::Ready(_)) && matches!(self.update, update::State::Getting(..) | update::State::Installing(_)) {
            return;
        }
        self.update = s;
    }

    /// From the side bar: the line about the version at the end of the first section.
    pub fn show_update(&mut self) {
        self.go(Page::Settings);
        self.section = 0;
        self.scroll[3] = 10_000.0; // the page keeps it within its end
    }

    pub fn save_agent(&mut self) {
        let a = self.fields.text(FieldId::Agent).trim().to_string();
        if a.is_empty() {
            let d = Settings::default().user_agent;
            self.fields.set(FieldId::Agent, &d);
            self.change(|s| s.user_agent = d);
        } else if a != self.settings.user_agent {
            self.change(|s| s.user_agent = a);
        }
    }

    // ---- time

    /// Removes what has finished leaving. Called at the start of every frame.
    pub fn tick(&mut self) {
        let now = anim::now();
        let over = |t: Option<f64>, d: f64| t.is_some_and(|t| now - t >= d);
        if self.popup.as_ref().is_some_and(|p| over(p.leave, 0.14)) {
            self.popup = None;
        }
        if self.card.as_ref().is_some_and(|c| over(c.leave, 0.22)) {
            self.card = None;
        }
        if let Some(t) = self.toast.as_mut()
            && t.leave.is_none()
            && now - t.t0 >= t.dur
        {
            t.leave = Some(now);
            if t.undo {
                self.undo.clear();
                self.undo_types = None;
            }
        }
        if self.toast.as_ref().is_some_and(|t| over(t.leave, 0.2)) {
            self.toast = None;
        }
        self.ghosts.retain(|g| now - g.t0 < if g.done { 0.6 } else { 0.25 });
        for c in self.asks.iter_mut() {
            if c.withdrawn.is_some_and(|t| now - t > 1.4) && c.leave.is_none() {
                c.leave = Some(now);
            }
        }
        let gone: Vec<u64> = self.asks.iter().filter(|c| over(c.leave, 0.16)).map(|c| c.id).collect();
        for id in gone {
            self.out.push(Out::CloseAsk(id));
        }
    }
}

/// `1.5` / `۱٫۵` without needless zeros.
pub fn amount(v: f64, lang: Lang) -> String {
    let s = format!("{v:.2}");
    fmt::digits(s.trim_end_matches('0').trim_end_matches('.'), lang)
}

/// user, password, host, port of a proxy address.
pub fn split_proxy(url: &str) -> (String, String, String, String) {
    let s = url.split_once("://").map(|x| x.1).unwrap_or(url).trim_end_matches('/');
    let (auth, hp) = s.rsplit_once('@').unwrap_or(("", s));
    let (u, p) = auth.split_once(':').unwrap_or((auth, ""));
    let (h, port) = hp.rsplit_once(':').unwrap_or((hp, ""));
    (model::percent_decode(u), model::percent_decode(p), h.to_string(), port.to_string())
}

fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_addresses_round_trip() {
        assert_eq!(split_proxy("socks5://me:p%40ss@10.0.0.1:1080"), ("me".into(), "p@ss".into(), "10.0.0.1".into(), "1080".into()));
        assert_eq!(split_proxy("http://host:8080/"), (String::new(), String::new(), "host".into(), "8080".into()));
        assert_eq!(percent_encode("p@ss:1"), "p%40ss%3A1");
        assert_eq!(amount(1.5, Lang::En), "1.5");
        assert_eq!(amount(20.0, Lang::En), "20");
        assert_eq!(amount(0.25, Lang::Fa), "۰٫۲۵");
    }
}
