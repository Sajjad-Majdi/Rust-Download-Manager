//! Offscreen UI walk: exercises every page, control, row edit, folder move, drag reorder,
//! multi-select, settings, browser Ask window (1 & many links + popup anchor isolation),
//! tray panel & menu, and verifies animations settle cleanly at idle (no endless redraw).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use rdm_app::anim::{self, Anims};
use rdm_app::app::{App, Out, PickFor, Win};
use rdm_app::fake::{self, FakeBackend, FakeState, FakeSys};
use rdm_app::gfx::{Canvas, Dev, Offscreen, R};
use rdm_app::input::{self, Mods, vk};
use rdm_app::tray_view;
use rdm_app::ui::{Act, CardHit, FieldId, Hit, Input, Page, Set};
use rdm_app::view;
use rdm_core::{DownloadId, ErrorKind, Status};

fn paint_main(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, size: (f32, f32)) -> Vec<(R, Hit)> {
    let inp = Input { size, hover: None, pressed: None, kb_focus: None, mouse: (-1.0, -1.0), active: true, hover_t: 0.0 };
    cv.begin();
    let p = view::main(app, cv, a, &inp);
    assert!(cv.end(), "main frame failed");
    p.hits
}

fn paint_ask(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, id: u64, size: (f32, f32)) -> Vec<(R, Hit)> {
    let inp = Input { size, hover: None, pressed: None, kb_focus: None, mouse: (-1.0, -1.0), active: true, hover_t: 0.0 };
    cv.begin();
    let (p, _) = tray_view::ask(app, cv, a, &inp, id);
    assert!(cv.end(), "ask frame failed");
    p.hits
}

fn paint_tray(app: &mut App, cv: &Canvas<'static>, a: &mut Anims, menu: bool, size: (f32, f32)) -> Vec<(R, Hit)> {
    let inp = Input { size, hover: None, pressed: None, kb_focus: None, mouse: (-1.0, -1.0), active: true, hover_t: 0.0 };
    cv.begin();
    let p = if menu { tray_view::menu(app, cv, a, &inp, 100.0) } else { tray_view::note(app, cv, a, &inp) };
    assert!(cv.end(), "tray frame failed");
    p.hits
}

