//! The app driven the way the window drives it (keys, typed characters, clicks), against the in-memory engine.

use std::cell::RefCell;
use std::rc::Rc;

use rdm_app::app::{App, Popup};
use rdm_app::fake::{self, FakeBackend, FakeState, FakeSys};
use rdm_app::fmt::Lang;
use rdm_app::input::{self, Mods, Win};
use rdm_app::ui::{FieldId, Hit, Page};
use rdm_core::{Lane, Status};

const ENTER: u16 = 0x0D;
const SPACE: u16 = 0x20;
const DELETE: u16 = 0x2E;
const ESC: u16 = 0x1B;

fn none() -> Mods {
    Mods { ctrl: false, shift: false, alt: false }
}
fn ctrl() -> Mods {
    Mods { ctrl: true, shift: false, alt: false }
}
fn shift() -> Mods {
    Mods { ctrl: false, shift: true, alt: false }
}

fn app_with(list: Vec<rdm_core::DownloadInfo>) -> (App, FakeBackend, FakeSys) {
    rdm_app::anim::fix_time(Some(5000.0));
    let be = FakeBackend(Rc::new(RefCell::new(FakeState { list, settings: fake::settings(), ..Default::default() })));
    let sys = FakeSys::default();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("rdm-app-test-{}-{}", std::process::id(), rand_tag()));
    let _ = std::fs::create_dir_all(&dir);
    let mut app = App::new(Box::new(be.clone()), Box::new(sys.clone()), dir);
    app.lang = Lang::En;
    app.refresh();
    (app, be, sys)
}

fn rand_tag() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::SeqCst)
}

fn type_text(app: &mut App, s: &str) {
    for c in s.chars() {
        assert!(input::char_in(app, c), "the focused field takes {c:?}");
    }
}

fn focus_omni(app: &mut App) {
    assert!(input::key(app, 0x4C, ctrl()), "Ctrl+L focuses the omnibox");
    assert_eq!(app.focus, Some(FieldId::Omni));
}

#[test]
fn a_typed_link_and_enter_adds_it() {
    let (mut app, be, _) = app_with(vec![]);
    focus_omni(&mut app);
    type_text(&mut app, "https://mirrors.aliyun.com/pypi/packages/demo-1.0.tar.gz");
    assert!(input::key(&mut app, ENTER, none()));
    let st = be.0.borrow();
    let added = st.list.iter().find(|i| i.url.ends_with("demo-1.0.tar.gz")).expect("added");
    assert_eq!(added.lane, Lane::Now);
    assert_eq!(added.source.kind, rdm_core::SourceKind::User);
    drop(st);
    assert_eq!(app.fields.text(FieldId::Omni), "", "the field empties after adding");
    assert!(app.omni_add.is_none());
    assert_eq!(app.page, Page::Queue);
}

#[test]
fn shift_enter_puts_the_link_on_the_later_list() {
    let (mut app, be, _) = app_with(vec![]);
    focus_omni(&mut app);
    type_text(&mut app, "https://example.com/a.iso");
    assert!(input::key(&mut app, ENTER, shift()));
    assert_eq!(be.0.borrow().list.last().map(|i| i.lane), Some(Lane::Later));
}

#[test]
fn several_links_make_one_card_and_all_are_added() {
    let (mut app, be, _) = app_with(vec![]);
    focus_omni(&mut app);
    type_text(&mut app, "https://example.com/1.zip https://example.com/2.zip example.com/3.zip");
    app.omni_links_changed();
    assert_eq!(app.omni_add.as_ref().map(|c| c.links.len()), Some(3));
    assert!(input::key(&mut app, ENTER, none()));
    let urls: Vec<String> = be.0.borrow().list.iter().map(|i| i.url.clone()).collect();
    assert_eq!(urls.len(), 3);
    assert!(urls.iter().all(|u| u.starts_with("https://example.com/")), "{urls:?}");
}

