//! rdm-shots: draws every page and state of RDM offscreen (no window at all) into PNG files, plus contact sheets
//! of key animations. Usage: rdm-shots <out dir> [filter]

use std::path::{Path, PathBuf};

use rdm_app::anim::{self, Anims};
use rdm_app::app::{App, Popup, PopupState, Probe};
use rdm_app::fake::{self, FakeBackend, FakeState, FakeSys};
use rdm_app::fmt::Lang;
use rdm_app::frame::{self, Input};
use rdm_app::gfx::{Canvas, Dev, Offscreen, R, save_png};
use rdm_app::input::{self, Mods, Win};
use rdm_app::theme::Theme;
use rdm_app::ui::{FieldId, Hit, Page};
use rdm_core::{DownloadId, Status};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Main,
    Ask,
    Tray,
    TrayMenu,
}

struct Ctx<'a> {
    dev: &'a Dev,
    out: PathBuf,
    data: PathBuf,
    filter: String,
    made: Vec<String>,
}

fn make_app(data: &Path, list: Vec<rdm_core::DownloadInfo>, dark: bool, fa: bool) -> (App, FakeBackend, FakeSys) {
    let mut settings = fake::settings();
    settings.language = if fa { "fa".into() } else { "en".into() };
    settings.theme = if dark { rdm_core::Theme::Dark } else { rdm_core::Theme::Light };
    let be = FakeBackend(std::rc::Rc::new(std::cell::RefCell::new(FakeState { list, settings, ..Default::default() })));
    let sys = FakeSys { dark, bridge: [true, true], ..Default::default() };
    let _ = std::fs::create_dir_all(data);
    let _ = std::fs::remove_file(data.join("app.json"));
    let mut app = App::new(Box::new(be.clone()), Box::new(sys.clone()), data.to_path_buf());
    app.theme = Theme::new(dark, 0);
    app.lang = if fa { Lang::Fa } else { Lang::En };
    app.first_paint = -100.0;
    (app, be, sys)
}

struct Opts {
    w: f32,
    h: f32,
    scale: f32,
    hover: Option<Hit>,
    kind: Kind,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { w: 1040.0, h: 680.0, scale: 1.0, hover: None, kind: Kind::Main }
    }
}

fn paint(app: &mut App, cv: &Canvas, a: &mut Anims, o: &Opts) -> Vec<(R, Hit)> {
    paint_h(app, cv, a, o).0
}

/// Paints one frame; for a popup also the height its window takes (the real window is sized to it).
fn paint_h(app: &mut App, cv: &Canvas, a: &mut Anims, o: &Opts) -> (Vec<(R, Hit)>, Option<f32>) {
    let i = Input { size: (o.w, o.h), hover: o.hover, pressed: None, kb_focus: None, mouse: (o.w / 2.0, o.h / 2.0), active: true };
    cv.begin();
    let m = rdm_app::tray_view::MARGIN * 2.0;
    let r = match o.kind {
        Kind::Main => (frame::main(app, cv, a, &i).hits, None),
        Kind::Ask => {
            let id = app.asks.first().map(|x| x.0.id).unwrap_or(0);
            let (p, want) = frame::ask(app, cv, a, &i, id, 18.0);
            (p.hits, Some(want + 36.0))
        }
        Kind::Tray => (frame::tray(app, cv, a, &i, false, -100.0).hits, Some(rdm_app::tray_view::panel_h(app).min(560.0) + m)),
        Kind::TrayMenu => (frame::tray(app, cv, a, &i, true, -100.0).hits, Some(rdm_app::tray_view::menu_size(app).1 + m)),
    };
    cv.end();
    r
}