#[test]
fn offscreen_walk_all_pages_controls_folder_move_anchors_and_idle() {
    let dev: &'static Dev = Box::leak(Box::new(Dev::new().expect("D2D device")));
    let mut cv = Canvas::new(dev).expect("canvas");
    let size = (1040.0, 700.0);
    let _off = Offscreen::new(&cv, size.0 as u32, size.1 as u32).expect("offscreen");
    cv.set_scale(1.0);

    let mut list = fake::sample();
    // Add a retryable failed row too
    let mut net_fail = fake::info(99, "retry-me.tar.gz", "archive", Some(50_000_000), 10_000_000, Status::Failed);
    net_fail.error_kind = Some(ErrorKind::Network);
    list.push(net_fail);

    let state = Rc::new(RefCell::new(FakeState { list, settings: fake::settings(), ..Default::default() }));
    let be = FakeBackend(state.clone());
    let sys = FakeSys::default();
    let tmp = std::env::temp_dir().join(format!("rdm-ui-walk-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let mut app = App::new(Box::new(be.clone()), Box::new(sys.clone()), tmp.clone());
    let mut a = Anims::default();
    a.instant = true;
    anim::fix_time(Some(5000.0));

    // 1. Open every main page & paint
    for p in [Page::Now, Page::Finished, Page::Settings] {
        input::click(&mut app, Hit::Tab(p), Mods::default(), Win::Main);
        if p == Page::Settings {
            input::click(&mut app, Hit::Gear, Mods::default(), Win::Main);
        }
        let hits = paint_main(&mut app, &cv, &mut a, size);
        assert!(!hits.is_empty());
    }
    input::click(&mut app, Hit::Tab(Page::Now), Mods::default(), Win::Main);
    paint_main(&mut app, &cv, &mut a, size);

    // 2. Add via paste/card + probe + finish
    assert!(app.add_text("https://example.org/new-file.zip"));
    paint_main(&mut app, &cv, &mut a, size);
    let card_id = app.card.as_ref().expect("card open").id;
    let probe_tag = state.borrow().probes.last().expect("probe issued").1;
    app.on_probe(probe_tag, Ok(fake::probe_of("new-file.zip", 12_345_678, true)));
    paint_main(&mut app, &cv, &mut a, size);
    input::click(&mut app, Hit::Card(card_id, CardHit::More), Mods::default(), Win::Main);
    paint_main(&mut app, &cv, &mut a, size);
    input::click(&mut app, Hit::Card(card_id, CardHit::Start), Mods::default(), Win::Main);
    paint_main(&mut app, &cv, &mut a, size);
    assert!(state.borrow().log.iter().any(|l| l == "add https://example.org/new-file.zip"));

    // 3. Pause, resume, retry
    let run_id = DownloadId(1);
    input::click(&mut app, Hit::RowMain(run_id), Mods::default(), Win::Main); // pause
    assert_eq!(app.info(run_id).unwrap().status, Status::Paused);
    input::click(&mut app, Hit::RowMain(run_id), Mods::default(), Win::Main); // resume
    assert_eq!(app.info(run_id).unwrap().status, Status::Running);
    let retry_id = DownloadId(99);
    input::click(&mut app, Hit::RowMain(retry_id), Mods::default(), Win::Main); // retry
    assert_eq!(app.info(retry_id).unwrap().status, Status::Running);

    // 4. Open a paused row and edit every field: name, link, checksum, limit, AND folder move button
    let paused_id = DownloadId(9);
    input::click(&mut app, Hit::Row(paused_id), Mods::default(), Win::Main);
    assert_eq!(app.open, Some(paused_id));
    paint_main(&mut app, &cv, &mut a, size);
    app.reveal(paused_id);
    let hits = paint_main(&mut app, &cv, &mut a, size);
    assert!(hits.iter().any(|(_, h)| *h == Hit::DetMoveFolder), "folder move button must appear for paused row");

    // Edit name
    app.focus_field(FieldId::DetName);
    app.fields.set(FieldId::DetName, "renamed-report.pdf");
    app.blur();
    assert_eq!(app.info(paused_id).unwrap().file_name.as_deref(), Some("renamed-report.pdf"));

    // Edit link
    app.fields.set(FieldId::DetLink, "https://example.org/fresh-report.pdf");
    input::click(&mut app, Hit::DetSaveLink, Mods::default(), Win::Main);
    assert_eq!(app.info(paused_id).unwrap().url, "https://example.org/fresh-report.pdf");

    // Edit checksum
    app.fields.set(FieldId::DetSum, "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08");
    input::click(&mut app, Hit::Det(Act::Checksum), Mods::default(), Win::Main);
    assert_eq!(app.info(paused_id).unwrap().checksum_ok, Some(true));

    // Edit speed limit via popover
    input::click(&mut app, Hit::Det(Act::Limit), Mods::default(), Win::Main);
    paint_main(&mut app, &cv, &mut a, size);
    input::click(&mut app, Hit::Preset(2), Mods::default(), Win::Main);
    assert_eq!(app.info(paused_id).unwrap().speed_limit, 1024 * 1024);

    // Click folder button -> PickFor::Row -> picked -> move_to_folder
    app.out.clear();
    input::click(&mut app, Hit::DetMoveFolder, Mods::default(), Win::Main);
    assert!(app.out.iter().any(|o| matches!(o, Out::PickFolder(PickFor::Row(id)) if *id == paused_id)));
    let new_dir = PathBuf::from(r"D:\MovedDownloads");
    app.picked(PickFor::Row(paused_id), Some(new_dir.clone()));
    assert_eq!(app.info(paused_id).unwrap().path.as_deref(), Some(new_dir.join("renamed-report.pdf").as_path()));

    // Running row must NOT show folder move button
    input::click(&mut app, Hit::Row(DownloadId(1)), Mods::default(), Win::Main);
    let hits_run = paint_main(&mut app, &cv, &mut a, size);
    assert!(!hits_run.iter().any(|(_, h)| *h == Hit::DetMoveFolder), "running row must not allow folder move");
    app.open_row(None);

    // 5. Remove with undo
    let rem_id = DownloadId(7);
    app.act(Act::Remove, &[rem_id]);
    assert!(app.info(rem_id).is_none());
    paint_main(&mut app, &cv, &mut a, size);
    input::click(&mut app, Hit::Undo, Mods::default(), Win::Main);
    assert!(app.info(rem_id).is_some(), "undo must restore removed download");

    // 6. Drag waiting row to reorder
    paint_main(&mut app, &cv, &mut a, size);
    let r7 = *app.rects.get(&DownloadId(7)).expect("rect 7");
    let r8 = *app.rects.get(&DownloadId(8)).expect("rect 8");
    input::press(&mut app, Some(Hit::Row(DownloadId(7))), r7.cx(), r7.cy(), Mods::default(), false);
    input::drag(&mut app, r7.cx(), r8.cy() + 20.0);
    assert!(input::release(&mut app), "drag should have moved row");

    // 7. Multi-select & batch bar
    input::click(&mut app, Hit::Row(DownloadId(7)), Mods::default(), Win::Main);
    input::click(&mut app, Hit::Row(DownloadId(8)), Mods { ctrl: true, ..Default::default() }, Win::Main);
    assert_eq!(app.sel.len(), 2);
    paint_main(&mut app, &cv, &mut a, size);
    input::click(&mut app, Hit::BarClose, Mods::default(), Win::Main);
    assert!(app.sel.is_empty());

    // 8. Change every setting across all 6 sections
    input::click(&mut app, Hit::Gear, Mods::default(), Win::Main);
    for sec in 0..6u8 {
        input::click(&mut app, Hit::Set(Set::Section(sec)), Mods::default(), Win::Main);
        paint_main(&mut app, &cv, &mut a, size);
    }
    let toggles = [
        Set::Section(0), Set::Lang(1), Set::Lang(0), Set::Theme(2), Set::Theme(1), Set::Accent(2),
        Set::Autostart, Set::KeepTray, Set::NotifyFinished, Set::NotifyFailed, Set::NotifyLater,
        Set::Section(1), Set::SortType, Set::AtOnce(1), Set::Conns(-1), Set::ResumeStart, Set::KeepAwake, Set::AutoRetry, Set::AutoRetry,
        Set::Section(2), Set::Catch, Set::AskEach, Set::Browser(1), Set::CopyAddress,
        Set::Section(3), Set::CopyPrompt, Set::Prompt,
        Set::Section(4), Set::Proxy(2), Set::Proxy(0), Set::SmartRoute,
        Set::Section(5), Set::Defaults,
    ];
    for s in toggles {
        input::click(&mut app, Hit::Set(s), Mods::default(), Win::Main);
        paint_main(&mut app, &cv, &mut a, size);
    }
    // Open settings dropdown menus & pick an item
    for s in [Set::MinPart, Set::NetTries, Set::Timeout, Set::SaveEvery] {
        input::click(&mut app, Hit::Set(s), Mods::default(), Win::Main);
        paint_main(&mut app, &cv, &mut a, size);
        input::key(&mut app, vk::DOWN, Mods::default(), Win::Main);
        input::key(&mut app, vk::RETURN, Mods::default(), Win::Main);
        paint_main(&mut app, &cv, &mut a, size);
    }

    // 9. Browser Ask window (1 link & many links) + popup anchor isolation across windows!
    input::click(&mut app, Hit::Tab(Page::Now), Mods::default(), Win::Main);
    paint_main(&mut app, &cv, &mut a, size);

    app.open_ask_local(vec!["https://example.org/one.iso".into()]);
    let ask1 = app.asks.last().unwrap().id;
    app.asks.last_mut().unwrap().from_browser = true;
    let ask_size = (560.0, 420.0);
    let mut a_ask = Anims::default();
    a_ask.instant = true;
    paint_ask(&mut app, &cv, &mut a_ask, ask1, ask_size);
    // Open folder menu in Ask window
    input::click(&mut app, Hit::Card(ask1, CardHit::Folder), Mods::default(), Win::Ask(ask1));
    assert!(app.popup.as_ref().is_some_and(|p| p.win == Win::Ask(ask1)));
    // Paint Main & Tray AFTER Ask: must NOT overwrite Win::Ask(ask1)'s anchor!
    let ask_anchor_before = app.anchors.get(&(Win::Ask(ask1), Hit::Card(ask1, CardHit::Folder))).copied();
    assert!(ask_anchor_before.is_some(), "Ask folder button must have anchor");
    paint_main(&mut app, &cv, &mut a, size);
    let mut a_tray = Anims::default();
    a_tray.instant = true;
    let first = app.infos[0].id;
    app.tell_caught(first);
    paint_tray(&mut app, &cv, &mut a_tray, false, (372.0, 136.0));
    paint_tray(&mut app, &cv, &mut a_tray, true, (260.0, 320.0));
    assert_eq!(app.anchors.get(&(Win::Ask(ask1), Hit::Card(ask1, CardHit::Folder))).copied(), ask_anchor_before, "Main/Tray paint must not clobber Ask anchor");
    // the note: its row is there, it stays its time, then it leaves by itself
    assert!(app.anchors.contains_key(&(Win::Note, Hit::NoteRow(first))), "the note must show the download");
    anim::fix_time(Some(5004.0));
    paint_tray(&mut app, &cv, &mut a_tray, false, (372.0, 136.0));
    assert!(app.note.as_ref().is_some_and(|n| n.leave.is_none()), "the note left too early");
    anim::fix_time(Some(5005.1));
    paint_tray(&mut app, &cv, &mut a_tray, false, (372.0, 136.0));
    anim::fix_time(Some(5005.6));
    paint_tray(&mut app, &cv, &mut a_tray, false, (372.0, 136.0));
    assert!(app.note.is_none() && app.out.iter().any(|o| matches!(o, Out::CloseNote)), "the note must leave by itself");
    app.out.clear();
    anim::fix_time(Some(5000.0));
    // folders by type: an ending goes to the folder it was typed for last
    app.add_type();
    app.fields.set(FieldId::TypeName(0), "Songs");
    app.fields.set(FieldId::TypeExt(0), ".mp3 *.WAV");
    app.blur();
    let c = &app.settings.categories;
    assert_eq!((c[0].folder.as_str(), c[0].extensions.join(" ")), ("Songs", "mp3 wav".to_string()));
    assert!(c[1..].iter().all(|c| !c.extensions.iter().any(|e| e == "mp3" || e == "wav")));
    let mine = app.settings.categories.clone();
    app.delete_type(0);
    assert!(app.settings.categories.iter().all(|c| c.folder != "Songs") && app.type_ghosts.len() == 1);
    app.undo_remove();
    assert_eq!(app.settings.categories, mine, "a deleted folder must come back");
    app.default_types();
    assert_eq!(app.settings.categories, rdm_core::default_categories());
    app.undo_remove();
    assert_eq!(app.settings.categories, mine, "the reset must be undone too");
    app.default_types();
    paint_ask(&mut app, &cv, &mut a_ask, ask1, ask_size);
    app.decline(ask1);

    // Many-links browser Ask window
    app.open_ask_local(vec![
        "https://example.org/a.zip".into(),
        "https://example.org/b.zip".into(),
        "https://example.org/c.zip".into(),
    ]);
    let ask2 = app.asks.last().unwrap().id;
    app.asks.last_mut().unwrap().from_browser = true;
    paint_ask(&mut app, &cv, &mut a_ask, ask2, (560.0, 560.0));
    app.decline(ask2);

    // 10. Idle animation settling check: remove active spinners/bars (pause all), advance real-ish clock -> MUST stop animating!
    app.be.pause_all();
    app.refresh();
    app.close_popup();
    app.toast = None;
    app.ghosts.clear();
    let mut a_idle = Anims::default();
    let mut t = 6000.0;
    let mut settled = false;
    for _ in 0..180 {
        t += 1.0 / 60.0;
        anim::fix_time(Some(t));
        paint_main(&mut app, &cv, &mut a_idle, size);
        if !a_idle.animating() {
            settled = true;
            break;
        }
    }
    anim::fix_time(None);
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(settled, "UI kept redrawing endlessly at idle! why={}", a_idle.animating_keys());
}