#[test]
fn text_that_is_not_a_link_searches_and_a_broken_link_shows_an_error() {
    let (mut app, _, _) = app_with(fake::sample());
    focus_omni(&mut app);
    type_text(&mut app, "ubuntu");
    let ids = app.page_ids();
    assert!(!ids.is_empty());
    assert!(ids.iter().all(|id| app.info(*id).unwrap().file_name.as_deref().unwrap_or("").contains("ubuntu")));
    // Esc clears the search, all rows come back
    assert!(input::key(&mut app, ESC, none()));
    assert!(app.page_ids().len() > 3);
    focus_omni(&mut app);
    type_text(&mut app, "htp:/broken link/");
    input::key(&mut app, ENTER, none());
    assert!(app.fields.map.get(&FieldId::Omni).and_then(|s| s.err.as_ref()).is_some(), "the omnibox shows an error");
}

#[test]
fn ctrl_v_outside_a_field_pastes_into_the_omnibox() {
    let (mut app, _, sys) = app_with(vec![]);
    *sys.clip.borrow_mut() = Some("https://example.com/x.zip\r\nhttps://example.com/y.zip".into());
    assert!(input::key(&mut app, 0x56, ctrl()));
    assert_eq!(app.focus, Some(FieldId::Omni));
    assert_eq!(app.fields.text(FieldId::Omni), "https://example.com/x.zip  https://example.com/y.zip");
    assert_eq!(app.omni_add.as_ref().map(|c| c.links.len()), Some(2));
}

#[test]
fn space_pauses_and_resumes_the_selected_row() {
    let (mut app, be, _) = app_with(fake::sample());
    let id = app.infos.iter().find(|i| i.status == Status::Running).unwrap().id;
    app.click_row(id, true, false);
    assert_eq!(app.sel, vec![id]);
    assert!(input::key(&mut app, SPACE, none()));
    assert_eq!(be.0.borrow().list.iter().find(|i| i.id == id).unwrap().status, Status::Paused);
    assert!(input::key(&mut app, SPACE, none()));
    assert_ne!(be.0.borrow().list.iter().find(|i| i.id == id).unwrap().status, Status::Paused);
}

#[test]
fn delete_asks_then_removes_and_ctrl_z_brings_it_back() {
    let (mut app, be, _) = app_with(fake::sample());
    let before = be.0.borrow().list.len();
    let id = app.page_ids()[1];
    app.click_row(id, true, false);
    assert!(input::key(&mut app, DELETE, none()));
    assert!(matches!(app.popup.as_ref().map(|p| &p.p), Some(Popup::Remove(ids)) if ids == &vec![id]));
    input::click(&mut app, Hit::AddBtn(41), none(), Win::Main);
    assert!(app.popup.is_none());
    assert_eq!(be.0.borrow().list.len(), before - 1);
    assert!(app.undo.is_some(), "an Undo pill shows");
    assert!(input::key(&mut app, 0x5A, ctrl()));
    assert_eq!(be.0.borrow().list.len(), before);
    assert!(be.0.borrow().list.iter().any(|i| i.id == id));
}

#[test]
fn ctrl_1_and_ctrl_2_switch_pages_and_finished_holds_only_done_files() {
    let (mut app, _, _) = app_with(fake::sample());
    assert!(input::key(&mut app, 0x32, ctrl()));
    assert_eq!(app.page, Page::Finished);
    let ids = app.page_ids();
    assert!(!ids.is_empty());
    assert!(ids.iter().all(|id| app.info(*id).unwrap().status == Status::Completed));
    assert!(input::key(&mut app, 0x31, ctrl()));
    assert_eq!(app.page, Page::Queue);
    assert!(app.page_ids().iter().all(|id| app.info(*id).unwrap().status != Status::Completed));
}

#[test]
fn an_add_window_answers_with_the_users_choice() {
    let (mut app, _, _) = app_with(vec![]);
    app.open_ask_local(vec!["https://example.com/video.mp4".into()]);
    let card = app.asks[0].1;
    // the name field is editable before downloading
    app.focus_field(FieldId::AddName(card, 0));
    app.fields.set(FieldId::AddName(card, 0), "my video.mp4");
    assert!(input::ask_key(&mut app, card, ENTER, none()));
    let (c, reqs) = app.ask_answers.last().cloned().expect("answered");
    assert_eq!(c, card);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].file_name.as_deref(), Some("my video.mp4"));
    assert_eq!(reqs[0].start, rdm_core::StartMode::Now);
}