/// One picture: build the app, let `setup` change it (after a first paint, so popups find their anchors), save.
fn shot(c: &mut Ctx, name: &str, list: Vec<rdm_core::DownloadInfo>, dark: bool, fa: bool, o: Opts, setup: impl Fn(&mut App, &FakeBackend, &FakeSys)) {
    if !c.filter.is_empty() && !name.contains(&c.filter) {
        return;
    }
    let (mut app, be, sys) = make_app(&c.data, list, dark, fa);
    let mut cv = Canvas::new(c.dev).expect("canvas");
    cv.set_scale(o.scale);
    let (pw, ph) = ((o.w * o.scale).round() as u32, (o.h * o.scale).round() as u32);
    let off = Offscreen::new(&cv, pw, ph).expect("offscreen");
    let mut a = Anims::default();
    a.instant = true;
    anim::fix_time(Some(5000.0));
    paint(&mut app, &cv, &mut a, &o);
    setup(&mut app, &be, &sys);
    app.refresh();
    let mut win_h = None;
    for _ in 0..3 {
        win_h = paint_h(&mut app, &cv, &mut a, &o).1;
    }
    // a popup window is sized to what it shows (as the real one): paint again at that height
    let (off, o, ph) = match win_h {
        Some(h) if (h - o.h).abs() > 0.5 => {
            let o = Opts { h, ..o };
            let ph = (h * o.scale).round() as u32;
            let off = Offscreen::new(&cv, pw, ph).expect("offscreen");
            for _ in 0..3 {
                paint_h(&mut app, &cv, &mut a, &o);
            }
            (off, o, ph)
        }
        _ => (off, o, ph),
    };
    let _ = &o;
    let mut px = off.read(&cv).expect("read");
    if win_h.is_some() {
        // over a plain desktop colour (the window's own shadow included)
        let desk = [0x5c_u32, 0x52, 0x46]; // BGR of #46525c
        for p in px.chunks_exact_mut(4) {
            let al = p[3] as u32;
            for k in 0..3 {
                p[k] = ((p[k] as u32 * al + desk[k] * (255 - al)) / 255) as u8;
            }
            p[3] = 255;
        }
    }
    let path = c.out.join(format!("{name}.png"));
    save_png(&path, pw, ph, &px).expect("png");
    c.made.push(name.to_string());
    anim::fix_time(None);
}

/// A contact sheet: `frames` pictures of region `crop` at times `t0 + k*dt` after `act` runs at t0.
#[allow(clippy::too_many_arguments)]
fn motion(c: &mut Ctx, name: &str, list: Vec<rdm_core::DownloadInfo>, dark: bool, crop: R, frames: usize, dt: f64, before: impl Fn(&mut App, &FakeBackend), act: impl Fn(&mut App, &FakeBackend)) {
    if !c.filter.is_empty() && !name.contains(&c.filter) {
        return;
    }
    let o = Opts::default();
    let (mut app, be, _sys) = make_app(&c.data, list, dark, false);
    let cv = Canvas::new(c.dev).expect("canvas");
    let off = Offscreen::new(&cv, o.w as u32, o.h as u32).expect("offscreen");
    let mut a = Anims::default();
    let t0 = 7000.0;
    anim::fix_time(Some(t0 - 2.0));
    before(&mut app, &be);
    app.refresh();
    // settle first
    for k in 0..40 {
        anim::fix_time(Some(t0 - 2.0 + k as f64 * 0.05));
        paint(&mut app, &cv, &mut a, &o);
    }
    anim::fix_time(Some(t0));
    act(&mut app, &be);
    app.refresh();
    let (cw, ch) = (crop.w as u32, crop.h as u32);
    let cols = frames.min(4) as u32;
    let rows = (frames as u32).div_ceil(cols);
    let gap = 8u32;
    let sw = cols * cw + (cols + 1) * gap;
    let sh = rows * ch + (rows + 1) * gap;
    let mut sheet = vec![40u8; (sw * sh * 4) as usize];
    for p in sheet.chunks_exact_mut(4) {
        p[3] = 255;
    }
    let steps_per = 6;
    for f in 0..frames {
        // paint the frames in between too, so springs integrate as on a real screen
        for s in 1..=steps_per {
            let t = t0 + (f as f64 - 1.0 + s as f64 / steps_per as f64) * dt;
            anim::fix_time(Some(t.max(t0)));
            paint(&mut app, &cv, &mut a, &o);
        }
        let px = off.read(&cv).expect("read");
        let (fx, fy) = (gap + (f as u32 % cols) * (cw + gap), gap + (f as u32 / cols) * (ch + gap));
        for y in 0..ch {
            let sy = crop.y as u32 + y;
            let src = ((sy * o.w as u32 + crop.x as u32) * 4) as usize;
            let dst = (((fy + y) * sw + fx) * 4) as usize;
            sheet[dst..dst + (cw * 4) as usize].copy_from_slice(&px[src..src + (cw * 4) as usize]);
        }
    }
    let path = c.out.join(format!("{name}.png"));
    save_png(&path, sw, sh, &sheet).expect("png");
    c.made.push(name.to_string());
    anim::fix_time(None);
}

