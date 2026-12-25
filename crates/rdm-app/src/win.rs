//! The windows: message loop, frame clock, the custom title bar, small see-through windows, tray icon,
//! notifications, taskbar progress and input. What is on them comes from view.rs and tray_view.rs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use rdm_core::{Event, LaterEndAction, Status};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::System::Ole::OleInitialize;
use windows::core::{BOOL, w};

use rdm_control::Answer;

use crate::anim::{self, Anims};
use crate::app::{App, Out, PickFor, Probe, Win};
use crate::backend::{Letter, Mail};
use crate::fmt;
use crate::gfx::{Canvas, Dev, R, Swap};
use crate::input::{self, Mods};
use crate::model;
use crate::theme::Theme;
use crate::ui::{FieldId, Hit, Input, hit_at};
use crate::view::{self, TITLE_H};
use crate::tray_view::{self, MARGIN};

const WM_MOUSELEAVE: u32 = 0x02A3;
const NIN_SELECT: u32 = 0x0400;
const NIN_KEYSELECT: u32 = 0x0401;
const NIN_BALLOONUSERCLICK: u32 = 0x0405;

const WM_APP_MAIL: u32 = WM_APP + 1;
const WM_APP_FRAME: u32 = WM_APP + 2;
const WM_APP_TRAY: u32 = WM_APP + 3;
const T_WAKE: usize = 1;
const T_TRAY: usize = 2;
const T_BATCH: usize = 3;
const T_TESTANSWER: usize = 4;
const T_OUTSIDE: usize = 5;
const T_MAIL: usize = 6;
const T_ICON: usize = 7;
const ASK_W: f32 = 520.0;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static ANIM_ON: AtomicBool = AtomicBool::new(false);
static FRAME_PENDING: AtomicBool = AtomicBool::new(false);
/// Nobody works in our windows: fewer frames do, and the rest of the PC keeps its graphics power.
static BEHIND: AtomicBool = AtomicBool::new(false);
static MAIL_PENDING: AtomicBool = AtomicBool::new(false);
static FRAME_CLOCK: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();
static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static POSTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CLOCK_ERR: AtomicBool = AtomicBool::new(false);

/// Tests: windows far off every screen, never activated, no taskbar button (RDM_TEST_OFFSCREEN).
fn offscreen() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RDM_TEST_OFFSCREEN").is_some())
}

/// Tests: what was painted, one line per window's first frame (RDM_TEST_LOG).
fn test_log(line: &str) {
    if let Some(p) = std::env::var_os("RDM_TEST_LOG") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Posts "mail arrived" to the main window (once until it is read).
pub fn wake_ui() {
    if !MAIL_PENDING.swap(true, Ordering::SeqCst) {
        let h = MAIN_HWND.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                if PostMessageW(Some(HWND(h as *mut _)), WM_APP_MAIL, WPARAM(0), LPARAM(0)).is_err() {
                    MAIL_PENDING.store(false, Ordering::SeqCst);
                }
            }
        } else {
            MAIL_PENDING.store(false, Ordering::SeqCst);
        }
    }
}

/// The compositor's clock. dcomp.dll has it from Windows 11 on only, and an import of it would keep the whole
/// exe from starting on Windows 10: it is looked up while the program runs.
type CompositorClock = unsafe extern "system" fn(count: u32, handles: *const HANDLE, timeout_ms: u32) -> u32;

fn compositor_clock() -> Option<CompositorClock> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static CLOCK: std::sync::OnceLock<Option<CompositorClock>> = std::sync::OnceLock::new();
    *CLOCK.get_or_init(|| unsafe {
        let dll = LoadLibraryW(w!("dcomp.dll")).ok()?;
        let f = GetProcAddress(dll, windows::core::s!("DCompositionWaitForCompositorClock"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, CompositorClock>(f))
    })
}

/// Waits for the next frame of the screen: the compositor's clock, or DWM's flush where there is none (Windows 10)
/// or it fails (`clock` is emptied then, and the answer is true that once). A wait that fails or comes back at
/// once (display off, no composition) is followed by a short sleep, so the thread never spins.
fn wait_frame(clock: &mut Option<CompositorClock>) -> bool {
    let t0 = std::time::Instant::now();
    let mut clock_failed = false;
    if let Some(wait) = *clock
        && unsafe { wait(0, std::ptr::null(), 25) } == u32::MAX
    {
        *clock = None;
        clock_failed = true;
    }
    let flush_failed = clock.is_none() && unsafe { DwmFlush() }.is_err();
    if flush_failed || t0.elapsed().as_micros() < 1000 {
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    clock_failed
}

/// Frames from the compositor's own clock while something moves (Rust Taskbar's frame clock).
fn start_anim() {
    if ANIM_ON.swap(true, Ordering::SeqCst) {
        return;
    }
    let th = FRAME_CLOCK.get_or_init(|| {
        std::thread::spawn(|| {
            let mut clock = compositor_clock();
            // never more frames than the screen shows (the compositor clock can tick faster than the display)
            let hz = unsafe {
                let dc = GetDC(None);
                let v = GetDeviceCaps(Some(dc), VREFRESH);
                ReleaseDC(None, dc);
                if v > 1 { v.clamp(50, 240) } else { 60 }
            };
            let min_dt = std::time::Duration::from_secs_f64(0.92 / hz as f64);
            let mut last_post = std::time::Instant::now() - min_dt;
            loop {
                if !ANIM_ON.load(Ordering::SeqCst) {
                    std::thread::park();
                    continue;
                }
                if wait_frame(&mut clock) {
                    CLOCK_ERR.store(true, Ordering::Relaxed);
                }
                let since = last_post.elapsed();
                let dt = if BEHIND.load(Ordering::Relaxed) { std::time::Duration::from_millis(50) } else { min_dt };
                if since < dt {
                    std::thread::sleep(dt - since);
                }
                let h = MAIN_HWND.load(Ordering::SeqCst);
                if h != 0 && ANIM_ON.load(Ordering::SeqCst) && !FRAME_PENDING.swap(true, Ordering::SeqCst) {
                    POSTS.fetch_add(1, Ordering::Relaxed);
                    last_post = std::time::Instant::now();
                    unsafe {
                        if PostMessageW(Some(HWND(h as *mut _)), WM_APP_FRAME, WPARAM(0), LPARAM(0)).is_err() {
                            FRAME_PENDING.store(false, Ordering::SeqCst);
                        }
                    }
                }
            }
        })
        .thread()
        .clone()
    });
    th.unpark();
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Main,
    Ask(u64),
    /// The menu of the tray icon.
    Tray { t0: f64 },
    /// The note about a taken download.
    Note,
}

struct Surf {
    hwnd: HWND,
    cv: Canvas<'static>,
    swap: Option<Swap>,
    a: Anims,
    hits: Vec<(R, Hit)>,
    ibeam: Vec<R>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    kb_focus: Option<Hit>,
    mouse: (f32, f32),
    scale: f32,
    size: (f32, f32),
    kind: Kind,
    tracking: bool,
    shown: bool,
    hover_t: f64,
    drag_field: bool,
    active: bool,
}

impl Surf {
    fn new(dev: &'static Dev, hwnd: HWND, kind: Kind) -> Option<Surf> {
        let mut cv = Canvas::new(dev).ok()?;
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        cv.set_scale(dpi as f32 / 96.0);
        Some(Surf {
            hwnd,
            cv,
            swap: None,
            a: Anims::default(),
            hits: vec![],
            ibeam: vec![],
            hover: None,
            pressed: None,
            kb_focus: None,
            mouse: (-1.0, -1.0),
            scale: dpi as f32 / 96.0,
            size: (0.0, 0.0),
            kind,
            tracking: false,
            shown: false,
            hover_t: 0.0,
            drag_field: false,
            active: false,
        })
    }

    fn client_px(&self) -> (u32, u32) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32)
    }
}

/// Things that call Win32 functions which send messages back to our windows: done after the shell is released.
enum Fx {
    ShowMain,
    HideMain,
    Minimize,
    MaxToggle,
    OpenAsk(u64),
    CloseAsk(u64),
    ResizeAsk(u64, f32),
    OpenTray,
    OpenNote,
    CloseNote,
    Pick(PickFor),
    CloseTray,
    Quit,
}

pub struct Shell {
    pub app: App,
    dev: &'static Dev,
    main: Surf,
    pops: Vec<Surf>,
    mail: Mail,
    senders: HashMap<u64, tokio::sync::oneshot::Sender<Answer>>,
    /// The system's folder window is open.
    picking: bool,
    tray_added: bool,
    tray_hicon: Option<HICON>,
    /// The moving pictures of the tray icon: its painter, the picture that stands there now, and since when
    /// something downloads or a tick stands (0 = no).
    frames: Option<crate::trayicon::Frames>,
    frame_icon: Option<HICON>,
    frame_last: Vec<u8>,
    load_t: f64,
    tick_t: f64,
    no_tray: bool,
    taskbar: Option<windows::Win32::UI::Shell::ITaskbarList3>,
    taskbar_created: u32,
    notify_target: Option<PathBuf>,
    pub quitting: bool,
    test_answer: Option<String>,
    power_log: Option<PathBuf>,
    finished_batch: Vec<(String, Option<PathBuf>)>,
    batch_t: f64,
    /// When a question was answered last: what was asked about needs no note.
    asked_t: f64,
    /// What the notification area and the taskbar button show now.
    tip: String,
    tip_t: f64,
    taskbar_key: (u8, i32),
}

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
}

