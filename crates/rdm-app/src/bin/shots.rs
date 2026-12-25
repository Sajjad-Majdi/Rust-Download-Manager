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
use rdm_app::update::{Offer, State};
use rdm_app::view;
use rdm_core::DownloadInfo;

struct Shot {
    app: App,
    be: FakeBackend,
    size: (f32, f32),
    scale: f32,
    hover: Option<Hit>,
    focus: Option<Hit>,
    /// What to draw: the main window, the browser's question, the note or the tray menu.
    what: What,
}

#[derive(Clone, Copy)]
enum What {
    Main,
    Ask(u64),
    Note,
    TrayMenu,
}

fn app(list: Vec<DownloadInfo>, dark: bool, fa: bool) -> (App, FakeBackend) {
    let mut settings = fake::settings();
    settings.language = if fa { "fa" } else { "en" }.into();
    settings.theme = if dark { rdm_core::Theme::Dark } else { rdm_core::Theme::Light };
    let be = FakeBackend(Rc::new(RefCell::new(FakeState { list, settings, ..Default::default() })));
    let dir = std::env::temp_dir().join("rdm-shots-none");
    // what an earlier picture chose does not count
    let _ = std::fs::remove_file(dir.join("app.json"));
    let _ = std::fs::create_dir_all(&dir);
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
            What::Note => drop(tray_view::note(&mut s.app, &cv, &mut a, &i)),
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
    // two queues more, one planned for the night with its settings open
    let queues = |s: &mut Shot| {
        use rdm_app::api::Backend;
        let (a, b) = if s.app.lang.fa() { ("سریال", "کارهای دانشگاه") } else { ("Films", "University") };
        let q = s.be.add_queue(a).expect("queue");
        let u = s.be.add_queue(b).expect("queue");
        let mut e = fake::info(31, "Sintel.2160p.mkv", "video", Some(1_400_000_000), 0, rdm_core::Status::Queued);
        e.lane = rdm_core::Lane::Later;
        e.queue = Some(q);
        let mut e2 = e.clone();
        e2.id = rdm_core::DownloadId(32);
        e2.file_name = Some("Elephants.Dream.1080p.mkv".into());
        let mut e3 = fake::info(33, "lecture-07-operating-systems.pdf", "document", Some(24_000_000), 0, rdm_core::Status::Queued);
        e3.lane = rdm_core::Lane::Later;
        e3.queue = Some(u);
        let mut st = s.be.0.borrow_mut();
        st.list.retain(|i| i.id.0 != 7 && i.id.0 != 8 && i.id.0 != 9 && i.id.0 != 10 && i.id.0 != 6);
        st.list.extend([e, e2, e3]);
        if let Some(x) = st.settings.queues.iter_mut().find(|x| x.id == q) {
            x.schedule.enabled = true;
        }
        drop(st);
        s.app.refresh();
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
        c.caught = links.len() == 1;
        s.what = What::Ask(c.id);
    };
    let notes = vec!["Average speed and time of each download".to_string(), "Built-in updates".to_string()];
    let offer = Offer { version: "1.1.0".into(), url: String::new(), size: 1_964_661, sha256: String::new(), sig: String::new(), notes };
    go("a-set-version-fa", false, true, fake::sample(), (850.0, 580.0), 1.0, &|s| {
        s.app.on_update(State::Ready(offer.clone()));
        s.app.show_update();
    });
    for (th, dark) in [("light", false), ("dark", true)] {
        go(&format!("1-now-{th}"), dark, false, fake::sample(), big, 1.0, &|_| {});
        go(&format!("1-stopped-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            s.app.be.pause_all();
            s.app.refresh();
        });
        go(&format!("1-now-icons-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            s.app.prefs.nav_open = false;
            s.hover = Some(Hit::Tab(Page::Finished));
        });
        go(&format!("2-open-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            let id = s.app.infos[0].id;
            s.app.sel = vec![id];
            s.app.open_row(Some(id));
        });
        go(&format!("3-add-{th}"), dark, false, fake::sample(), big, 1.0, &add);
        go(&format!("4-later-{th}"), dark, false, fake::sample(), big, 1.0, &queues);
        go(&format!("4-queue-open-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            queues(s);
            s.app.open_tab(2);
            s.app.tab_t0 = 0.0;
            s.app.show_queue(2);
            s.be.0.borrow_mut().running.push(1);
            s.app.refresh();
        });
        go(&format!("4-queue-menu-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            queues(s);
            add(s);
            let id = s.app.card.as_ref().map(|c| c.id).unwrap_or(0);
            let m = s.app.queue_menu(None, |q| rdm_app::app::Pick::CardQueue(id, q));
            s.app.show_popup(PopKind::Menu(m), Hit::Card(id, rdm_app::ui::CardHit::Queue), None, Win::Main);
        });
        // the finished ones under their queue: in sight, folded, and alone
        for (n, keep, fold) in [("done", 1, false), ("done-folded", 1, true), ("done-only", 0, false)] {
            let mut list = fake::sample();
            let mut left = keep;
            list.retain(|i| i.status == rdm_core::Status::Completed || i.status == rdm_core::Status::Paused && std::mem::replace(&mut left, 0) > 0);
            go(&format!("4-{n}-{th}"), dark, false, list, (820.0, 560.0), 1.0, &|s| {
                if fold {
                    s.app.fold_done();
                }
            });
        }
        go(&format!("4-queue-close-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
            queues(s);
            let q = s.app.queues[1].queue.id;
            s.app.open_tab(q);
            rdm_app::input::click(&mut s.app, Hit::QClose(q), Default::default(), Win::Main);
        });
        go(&format!("5-finished-{th}"), dark, false, fake::sample(), big, 1.0, &|s| s.app.go(Page::Finished));
        go(&format!("6-settings-{th}"), dark, false, fake::sample(), big, 1.0, &|s| s.app.go(Page::Settings));
        for (k, n) in [(1u8, "downloads"), (2, "browser"), (3, "agents"), (4, "network"), (5, "advanced")] {
            go(&format!("a-set-{n}-{th}"), dark, false, fake::sample(), big, 1.0, &|s| {
                s.app.go(Page::Settings);
                s.app.section = k;
            });
        }
        go(&format!("a-set-types-{th}"), dark, dark, fake::sample(), (820.0, 640.0), 1.0, &|s| {
            s.app.go(Page::Settings);
            s.app.section = 1;
            s.app.add_type();
            s.app.fields.set(FieldId::TypeName(0), "Subtitles");
            s.app.fields.set(FieldId::TypeExt(0), "srt ass");
            s.app.blur();
            s.app.focus_field(FieldId::TypeExt(0));
        });
        for (n, st) in [("quiet", State::Quiet), ("newest", State::Newest), ("ready", State::Ready(offer.clone())), ("getting", State::Getting(offer.clone(), 0.45))] {
            go(&format!("a-set-version-{n}-{th}"), dark, false, fake::sample(), (850.0, 580.0), 1.0, &|s| {
                s.app.on_update(st.clone());
                s.app.show_update();
            });
        }
        go(&format!("a-set-agents-long-{th}"), dark, false, fake::sample(), (1040.0, 1240.0), 1.0, &|s| {
            s.app.go(Page::Settings);
            s.app.section = 3;
            s.app.prompt_open = true;
        });
        go(&format!("a-set-agents-fa-{th}"), dark, true, fake::sample(), (820.0, 900.0), 1.0, &|s| {
            s.app.go(Page::Settings);
            s.app.section = 3;
        });
        go(&format!("b-ask-one-{th}"), dark, false, fake::sample(), (560.0, 420.0), 1.0, &|s| ask(s, &[link]));
        go(&format!("b-ask-many-{th}"), dark, false, fake::sample(), (560.0, 560.0), 1.0, &|s| ask(s, &[link, "https://example.org/a/very-long-file-name-that-does-not-fit-in-one-line-of-the-form-2026-12-23.tar.zst", "https://example.org/clip.mp4"]));
        go(&format!("b-ask-queue-{th}"), dark, false, fake::sample(), (560.0, 560.0), 1.0, &|s| {
            ask(s, &[link, "https://example.org/b/part2.rar", "https://example.org/clip.mp4"]);
            let n = s.app.free_queue_name();
            let c = s.app.asks.last_mut().expect("the form");
            c.new_queue = true;
            let id = c.id;
            s.app.fields.set(FieldId::CardQueue(id), &n);
            s.app.focus_field(FieldId::CardQueue(id));
        });
        for (n, rows, fa) in [("one", 1usize, false), ("three", 3, false), ("fa", 2, true)] {
            let (w, h) = tray_view::note_size(rows);
            go(&format!("c-note-{n}-{th}"), dark, fa, fake::sample(), (w + 2.0 * tray_view::MARGIN, h + 2.0 * tray_view::MARGIN), 1.0, &|s| {
                for k in 1..=rows as u64 {
                    s.app.tell_caught(rdm_core::DownloadId(k));
                }
                s.what = What::Note;
            });
        }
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
    go("4-queues-fa", false, true, fake::sample(), big, 1.0, &|s| {
        queues(s);
        s.app.open_tab(2);
        s.app.tab_t0 = 0.0;
    });
    go("4-queue-small", true, false, fake::sample(), (640.0, 520.0), 1.0, &|s| {
        queues(s);
        s.app.open_tab(2);
        s.app.tab_t0 = 0.0;
        s.app.show_queue(2);
    });
    go("8-small", true, false, fake::sample(), (640.0, 440.0), 1.0, &|_| {});
    go("9-first", false, false, vec![], big, 1.0, &|_| {});
}