fn probe_ok(app: &mut App, name: &str, size: u64, resumable: bool) {
    let tags: Vec<u64> = app.omni_add.iter().chain(app.asks.iter().map(|a| &a.0)).flat_map(|c| c.links.iter()).filter_map(|l| if let Probe::Pending(t) = l.probe { Some(t) } else { None }).collect();
    for t in tags {
        app.on_probe(t, Ok(fake::probe_of(name, size, resumable)));
    }
}

fn type_omni(app: &mut App, text: &str) {
    app.focus_field(FieldId::Omni);
    app.fields.set(FieldId::Omni, text);
    app.field_changed(FieldId::Omni);
    app.omni_changed = 0.0;
    app.omni_links_changed();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = PathBuf::from(args.first().cloned().unwrap_or_else(|| "app-shots".into()));
    let filter = args.get(1).cloned().unwrap_or_default();
    let _ = std::fs::create_dir_all(&out);
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let dev = Dev::new().expect("device");
    let data = std::env::temp_dir().join(format!("rdm-shots-{}", std::process::id()));
    let mut c = Ctx { dev: &dev, out, data: data.clone(), filter, made: vec![] };
    let s = fake::sample;
    let id = DownloadId;

    // first run
    for (n, dark, fa) in [("01-first-run-light", false, false), ("01-first-run-dark", true, false), ("01-first-run-fa", false, true)] {
        shot(&mut c, n, vec![], dark, fa, Opts::default(), |_, _, _| {});
    }
    // the busy queue
    for (n, dark, fa) in [("02-queue-light", false, false), ("02-queue-dark", true, false), ("02-queue-fa-light", false, true), ("02-queue-fa-dark", true, true)] {
        shot(&mut c, n, s(), dark, fa, Opts { hover: Some(Hit::Row(id(2))), ..Default::default() }, |_, _, _| {});
    }
    shot(&mut c, "03-queue-scrolled-later", s(), false, false, Opts::default(), |app, _, _| app.scroll[0] = 400.0);
    shot(&mut c, "04-row-open-running", s(), false, false, Opts::default(), |app, _, _| app.click_row(id(1), false, false));
    shot(&mut c, "04-row-open-running-dark", s(), true, false, Opts::default(), |app, _, _| app.click_row(id(1), false, false));
    shot(&mut c, "05-row-open-failed-fa", s(), false, true, Opts::default(), |app, _, _| {
        app.click_row(id(5), false, false);
        app.scroll[0] = 150.0;
    });
    // finished
    for (n, dark, fa) in [("06-finished-light", false, false), ("06-finished-dark", true, false), ("06-finished-fa", false, true)] {
        shot(&mut c, n, s(), dark, fa, Opts::default(), |app, _, _| app.go(Page::Finished));
    }
    shot(&mut c, "07-finished-open-checksum", s(), false, false, Opts::default(), |app, _, _| {
        app.go(Page::Finished);
        app.click_row(id(20), false, false);
    });
    // menus and popovers
    shot(&mut c, "08-row-menu", s(), false, false, Opts { hover: Some(Hit::MenuItem(10)), ..Default::default() }, |app, _, _| {
        app.sel = vec![id(1)];
        app.open_popup(Popup::RowMenu(id(1)), Hit::RowMore(id(1)));
    });
    shot(&mut c, "08-row-menu-fa-dark", s(), true, true, Opts { hover: Some(Hit::MenuItem(13)), ..Default::default() }, |app, _, _| {
        app.sel = vec![id(7)];
        app.open_popup(Popup::RowMenu(id(7)), Hit::RowMore(id(7)));
    });
    shot(&mut c, "09-speed-limit", s(), false, false, Opts::default(), |app, _, _| {
        app.set_global_limit(2 * 1024 * 1024);
        app.open_popup(Popup::Limit, Hit::LimitBtn);
    });
    shot(&mut c, "09-schedule", s(), false, false, Opts::default(), |app, be, _| {
        be.0.borrow_mut().settings.schedule.enabled = true;
        app.refresh();
        app.scroll[0] = 400.0;
    });
    shot(&mut c, "09-schedule-popover", s(), true, false, Opts::default(), |app, be, _| {
        be.0.borrow_mut().settings.schedule.enabled = true;
        be.0.borrow_mut().settings.schedule.days = vec![rdm_core::Weekday::Thu, rdm_core::Weekday::Fri];
        app.refresh();
        app.scroll[0] = 330.0;
        let anchor = R::new(260.0, 360.0, 200.0, 28.0);
        app.popup = Some(PopupState { p: Popup::Schedule, anchor, t0: -100.0 });
    });
    shot(&mut c, "10-remove-popover", s(), false, false, Opts::default(), |app, _, _| {
        app.sel = vec![id(2)];
        app.remove_file = true;
        app.open_popup(Popup::Remove(vec![id(2)]), Hit::RowMore(id(2)));
    });
    shot(&mut c, "10-pause-warning", s(), false, false, Opts::default(), |app, _, _| app.open_popup(Popup::PauseWarn(id(2)), Hit::RowMain(id(2))));
    shot(&mut c, "10-new-link", s(), false, false, Opts::default(), |app, _, _| {
        app.open_popup(Popup::NewLink(id(5)), Hit::RowMain(id(5)));
        app.focus_field(FieldId::NewLink(id(5)));
        app.fields.set(FieldId::NewLink(id(5)), "https://drive.example.com/d/photos-2026-11.zip?token=a81f");
    });
    shot(&mut c, "11-multi-select-undo", s(), false, false, Opts::default(), |app, _, _| {
        app.sel = vec![id(1), id(2), id(7)];
        app.remove(vec![id(8)], false);
        app.sel = vec![id(1), id(2), id(7)];
    });
    shot(&mut c, "11-multi-select-dark-fa", s(), true, true, Opts::default(), |app, _, _| app.sel = vec![id(1), id(9), id(7)]);
    shot(&mut c, "12-search", s(), false, false, Opts::default(), |app, _, _| type_omni(app, "iso"));
    shot(&mut c, "12-search-no-match", s(), false, false, Opts::default(), |app, _, _| type_omni(app, "fedora"));
    // the omnibox add card
    shot(&mut c, "13-add-probing", s(), false, false, Opts::default(), |app, _, _| type_omni(app, "https://mirrors.aliyun.com/archlinux/iso/latest/archlinux-x86_64.iso"));
    shot(&mut c, "13-add-ready", s(), false, false, Opts::default(), |app, _, _| {
        type_omni(app, "https://mirrors.aliyun.com/archlinux/iso/latest/archlinux-x86_64.iso");
        probe_ok(app, "archlinux-2026.12.01-x86_64.iso", 1_266_000_000, true);
    });
    shot(&mut c, "13-add-ready-dark-more", s(), true, false, Opts::default(), |app, _, _| {
        type_omni(app, "https://mirrors.aliyun.com/archlinux/iso/latest/archlinux-x86_64.iso");
        probe_ok(app, "archlinux-2026.12.01-x86_64.iso", 1_266_000_000, false);
        if let Some(cd) = app.omni_add.as_mut() {
            cd.more = true;
        }
    });
    shot(&mut c, "13-add-duplicate-fa", s(), false, true, Opts::default(), |app, _, _| {
        type_omni(app, "https://mirrors.example.org/pub/Vazirmatn-v33.003.zip");
        probe_ok(app, "Vazirmatn-v33.003.zip", 31 * 1024 * 1024, true);
    });
    shot(&mut c, "13-add-many-links", s(), false, false, Opts::default(), |app, _, _| {
        let links: Vec<String> = (1..=9).map(|i| format!("https://mirrors.aliyun.com/pypi/packages/lecture-{i:02}.mp4")).collect();
        type_omni(app, &links.join(" "));
        let tags: Vec<(usize, u64)> = app.omni_add.as_ref().unwrap().links.iter().enumerate().filter_map(|(i, l)| if let Probe::Pending(t) = l.probe { Some((i, t)) } else { None }).collect();
        for (i, t) in tags.into_iter().take(6) {
            app.on_probe(t, Ok(fake::probe_of(&format!("lecture-{:02}.mp4", i + 1), (180 + i as u64 * 23) * 1024 * 1024, true)));
        }
        if let Some(cd) = app.omni_add.as_mut() {
            cd.links[3].on = false;
        }
    });
    shot(&mut c, "13-clipboard-suggestion", s(), false, false, Opts::default(), |app, _, sys| {
        *sys.clip.borrow_mut() = Some("https://dl.google.com/android/repository/platform-tools-latest-windows.zip".into());
        app.focus_field(FieldId::Omni);
    });
    // fields: focus, selection, error, edit menu
    shot(&mut c, "14-field-error", s(), false, false, Opts::default(), |app, _, _| {
        type_omni(app, "ftp//broken/link");
        app.omni_submit(false);
        app.fields.get(FieldId::Omni, String::new).err.as_mut().map(|e| e.1 = -100.0);
    });
    shot(&mut c, "14-field-edit-menu", s(), true, false, Opts { hover: Some(Hit::MenuItem(2)), ..Default::default() }, |app, _, sys| {
        *sys.clip.borrow_mut() = Some("hello".into());
        app.focus_field(FieldId::Omni);
        app.fields.set(FieldId::Omni, "ubuntu desktop");
        app.fields.get(FieldId::Omni, String::new).f.select(0, 6);
        input::right_click(app, Hit::Field(FieldId::Omni), 500.0, 30.0);
    });
    // settings
    for (n, sec, dark, fa) in [
        ("15-settings-general", 0, false, false),
        ("15-settings-general-dark-fa", 0, true, true),
        ("15-settings-downloads", 1, false, false),
        ("15-settings-browser", 2, false, false),
        ("15-settings-network", 3, true, false),
    ] {
        shot(&mut c, n, s(), dark, fa, Opts::default(), move |app, _, _| {
            app.settings_sec = sec;
            app.open_settings();
        });
    }
    shot(&mut c, "15-settings-network-proxy", s(), false, false, Opts::default(), |app, be, _| {
        be.0.borrow_mut().settings.proxy = rdm_core::ProxyConfig::Socks5 { url: "socks5h://user:secret@127.0.0.1:10808".into() };
        app.refresh();
        app.settings_sec = 3;
        app.adv_open = true;
        app.open_settings();
        app.proxy_test = Some((5, Some(Ok(212))));
        app.focus_field(FieldId::ProxyPass);
    });
    // add window and tray
    shot(&mut c, "16-add-window", s(), false, false, Opts { w: 520.0, h: 420.0, kind: Kind::Ask, ..Default::default() }, |app, _, _| {
        app.open_ask_local(vec!["https://dl.example.com/files/Blender-4.5-windows-x64.msi".into()]);
        probe_ok(app, "blender-4.5.3-windows-x64.msi", 380 * 1024 * 1024, true);
    });
    shot(&mut c, "16-add-window-browser-dark", s(), true, false, Opts { w: 520.0, h: 420.0, kind: Kind::Ask, ..Default::default() }, |app, _, _| {
        let card = app.new_card(vec!["https://cdn.example.com/video/lecture-03-final.mp4".into()], Some("https://learn.example.com/c/3".into()), vec![], true);
        let id = card.id;
        app.asks.push((card, id));
        probe_ok(app, "lecture-03-final.mp4", 412 * 1024 * 1024, true);
    });
    shot(&mut c, "16-add-window-many-fa", s(), false, true, Opts { w: 520.0, h: 560.0, kind: Kind::Ask, ..Default::default() }, |app, _, _| {
        let links: Vec<String> = (1..=7).map(|i| format!("https://example.com/album/track-{i:02}.flac")).collect();
        app.open_ask_local(links);
        probe_ok(app, "track.flac", 38 * 1024 * 1024, true);
    });
    shot(&mut c, "17-tray-panel", s(), false, false, Opts { w: 396.0, h: 560.0, kind: Kind::Tray, ..Default::default() }, |app, _, _| {
        app.speed_hist = (0..120).map(|i| (12.0 + 5.0 * ((i as f32) * 0.21).sin() + (i as f32 * 0.05)) * 1048576.0).collect();
    });
    shot(&mut c, "17-tray-panel-dark-fa", s(), true, true, Opts { w: 396.0, h: 560.0, kind: Kind::Tray, ..Default::default() }, |app, _, _| {
        app.speed_hist = (0..120).map(|i| (8.0 + 4.0 * ((i as f32) * 0.17).cos()) * 1048576.0).collect();
    });
    shot(&mut c, "17-tray-panel-idle", s().into_iter().filter(|i| i.status == Status::Completed).collect(), false, false, Opts { w: 396.0, h: 400.0, kind: Kind::Tray, ..Default::default() }, |_, _, _| {});
    shot(&mut c, "17-tray-menu", s(), true, false, Opts { w: 300.0, h: 420.0, kind: Kind::TrayMenu, hover: Some(Hit::MenuItem(11)), ..Default::default() }, |_, _, _| {});
    // narrow window and large text
    shot(&mut c, "18-narrow", s(), false, false, Opts { w: 640.0, h: 480.0, ..Default::default() }, |_, _, _| {});
    shot(&mut c, "18-narrow-fa-dark-open", s(), true, true, Opts { w: 640.0, h: 520.0, ..Default::default() }, |app, _, _| app.click_row(id(2), false, false));
    shot(&mut c, "18-scale-150", s(), false, false, Opts { scale: 1.5, ..Default::default() }, |_, _, _| {});
    shot(&mut c, "19-drop-panel", s(), false, false, Opts::default(), |app, _, _| app.drop_t = Some(-100.0));
    shot(&mut c, "19-accent-rose-dark", s(), true, false, Opts::default(), |app, _, _| {
        app.prefs.accent = "rose".into();
        app.theme = Theme::new(true, 3);
    });
    shot(&mut c, "19-accent-ocean-light", s(), false, false, Opts::default(), |app, _, _| {
        app.prefs.accent = "ocean".into();
        app.theme = Theme::new(false, 1);
        app.go(Page::Finished);
    });

    // motion contact sheets
    motion(&mut c, "m1-page-switch", s(), false, R::new(0.0, 0.0, 1040.0, 330.0), 8, 0.04, |_, _| {}, |app, _| app.go(Page::Finished));
    motion(&mut c, "m2-row-opens", s(), false, R::new(0.0, 100.0, 1040.0, 300.0), 8, 0.05, |_, _| {}, |app, _| app.click_row(id(1), false, false));
    motion(&mut c, "m3-menu-opens", s(), true, R::new(640.0, 90.0, 400.0, 360.0), 8, 0.025, |app, _| app.sel = vec![id(1)], |app, _| {
        app.open_popup(Popup::RowMenu(id(1)), Hit::RowMore(id(1)));
    });
    motion(&mut c, "m4-pause-morph", s(), false, R::new(560.0, 100.0, 480.0, 80.0), 8, 0.035, |_, _| {}, |app, _| app.main_action(id(1)));
    motion(&mut c, "m5-finish-check", s(), false, R::new(0.0, 100.0, 1040.0, 140.0), 8, 0.12, |_, _| {}, |app, be| {
        {
            let mut st = be.0.borrow_mut();
            let i = st.list.iter_mut().find(|i| i.id == id(1)).unwrap();
            i.status = Status::Completed;
            i.downloaded = i.total.unwrap_or(0);
            i.completed_at = Some(chrono::Local::now().timestamp());
        }
        app.refresh();
    });
    motion(&mut c, "m6-add-card-drops", s(), false, R::new(200.0, 0.0, 640.0, 420.0), 8, 0.04, |_, _| {}, |app, _| {
        type_omni(app, "https://mirrors.aliyun.com/archlinux/iso/latest/archlinux-x86_64.iso");
    });
    motion(&mut c, "m7-settings-slide", s(), true, R::new(0.0, 0.0, 1040.0, 420.0), 8, 0.05, |_, _| {}, |app, _| app.open_settings());
    motion(&mut c, "m8-theme-crossfade", s(), false, R::new(0.0, 0.0, 1040.0, 300.0), 8, 0.04, |_, _| {}, |app, be| {
        be.0.borrow_mut().settings.theme = rdm_core::Theme::Dark;
        app.refresh();
        app.restyle();
    });
    motion(&mut c, "m9-remove-undo", s(), false, R::new(0.0, 100.0, 1040.0, 580.0), 8, 0.05, |_, _| {}, |app, _| app.remove(vec![id(2)], false));

    let _ = std::fs::remove_dir_all(&data);
    let _ = Mods::default();
    let _ = Win::Main;
    println!("{} pictures in {}", c.made.len(), c.out.display());
}