fn with_shell<T>(f: impl FnOnce(&mut Shell) -> T) -> Option<T> {
    SHELL.with(|s| s.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn mods() -> Mods {
    unsafe {
        Mods {
            ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
            shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
            alt: GetKeyState(VK_MENU.0 as i32) < 0,
        }
    }
}

fn set_dark_frame(hwnd: HWND, t: &Theme) {
    unsafe {
        let v: i32 = t.dark as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const i32 as *const _, 4);
        // the thin window border takes the theme's own line colour (Windows 11)
        let c = t.line2;
        let bgr: u32 = ((c.2 * 255.0) as u32) << 16 | ((c.1 * 255.0) as u32) << 8 | (c.0 * 255.0) as u32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &bgr as *const u32 as *const _, 4);
        let round: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const i32 as *const _, 4);
    }
}

fn reduced_motion() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut BOOL as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    !on.as_bool()
}

pub struct Start {
    pub app: App,
    pub mail: Mail,
    pub background: bool,
}

/// Creates the windows (and an Add window for each card in `asks`) and runs the message loop until the app quits.
pub fn run_with(s: Start, asks: Vec<u64>) -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
    }
    anim::set_reduced(reduced_motion());
    let dev: &'static Dev = Box::leak(Box::new(Dev::new()?));
    let inst = unsafe { GetModuleHandleW(None)? };
    let icon = crate::trayicon::app_icon(32).unwrap_or_default();
    let icon_sm = crate::trayicon::app_icon(16).unwrap_or_default();
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            hIconSm: icon_sm,
            lpszClassName: w!("RDMMain"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let pc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            hIconSm: icon_sm,
            lpszClassName: w!("RDMPopup"),
            ..Default::default()
        };
        RegisterClassExW(&pc);
    }
    // the main window: its place from last time, else centred
    let (x, y, w, h, maxed) = main_place(&s.app);
    let style = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 & !WS_SYSMENU.0) | WS_CLIPCHILDREN;
    let (ex, x, y) = if offscreen() { (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, -20000, -20000) } else { (WINDOW_EX_STYLE(0), x, y) };
    let hwnd = unsafe { CreateWindowExW(ex, w!("RDMMain"), w!("RDM"), style, x, y, w, h, None, None, Some(inst.into()), None)? };
    MAIN_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    unsafe {
        // the frame is recalculated now that the window is ours: no system frame, the client fills the window
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 1, cyBottomHeight: 0 });
    }
    set_dark_frame(hwnd, &s.app.theme);
    let no_tray = std::env::var_os("RDM_NO_TRAY").is_some();
    let mut main = Surf::new(dev, hwnd, Kind::Main).ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
    main.size = (w as f32 / main.scale, h as f32 / main.scale);
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let taskbar: Option<ITaskbarList3> = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok() };
    let shell = Shell {
        app: s.app,
        dev,
        main,
        pops: vec![],
        mail: s.mail,
        senders: HashMap::new(),
        picking: false,
        tray_added: false,
        tray_hicon: None,
        frames: None,
        frame_icon: None,
        frame_last: vec![],
        load_t: 0.0,
        tick_t: 0.0,
        no_tray,
        taskbar,
        taskbar_created,
        notify_target: None,
        quitting: false,
        test_answer: std::env::var("RDM_TEST_ANSWER").ok(),
        power_log: std::env::var_os("RDM_TEST_POWER_LOG").map(PathBuf::from),
        finished_batch: vec![],
        batch_t: 0.0,
        asked_t: f64::MIN,
        tip: String::new(),
        tip_t: f64::MIN,
        taskbar_key: (255, -2),
    };
    SHELL.with(|c| *c.borrow_mut() = Some(shell));
    crate::dnd::register(hwnd);
    with_shell(|sh| {
        sh.app.maximized = maxed;
        sh.sync_tray();
    });
    if !s.background {
        run_fx(vec![Fx::ShowMain]);
        if maxed {
            unsafe {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
    }
    run_fx(asks.into_iter().map(Fx::OpenAsk).collect());
    // mail may have come before the window existed
    wake_ui();
    unsafe {
        let _ = SetTimer(Some(hwnd), T_TRAY, 1000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // tidy up: the tray icon goes, the window place stays for next time
    with_shell(|sh| {
        sh.remove_tray();
        sh.save_place();
    });
    let shell = SHELL.with(|c| c.borrow_mut().take());
    if let Some(sh) = shell {
        for (_, tx) in sh.senders {
            let _ = tx.send(Answer::Browser);
        }
    }
    Ok(())
}

fn main_place(app: &App) -> (i32, i32, i32, i32, bool) {
    let dpi = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if let Some((x, y, w, h, m)) = app.prefs.window {
        let (w, h) = ((w as f32 * dpi) as i32, (h as f32 * dpi) as i32);
        let (x, y) = ((x as f32 * dpi) as i32, (y as f32 * dpi) as i32);
        // only when it is still on a screen
        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        if x + w > vx + 80 && x < vx + vw - 80 && y >= -10 && w > 300 && h > 200 {
            return (x, y, w, h, m);
        }
    }
    let (w, h) = ((1040.0 * dpi) as i32, (680.0 * dpi) as i32);
    ((sw - w) / 2, (sh - h) / 2, w, h, false)
}

fn run_fx(fx: Vec<Fx>) {
    for f in fx {
        match f {
            Fx::ShowMain => {
                let h = HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _);
                unsafe {
                    if offscreen() {
                        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    } else if IsIconic(h).as_bool() {
                        let _ = ShowWindow(h, SW_RESTORE);
                    } else {
                        let _ = ShowWindow(h, SW_SHOW);
                    }
                    if !offscreen() {
                        let _ = SetForegroundWindow(h);
                    }
                }
                with_shell(|sh| {
                    sh.main.shown = true;
                    // its taskbar button is a new one
                    sh.taskbar_key = (255, -2);
                    sh.sync_tray();
                    sh.app.look_at_clipboard();
                    sh.paint_main();
                });
            }
            Fx::HideMain => {
                let h = HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _);
                with_shell(|sh| {
                    sh.save_place();
                    sh.main.shown = false;
                });
                unsafe {
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
            Fx::Minimize => unsafe {
                let _ = ShowWindow(HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _), SW_MINIMIZE);
            },
            Fx::MaxToggle => unsafe {
                let h = HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _);
                let _ = ShowWindow(h, if IsZoomed(h).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
            },
            Fx::OpenAsk(card) => open_ask(card),
            Fx::CloseAsk(card) => {
                let h = with_shell(|sh| {
                    let pos = sh.pops.iter().position(|p| p.kind == Kind::Ask(card));
                    pos.map(|p| sh.pops.remove(p).hwnd)
                })
                .flatten();
                if let Some(h) = h {
                    unsafe {
                        let _ = DestroyWindow(h);
                    }
                }
            }
            Fx::ResizeAsk(card, hh) => {
                let r = with_shell(|sh| sh.pops.iter().find(|p| p.kind == Kind::Ask(card)).map(|p| (p.hwnd, p.scale))).flatten();
                if let Some((h, s)) = r {
                    let mut rc = RECT::default();
                    unsafe {
                        let _ = GetWindowRect(h, &mut rc);
                        let nh = ((hh + MARGIN * 2.0) * s) as i32;
                        let _ = SetWindowPos(h, None, rc.left, rc.top, rc.right - rc.left, nh, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    with_shell(|sh| {
                        if let Some(p) = sh.pops.iter_mut().find(|p| p.kind == Kind::Ask(card)) {
                            p.size.1 = hh + MARGIN * 2.0;
                        }
                    });
                }
            }
            Fx::OpenTray => open_tray(),
            Fx::OpenNote => open_note(),
            Fx::CloseNote => {
                let h = with_shell(|sh| {
                    // a download that came while it was leaving has a note of its own
                    if sh.app.note.is_some() {
                        return None;
                    }
                    let pos = sh.pops.iter().position(|p| p.kind == Kind::Note);
                    pos.map(|p| sh.pops.remove(p).hwnd)
                })
                .flatten();
                if let Some(h) = h {
                    unsafe {
                        let _ = DestroyWindow(h);
                    }
                }
            }
            Fx::CloseTray => {
                let hs: Vec<HWND> = with_shell(|sh| {
                    let v: Vec<HWND> = sh.pops.iter().filter(|p| matches!(p.kind, Kind::Tray { .. })).map(|p| p.hwnd).collect();
                    sh.pops.retain(|p| !matches!(p.kind, Kind::Tray { .. }));
                    v
                })
                .unwrap_or_default();
                for h in hs {
                    unsafe {
                        let _ = DestroyWindow(h);
                    }
                }
            }
            Fx::Pick(f) => {
                // the system dialog runs its own message loop: nothing of ours may be held meanwhile
                let start = with_shell(|sh| match f {
                    PickFor::Row(id) => sh
                        .app
                        .info(id)
                        .and_then(|i| i.path.as_ref())
                        .and_then(|p| p.parent())
                        .map(std::path::Path::to_path_buf)
                        .unwrap_or_else(|| sh.app.settings.download_dir.clone()),
                    _ => sh.app.settings.download_dir.clone(),
                })
                .unwrap_or_default();
                with_shell(|sh| sh.picking = true);
                let p = if offscreen() { None } else { crate::os::pick_folder(&start) };
                with_shell(|sh| {
                    sh.picking = false;
                    // its clicks do not count as clicks beside the question
                    for k in [VK_LBUTTON, VK_RBUTTON, VK_ESCAPE] {
                        unsafe {
                            let _ = GetAsyncKeyState(k.0 as i32);
                        }
                    }
                    sh.app.picked(f, p);
                    start_anim();
                });
            }
            Fx::Quit => {
                let h = HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _);
                with_shell(|sh| {
                    sh.quitting = true;
                    sh.save_place();
                });
                unsafe {
                    let _ = DestroyWindow(h);
                }
            }
        }
    }
}

fn popup_window(w: i32, h: i32, x: i32, y: i32, ex: WINDOW_EX_STYLE) -> Option<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        CreateWindowExW(ex | WS_EX_NOREDIRECTIONBITMAP, w!("RDMPopup"), w!("RDM"), WS_POPUP, x, y, w, h, None, None, Some(inst.into()), None).ok()
    }
}

/// The monitor work area that holds the pointer.
fn work_area_at_cursor() -> RECT {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let m = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        mi.rcWork
    }
}

