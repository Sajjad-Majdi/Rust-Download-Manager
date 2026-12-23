//! Offscreen pictures of every page and state (no window opens). `rdm-shots <folder> [name-part]`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rdm_app::anim::{self, Anims};
use rdm_app::app::{App, LimitOf, PopKind, Win};
use rdm_app::fake::{self, FakeBackend, FakeState, FakeSys};
use rdm_app::gfx::{Canvas, Dev, Offscreen, save_png};
use rdm_app::tray_view;
use rdm_app::ui::{FieldId, Hit, Input, Page};
use rdm_app::view;
use rdm_core::DownloadInfo;

struct Shot {
    app: App,
    be: FakeBackend,
    size: (f32, f32),
    scale: f32,
    hover: Option<Hit>,
    focus: Option<Hit>,
    /// What to draw: the main window, the browser's question, the tray panel or the tray menu.
    what: What,
}

#[derive(Clone, Copy)]
enum What {
    Main,
    Ask(u64),
    Tray,
    TrayMenu,
}

fn app(list: Vec<DownloadInfo>, dark: bool, fa: bool) -> (App, FakeBackend) {
    let mut settings = fake::settings();
    settings.language = if fa { "fa" } else { "en" }.into();
    settings.theme = if dark { rdm_core::Theme::Dark } else { rdm_core::Theme::Light };
    let be = FakeBackend(Rc::new(RefCell::new(FakeState { list, settings, ..Default::default() })));
    let dir = std::env::temp_dir().join("rdm-shots-none");
    let a = App::new(Box::new(be.clone()), Box::new(FakeSys::default()), dir);
    (a, be)
}

