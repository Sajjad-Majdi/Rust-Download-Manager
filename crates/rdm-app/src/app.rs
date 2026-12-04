//! The window, the tray and the engine, wired together. Everything here runs
//! on the UI thread; other threads reach it through [`post`].

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rdm_core::{AddRequest, Checksum, DownloadId, DownloadInfo, Engine, Event, Lane, ProxyConfig, Schedule, StartMode, Status, Weekday};
use rdm_ipc::{Reply, Request};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::window::{Theme as WinitTheme, WindowLevel};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use tokio::sync::{broadcast, mpsc};

use crate::fmt::{self, Lang};
use crate::ipc::Incoming;
use crate::os;
use crate::prefs::{Prefs, ThemeMode};
use crate::view::{self, tr};
use crate::{AddInfo, AppWindow, DlItem, Fmt, ToastData, Tray, Ui};

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

fn with_app(f: impl FnOnce(&App)) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) {
        f(&app);
    }
}

/// Runs `f` with the app on the UI thread. Callable from any thread.
fn post(f: impl FnOnce(&App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

fn did(id: i32) -> DownloadId {
    DownloadId(id as u64)
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn lang_of(fa: bool) -> Lang {
    if fa { Lang::Fa } else { Lang::En }
}

const TOAST_TIME: Duration = Duration::from_secs(6);
const UNDO_TIME: Duration = Duration::from_secs(7);
const SPARK_LEN: usize = 40;

enum ToastAct {
    Undo(DownloadId),
    Open(DownloadId),
    Retry(DownloadId),
}

struct ToastEntry {
    id: i32,
    until: Instant,
    act: Option<ToastAct>,
}

struct Removal {
    delete_file: bool,
    at: Instant,
    was_active: bool,
}

#[derive(Default)]
struct AddState {
    /// Bumped whenever the card opens or closes, so late link checks are dropped.
    generation: u64,
    items: Vec<AddRequest>,
    /// Folder the user picked for this card.
    folder: Option<PathBuf>,
    /// Folder the engine would use.
    default_folder: PathBuf,
}

struct State {
    prefs: Prefs,
    lang: Lang,
    list: Vec<DownloadInfo>,
    spark: VecDeque<f64>,
    toasts: Vec<ToastEntry>,
    next_toast: i32,
    add: AddState,
    removing: HashMap<DownloadId, Removal>,
    clip_seen: String,
    clip_links: Vec<String>,
    refresh_queued: bool,
    browser_ready: bool,
}

pub struct App {
    win: AppWindow,
    tray: Option<Tray>,
    /// The tray icon is really there (it can fail on some desktops).
    tray_shown: Cell<bool>,
    engine: Engine,
    rt: tokio::runtime::Handle,
    data_dir: PathBuf,
    st: RefCell<State>,
    items: Rc<VecModel<DlItem>>,
    toasts: Rc<VecModel<ToastData>>,
    timers: RefCell<Vec<Timer>>,
}

/// Builds the UI and runs until the user quits.
pub fn run(
    engine: Engine,
    rt: tokio::runtime::Handle,
    data_dir: PathBuf,
    mut requests: mpsc::UnboundedReceiver<Incoming>,
    background: bool,
    urls: Vec<String>,
) -> Result<(), slint::PlatformError> {
    let win = AppWindow::new()?;
    let tray = Tray::new().ok();
    let prefs = Prefs::load(&data_dir);
    let lang = lang_of(prefs.language == "fa");
    let browser_ready = os::register_browser_host(&data_dir);
    let items = Rc::new(VecModel::default());
    let toasts = Rc::new(VecModel::default());
    win.set_items(items.clone().into());
    win.set_toasts(toasts.clone().into());
    win.set_version(env!("CARGO_PKG_VERSION").into());

    let app = Rc::new(App {
        win,
        tray,
        tray_shown: Cell::new(false),
        engine: engine.clone(),
        rt: rt.clone(),
        data_dir,
        st: RefCell::new(State {
            prefs,
            lang,
            list: vec![],
            spark: VecDeque::new(),
            toasts: vec![],
            next_toast: 1,
            add: AddState::default(),
            removing: HashMap::new(),
            clip_seen: os::clipboard_text().unwrap_or_default(),
            clip_links: vec![],
            refresh_queued: false,
            browser_ready,
        }),
        items,
        toasts,
        timers: RefCell::new(vec![]),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));

    app.wire();
    app.apply_look();
    app.load_settings_ui();
    app.refresh();

    let mut events = engine.subscribe();
    rt.spawn(async move {
        loop {
            match events.recv().await {
                Ok(ev) => post(move |a| a.on_event(ev)),
                Err(broadcast::error::RecvError::Lagged(_)) => post(|a| a.queue_refresh()),
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    rt.spawn(async move {
        while let Some((req, reply)) = requests.recv().await {
            post(move |a| {
                let _ = reply.send(a.handle_request(req));
            });
        }
    });

    let tick = Timer::default();
    tick.start(TimerMode::Repeated, Duration::from_secs(1), || with_app(|a| a.tick()));
    app.timers.borrow_mut().push(tick);

    let tray_ok = app.tray.as_ref().is_some_and(|t| t.show().is_ok());
    app.tray_shown.set(tray_ok);
    if !background || !tray_ok {
        app.show_window();
    }
    if !urls.is_empty() {
        app.show_window();
        app.open_add(urls.into_iter().map(AddRequest::new).collect());
    }

    slint::run_event_loop_until_quit()?;
    app.flush_removals();
    APP.with(|a| a.borrow_mut().take());
    Ok(())
}

impl App {
    fn lang(&self) -> Lang {
        self.st.borrow().lang
    }

    fn wire(&self) {
        let w = &self.win;
        let f = w.global::<Fmt>();
        f.on_time(|m, fa| fmt::clock(m as i64, lang_of(fa)).into());
        f.on_int(|n, fa| fmt::int(n as i64, lang_of(fa)).into());

        w.on_query_edited(|t| with_app(|a| a.query_edited(&t)));
        w.on_query_accepted(|t| with_app(|a| a.query_accepted(&t)));
        w.on_use_clip(|| with_app(|a| a.use_clip()));
        w.on_dismiss_clip(|| with_app(|a| a.win.set_clip_url(SharedString::new())));
        w.on_filter_changed(|| with_app(|a| a.refresh()));
        w.on_primary(|id| with_app(|a| a.primary(did(id))));
        w.on_open(|id| with_app(|a| a.open(did(id))));
        w.on_folder(|id| with_app(|a| a.folder(did(id))));
        w.on_copy_link(|id| with_app(|a| a.copy_link(did(id))));
        w.on_new_link(|id, u| with_app(|a| a.new_link(did(id), &u)));
        w.on_switch_lane(|id| with_app(|a| a.switch_lane(did(id))));
        w.on_remove(|id, del| with_app(|a| a.remove(did(id), del)));
        w.on_verify(|id, t| with_app(|a| a.verify(did(id), &t)));
        w.on_set_limit(|id, i| with_app(|a| a.set_item_limit(did(id), i)));
        w.on_add_download(|later| with_app(|a| a.add_download(later)));
        w.on_add_cancel(|| with_app(|a| a.add_cancel()));
        w.on_add_folder(|| with_app(|a| a.add_folder()));
        w.on_settings_changed(|| with_app(|a| a.settings_changed()));
        w.on_pick_folder(|| with_app(|a| a.pick_folder()));
        w.on_get_extension(|| with_app(|a| a.get_extension()));
        w.on_set_speed(|i| with_app(|a| a.set_speed(i)));
        w.on_schedule_changed(|| with_app(|a| a.schedule_changed()));
        w.on_later_run(|| {
            with_app(|a| {
                a.engine.start_later();
                a.queue_refresh();
            })
        });
        w.on_later_stop(|| {
            with_app(|a| {
                a.engine.stop_later();
                a.queue_refresh();
            })
        });
        w.on_toast_action(|id, _| with_app(|a| a.toast_action(id)));
        w.on_toast_dismiss(|id| with_app(|a| a.drop_toast(id)));

        w.window().on_close_requested(|| {
            let mut r = CloseRequestResponse::HideWindow;
            with_app(|a| r = a.close_requested());
            r
        });
        w.window().on_winit_window_event(|_, ev| {
            match ev {
                // Coming back to the window: offer a link the user just copied.
                WindowEvent::Focused(true) => {
                    Timer::single_shot(Duration::from_millis(80), || with_app(|a| a.check_clipboard()));
                }
                WindowEvent::ThemeChanged(_) => {
                    Timer::single_shot(Duration::from_millis(10), || with_app(|a| a.apply_look()));
                }
                _ => {}
            }
            EventResult::Propagate
        });

        if let Some(t) = &self.tray {
            t.on_show_app(|| with_app(|a| a.show_window()));
            t.on_pause_all(|| {
                with_app(|a| {
                    a.engine.pause_all();
                    a.queue_refresh();
                })
            });
            t.on_resume_all(|| {
                with_app(|a| {
                    a.engine.resume_all();
                    a.queue_refresh();
                })
            });
            t.on_quit(|| with_app(|a| a.quit()));
        }
    }

    // ───── Window ─────

    fn is_dark(&self) -> bool {
        match self.st.borrow().prefs.theme {
            ThemeMode::System => os::system_dark(),
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        }
    }

    fn apply_look(&self) {
        let lang = self.lang();
        let dark = self.is_dark();
        let ui = self.win.global::<Ui>();
        ui.set_fa(lang.fa());
        ui.set_dark(dark);
        if let Some(t) = &self.tray {
            let ui = t.global::<Ui>();
            ui.set_fa(lang.fa());
            ui.set_dark(dark);
        }
        self.win.set_limit_options(model(view::limit_options(lang)));
        self.win.window().with_winit_window(|w| {
            w.set_theme(Some(if dark { WinitTheme::Dark } else { WinitTheme::Light }));
        });
    }

    fn show_window(&self) {
        let _ = self.win.show();
        self.win.window().with_winit_window(|w| {
            w.set_minimized(false);
            // Raise above the browser that sent us a download.
            w.set_window_level(WindowLevel::AlwaysOnTop);
            w.set_window_level(WindowLevel::Normal);
            w.focus_window();
        });
        self.apply_look();
    }

    fn close_requested(&self) -> CloseRequestResponse {
        if self.st.borrow().prefs.keep_in_tray && self.tray_shown.get() {
            self.win.set_add_open(false);
            self.win.set_settings_open(false);
        } else {
            self.quit();
        }
        CloseRequestResponse::HideWindow
    }

    fn quit(&self) {
        self.flush_removals();
        if let Some(t) = &self.tray {
            let _ = t.hide();
        }
        let _ = self.win.hide();
        let _ = slint::quit_event_loop();
    }

    // ───── List ─────

    fn queue_refresh(&self) {
        let mut st = self.st.borrow_mut();
        if st.refresh_queued {
            return;
        }
        st.refresh_queued = true;
        Timer::single_shot(Duration::from_millis(60), || {
            with_app(|a| {
                a.st.borrow_mut().refresh_queued = false;
                a.refresh();
            })
        });
    }

    fn refresh(&self) {
        let list = self.engine.list();
        let w = &self.win;
        let lang = self.lang();
        let hidden: Vec<DownloadId> = self.st.borrow().removing.keys().copied().collect();
        let all: Vec<&DownloadInfo> = list.iter().filter(|i| !hidden.contains(&i.id)).collect();

        let tab = w.get_tab();
        let cat = w.get_cat_filter().to_string();
        let query = if w.get_query_is_link() { String::new() } else { w.get_query().trim().to_lowercase() };

        let mut counts = [0i32; 4];
        for i in &all {
            counts[view::tab_of(i) as usize] += 1;
        }
        let present: Vec<SharedString> =
            view::CATEGORIES.iter().filter(|c| all.iter().any(|i| i.category == **c)).map(|c| (*c).into()).collect();
        w.set_cats(model(if present.len() > 1 || !cat.is_empty() { present } else { vec![] }));
        w.set_tab_counts(model(vec![0, counts[1], counts[2], counts[3]]));

        let mut shown: Vec<&DownloadInfo> = all
            .iter()
            .copied()
            .filter(|i| tab == 0 || view::tab_of(i) == tab)
            .filter(|i| cat.is_empty() || i.category == cat)
            .filter(|i| {
                query.is_empty()
                    || view::display_name(i).to_lowercase().contains(&query)
                    || i.url.to_lowercase().contains(&query)
            })
            .collect();
        shown.sort_by_key(|i| std::cmp::Reverse((i.added_at, i.id.0)));
        let fresh: Vec<DlItem> = shown.iter().map(|i| view::item(i, lang)).collect();
        w.set_filtered(fresh.is_empty() && !all.is_empty());
        sync_items(&self.items, fresh);

        // Footer.
        let running = list.iter().filter(|i| i.status.is_active()).count();
        let waiting = list.iter().filter(|i| i.status == Status::Queued && i.lane == Lane::Now).count();
        let speed: f64 = list.iter().filter(|i| i.status == Status::Running).map(|i| i.speed).sum();
        let speed_text = if running > 0 && speed >= 1.0 { fmt::speed(speed, lang) } else { String::new() };
        w.set_speed_text(speed_text.clone().into());
        w.set_status_text(view::status_text(running, waiting, lang).into());
        self.win.global::<Ui>().set_live(running > 0);

        let settings = self.engine.settings();
        let later_count = list.iter().filter(|i| i.lane == Lane::Later && i.status != Status::Completed).count();
        let later_running = self.engine.later_running();
        let later = tr(lang, "Later", "بعداً");
        let later_text = if later_running {
            format!("{later}{}{}", view::sep(lang), tr(lang, "running", "در حال اجرا"))
        } else if settings.schedule.enabled {
            format!("{later}{}{}", view::sep(lang), fmt::clock(settings.schedule.start_minute as i64, lang))
        } else if later_count > 0 {
            format!("{later}{}{}", view::sep(lang), fmt::int(later_count as i64, lang))
        } else {
            later.to_string()
        };
        w.set_later_text(later_text.into());
        w.set_later_running(later_running);
        w.set_later_count(later_count as i32);
        let li = view::limit_index(&view::GLOBAL_LIMITS, settings.speed_limit);
        w.set_limit_index(li);
        w.set_limit_text(
            if settings.speed_limit == 0 {
                tr(lang, "No limit", "بدون محدودیت").to_string()
            } else {
                fmt::speed(settings.speed_limit as f64, lang)
            }
            .into(),
        );
        if let Some(t) = &self.tray {
            let tip = if speed_text.is_empty() { "RDM".to_string() } else { format!("RDM · {speed_text}") };
            t.set_tip(tip.into());
        }
        self.st.borrow_mut().list = list;
    }

    fn on_event(&self, ev: Event) {
        let lang = self.lang();
        match ev {
            Event::Completed(id) => {
                if let Some(i) = self.engine.get(id) {
                    let name = view::display_name(&i);
                    let text = if lang.fa() { format!("دانلود شد: {name}") } else { format!("Done: {name}") };
                    self.toast(1, text, Some(ToastAct::Open(id)));
                }
            }
            Event::Failed(id, err) => {
                if let Some(i) = self.engine.get(id) {
                    let text = format!("{}: {}", view::display_name(&i), view::error_text(&err, lang));
                    self.toast(2, text, Some(ToastAct::Retry(id)));
                }
            }
            _ => {}
        }
        self.queue_refresh();
    }

    fn tick(&self) {
        let now = Instant::now();
        let spark = {
            let mut st = self.st.borrow_mut();
            let running: Vec<f64> =
                st.list.iter().filter(|i| i.status == Status::Running).map(|i| i.speed).collect();
            if running.is_empty() {
                if st.spark.is_empty() {
                    None
                } else {
                    st.spark.clear();
                    Some(String::new())
                }
            } else {
                st.spark.push_back(running.iter().sum());
                while st.spark.len() > SPARK_LEN {
                    st.spark.pop_front();
                }
                let v: Vec<f64> = st.spark.iter().copied().collect();
                Some(view::sparkline(&v))
            }
        };
        if let Some(s) = spark {
            self.win.set_spark(s.into());
        }

        let expired: Vec<i32> = self.st.borrow().toasts.iter().filter(|t| t.until <= now).map(|t| t.id).collect();
        for id in expired {
            self.drop_toast(id);
        }
        let due: Vec<(DownloadId, bool)> = {
            let mut st = self.st.borrow_mut();
            let due: Vec<_> = st.removing.iter().filter(|(_, r)| r.at <= now).map(|(id, r)| (*id, r.delete_file)).collect();
            for (id, _) in &due {
                st.removing.remove(id);
            }
            due
        };
        for (id, del) in due {
            let _ = self.engine.remove(id, del);
        }
    }

    fn flush_removals(&self) {
        let all: Vec<(DownloadId, bool)> =
            self.st.borrow_mut().removing.drain().map(|(id, r)| (id, r.delete_file)).collect();
        for (id, del) in all {
            let _ = self.engine.remove(id, del);
        }
    }

    // ───── Row actions ─────

    fn report(&self, r: rdm_core::Result<()>) {
        if let Err(e) = r {
            let lang = self.lang();
            self.toast(2, view::error_text(&e.to_string(), lang), None);
        }
    }

    fn primary(&self, id: DownloadId) {
        let Some(i) = self.engine.get(id) else { return };
        let r = match i.status {
            Status::Running => self.engine.pause(id),
            Status::Queued => self.engine.start_now(id),
            Status::Paused | Status::Failed => self.engine.resume(id),
            Status::Completed => {
                self.folder(id);
                Ok(())
            }
            Status::Verifying => Ok(()),
        };
        self.report(r);
        self.queue_refresh();
    }

    fn open(&self, id: DownloadId) {
        let Some(i) = self.engine.get(id) else { return };
        match &i.path {
            Some(p) if i.status == Status::Completed && p.exists() => os::open_path(p),
            _ => self.folder(id),
        }
    }

    fn folder(&self, id: DownloadId) {
        let Some(i) = self.engine.get(id) else { return };
        match &i.path {
            Some(p) => os::show_in_folder(p),
            None => os::open_path(&self.engine.settings().download_dir),
        }
    }

    fn copy_link(&self, id: DownloadId) {
        let Some(i) = self.engine.get(id) else { return };
        if os::set_clipboard_text(&i.url) {
            self.st.borrow_mut().clip_seen = i.url.clone();
            let lang = self.lang();
            self.toast(1, tr(lang, "Link copied", "لینک کپی شد").into(), None);
        }
    }

    fn new_link(&self, id: DownloadId, url: &str) {
        let url = view::links_in(url).into_iter().next().unwrap_or_else(|| url.trim().to_string());
        let r = self.engine.set_url(id, &url).and_then(|_| match self.engine.get(id).map(|i| i.status) {
            Some(Status::Paused | Status::Failed) => self.engine.resume(id),
            _ => Ok(()),
        });
        self.report(r);
        self.queue_refresh();
    }

    fn switch_lane(&self, id: DownloadId) {
        let Some(i) = self.engine.get(id) else { return };
        let lane = if i.lane == Lane::Later { Lane::Now } else { Lane::Later };
        let r = self.engine.set_lane(id, lane);
        self.report(r);
        self.queue_refresh();
    }

    fn remove(&self, id: DownloadId, delete_file: bool) {
        let Some(i) = self.engine.get(id) else { return };
        let was_active = matches!(i.status, Status::Running | Status::Queued) && i.lane == Lane::Now;
        if i.status == Status::Running {
            let _ = self.engine.pause(id);
        }
        self.st.borrow_mut().removing.insert(id, Removal { delete_file, at: Instant::now() + UNDO_TIME, was_active });
        self.win.set_expanded_id(-1);
        let lang = self.lang();
        let name = view::display_name(&i);
        let text = match (delete_file, lang.fa()) {
            (true, true) => format!("فایل حذف شد: {name}"),
            (true, false) => format!("Deleted {name}"),
            (false, true) => format!("از فهرست برداشته شد: {name}"),
            (false, false) => format!("Removed {name}"),
        };
        self.toast(0, text, Some(ToastAct::Undo(id)));
        self.refresh();
    }

    fn verify(&self, id: DownloadId, text: &str) {
        let r = self.engine.verify(id, text.trim());
        self.report(r);
        self.queue_refresh();
    }

    fn set_item_limit(&self, id: DownloadId, index: i32) {
        let limit = view::ITEM_LIMITS.get(index as usize).copied().unwrap_or(0);
        let r = self.engine.set_speed_limit(id, limit);
        self.report(r);
        self.queue_refresh();
    }

    // ───── Toasts ─────

    fn toast(&self, kind: i32, text: String, act: Option<ToastAct>) {
        let lang = self.lang();
        let action = match act {
            Some(ToastAct::Undo(_)) => tr(lang, "Undo", "برگردان"),
            Some(ToastAct::Open(_)) => tr(lang, "Open", "باز کن"),
            Some(ToastAct::Retry(_)) => tr(lang, "Retry", "دوباره"),
            None => "",
        };
        let id = {
            let mut st = self.st.borrow_mut();
            let id = st.next_toast;
            st.next_toast += 1;
            let time = if kind == 2 { TOAST_TIME * 2 } else { TOAST_TIME };
            st.toasts.push(ToastEntry { id, until: Instant::now() + time, act });
            id
        };
        self.toasts.push(ToastData { id, text: text.into(), kind, action: action.into(), target: 0 });
        // Three at a time is plenty.
        let oldest = {
            let st = self.st.borrow();
            (st.toasts.len() > 3).then(|| st.toasts[0].id)
        };
        if let Some(old) = oldest {
            self.drop_toast(old);
        }
    }

    fn drop_toast(&self, id: i32) {
        let mut st = self.st.borrow_mut();
        if let Some(pos) = st.toasts.iter().position(|t| t.id == id) {
            st.toasts.remove(pos);
            drop(st);
            if pos < self.toasts.row_count() {
                self.toasts.remove(pos);
            }
        }
    }

    fn toast_action(&self, id: i32) {
        let act = {
            let mut st = self.st.borrow_mut();
            st.toasts.iter_mut().find(|t| t.id == id).and_then(|t| t.act.take())
        };
        self.drop_toast(id);
        match act {
            Some(ToastAct::Undo(did)) => {
                let r = self.st.borrow_mut().removing.remove(&did);
                if r.is_some_and(|r| r.was_active) {
                    let _ = self.engine.resume(did);
                }
                self.refresh();
            }
            Some(ToastAct::Open(did)) => self.open(did),
            Some(ToastAct::Retry(did)) => {
                let r = self.engine.resume(did);
                self.report(r);
            }
            None => {}
        }
    }

    // ───── Adding ─────

    fn query_edited(&self, text: &str) {
        self.win.set_query_is_link(!view::links_in(text).is_empty());
        self.queue_refresh();
    }

    fn query_accepted(&self, text: &str) {
        let links = view::links_in(text);
        if links.is_empty() {
            return;
        }
        self.win.set_query(SharedString::new());
        self.win.set_query_is_link(false);
        self.open_add(links.into_iter().map(AddRequest::new).collect());
        self.queue_refresh();
    }

    fn check_clipboard(&self) {
        if !self.win.window().is_visible() || self.win.get_add_open() {
            return;
        }
        let Some(text) = os::clipboard_text() else { return };
        let mut st = self.st.borrow_mut();
        if text == st.clip_seen {
            return;
        }
        st.clip_seen = text.clone();
        let links: Vec<String> = if text.len() > 50_000 { vec![] } else { view::links_in(&text) };
        // Skip what is already in the list.
        let links: Vec<String> = links.into_iter().filter(|l| !st.list.iter().any(|i| &i.url == l)).collect();
        let shown = match links.len() {
            0 => String::new(),
            1 => links[0].clone(),
            n => {
                if st.lang.fa() { format!("{} لینک", fmt::int(n as i64, st.lang)) } else { format!("{n} links") }
            }
        };
        st.clip_links = links;
        drop(st);
        self.win.set_clip_url(shown.into());
    }

    fn use_clip(&self) {
        let links = std::mem::take(&mut self.st.borrow_mut().clip_links);
        self.win.set_clip_url(SharedString::new());
        self.open_add(links.into_iter().map(AddRequest::new).collect());
    }

    fn open_add(&self, reqs: Vec<AddRequest>) {
        if reqs.is_empty() {
            return;
        }
        let settings = self.engine.settings();
        let generation = {
            let mut st = self.st.borrow_mut();
            st.add.generation += 1;
            st.add.items = reqs.clone();
            st.add.folder = None;
            st.add.default_folder = settings.download_dir.clone();
            st.add.generation
        };
        let w = &self.win;
        w.set_settings_open(false);
        w.set_speed_open(false);
        w.set_later_open(false);
        w.set_clip_url(SharedString::new());
        w.set_add_more(false);
        w.set_add_conns(settings.connections as i32);
        w.set_add_checksum(SharedString::new());
        let folder: SharedString = settings.download_dir.display().to_string().into();
        if let [r] = reqs.as_slice() {
            w.set_add_name(r.file_name.clone().unwrap_or_default().into());
            w.set_add_info(AddInfo { state: 0, url: r.url.clone().into(), folder, ..Default::default() });
            let engine = self.engine.clone();
            let req = r.clone();
            self.rt.spawn(async move {
                let res = match tokio::time::timeout(Duration::from_secs(25), engine.inspect(&req)).await {
                    Ok(Ok(p)) => Ok(p),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err("the server did not answer".to_string()),
                };
                post(move |a| a.inspected(generation, res));
            });
        } else {
            let mut list: Vec<String> = reqs
                .iter()
                .take(6)
                .map(|r| r.file_name.clone().unwrap_or_else(|| view::name_from_url(&r.url)))
                .collect();
            if reqs.len() > 6 {
                list.push("…".into());
            }
            w.set_add_name(SharedString::new());
            w.set_add_info(AddInfo {
                state: 3,
                count: reqs.len() as i32,
                list: list.join("\n").into(),
                folder,
                ..Default::default()
            });
        }
        w.set_add_open(true);
    }

    fn inspected(&self, generation: u64, res: Result<rdm_core::FileProbe, String>) {
        let w = &self.win;
        let lang = self.lang();
        let folder = {
            let mut st = self.st.borrow_mut();
            if st.add.generation != generation || !w.get_add_open() {
                return;
            }
            if let Ok(p) = &res {
                st.add.default_folder = p.folder.clone();
            }
            st.add.folder.clone().unwrap_or_else(|| st.add.default_folder.clone())
        };
        let mut info = w.get_add_info();
        info.folder = folder.display().to_string().into();
        match res {
            Ok(p) => {
                if w.get_add_name().trim().is_empty() {
                    w.set_add_name(p.file_name.clone().into());
                }
                info.state = 1;
                info.name = p.file_name.into();
                info.meta = p.size.map(|s| fmt::size(s, lang)).unwrap_or_else(|| tr(lang, "Unknown size", "حجم نامشخص").into()).into();
                info.category = p.category.into();
                info.resumable = p.resumable;
            }
            Err(e) => {
                info.state = 2;
                info.error = view::error_text(&e, lang).into();
            }
        }
        w.set_add_info(info);
    }

    fn add_download(&self, later: bool) {
        let w = &self.win;
        let lang = self.lang();
        let checksum = w.get_add_checksum().trim().to_string();
        if !checksum.is_empty() && Checksum::parse(&checksum).is_none() {
            self.toast(2, tr(lang, "That checksum isn't valid", "این چک‌سام معتبر نیست").into(), None);
            return;
        }
        let (reqs, folder) = {
            let mut st = self.st.borrow_mut();
            st.add.generation += 1;
            (std::mem::take(&mut st.add.items), st.add.folder.take())
        };
        let single = reqs.len() == 1;
        let name = w.get_add_name().trim().to_string();
        let conns = w.get_add_conns().clamp(1, 32) as usize;
        let default_conns = self.engine.settings().connections;
        let mut error = None;
        for mut r in reqs {
            if single {
                if !name.is_empty() {
                    r.file_name = Some(name.clone());
                }
                if !checksum.is_empty() {
                    r.checksum = Some(checksum.clone());
                }
            }
            if conns != default_conns {
                r.connections = Some(conns);
            }
            if folder.is_some() {
                r.dir = folder.clone();
            }
            r.start = if later { StartMode::Later } else { StartMode::Now };
            if let Err(e) = self.engine.add(r) {
                error = Some(e.to_string());
            }
        }
        w.set_add_open(false);
        if let Some(e) = error {
            self.toast(2, view::error_text(&e, lang), None);
        } else if later {
            let s = self.engine.settings().schedule;
            let text = if s.enabled {
                if lang.fa() {
                    format!("در فهرست بعداً؛ ساعت {} شروع می‌شود", fmt::clock(s.start_minute as i64, lang))
                } else {
                    format!("Saved for later. Starts at {}", fmt::clock(s.start_minute as i64, lang))
                }
            } else {
                tr(lang, "Saved to the Later list", "در فهرست بعداً ذخیره شد").to_string()
            };
            self.toast(0, text, None);
        }
        let tab = w.get_tab();
        if tab == 3 || (later && tab == 1) || (!later && tab == 2) {
            w.set_tab(0);
        }
        self.refresh();
    }

    fn add_cancel(&self) {
        let mut st = self.st.borrow_mut();
        st.add.generation += 1;
        st.add.items.clear();
        st.add.folder = None;
        drop(st);
        self.win.set_add_open(false);
    }

    fn add_folder(&self) {
        let start = {
            let st = self.st.borrow();
            st.add.folder.clone().unwrap_or_else(|| st.add.default_folder.clone())
        };
        if let Some(p) = os::pick_folder(&start) {
            let mut info = self.win.get_add_info();
            info.folder = p.display().to_string().into();
            self.win.set_add_info(info);
            self.st.borrow_mut().add.folder = Some(p);
        }
    }

    fn handle_request(&self, req: Request) -> Reply {
        match req {
            Request::Ping => Reply::ok(),
            Request::Show => {
                self.show_window();
                Reply::ok()
            }
            Request::Quit => {
                // Answer first, then leave.
                Timer::single_shot(Duration::from_millis(50), || with_app(|a| a.quit()));
                Reply::ok()
            }
            Request::Add { items, ask } => {
                let reqs: Vec<AddRequest> = items
                    .into_iter()
                    .filter(|i| !i.url.trim().is_empty())
                    .map(|i| AddRequest {
                        url: i.url,
                        file_name: i.file_name.filter(|n| !n.trim().is_empty()),
                        referrer: i.referrer,
                        headers: i.headers,
                        ..Default::default()
                    })
                    .collect();
                if reqs.is_empty() {
                    return Reply::err("no links");
                }
                if ask && self.st.borrow().prefs.show_on_browser_add {
                    self.show_window();
                    self.open_add(reqs);
                    return Reply::ok();
                }
                let lang = self.lang();
                let mut ids = vec![];
                let mut first = None;
                for r in reqs {
                    let name = r.file_name.clone().unwrap_or_else(|| view::name_from_url(&r.url));
                    match self.engine.add(r) {
                        Ok(id) => {
                            ids.push(id.0);
                            first.get_or_insert(name);
                        }
                        Err(e) => return Reply::err(e.to_string()),
                    }
                }
                if let Some(name) = first {
                    let text = if lang.fa() { format!("در حال دانلود: {name}") } else { format!("Downloading {name}") };
                    self.toast(0, text, None);
                }
                self.queue_refresh();
                Reply { ids, ..Reply::ok() }
            }
        }
    }

    // ───── Settings ─────

    fn load_settings_ui(&self) {
        let s = self.engine.settings();
        let st = self.st.borrow();
        let p = &st.prefs;
        let w = &self.win;
        w.set_s_lang(st.lang.fa() as i32);
        w.set_s_theme(match p.theme {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        });
        w.set_s_folder(s.download_dir.display().to_string().into());
        w.set_s_sort(s.sort_by_type);
        w.set_s_conns(s.connections as i32);
        w.set_s_at_once(s.max_concurrent as i32);
        w.set_s_resume(s.resume_on_start);
        let strip = |u: &str| u.split_once("://").map(|(_, r)| r.to_string()).unwrap_or_else(|| u.to_string());
        let (kind, addr) = match &s.proxy {
            ProxyConfig::System => (0, String::new()),
            ProxyConfig::None => (1, String::new()),
            ProxyConfig::Http { url } => (2, strip(url)),
            ProxyConfig::Socks5 { url } => (3, strip(url)),
        };
        w.set_s_proxy_kind(kind);
        w.set_s_proxy_address(addr.into());
        w.set_s_autostart(p.autostart);
        w.set_s_tray(p.keep_in_tray);
        w.set_s_show_browser(p.show_on_browser_add);
        w.set_browser_ready(st.browser_ready);
        let sc = &s.schedule;
        w.set_sch_on(sc.enabled);
        w.set_sch_start(sc.start_minute as i32);
        w.set_sch_has_stop(sc.stop_minute.is_some());
        w.set_sch_stop(sc.stop_minute.unwrap_or(8 * 60) as i32);
        w.set_sch_days(model(Weekday::ALL.iter().map(|d| sc.days.contains(d)).collect()));
    }

    fn settings_changed(&self) {
        let w = &self.win;
        {
            let mut st = self.st.borrow_mut();
            let autostart = w.get_s_autostart();
            if st.prefs.autostart != autostart {
                os::set_autostart(autostart);
            }
            st.lang = lang_of(w.get_s_lang() == 1);
            let p = &mut st.prefs;
            p.language = if w.get_s_lang() == 1 { "fa".into() } else { "en".into() };
            p.theme = match w.get_s_theme() {
                1 => ThemeMode::Light,
                2 => ThemeMode::Dark,
                _ => ThemeMode::System,
            };
            p.autostart = autostart;
            p.keep_in_tray = w.get_s_tray();
            p.show_on_browser_add = w.get_s_show_browser();
            p.save(&self.data_dir);
        }
        self.apply_look();

        let old = self.engine.settings();
        let mut s = old.clone();
        let folder = w.get_s_folder().trim().to_string();
        if !folder.is_empty() {
            s.download_dir = PathBuf::from(folder);
        }
        s.sort_by_type = w.get_s_sort();
        s.connections = w.get_s_conns().clamp(1, 32) as usize;
        s.max_concurrent = w.get_s_at_once().clamp(1, 10) as usize;
        s.resume_on_start = w.get_s_resume();
        let kind = w.get_s_proxy_kind();
        let addr = w.get_s_proxy_address().trim().to_string();
        s.proxy = match kind {
            0 => ProxyConfig::System,
            1 => ProxyConfig::None,
            _ if addr.is_empty() => old.proxy.clone(),
            2 => ProxyConfig::Http { url: if addr.contains("://") { addr } else { format!("http://{addr}") } },
            _ => ProxyConfig::Socks5 { url: if addr.contains("://") { addr } else { format!("socks5h://{addr}") } },
        };
        if s != old && self.engine.update_settings(s.clone()).is_err() {
            // Most likely a proxy address that is still being typed.
            s.proxy = old.proxy.clone();
            if s != old {
                let r = self.engine.update_settings(s);
                self.report(r);
            }
        }
        self.queue_refresh();
    }

    fn pick_folder(&self) {
        let current = PathBuf::from(self.win.get_s_folder().to_string());
        if let Some(p) = os::pick_folder(&current) {
            self.win.set_s_folder(p.display().to_string().into());
            self.settings_changed();
        }
    }

    fn get_extension(&self) {
        let lang = self.lang();
        let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("extension")));
        match dir.filter(|d| d.exists()) {
            Some(d) => {
                os::open_path(&d);
                self.toast(
                    0,
                    tr(
                        lang,
                        "In Chrome or Edge: Extensions → Developer mode → Load unpacked → pick this folder",
                        "در کروم یا اج: افزونه‌ها ← حالت توسعه‌دهنده ← Load unpacked ← همین پوشه",
                    )
                    .into(),
                    None,
                );
            }
            None => self.toast(2, tr(lang, "The extension folder is missing", "پوشهٔ افزونه پیدا نشد").into(), None),
        }
    }

    fn set_speed(&self, index: i32) {
        let limit = view::GLOBAL_LIMITS.get(index as usize).copied().unwrap_or(0);
        let r = self.engine.set_global_speed_limit(limit);
        self.report(r);
        self.queue_refresh();
    }

    fn schedule_changed(&self) {
        let w = &self.win;
        let days_on: Vec<bool> = w.get_sch_days().iter().collect();
        let mut days: Vec<Weekday> =
            Weekday::ALL.iter().zip(days_on.iter()).filter(|(_, on)| **on).map(|(d, _)| *d).collect();
        if days.len() == 7 {
            days.clear();
        }
        let mut s = self.engine.settings();
        s.schedule = Schedule {
            enabled: w.get_sch_on(),
            start_minute: w.get_sch_start().clamp(0, 24 * 60 - 1) as u16,
            stop_minute: w.get_sch_has_stop().then(|| w.get_sch_stop().clamp(0, 24 * 60 - 1) as u16),
            days,
        };
        let r = self.engine.update_settings(s);
        self.report(r);
        self.queue_refresh();
    }
}

/// Updates the list model in place when only the contents changed, so rows
/// keep their state and animations.
fn sync_items(model: &VecModel<DlItem>, fresh: Vec<DlItem>) {
    let same_rows = model.row_count() == fresh.len() && model.iter().zip(&fresh).all(|(a, b)| a.id == b.id);
    if !same_rows {
        model.set_vec(fresh);
        return;
    }
    for (i, it) in fresh.into_iter().enumerate() {
        if model.row_data(i).is_none_or(|old| !view::same_item(&old, &it)) {
            model.set_row_data(i, it);
        }
    }
}