#[test]
fn esc_in_an_add_window_declines() {
    let (mut app, _, _) = app_with(vec![]);
    app.open_ask_local(vec!["https://example.com/a.zip".into()]);
    let card = app.asks[0].1;
    app.blur();
    assert!(input::ask_key(&mut app, card, ESC, none()));
    assert!(app.ask_answers.iter().any(|(c, r)| *c == card && r.is_empty()) || app.out.iter().any(|o| matches!(o, rdm_app::app::Out::CloseAsk(c) if *c == card)));
}

#[test]
fn language_and_theme_are_saved_in_the_engine_settings() {
    let (mut app, be, _) = app_with(vec![]);
    app.set_language(Lang::Fa);
    assert_eq!(app.lang, Lang::Fa);
    assert_eq!(be.0.borrow().settings.language, "fa");
    app.set_theme_mode(rdm_core::Theme::Dark);
    assert_eq!(be.0.borrow().settings.theme, rdm_core::Theme::Dark);
    assert!(app.theme.dark);
}

#[test]
fn field_keys_select_copy_and_undo_like_windows() {
    let (mut app, _, sys) = app_with(vec![]);
    focus_omni(&mut app);
    type_text(&mut app, "hello world");
    // Ctrl+Backspace deletes the last word
    assert!(input::key(&mut app, 0x08, ctrl()));
    assert_eq!(app.fields.text(FieldId::Omni), "hello ");
    // Ctrl+Z brings it back
    assert!(input::key(&mut app, 0x5A, ctrl()));
    assert_eq!(app.fields.text(FieldId::Omni), "hello world");
    // Ctrl+A, Ctrl+C copies all
    assert!(input::key(&mut app, 0x41, ctrl()));
    assert!(input::key(&mut app, 0x43, ctrl()));
    assert_eq!(sys.clip.borrow().as_deref(), Some("hello world"));
    // Shift+Home selects to the start; typing replaces the selection
    assert!(input::key(&mut app, 0x23, none())); // End
    assert!(input::key(&mut app, 0x24, shift())); // Shift+Home
    type_text(&mut app, "x");
    assert_eq!(app.fields.text(FieldId::Omni), "x");
}

#[test]
fn open_ask_local_emits_open_ask_and_isolates_card_fields() {
    let (mut app, _, _) = app_with(vec![]);
    app.open_ask_local(vec!["https://example.com/first.mp4".into()]);
    app.open_ask_local(vec!["https://example.com/second.mp4".into()]);
    assert_eq!(app.asks.len(), 2);
    let c1 = app.asks[0].1;
    let c2 = app.asks[1].1;
    assert_ne!(c1, c2);
    assert!(app.out.iter().any(|o| matches!(o, rdm_app::app::Out::OpenAsk(id) if *id == c1)));
    assert!(app.out.iter().any(|o| matches!(o, rdm_app::app::Out::OpenAsk(id) if *id == c2)));
    assert_eq!(app.fields.text(FieldId::AddName(c1, 0)), "first.mp4");
    assert_eq!(app.fields.text(FieldId::AddName(c2, 0)), "second.mp4");
    app.fields.set(FieldId::AddName(c1, 0), "renamed-first.mp4");
    app.fields.set(FieldId::AddLimit(c2), "5");
    assert_eq!(app.fields.text(FieldId::AddName(c2, 0)), "second.mp4");
    assert_eq!(app.fields.text(FieldId::AddLimit(c1)), "");
}

#[test]
fn proxy_credentials_with_special_chars_round_trip() {
    use rdm_app::settings_view::{proxy_from, proxy_parts};
    let p = proxy_from(2, "proxy.example.com:8080", "u:ser@x", "p@ss:w#d/1%2");
    let (k, host, user, pass) = proxy_parts(&p);
    assert_eq!(k, 2);
    assert_eq!(host, "proxy.example.com:8080");
    assert_eq!(user, "u:ser@x");
    assert_eq!(pass, "p@ss:w#d/1%2");
}