fn take(dev: &'static Dev, out: &Path, name: &str, mut s: Shot) {
    let mut cv = Canvas::new(dev).expect("canvas");
    cv.set_scale(s.scale);
    let (pw, ph) = ((s.size.0 * s.scale) as u32, (s.size.1 * s.scale) as u32);
    let off = Offscreen::new(&cv, pw, ph).expect("target");
    let mut a = Anims::default();
    a.instant = true;
    // the first frame lays things out, the next ones settle what depends on it
    for _ in 0..4 {
        let i = Input { size: s.size, hover: s.hover, pressed: None, kb_focus: s.focus, mouse: (-1.0, -1.0), active: true, hover_t: 0.0 };
        cv.begin();
        match s.what {
            What::Main => drop(view::main(&mut s.app, &cv, &mut a, &i)),
            What::Ask(id) => drop(tray_view::ask(&mut s.app, &cv, &mut a, &i, id)),
            What::Tray => drop(tray_view::panel(&mut s.app, &cv, &mut a, &i, 0.0)),
            What::TrayMenu => drop(tray_view::menu(&mut s.app, &cv, &mut a, &i, 0.0)),
        }
        assert!(cv.end(), "drawing failed");
    }
    let px = off.read(&cv).expect("pixels");
    save_png(&out.join(format!("{name}.png")), pw, ph, &px).expect("png");
    let _ = &s.be;
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "shots".into()));
    let only = std::env::args().nth(2).unwrap_or_default();
    std::fs::create_dir_all(&out).expect("folder");
    anim::fix_time(Some(5000.0));
    let dev: &'static Dev = Box::leak(Box::new(Dev::new().expect("device")));
    let go = |name: &str, dark: bool, fa: bool, list: Vec<DownloadInfo>, size: (f32, f32), scale: f32, f: &dyn Fn(&mut Shot)| {
        if !name.contains(&only) {
            return;
        }
        let (a, be) = app(list, dark, fa);
        let mut s = Shot { app: a, be, size, scale, hover: None, focus: None, what: What::Main };
        f(&mut s);
        take(dev, &out, name, s);
        println!("{name}");
    };
    let big = (1040.0, 700.0);
    let later_on = |s: &mut Shot| {
        s.app.change(|x| x.schedule.enabled = true);
        s.app.go(Page::Later);
    };
    let link = "https://mirrors.example.org/iso/fedora-workstation-43-x86_64.iso";
    let add = |s: &mut Shot| {
        s.app.add_text(link);
        let tag = s.be.0.borrow().probes.last().map(|p| p.1).unwrap_or(0);
        s.app.on_probe(tag, Ok(fake::probe_of("fedora-workstation-43-x86_64.iso", 2_890_000_000, true)));
        let id = s.app.card.as_ref().map(|c| c.id).unwrap_or(0);
        s.app.focus_field(FieldId::CardName(id));
    };
    let ask = |s: &mut Shot, links: &[&str]| {
        s.app.open_ask_local(links.iter().map(|l| l.to_string()).collect());
        let tags: Vec<_> = s.be.0.borrow().probes.iter().map(|p| (p.0.url.clone(), p.1)).collect();
        for (u, tag) in tags {
            let n = u.rsplit('/').next().unwrap_or("file").to_string();
            s.app.on_probe(tag, Ok(fake::probe_of(&n, 890_000_000, true)));
        }
        let c = s.app.asks.last_mut().expect("the form");
        c.from_browser = true;
        s.what = What::Ask(c.id);
    };
    for (th, dark) in [("light", false), ("dark", true)] {
        go(&format!("1-now-{th}"), dark, false, fake::sample(), big, 1.0, &|_| {});
        go(&format!("1-now-icons-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            s.app.prefs.nav_open = false;
            s.hover = Some(Hit::Tab(Page::Later));
        });
        go(&format!("2-open-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            let id = s.app.infos[0].id;
            s.app.sel = vec![id];
            s.app.open_row(Some(id));
        });
        go(&format!("3-add-{th}"), dark, false, fake::sample(), big, 1.0, &add);
        go(&format!("4-later-{th}"), dark, false, fake::sample(), big, 1.0, &later_on);
        go(&format!("5-finished-{th}"), dark, false, fake::sample(), big, 1.0, &|s| s.app.go(Page::Finished));
        go(&format!("6-settings-{th}"), dark, false, fake::sample(), big, 1.0, &|s| s.app.go(Page::Settings));
        for (k, n) in [(1u8, "downloads"), (2, "browser"), (3, "network"), (4, "advanced")] {
            go(&format!("a-set-{n}-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
                s.app.go(Page::Settings);
                s.app.section = k;
            });
        }
        go(&format!("b-ask-one-{th}"), dark, false, fake::sample(), (560.0, 420.0), 1.0, &|s| ask(s, &[link]));
        go(&format!("b-ask-many-{th}"), dark, false, fake::sample(), (560.0, 560.0), 1.0, &|s| ask(s, &[link, "https://example.org/a/very-long-file-name-that-does-not-fit-in-one-line-of-the-form-2026-12-23.tar.zst", "https://example.org/clip.mp4"]));
        go(&format!("c-tray-{th}"), dark, false, fake::sample(), (420.0, 520.0), 1.0, &|s| s.what = What::Tray);
        go(&format!("c-tray-menu-{th}"), dark, false, fake::sample(), (260.0, 320.0), 1.0, &|s| s.what = What::TrayMenu);
        go(&format!("d-limit-{th}"), dark, false, fake::sample(), big, 1.0, &|s| s.app.show_popup(PopKind::Limit(LimitOf::Total), Hit::LimitBtn, None, Win::Main));
        go(&format!("d-row-menu-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            let id = s.app.infos[0].id;
            rdm_app::input::right_click(&mut s.app, Hit::Row(id), 420.0, 180.0, Win::Main);
        });
        go(&format!("e-error-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            let mut fail = fake::info(91, "broken-archive-2026.tar.zst", "archive", Some(500_000_000), 120_000_000, rdm_core::Status::Failed);
            fail.error_kind = Some(rdm_core::ErrorKind::DiskFull);
            s.be.0.borrow_mut().list = vec![fail];
            s.app.refresh();
            s.app.error("Not enough free space on disk");
        });
        go(&format!("e-empty-{th}"), dark, false, vec![], big, 1.0, &|_| {});
        go(&format!("e-long-name-{th}"), dark, false, vec![fake::info(1, "a very long name of a film that never ends and does not fit in any row of any window, not even in a wide one (2026) [1080p].mkv", "video", Some(4_000_000_000), 1_200_000_000, rdm_core::Status::Running)], (640.0, 440.0), 1.0, &|_| {});
        go(&format!("2-open-paused-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            let id = rdm_core::DownloadId(9);
            s.app.sel = vec![id];
            s.app.open_row(Some(id));
            s.app.scroll[0] = 400.0;
        });
    }
    go("d-row-menu", false, false, fake::sample(), big, 1.0, &|s| {
        let id = s.app.infos[0].id;
        rdm_app::input::right_click(&mut s.app, Hit::Row(id), 420.0, 180.0, Win::Main);
    });
    go("e-long-name", false, false, vec![fake::info(1, "a very long name of a film that never ends and does not fit in any row of any window, not even in a wide one (2026) [1080p].mkv", "video", Some(4_000_000_000), 1_200_000_000, rdm_core::Status::Running)], (640.0, 440.0), 1.0, &|_| {});
    go("e-ask-fa", true, true, fake::sample(), (560.0, 420.0), 1.0, &|s| ask(s, &[link]));
    go("e-browser-fa", false, true, fake::sample(), big, 1.0, &|s| {
        s.app.go(Page::Settings);
        s.app.section = 2;
    });
    go("7-now-fa", false, true, fake::sample(), big, 1.0, &|_| {});
    go("8-small", true, false, fake::sample(), (640.0, 440.0), 1.0, &|_| {});
    go("9-first", false, false, vec![], big, 1.0, &|_| {});
}