fn open_ask(card: u64) {
    if std::env::var_os("RDM_TEST_ANSWER").is_some() && !offscreen() {
        return;
    }
    if with_shell(|sh| sh.pops.iter().any(|p| matches!(p.kind, Kind::Ask(c) if c == card))).unwrap_or(false) {
        return;
    }
    let wa = work_area_at_cursor();
    let dpi = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let w = (ASK_W * dpi) as i32;
    let h = ((300.0 + MARGIN * 2.0) * dpi) as i32;
    let x = wa.left + (wa.right - wa.left - w) / 2;
    let y = wa.top + (wa.bottom - wa.top) / 3 - h / 3;
    let (ex, x, y) = if offscreen() { (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, -20000, -19000) } else { (WS_EX_APPWINDOW | WS_EX_TOPMOST, x, y) };
    let Some(hwnd) = popup_window(w, h, x, y, ex) else { return };
    let ok = with_shell(|sh| {
        let mut s = Surf::new(sh.dev, hwnd, Kind::Ask(card))?;
        s.size = (w as f32 / s.scale, h as f32 / s.scale);
        s.active = true;
        sh.pops.push(s);
        Some(())
    })
    .flatten()
    .is_some();
    if ok {
        if offscreen() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                // tests: the test answer comes after the window has painted
                let _ = SetTimer(Some(HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _)), T_TESTANSWER, 1500, None);
            }
        } else {
            unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            // a click elsewhere or Esc gives a question up; what was pressed before does not count
            for k in [VK_LBUTTON, VK_RBUTTON, VK_ESCAPE] {
                let _ = GetAsyncKeyState(k.0 as i32);
            }
            let _ = SetTimer(Some(HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _)), T_OUTSIDE, 50, None);
            // the browser had the foreground: when Windows keeps it, flash instead of stealing it
            if GetForegroundWindow() != hwnd {
                let mut fi = FLASHWINFO { cbSize: size_of::<FLASHWINFO>() as u32, hwnd, dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG, uCount: 3, dwTimeout: 0 };
                let _ = FlashWindowEx(&mut fi);
            }
            }
        }
        with_shell(|sh| {
            // the name field has the keys, its stem selected
            sh.app.focus_field(FieldId::CardName(card));
            sh.paint_pop(hwnd);
        });
    }
}

