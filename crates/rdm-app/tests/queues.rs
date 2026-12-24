//! Several queues: links go into a chosen or a new one, rows move between them, settings change only their own queue.

use std::cell::RefCell;
use std::rc::Rc;

use rdm_app::app::{App, PopKind, Win};
use rdm_app::fake::{self, FakeBackend, FakeState, FakeSys};
use rdm_app::input::{self, Mods, vk};
use rdm_app::ui::{Act, CardHit, FieldId, Hit};
use rdm_core::{DownloadId, Lane, LaterEndAction};

fn click(app: &mut App, h: Hit) {
    input::click(app, h, Mods::default(), Win::Main);
}

/// Chooses the row of the open menu that holds this text.
fn choose(app: &mut App, text: &str) {
    let Some(PopKind::Menu(v)) = app.popup.as_ref().map(|p| p.kind.clone()) else { panic!("no menu is open") };
    let n = v.iter().position(|i| i.label == text).unwrap_or_else(|| panic!("no {text} in the menu"));
    click(app, Hit::MenuRow(n as _));
}

#[test]
fn queues_from_links_to_delete() {
    let state = Rc::new(RefCell::new(FakeState { list: fake::sample(), settings: fake::settings(), ..Default::default() }));
    let dir = std::env::temp_dir().join(format!("rdm-ui-queues-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut app = App::new(Box::new(FakeBackend(state.clone())), Box::new(FakeSys::default()), dir.clone());
    let of = |app: &App, q: u32| app.infos.iter().filter(|i| i.queue == Some(q)).count();

    // three links into a new queue
    assert!(app.add_text("https://e.org/1.rar\nhttps://e.org/2.rar\nhttps://e.org/3.rar"));
    let id = app.card.as_ref().expect("the form").id;
    click(&mut app, Hit::Card(id, CardHit::Queue));
    choose(&mut app, "New queue");
    assert_eq!(app.focus, Some(FieldId::CardQueue(id)));
    app.fields.set(FieldId::CardQueue(id), "main queue");
    input::key(&mut app, vk::RETURN, Mods::default(), Win::Main);
    assert_eq!(app.queues.len(), 1, "a taken name makes no queue");
    app.fields.set(FieldId::CardQueue(id), "Series");
    input::key(&mut app, vk::RETURN, Mods::default(), Win::Main);
    assert_eq!(app.queues.len(), 2);
    let q = app.queues[1].queue.id;
    assert_eq!((app.queues[1].queue.name.as_str(), of(&app, q)), ("Series", 3));

    // two more links go straight into it
    assert!(app.add_text("https://e.org/4.rar\nhttps://e.org/5.rar"));
    let id = app.card.as_ref().expect("the form").id;
    assert_eq!(app.card.as_ref().map(|c| c.queue), Some(q), "the open tab is chosen already");
    click(&mut app, Hit::Card(id, CardHit::Later));
    assert_eq!(of(&app, q), 5);
    let lanes: Vec<Lane> = app.infos.iter().filter(|i| i.queue == Some(q)).map(|i| i.lane).collect();
    assert_eq!(lanes, [Lane::Now, Lane::Now, Lane::Now, Lane::Later, Lane::Later], "Start and Later");

    // a row moves over, and out again
    app.sel = vec![DownloadId(7)];
    app.act(Act::ToQueue, &[DownloadId(7)]);
    choose(&mut app, "Series");
    assert_eq!((app.queue_of(DownloadId(7)), of(&app, q)), (Some(q), 6));
    app.act(Act::ToLater, &[DownloadId(7)]);
    assert_eq!(app.info(DownloadId(7)).map(|i| (i.lane, i.queue)), Some((Lane::Later, Some(q))));
    app.act(Act::StartNow, &[DownloadId(7), DownloadId(11)]);
    assert_eq!(app.info(DownloadId(7)).map(|i| i.lane), Some(Lane::Now), "several started together wait for their turn");

    // its settings are its own
    click(&mut app, Hit::QGear(q));
    click(&mut app, Hit::SchedOn);
    click(&mut app, Hit::QMax(1));
    click(&mut app, Hit::QEnd(1));
    app.focus_field(FieldId::QueueLimit);
    app.fields.set(FieldId::QueueLimit, "2");
    app.focus_field(FieldId::QueueName);
    app.fields.set(FieldId::QueueName, "Shows");
    input::key(&mut app, vk::RETURN, Mods::default(), Win::Main);
    let s = app.queue(q).expect("the queue").queue.clone();
    assert_eq!(s.speed_limit, 2 * 1024 * 1024);
    assert_eq!((s.name.as_str(), s.max_active, s.schedule.enabled, s.end_action), ("Shows", 2, true, LaterEndAction::Sleep));
    let m = app.queue(1).expect("the main queue").queue.clone();
    assert_eq!((m.schedule.enabled, m.end_action), (false, LaterEndAction::Nothing));

    // one button: links started alone run, so it stops them first
    assert!(app.queue_busy(q) && !app.queue(q).is_some_and(|s| s.running));
    click(&mut app, Hit::QRun(q));
    assert!(!app.queue_busy(q), "{:?} {:?}", app.popup.as_ref().map(|p| p.owner), app.infos.iter().filter(|i| i.queue == Some(q)).map(|i| (i.id, i.status, i.lane, i.resumable, i.retry.is_some())).collect::<Vec<_>>());
    // start, stop, tabs, delete: the rows go to the main queue
    click(&mut app, Hit::QRun(q));
    assert!(app.queue(q).is_some_and(|s| s.running) && !app.queue(1).is_some_and(|s| s.running));
    click(&mut app, Hit::QRun(q));
    assert!(!app.queue(q).is_some_and(|s| s.running));
    assert_eq!(app.tab(), q, "links that went into a queue show its tab");
    let n = app.count(rdm_app::ui::Page::Now);
    // (the finished ones of a queue stand below, they are not counted)
    let live = |app: &App| app.order().iter().filter(|id| !app.state(**id).is_some_and(rdm_app::model::finished)).count();
    let mine = live(&app);
    click(&mut app, Hit::QTab(1));
    assert_eq!((app.tab(), app.popup_open()), (1, false));
    assert_eq!((mine, live(&app)), (6, n - 6));
    let all = app.order().len();
    assert!(all > live(&app), "the finished ones are in sight");
    click(&mut app, Hit::QDone);
    assert_eq!(app.order().len(), live(&app), "folded away");
    click(&mut app, Hit::QDone);
    assert_eq!(app.order().len(), all);
    input::key(&mut app, vk::TAB, Mods { ctrl: true, ..Default::default() }, Win::Main);
    assert_eq!(app.tab(), q);
    assert_eq!(app.count(rdm_app::ui::Page::Now), n);
    click(&mut app, Hit::QClose(q));
    assert_eq!(app.queues.len(), 2, "with downloads in it, it asks first");
    choose(&mut app, "Delete queue, its downloads go to Main queue");
    assert_eq!((app.queues.len(), of(&app, q), app.popup_open(), app.tab()), (1, 0, false, 1));
    assert_eq!(live(&app), n);
    let e = app.new_queue().expect("a queue");
    app.close_popup();
    click(&mut app, Hit::QClose(e));
    assert_eq!((app.queues.len(), app.popup_open()), (1, false), "an empty one just goes");
    let _ = std::fs::remove_dir_all(dir);
}

/// A row that starts or stops stays where it stands; only the setting brings the sections back.
#[test]
fn rows_keep_their_place() {
    let state = Rc::new(RefCell::new(FakeState { list: fake::sample(), settings: fake::settings(), ..Default::default() }));
    let dir = std::env::temp_dir().join(format!("rdm-ui-place-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut app = App::new(Box::new(FakeBackend(state.clone())), Box::new(FakeSys::default()), dir.clone());
    let before = app.order();
    let later: Vec<DownloadId> = app.infos.iter().filter(|i| i.lane == Lane::Later).map(|i| i.id).collect();
    assert!(!later.is_empty());
    let st: Vec<_> = later.iter().map(|id| app.state(*id)).collect();
    app.act(Act::StartNow, &later);
    assert_ne!(st, later.iter().map(|id| app.state(*id)).collect::<Vec<_>>());
    let running: Vec<DownloadId> = app.infos.iter().filter(|i| i.status == rdm_core::Status::Running).map(|i| i.id).collect();
    app.pause_now(&running);
    assert_eq!(app.order(), before);
    assert!(app.groups(rdm_app::ui::Page::Now).len() <= 2, "one list and the finished ones");
    click(&mut app, Hit::Set(rdm_app::ui::Set::Sections));
    assert!(app.groups(rdm_app::ui::Page::Now).len() > 2);
    let _ = std::fs::remove_dir_all(dir);
}

/// The browser's question can be given up: by its close button and by Esc, and the browser is told to drop it too.
#[test]
fn a_question_can_be_cancelled() {
    let state = Rc::new(RefCell::new(FakeState { list: vec![], settings: fake::settings(), ..Default::default() }));
    let dir = std::env::temp_dir().join(format!("rdm-ui-cancel-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut app = App::new(Box::new(FakeBackend(state.clone())), Box::new(FakeSys::default()), dir.clone());
    for by_key in [false, true] {
        app.open_ask_local(vec!["https://e.org/1.rar".into(), "https://e.org/2.rar".into()]);
        let id = app.asks.last().expect("the question").id;
        if by_key {
            input::key(&mut app, vk::ESCAPE, Mods::default(), Win::Ask(id));
        } else {
            input::click(&mut app, Hit::Card(id, CardHit::Close), Mods::default(), Win::Ask(id));
        }
        assert!(matches!(app.ask_answers.pop(), Some((x, rdm_control::Answer::Cancel)) if x == id));
        assert!(app.asks.last().is_some_and(|c| c.leave.is_some()));
        app.asks.clear();
    }
    assert!(app.infos.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