fn open_tray() {
    let close: Vec<HWND> = with_shell(|sh| {
        let v: Vec<HWND> = sh.pops.iter().filter(|p| matches!(p.kind, Kind::Tray { .. })).map(|p| p.hwnd).collect();
        sh.pops.retain(|p| !matches!(p.kind, Kind::Tray { .. }));
        v
    })
    .unwrap_or_default();
    for h in close {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
    let Some((w, h)) = with_shell(|sh| {
        let m = MARGIN * 2.0;
        let (mw, mh) = tray_view::menu_size(&sh.app);
        (mw + m, mh + m)
    }) else {
        return;
    };
    let wa = work_area_at_cursor();
    let dpi = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let (pw, ph) = ((w * dpi) as i32, (h * dpi) as i32);
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let (x, y) = ((pt.x - pw / 2).clamp(wa.left, wa.right - pw), (pt.y - ph + (8.0 * dpi) as i32).clamp(wa.top, wa.bottom - ph));
    let (ex, x, y) = if offscreen() {
        (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, -20000, -18000)
    } else {
        (WS_EX_TOOLWINDOW | WS_EX_TOPMOST, x, y)
    };
    let Some(hwnd) = popup_window(pw, ph, x, y, ex) else { return };
    let t0 = anim::now();
    with_shell(|sh| {
        if let Some(mut s) = Surf::new(sh.dev, hwnd, Kind::Tray { t0 }) {
            s.size = (pw as f32 / s.scale, ph as f32 / s.scale);
            sh.pops.push(s);
        }
    });
    unsafe {
        if offscreen() {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }
    with_shell(|sh| sh.paint_pop(hwnd));
}

/// The note stands in the lower right corner. The window is no bigger than its rows and their shadow, so it takes
/// as few clicks as can be from what is behind it.
fn open_note() {
    let Some((rows, old)) = with_shell(|sh| {
        let n = sh.app.note.as_ref()?.ids.len();
        Some((n, sh.pops.iter().find(|p| p.kind == Kind::Note).map(|p| p.hwnd)))
    })
    .flatten() else {
        return;
    };
    let wa = work_area_at_cursor();
    let dpi = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let (w, h) = tray_view::note_size(rows);
    let (pw, ph) = (((w + MARGIN * 2.0) * dpi) as i32, ((h + MARGIN * 2.0) * dpi) as i32);
    let (mut x, mut y) = (wa.right - pw, wa.bottom - ph);
    if offscreen() {
        (x, y) = (-20000, -17000);
    }
    let hwnd = match old {
        Some(h) => h,
        None => {
            let Some(hwnd) = popup_window(pw, ph, x, y, WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE) else { return };
            with_shell(|sh| {
                if let Some(mut s) = Surf::new(sh.dev, hwnd, Kind::Note) {
                    s.size = (pw as f32 / s.scale, ph as f32 / s.scale);
                    sh.pops.push(s);
                }
            });
            hwnd
        }
    };
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, pw, ph, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    with_shell(|sh| sh.paint_pop(hwnd));
}

impl Shell {
    fn surf(&mut self, h: HWND) -> Option<&mut Surf> {
        if self.main.hwnd == h {
            return Some(&mut self.main);
        }
        self.pops.iter_mut().find(|p| p.hwnd == h)
    }

    fn save_place(&mut self) {
        let h = self.main.hwnd;
        let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        unsafe {
            if GetWindowPlacement(h, &mut wp).is_ok() {
                let r = wp.rcNormalPosition;
                let s = self.main.scale.max(0.5);
                let maxed = wp.showCmd == SW_SHOWMAXIMIZED.0 as u32 || IsZoomed(h).as_bool();
                let place = ((r.left as f32 / s) as i32, (r.top as f32 / s) as i32, ((r.right - r.left) as f32 / s) as i32, ((r.bottom - r.top) as f32 / s) as i32, maxed);
                if self.app.prefs.window != Some(place) && place.2 > 300 {
                    self.app.prefs.window = Some(place);
                    self.app.save_prefs();
                }
            }
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // painting

    fn input_of(s: &Surf) -> Input {
        Input { size: s.size, hover: s.hover, pressed: s.pressed, kb_focus: s.kb_focus, mouse: s.mouse, active: s.active, hover_t: s.hover_t }
    }

    fn paint_main(&mut self) {
        if !self.main.shown || unsafe { IsIconic(self.main.hwnd).as_bool() } {
            return;
        }
        let (pw, ph) = self.main.client_px();
        let s = &mut self.main;
        s.size = (pw as f32 / s.scale, ph as f32 / s.scale);
        if s.swap.is_none() {
            s.swap = Swap::new(self.dev, &s.cv, s.hwnd, pw, ph, false).ok();
        } else if let Some(sw) = s.swap.as_mut()
            && sw.size != (pw, ph)
        {
            if sw.resize(&s.cv, pw, ph).is_err() {
                s.swap = None;
                return;
            }
        }
        let Some(sw) = s.swap.as_ref() else { return };
        if sw.bind(&s.cv).is_err() {
            s.swap = None;
            return;
        }
        let i = Self::input_of(s);
        s.cv.begin();
        let p = view::main(&mut self.app, &s.cv, &mut s.a, &i);
        if !s.cv.end() || !sw.present() {
            s.swap = None;
        }
        Swap::unbind(&s.cv);
        if s.a.animating() {
            start_anim();
        }
        if s.hits.is_empty() {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetWindowRect(s.hwnd, &mut rc);
            }
            test_log(&format!("main painted {}x{} hits={} at {},{}", s.size.0 as i32, s.size.1 as i32, p.hits.len(), rc.left, rc.top));
        }
        s.hits = p.hits;
        s.ibeam = p.ibeam;
        self.app.maximized = unsafe { IsZoomed(s.hwnd).as_bool() };
        self.place_ime();
    }

    fn paint_pop(&mut self, h: HWND) {
        let Some(idx) = self.pops.iter().position(|p| p.hwnd == h) else { return };
        let (pw, ph) = self.pops[idx].client_px();
        let dev = self.dev;
        let s = &mut self.pops[idx];
        s.size = (pw as f32 / s.scale, ph as f32 / s.scale);
        if s.swap.is_none() {
            s.swap = Swap::new(dev, &s.cv, s.hwnd, pw, ph, true).ok();
        } else if let Some(sw) = s.swap.as_mut()
            && sw.size != (pw, ph)
            && sw.resize(&s.cv, pw, ph).is_err()
        {
            s.swap = None;
            return;
        }
        let Some(sw) = s.swap.as_ref() else { return };
        if sw.bind(&s.cv).is_err() {
            return;
        }
        let i = Self::input_of(s);
        s.cv.begin();
        let (p, want) = match s.kind {
            Kind::Ask(card) => tray_view::ask(&mut self.app, &s.cv, &mut s.a, &i, card),
            Kind::Tray { t0 } => (tray_view::menu(&mut self.app, &s.cv, &mut s.a, &i, t0), 0.0),
            Kind::Note => (tray_view::note(&mut self.app, &s.cv, &mut s.a, &i), 0.0),
            Kind::Main => return,
        };
        let _ = s.cv.end();
        let _ = sw.present();
        Swap::unbind(&s.cv);
        if s.a.animating() {
            start_anim();
        }
        if s.hits.is_empty() {
            test_log(&format!("{:?} painted {}x{} hits={} want_h={}", s.kind, s.size.0 as i32, s.size.1 as i32, p.hits.len(), want as i32));
        }
        s.hits = p.hits;
        s.ibeam = p.ibeam;
        if matches!(s.kind, Kind::Ask(_))
            && want > 0.0
        {
            let cur = s.size.1 - MARGIN * 2.0;
            // grow the window at once (the card grows inside it), shrink only once the card has settled
            if want > cur + 0.5 || (want < cur - 0.5 && !s.a.animating()) {
                // posted, so the resize never runs inside this paint
                unsafe {
                    let _ = PostMessageW(Some(h), WM_APP_FRAME + 10, WPARAM(want as usize), LPARAM(0));
                }
            }
        }
    }

    /// Paint whatever moves; keep the frame clock running only while something does.
    fn frame(&mut self) -> Vec<Fx> {
        FRAMES.fetch_add(1, Ordering::Relaxed);
        let mut fx = self.drain_out();
        let mut animating = false;
        let mut wake = f64::INFINITY;
        // (a minimized window is not painted, so nothing in it can come to rest: it asks for no frames)
        if self.main.shown && !unsafe { IsIconic(self.main.hwnd).as_bool() } {
            self.paint_main();
            animating |= self.main.a.animating();
            if let Some(w) = self.main.a.wake() {
                wake = wake.min(w);
            }
        }
        let hs: Vec<HWND> = self.pops.iter().map(|p| p.hwnd).collect();
        for h in hs {
            self.paint_pop(h);
            if let Some(p) = self.pops.iter().find(|p| p.hwnd == h) {
                animating |= p.a.animating();
                if let Some(w) = p.a.wake() {
                    wake = wake.min(w);
                }
            }
        }
        BEHIND.store(!self.main.active && !self.main.tracking && self.pops.is_empty(), Ordering::Relaxed);
        if animating {
            start_anim();
        } else {
            ANIM_ON.store(false, Ordering::SeqCst);
            if wake.is_finite() {
                let ms = ((wake - anim::now()) * 1000.0).clamp(5.0, 60_000.0) as u32;
                unsafe {
                    let _ = SetTimer(Some(self.main.hwnd), T_WAKE, ms, None);
                }
            }
        }
        // what the app asked for while painting (its tick closes withdrawn Add windows, ...)
        fx.extend(self.drain_out());
        fx
    }

    fn place_ime(&self) {
        // the IME window opens next to the omnibox / focused field
        let Some(f) = self.app.focus else { return };
        let Some(r) = self.app.anchors.get(&(Win::Main, Hit::Field(f))).copied() else { return };
        unsafe {
            let himc = ImmGetContext(self.main.hwnd);
            if !himc.is_invalid() {
                let s = self.main.scale;
                let cf = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: POINT { x: ((r.x + 10.0) * s) as i32, y: (r.b() * s) as i32 }, rcArea: RECT::default() };
                let _ = ImmSetCompositionWindow(himc, &cf);
                let _ = ImmReleaseContext(self.main.hwnd, himc);
            }
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // mail from the engine side

    fn on_mail(&mut self) -> Vec<Fx> {
        MAIL_PENDING.store(false, Ordering::SeqCst);
        let mut fx = vec![];
        let mut refresh = false;
        for l in self.mail.take() {
            match l {
                Letter::Probe(tag, r) => self.app.on_probe(tag, r),
                Letter::ProxyTest(tag, r) => {
                    if self.app.proxy_test.as_ref().is_some_and(|p| p.0 == tag) {
                        self.app.proxy_test = Some((tag, Some(r)));
                    }
                }
                Letter::Update(s) => self.app.on_update(s),
                Letter::Moved(r) => {
                    refresh = true;
                    if let Err(e) = r {
                        self.app.error(&e);
                    }
                }
                Letter::Show => fx.push(Fx::ShowMain),
                Letter::Quit => fx.push(Fx::Quit),
                Letter::Ask(ask, tx) => {
                    if let Some(f) = self.on_ask(ask, tx) {
                        fx.push(f);
                    }
                }
                Letter::Event(e) => {
                    refresh = true;
                    self.on_event(e, &mut fx);
                }
            }
        }
        if refresh {
            self.app.refresh();
            self.sync_tray();
        }
        fx
    }

    fn on_ask(&mut self, ask: rdm_control::Ask, tx: tokio::sync::oneshot::Sender<Answer>) -> Option<Fx> {
        let Some(first) = ask.items.first().cloned() else {
            let _ = tx.send(Answer::Browser);
            return None;
        };
        let browser = matches!(ask.source, rdm_ipc::Source::Download | rdm_ipc::Source::Link | rdm_ipc::Source::Media);
        if browser {
            self.app.note_browser();
        }
        let mut first_probe = ask.probe.clone();
        let links = ask
            .items
            .iter()
            .map(|i| (rdm_control::request_of_with_settings(i, &self.app.settings), first_probe.take().or_else(|| rdm_control::known_without_asking(i, &self.app.settings))))
            .collect();
        let mut card = self.app.new_card(links);
        card.from_browser = browser;
        card.caught = matches!(ask.source, rdm_ipc::Source::Download);
        card.queue = rdm_core::DEFAULT_QUEUE;
        card.source = rdm_core::Source {
            kind: if browser {
                rdm_core::SourceKind::Browser
            } else if ask.by.is_some() {
                rdm_core::SourceKind::Agent
            } else {
                rdm_core::SourceKind::Cli
            },
            by: ask.by.clone(),
        };
        let name = FieldId::CardName(card.id);
        if let Some(n) = first.file_name.as_deref().filter(|n| !n.is_empty()) {
            self.app.fields.set(name, n);
            card.named = true;
        }
        if let Probe::Ok(p) = card.links[0].probe.clone() {
            if !card.named {
                self.app.fields.set(name, &p.file_name);
            }
            if card.links.len() == 1 {
                card.dups = self.app.be.find_duplicates(&card.links[0].url, Some(&p.file_name));
            }
        }
        if let Some(d) = ask.options.folder.as_ref() {
            card.dir = Some(PathBuf::from(d));
        }
        // headless tests: answer at once, no window (offscreen tests: the window opens and answers itself)
        if let Some(ans) = self.test_answer.clone().filter(|_| !offscreen()) {
            let id = card.id;
            self.app.asks.push(card);
            let start = if ans == "later" { rdm_core::StartMode::Later } else { rdm_core::StartMode::Now };
            let reqs = if ans == "decline" { Answer::Browser } else { Answer::Take(self.app.requests(id, start).unwrap_or_default()) };
            self.app.asks.retain(|c| c.id != id);
            let _ = tx.send(reqs);
            return None;
        }
        let id = card.id;
        self.app.asks.push(card);
        self.senders.insert(id, tx);
        Some(Fx::OpenAsk(id))
    }

    fn on_event(&mut self, e: Event, fx: &mut Vec<Fx>) {
        let tr = self.app.t();
        match e {
            Event::Completed(id) => {
                self.tick_t = anim::now();
                self.move_icon();
                if let Some(i) = self.app.info(id).cloned().or_else(|| self.app.be.list().into_iter().find(|x| x.id == id))
                    && self.app.prefs.notify_finished
                {
                    self.finished_batch.push((model::display_name(&i), i.path.clone()));
                    if self.batch_t == 0.0 {
                        self.batch_t = anim::now();
                        // finishes within a few seconds merge into one notification
                        unsafe {
                            let _ = SetTimer(Some(self.main.hwnd), T_BATCH, 2500, None);
                        }
                    }
                }
            }
            Event::Failed(id, _) => {
                let info = self.app.be.list().into_iter().find(|x| x.id == id);
                if let Some(i) = info
                    && i.retry.is_none()
                    && self.app.prefs.notify_failed
                {
                    let reason = model::fail_reason(i.error_kind, tr);
                    self.notify(&model::display_name(&i), reason, None);
                }
            }
            Event::Added(id) => {
                // taken without a question: a note tells it, unless RDM is what he looks at
                if let Some(i) = self.app.be.list().into_iter().find(|x| x.id == id)
                    && i.source.kind == rdm_core::SourceKind::Browser
                    && anim::now() - self.asked_t > 2.0
                {
                    self.app.note_browser();
                    let seen = self.main.shown && unsafe { GetForegroundWindow() } == self.main.hwnd;
                    if self.app.prefs.notify_caught && !seen {
                        self.app.tell_caught(id);
                        fx.push(Fx::OpenNote);
                    }
                }
            }
            Event::QueueFinished { queue, finished, failed, action } => {
                if self.app.prefs.notify_later {
                    let body = format!("{} {}{}{} {}", fmt::int(finished as i64, self.app.lang), tr.finished_n, fmt::sep(self.app.lang), fmt::int(failed as i64, self.app.lang), tr.failed_n);
                    let head = format!("{}: {}", tr.later_summary, self.app.queue_label(queue));
                    self.notify(&head, &body, None);
                }
                self.power(action, fx);
            }
            _ => {}
        }
    }

    /// The Later list's end action. Tests set RDM_TEST_POWER_LOG: the action is written there, never done.
    fn power(&mut self, action: LaterEndAction, fx: &mut Vec<Fx>) {
        if action == LaterEndAction::Nothing {
            return;
        }
        if let Some(p) = &self.power_log {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{action:?}");
            }
            return;
        }
        // An RDM with its own pipe or data folder is a test run: it never touches the power of the real PC.
        if action != LaterEndAction::Exit && (std::env::var_os("RDM_PIPE").is_some() || std::env::var_os("RDM_DATA").is_some()) {
            return;
        }
        let r = match action {
            LaterEndAction::Sleep => rdm_core::sleep_now(),
            LaterEndAction::Shutdown => rdm_core::power_off(),
            LaterEndAction::Exit => {
                fx.push(Fx::Quit);
                Ok(())
            }
            LaterEndAction::Nothing => Ok(()),
        };
        if let Err(e) = r {
            self.app.error(&e.to_string());
        }
    }

    fn flush_finished(&mut self) {
        self.batch_t = 0.0;
        let batch = std::mem::take(&mut self.finished_batch);
        match batch.len() {
            0 => {}
            1 => {
                let (n, p) = batch[0].clone();
                let t = self.app.t();
                self.notify(t.done, &n, p);
            }
            k => {
                let t = self.app.t();
                let title = format!("{} {}", fmt::int(k as i64, self.app.lang), t.finished_n);
                let body = batch.iter().take(3).map(|b| b.0.clone()).collect::<Vec<_>>().join(", ");
                let dir = batch[0].1.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());
                self.notify(&title, &body, dir);
            }
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // the tray icon, notifications and taskbar progress

    fn nid(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.main.hwnd,
            uID: 1,
            uCallbackMessage: WM_APP_TRAY,
            ..Default::default()
        }
    }

    fn remove_tray(&mut self) {
        if self.tray_added {
            let nid = self.nid();
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.tray_added = false;
        }
    }

    fn tray_px(&self) -> i32 {
        unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(self.main.hwnd)).max(16) }
    }

    /// The next picture of the tray icon. Its clock runs only while something downloads or a tick stands;
    /// after that the app's own icon is back.
    fn move_icon(&mut self) {
        if self.no_tray || !self.tray_added {
            return;
        }
        let now = anim::now();
        let (n, _, done, _) = model::totals(&self.app.infos);
        if self.tick_t > 0.0 && now - self.tick_t >= crate::trayicon::TICK {
            self.tick_t = 0.0;
            // the light begins at the top after a tick
            self.load_t = 0.0;
        }
        let still = anim::reduced();
        if n == 0 && self.tick_t == 0.0 {
            self.load_t = 0.0;
            self.frames = None;
            self.frame_last = vec![];
            if let Some(old) = self.frame_icon.take() {
                let mut nid = self.nid();
                nid.uFlags = NIF_ICON;
                nid.hIcon = self.tray_hicon.unwrap_or_default();
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                    let _ = DestroyIcon(old);
                }
            }
            unsafe {
                let _ = KillTimer(Some(self.main.hwnd), T_ICON);
            }
            return;
        }
        if self.load_t == 0.0 {
            self.load_t = now;
        }
        if self.frames.is_none() {
            self.frames = Some(crate::trayicon::Frames::new(self.tray_px()));
        }
        let Some(f) = &self.frames else { return };
        let px = if self.tick_t > 0.0 {
            f.finished(if still { 1.0 } else { now - self.tick_t })
        } else {
            f.loading(done, (!still).then_some(now - self.load_t))
        };
        unsafe {
            let _ = SetTimer(Some(self.main.hwnd), T_ICON, if self.tick_t > 0.0 { 50 } else if still { 500 } else { 80 }, None);
        }
        // the same picture again is not sent to Explorer
        if px == self.frame_last {
            return;
        }
        let Some(icon) = f.icon(&px) else { return };
        let mut nid = self.nid();
        nid.uFlags = NIF_ICON;
        nid.hIcon = icon;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            if let Some(old) = self.frame_icon.replace(icon) {
                let _ = DestroyIcon(old);
            }
        }
        self.frame_last = px;
    }

    /// The tooltip and the taskbar button follow the downloads. Each call goes to Explorer, so only changes are sent.
    fn sync_tray(&mut self) {
        let (n, speed, progress, eta) = model::totals(&self.app.infos);
        let failed = self.app.infos.iter().any(|i| i.status == Status::Failed && i.retry.is_none());
        let paused = n == 0 && self.app.infos.iter().any(|i| i.status == Status::Paused);
        let state = if failed { 3 } else if n > 0 { 1 } else if paused { 2 } else { 0 };
        // taskbar button: green while downloading, yellow when all paused, red after a failure
        let done = progress.filter(|_| state == 1).map_or(-1, |p| (p * 200.0) as i32);
        let key = (if state == 3 && n == 0 { 0 } else { state }, done);
        if let Some(tb) = self.taskbar.as_ref().filter(|_| key != self.taskbar_key) {
            unsafe {
                let h = self.main.hwnd;
                let flag = match key {
                    (1, -1) => TBPF_INDETERMINATE,
                    (1, _) => TBPF_NORMAL,
                    (2, _) => TBPF_PAUSED,
                    (3, _) => TBPF_ERROR,
                    _ => TBPF_NOPROGRESS,
                };
                if key.0 != self.taskbar_key.0 || (key.1 < 0) != (self.taskbar_key.1 < 0) {
                    let _ = tb.SetProgressState(h, flag);
                }
                if done >= 0 || state == 2 {
                    let _ = tb.SetProgressValue(h, if done >= 0 { done as u64 } else { 200 }, 200);
                }
            }
            self.taskbar_key = key;
        }
        if self.no_tray {
            return;
        }
        if n > 0 && self.load_t == 0.0 {
            self.move_icon();
        }
        let t = self.app.t();
        let tip = if n > 0 {
            let mut s = format!("{} {}{}{}", fmt::int(n as i64, self.app.lang), t.downloading_n, fmt::sep(self.app.lang), fmt::speed(speed, self.app.lang));
            if let Some(e) = eta {
                s.push_str(fmt::sep(self.app.lang));
                s.push_str(&fmt::eta(e, self.app.lang));
            }
            s
        } else {
            "RDM".to_string()
        };
        // the speed is new every second, not with every step of a download
        let now = anim::now();
        let same_kind = (tip == "RDM") == (self.tip == "RDM");
        if self.tray_added && (tip == self.tip || (same_kind && now - self.tip_t < 1.0)) {
            return;
        }
        let mut nid = self.nid();
        let wtip: Vec<u16> = tip.encode_utf16().take(127).collect();
        nid.szTip[..wtip.len()].copy_from_slice(&wtip);
        nid.uFlags = NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        (self.tip, self.tip_t) = (tip, now);
        unsafe {
            if self.tray_added {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                return;
            }
            // always the app's own icon
            let size = self.tray_px();
            if self.tray_hicon.is_none() {
                self.tray_hicon = crate::trayicon::app_icon(size);
            }
            if let Some(i) = self.tray_hicon {
                nid.hIcon = i;
                nid.uFlags |= NIF_ICON;
            }
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.tray_added = true;
                nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
            }
        }
    }

    /// A Windows notification through the tray icon (it never takes the focus). `target`: opened on a click.
    fn notify(&mut self, title: &str, body: &str, target: Option<PathBuf>) {
        if self.no_tray || !self.tray_added {
            return;
        }
        self.notify_target = target;
        let mut nid = self.nid();
        nid.uFlags = NIF_INFO;
        let wt: Vec<u16> = title.encode_utf16().take(63).collect();
        let wb: Vec<u16> = body.encode_utf16().take(255).collect();
        nid.szInfoTitle[..wt.len()].copy_from_slice(&wt);
        nid.szInfo[..wb.len()].copy_from_slice(&wb);
        nid.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        if let Some(i) = self.tray_hicon {
            nid.hBalloonIcon = i;
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // what the app asked for

    fn drain_out(&mut self) -> Vec<Fx> {
        let mut fx = vec![];
        // Add windows that answered
        for (card, answer) in std::mem::take(&mut self.app.ask_answers) {
            if let Some(pos) = self.app.ask_local.iter().position(|x| *x == card) {
                self.app.ask_local.remove(pos);
                for r in if let Answer::Take(v) = answer { v } else { vec![] } {
                    if let Err(e) = self.app.be.add(r) {
                        self.app.error(&e);
                    }
                }
                self.app.refresh();
            } else if let Some(tx) = self.senders.remove(&card) {
                self.asked_t = anim::now();
                let _ = tx.send(answer);
            }
        }
        // a sender that gave up: the form says so, then closes
        for card in self.app.asks.iter_mut() {
            if card.withdrawn.is_none() && self.senders.get(&card.id).is_some_and(|tx| tx.is_closed()) {
                card.withdrawn = Some(anim::now());
                self.senders.remove(&card.id);
                start_anim();
            }
        }
        for o in std::mem::take(&mut self.app.out) {
            match o {
                Out::Minimize => fx.push(Fx::Minimize),
                Out::MaxToggle => fx.push(Fx::MaxToggle),
                Out::Close => {
                    if self.app.prefs.keep_in_tray && !self.no_tray {
                        if !self.app.prefs.tray_noted {
                            self.app.prefs.tray_noted = true;
                            self.app.save_prefs();
                            let t = self.app.t();
                            self.notify("RDM", t.tray_note, None);
                        }
                        fx.push(Fx::HideMain);
                    } else {
                        fx.push(Fx::Quit);
                    }
                }
                Out::Quit => fx.push(Fx::Quit),
                Out::Show => {
                    fx.push(Fx::CloseTray);
                    fx.push(Fx::ShowMain);
                }
                Out::Restyle => {
                    set_dark_frame(self.main.hwnd, &self.app.theme);
                    self.sync_tray();
                    start_anim();
                }
                Out::OpenAsk(card) => fx.push(Fx::OpenAsk(card)),
                Out::PickFolder(f) => fx.push(Fx::Pick(f)),
                Out::CloseTray => fx.push(Fx::CloseTray),
                Out::CloseNote => fx.push(Fx::CloseNote),
                Out::CloseAsk(card) => {
                    if let Some(tx) = self.senders.remove(&card) {
                        let _ = tx.send(Answer::Browser);
                    }
                    self.app.asks.retain(|a| a.id != card);
                    self.app.ask_local.retain(|x| *x != card);
                    self.app.anchors.retain(|(w, _), _| *w != Win::Ask(card));
                    if self.app.popup.as_ref().is_some_and(|p| p.win == Win::Ask(card)) {
                        self.app.popup = None;
                    }
                    fx.push(Fx::CloseAsk(card));
                }
            }
        }
        fx
    }

    /// A question about links the user picked closes when they click elsewhere or press Esc, even when Windows left the
    /// keyboard with the browser. A download the browser has stopped waits for a real answer.
    fn look_outside(&mut self) -> Vec<Fx> {
        let light: Vec<u64> = self.app.asks.iter().filter(|c| !c.caught && c.leave.is_none()).map(|c| c.id).collect();
        // pressed now, or since the last look
        let pressed = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } as u16 & 0x8001 != 0;
        let (click, esc) = (pressed(VK_LBUTTON) | pressed(VK_RBUTTON), pressed(VK_ESCAPE));
        if light.is_empty() {
            unsafe {
                let _ = KillTimer(Some(self.main.hwnd), T_OUTSIDE);
            }
            return vec![];
        }
        if self.picking || !(click || esc) {
            return vec![];
        }
        let ours = |h: HWND| unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            pid == std::process::id()
        };
        let outside = unsafe {
            if click {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt).is_ok() && !ours(WindowFromPoint(pt))
            } else {
                // (with the keyboard here, the window has seen the key itself)
                !ours(GetForegroundWindow())
            }
        };
        if !outside {
            return vec![];
        }
        for id in light {
            self.app.cancel_ask(id);
        }
        start_anim();
        self.drain_out()
    }

    // ---------------------------------------------------------------------------------------------------------
    // input

    fn win_of(&self, h: HWND) -> Win {
        if h == self.main.hwnd {
            return Win::Main;
        }
        match self.pops.iter().find(|p| p.hwnd == h).map(|p| p.kind) {
            Some(Kind::Ask(c)) => Win::Ask(c),
            Some(Kind::Tray { .. }) => Win::TrayMenu,
            Some(Kind::Note) => Win::Note,
            _ => Win::Main,
        }
    }

    fn mouse_move(&mut self, h: HWND, x: f32, y: f32, left_down: bool) {
        let Some(s) = self.surf(h) else { return };
        s.mouse = (x, y);
        let hv = hit_at(&s.hits, x, y);
        if !s.tracking {
            let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            s.tracking = true;
        }
        if hv != s.hover {
            s.hover = hv;
            s.hover_t = anim::now();
            start_anim();
        }
        let field = s.drag_field;
        if left_down && (field || self.app.drag.is_some()) {
            input::drag(&mut self.app, x, y);
        }
        // tooltips, the scroll bar and edges follow the pointer
        start_anim();
    }

    fn mouse_down(&mut self, h: HWND, x: f32, y: f32, dbl: bool) {
        let win = self.win_of(h);
        let Some(s) = self.surf(h) else { return };
        let hit = hit_at(&s.hits, x, y);
        s.pressed = hit;
        s.kb_focus = match hit {
            Some(Hit::Clock(_)) => hit,
            _ => None,
        };
        s.drag_field = matches!(hit, Some(Hit::Field(_)));
        unsafe {
            SetCapture(h);
        }
        input::press(&mut self.app, hit, x, y, mods(), dbl);
        if dbl && let Some(hh) = hit {
            input::double_click(&mut self.app, hh);
        }
        let _ = win;
        start_anim();
    }

    fn mouse_up(&mut self, h: HWND, x: f32, y: f32) -> Vec<Fx> {
        let win = self.win_of(h);
        let Some(s) = self.surf(h) else { return vec![] };
        let pressed = s.pressed.take();
        let field = std::mem::take(&mut s.drag_field);
        let hit = hit_at(&s.hits, x, y);
        unsafe {
            let _ = ReleaseCapture();
        }
        let dragged = input::release(&mut self.app);
        if field || dragged {
            start_anim();
            return self.drain_out();
        }
        let mut fx = vec![];
        if let (Some(p), Some(hh)) = (pressed, hit)
            && p == hh
        {
            input::click(&mut self.app, hh, mods(), win);
        } else if win == Win::TrayMenu && hit.is_none() {
            fx.push(Fx::CloseTray);
        }
        start_anim();
        fx.extend(self.drain_out());
        fx
    }

    fn right_up(&mut self, h: HWND, x: f32, y: f32) {
        let win = self.win_of(h);
        let Some(s) = self.surf(h) else { return };
        if let Some(hit) = hit_at(&s.hits, x, y) {
            input::right_click(&mut self.app, hit, x, y, win);
            start_anim();
        }
    }

    fn wheel(&mut self, h: HWND, delta: f32) {
        let Some(s) = self.surf(h) else { return };
        let hit = hit_at(&s.hits, s.mouse.0, s.mouse.1);
        input::wheel(&mut self.app, hit, delta);
        start_anim();
    }

    fn key_down(&mut self, h: HWND, vk: u16) -> (bool, Vec<Fx>) {
        let m = mods();
        let win = self.win_of(h);
        // Tab moves the keyboard focus through the controls of the window
        if vk == VK_TAB.0 && !m.ctrl && !m.alt {
            self.tab(h, m.shift);
            return (true, vec![]);
        }
        // Enter / Space on a focused control presses it
        if let Some(f) = self.surf(h).and_then(|s| s.kb_focus) {
            if let Hit::Clock(n) = f
                && input::clock_key(&mut self.app, n, vk)
            {
                start_anim();
                return (true, vec![]);
            }
            if (vk == VK_RETURN.0 || vk == VK_SPACE.0) && !matches!(f, Hit::Field(_) | Hit::Clock(_)) && !self.app.popup_open() {
                input::click(&mut self.app, f, m, win);
                start_anim();
                return (true, self.drain_out());
            }
        }
        let used = match win {
            Win::Main | Win::Ask(_) => input::key(&mut self.app, vk, m, win),
            Win::Note => false,
            Win::TrayMenu => {
                if vk == VK_ESCAPE.0 {
                    return (true, vec![Fx::CloseTray]);
                }
                false
            }
        };
        if used {
            if let Some(s) = self.surf(h) {
                s.kb_focus = None;
            }
            start_anim();
        }
        (used, self.drain_out())
    }

    fn tab(&mut self, h: HWND, back: bool) {
        let focus_field = self.app.focus.map(Hit::Field);
        let Some(s) = self.surf(h) else { return };
        let mut seen = std::collections::HashSet::new();
        let list: Vec<Hit> = s.hits.iter().map(|(_, h)| *h).filter(|h| h.focusable() && seen.insert(*h)).collect();
        if list.is_empty() {
            return;
        }
        let cur = s.kb_focus.or(focus_field);
        let pos = cur.and_then(|c| list.iter().position(|x| *x == c));
        let n = list.len();
        let next = match (pos, back) {
            (Some(p), false) => (p + 1) % n,
            (Some(p), true) => (p + n - 1) % n,
            (None, false) => 0,
            (None, true) => n - 1,
        };
        let h2 = list[next];
        s.kb_focus = Some(h2);
        if let Hit::Field(f) = h2 {
            self.app.focus_field(f);
            if let Some(st) = self.app.fields.map.get_mut(&f) {
                st.f.select_all();
            }
        } else {
            self.app.blur();
        }
        start_anim();
    }
}

// -------------------------------------------------------------------------------------------------------------
// the window procedure

fn hit_test_main(sh: &Shell, h: HWND, sx: i32, sy: i32) -> u32 {
    let s = &sh.main;
    let mut pt = POINT { x: sx, y: sy };
    unsafe {
        let _ = ScreenToClient(h, &mut pt);
    }
    let (x, y) = (pt.x as f32 / s.scale, pt.y as f32 / s.scale);
    let maxed = unsafe { IsZoomed(h).as_bool() };
    let b = 6.0;
    if !maxed {
        let (l, r, t, bt) = (x < b, x > s.size.0 - b, y < b, y > s.size.1 - b);
        let code = match (l, r, t, bt) {
            (true, _, true, _) => HTTOPLEFT,
            (_, true, true, _) => HTTOPRIGHT,
            (true, _, _, true) => HTBOTTOMLEFT,
            (_, true, _, true) => HTBOTTOMRIGHT,
            (true, ..) => HTLEFT,
            (_, true, ..) => HTRIGHT,
            (_, _, true, _) => HTTOP,
            (.., true) => HTBOTTOM,
            _ => 0,
        };
        if code != 0 {
            return code;
        }
    }
    if y < TITLE_H {
        return match hit_at(&s.hits, x, y) {
            Some(Hit::WinMax) => HTMAXBUTTON,
            Some(Hit::Caption) if !sh.app.popup_open() => HTCAPTION,
            _ => HTCLIENT,
        };
    }
    HTCLIENT
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let is_main = h.0 as isize == MAIN_HWND.load(Ordering::SeqCst);
        match msg {
            WM_NCCALCSIZE if wp.0 != 0 => {
                if is_main && IsZoomed(h).as_bool() {
                    let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                    let dpi = GetDpiForWindow(h);
                    let f = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                    let fy = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                    p.rgrc[0].left += f;
                    p.rgrc[0].right -= f;
                    p.rgrc[0].top += fy;
                    p.rgrc[0].bottom -= fy;
                }
                return LRESULT(0);
            }
            WM_NCHITTEST => {
                let (sx, sy) = lparam_xy(lp);
                if is_main {
                    if let Some(code) = with_shell(|sh| hit_test_main(sh, h, sx, sy)) {
                        return LRESULT(code as isize);
                    }
                } else if let Some(code) = with_shell(|sh| {
                    let s = sh.pops.iter().find(|p| p.hwnd == h)?;
                    let mut pt = POINT { x: sx, y: sy };
                    let _ = ScreenToClient(h, &mut pt);
                    let (x, y) = (pt.x as f32 / s.scale, pt.y as f32 / s.scale);
                    Some(if hit_at(&s.hits, x, y) == Some(Hit::Caption) { HTCAPTION } else { HTCLIENT })
                })
                .flatten()
                {
                    return LRESULT(code as isize);
                }
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_NCMOUSEMOVE if is_main => {
                with_shell(|sh| {
                    let hv = if wp.0 as u32 == HTMAXBUTTON { Some(Hit::WinMax) } else { None };
                    if sh.main.hover != hv {
                        sh.main.hover = hv;
                        let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: h, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut tme);
                        start_anim();
                    }
                });
                return DefWindowProcW(h, msg, wp, lp);
            }
            0x02A2 /* WM_NCMOUSELEAVE */ if is_main => {
                with_shell(|sh| {
                    if sh.main.hover == Some(Hit::WinMax) {
                        sh.main.hover = None;
                        start_anim();
                    }
                });
                return LRESULT(0);
            }
            WM_NCLBUTTONDOWN if is_main && wp.0 as u32 == HTMAXBUTTON => {
                with_shell(|sh| {
                    sh.main.pressed = Some(Hit::WinMax);
                    start_anim();
                });
                return LRESULT(0);
            }
            WM_NCLBUTTONUP if is_main && wp.0 as u32 == HTMAXBUTTON => {
                let was = with_shell(|sh| sh.main.pressed.take()).flatten();
                if was == Some(Hit::WinMax) {
                    run_fx(vec![Fx::MaxToggle]);
                }
                return LRESULT(0);
            }
            WM_NCLBUTTONDOWN if is_main => {
                with_shell(|sh| {
                    sh.app.close_popup();
                    sh.app.blur();
                    start_anim();
                });
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_NCRBUTTONUP if is_main => return LRESULT(0),
            WM_GETMINMAXINFO if is_main => {
                let mi = &mut *(lp.0 as *mut MINMAXINFO);
                let s = GetDpiForWindow(h).max(96) as f32 / 96.0;
                mi.ptMinTrackSize = POINT { x: (640.0 * s) as i32, y: (440.0 * s) as i32 };
                return LRESULT(0);
            }
            WM_SIZE if is_main => {
                with_shell(|sh| {
                    if wp.0 as u32 != SIZE_MINIMIZED {
                        sh.paint_main();
                    }
                });
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(h, &mut ps);
                let _ = EndPaint(h, &ps);
                with_shell(|sh| {
                    if is_main {
                        sh.paint_main();
                    } else {
                        sh.paint_pop(h);
                    }
                });
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                let dpi = (wp.0 & 0xFFFF) as u32;
                with_shell(|sh| {
                    if let Some(s) = sh.surf(h) {
                        s.scale = dpi as f32 / 96.0;
                        s.cv.set_scale(s.scale);
                        s.swap = None;
                    }
                });
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                return LRESULT(0);
            }
            WM_ACTIVATE => {
                let active = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
                let close_tray = with_shell(|sh| {
                    if let Some(s) = sh.surf(h) {
                        s.active = active;
                    }
                    if active && is_main && sh.main.shown {
                        sh.app.look_at_clipboard();
                        sh.app.be.check_files();
                    }
                    start_anim();
                    !active && sh.pops.iter().any(|p| p.hwnd == h && matches!(p.kind, Kind::Tray { .. }))
                })
                .unwrap_or(false);
                if close_tray {
                    run_fx(vec![Fx::CloseTray]);
                }
                return LRESULT(0);
            }
            WM_SETCURSOR => {
                if (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                    let ibeam = with_shell(|sh| {
                        let s = sh.surf(h)?;
                        let (x, y) = s.mouse;
                        let over = matches!(s.hover, Some(Hit::Field(_)));
                        Some((over && s.ibeam.iter().any(|r| r.has(x, y))) || s.drag_field)
                    })
                    .flatten()
                    .unwrap_or(false);
                    let c = LoadCursorW(None, if ibeam { IDC_IBEAM } else { IDC_ARROW }).ok();
                    SetCursor(c);
                    return LRESULT(1);
                }
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                with_shell(|sh| {
                    let s = sh.surf(h).map(|s| s.scale).unwrap_or(1.0);
                    sh.mouse_move(h, x as f32 / s, y as f32 / s, wp.0 & 1 != 0);
                });
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                with_shell(|sh| {
                    if let Some(s) = sh.surf(h) {
                        s.tracking = false;
                        s.hover = None;
                        s.mouse = (-1.0, -1.0);
                    }
                    start_anim();
                });
                return LRESULT(0);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = lparam_xy(lp);
                with_shell(|sh| {
                    let s = sh.surf(h).map(|s| s.scale).unwrap_or(1.0);
                    sh.mouse_down(h, x as f32 / s, y as f32 / s, msg == WM_LBUTTONDBLCLK);
                });
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                let fx = with_shell(|sh| {
                    let s = sh.surf(h).map(|s| s.scale).unwrap_or(1.0);
                    sh.mouse_up(h, x as f32 / s, y as f32 / s)
                })
                .unwrap_or_default();
                run_fx(fx);
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                with_shell(|sh| {
                    let s = sh.surf(h).map(|s| s.scale).unwrap_or(1.0);
                    sh.right_up(h, x as f32 / s, y as f32 / s);
                });
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let d = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                with_shell(|sh| sh.wheel(h, d * 64.0));
                return LRESULT(0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wp.0 as u16;
                let r = with_shell(|sh| sh.key_down(h, vk));
                if let Some((used, fx)) = r {
                    run_fx(fx);
                    if used {
                        return LRESULT(0);
                    }
                }
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_CHAR => {
                let c = char::from_u32(wp.0 as u32);
                let used = with_shell(|sh| {
                    let kb = sh.surf(h).and_then(|s| s.kb_focus);
                    let r = c.is_some_and(|c| input::char_in(&mut sh.app, c, kb));
                    if r {
                        start_anim();
                    }
                    r
                })
                .unwrap_or(false);
                return if used { LRESULT(0) } else { DefWindowProcW(h, msg, wp, lp) };
            }
            WM_IME_STARTCOMPOSITION => {
                with_shell(|sh| sh.place_ime());
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_TIMER => {
                match wp.0 {
                    T_WAKE => {
                        let _ = KillTimer(Some(h), T_WAKE);
                        let fx = with_shell(|sh| sh.frame())
                        .unwrap_or_default();
                        run_fx(fx);
                    }
                    T_ICON => {
                        with_shell(|sh| sh.move_icon());
                    }
                    T_TRAY => {
                        // tests: frames painted per second, while any are
                        static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                        let n = FRAMES.load(Ordering::Relaxed);
                        let was = SEEN.swap(n, Ordering::Relaxed);
                        if n != was {
                            let why = with_shell(|sh| sh.main.a.animating_keys()).unwrap_or_default();
                            test_log(&format!("frames {} {} (posts {}, anim_on {}, pending {}, clock_err {})", n - was, why, POSTS.load(Ordering::Relaxed), ANIM_ON.load(Ordering::Relaxed), FRAME_PENDING.load(Ordering::Relaxed), CLOCK_ERR.load(Ordering::Relaxed)));
                        }
                        let fx = with_shell(|sh| {
                            let busy = sh.app.infos.iter().any(|i| i.status == Status::Running);
                            if busy {
                                // a window that was shown again has a new taskbar button
                                sh.taskbar_key = (255, -2);
                                sh.sync_tray();
                            }
                            if !sh.senders.is_empty() && sh.senders.values().any(|tx| tx.is_closed()) {
                                sh.drain_out()
                            } else {
                                vec![]
                            }
                        })
                        .unwrap_or_default();
                        if !fx.is_empty() {
                            run_fx(fx);
                        }
                    }
                    T_TESTANSWER => {
                        let _ = KillTimer(Some(h), T_TESTANSWER);
                        let fx = with_shell(|sh| {
                            let ans = sh.test_answer.clone().unwrap_or_default();
                            let cards: Vec<u64> = sh.app.asks.iter().map(|a| a.id).collect();
                            for c in cards {
                                if ans == "decline" {
                                    sh.app.decline(c);
                                } else {
                                    sh.app.finish_card(c, if ans == "later" { rdm_core::StartMode::Later } else { rdm_core::StartMode::Now });
                                }
                            }
                            sh.drain_out()
                        })
                        .unwrap_or_default();
                        run_fx(fx);
                    }
                    T_OUTSIDE => {
                        let fx = with_shell(|sh| sh.look_outside()).unwrap_or_default();
                        run_fx(fx);
                    }
                    T_MAIL => {
                        let _ = KillTimer(Some(h), T_MAIL);
                        read_mail(h);
                    }
                    T_BATCH => {
                        let _ = KillTimer(Some(h), T_BATCH);
                        with_shell(|sh| sh.flush_finished());
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_APP_MAIL => {
                read_mail(h);
                return LRESULT(0);
            }
            WM_APP_FRAME => {
                FRAME_PENDING.store(false, Ordering::SeqCst);
                let fx = with_shell(|sh| sh.frame())
                .unwrap_or_default();
                run_fx(fx);
                return LRESULT(0);
            }
            m if m == WM_APP_FRAME + 10 => {
                let card = with_shell(|sh| sh.pops.iter().find(|p| p.hwnd == h).and_then(|p| if let Kind::Ask(c) = p.kind { Some(c) } else { None })).flatten();
                if let Some(c) = card {
                    run_fx(vec![Fx::ResizeAsk(c, wp.0 as f32)]);
                }
                return LRESULT(0);
            }
            WM_APP_TRAY => {
                let ev = (lp.0 & 0xFFFF) as u32;
                match ev {
                    NIN_SELECT | NIN_KEYSELECT => run_fx(vec![Fx::CloseTray, Fx::ShowMain]),
                    WM_CONTEXTMENU => run_fx(vec![Fx::OpenTray]),
                    NIN_BALLOONUSERCLICK => {
                        let t = with_shell(|sh| sh.notify_target.take()).flatten();
                        match t {
                            Some(p) => with_shell(|sh| sh.app.sys.show_in_folder(&p)).unwrap_or(()),
                            None => run_fx(vec![Fx::ShowMain]),
                        }
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_SETTINGCHANGE if is_main => {
                with_shell(|sh| {
                    anim::set_reduced(reduced_motion());
                    sh.app.restyle();
                    start_anim();
                });
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_CLOSE => {
                if is_main {
                    let fx = with_shell(|sh| {
                        if sh.quitting {
                            return vec![Fx::Quit];
                        }
                        sh.app.out.push(Out::Close);
                        sh.drain_out()
                    })
                    .unwrap_or_default();
                    run_fx(fx);
                } else {
                    let card = with_shell(|sh| sh.pops.iter().find(|p| p.hwnd == h).map(|p| p.kind)).flatten();
                    match card {
                        Some(Kind::Ask(c)) => {
                            let fx = with_shell(|sh| {
                                sh.app.cancel_ask(c);
                                sh.drain_out()
                            })
                            .unwrap_or_default();
                            run_fx(fx);
                        }
                        _ => run_fx(vec![Fx::CloseTray]),
                    }
                }
                return LRESULT(0);
            }
            WM_QUERYENDSESSION => return LRESULT(1),
            WM_DESTROY if is_main => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            m if m != 0 && is_main && with_shell(|sh| sh.taskbar_created == m).unwrap_or(false) => {
                with_shell(|sh| {
                    sh.tray_added = false;
                    sh.frame_last = vec![];
                    sh.taskbar_key = (255, -2);
                    sh.sync_tray();
                });
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

/// Reads what the engine has sent. Opening a file or a folder runs a message loop inside Windows while the shell is
/// held: the letters then wait a moment. Dropping this message would stop all news for good, because no other one is
/// posted before the mail is read.
fn read_mail(h: HWND) {
    let fx = with_shell(|sh| {
        let mut fx = sh.on_mail();
        fx.extend(sh.frame());
        fx
    });
    match fx {
        Some(fx) => run_fx(fx),
        None => unsafe {
            let _ = SetTimer(Some(h), T_MAIL, 30, None);
        },
    }
}

/// Dropped text from another app (a link dragged onto the window).
pub fn on_drop(text: Option<String>, hovering: bool) {
    with_shell(|sh| {
        sh.app.drop_on = hovering;
        if let Some(t) = text {
            sh.app.add_text(&t);
        }
        start_anim();
    });
}

/// Tells whether the drop target should accept (text that holds links).
pub fn drop_accepts(text: &str) -> bool {
    !model::parse_links(text).is_empty()
}


/// The frame wait without the compositor's clock (Windows 10). No window, nothing on the screen.
#[cfg(test)]
mod frame_clock_tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{FILETIME, HANDLE};

    /// Processor time this thread has used.
    fn cpu() -> Duration {
        use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        let (mut made, mut ended, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetThreadTimes(GetCurrentThread(), &mut made, &mut ended, &mut kernel, &mut user) }.unwrap();
        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        Duration::from_nanos((t(kernel) + t(user)) * 100)
    }

    unsafe extern "system" fn at_once(_: u32, _: *const HANDLE, _: u32) -> u32 {
        0
    }

    unsafe extern "system" fn broken(_: u32, _: *const HANDLE, _: u32) -> u32 {
        u32::MAX
    }

    #[test]
    fn a_missing_compositor_clock_waits_and_never_spins() {
        let mut clock = None; // as on Windows 10
        let (t0, c0) = (Instant::now(), cpu());
        for _ in 0..60 {
            wait_frame(&mut clock);
        }
        let (took, used) = (t0.elapsed(), cpu() - c0);
        println!("60 waits without the compositor clock: {took:?}, processor time {used:?}");
        assert!(took >= Duration::from_millis(180), "does not wait: {took:?}");
        assert!(took < Duration::from_secs(3), "waits too long: {took:?}");
        assert!(used < took / 2, "spins: {used:?} of {took:?}");
    }

    #[test]
    fn a_clock_that_answers_at_once_or_fails_does_not_spin() {
        let mut clock: Option<CompositorClock> = Some(at_once);
        let t0 = Instant::now();
        for _ in 0..10 {
            wait_frame(&mut clock);
        }
        assert!(t0.elapsed() >= Duration::from_millis(80) && clock.is_some());
        clock = Some(broken);
        wait_frame(&mut clock);
        assert!(clock.is_none(), "a failed clock is given up");
    }

    /// The lookup finds the function where Windows has it (this build PC: Windows 11).
    #[test]
    fn windows_11_has_the_compositor_clock() {
        let clock = compositor_clock().expect("DCompositionWaitForCompositorClock");
        assert_ne!(unsafe { clock(0, std::ptr::null(), 25) }, u32::MAX);
    }
}
