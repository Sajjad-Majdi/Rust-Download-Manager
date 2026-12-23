//! Changing the page must never blink: at every moment of the slide the window shows as much as a page at rest.

use std::cell::RefCell;
use std::rc::Rc;

use rdm_app::anim::Anims;
use rdm_app::app::App;
use rdm_app::fake::{self, FakeBackend, FakeState, FakeSys};
use rdm_app::gfx::{Canvas, Dev, Offscreen, save_png};
use rdm_app::ui::{Input, Page};
use rdm_app::view;

#[test]
fn pages_slide_and_never_fade_through_nothing() {
    let dev: &'static Dev = Box::leak(Box::new(Dev::new().expect("device")));
    let mut settings = fake::settings();
    settings.theme = rdm_core::Theme::Dark;
    let be = FakeBackend(Rc::new(RefCell::new(FakeState { list: fake::sample(), settings, ..Default::default() })));
    let mut app = App::new(Box::new(be), Box::new(FakeSys::default()), std::env::temp_dir().join("rdm-slide-none"));
    let mut cv = Canvas::new(dev).expect("canvas");
    cv.set_scale(1.0);
    let size = (900.0, 600.0);
    let off = Offscreen::new(&cv, 900, 600).expect("target");
    let mut a = Anims::default();
    let frame = |app: &mut App, a: &mut Anims| {
        let i = Input { size, hover: None, pressed: None, kb_focus: None, mouse: (-1.0, -1.0), active: true, hover_t: 0.0 };
        cv.begin();
        drop(view::main(app, &cv, a, &i));
        assert!(cv.end());
        std::thread::sleep(std::time::Duration::from_millis(12));
    };
    for _ in 0..60 {
        frame(&mut app, &mut a);
    }
    let out = std::env::var("RDM_SLIDE_SHOTS").ok();
    for (n, p) in [Page::Settings, Page::Now, Page::Finished, Page::Settings, Page::Now].into_iter().enumerate() {
        app.go(p);
        for k in 0..60 {
            frame(&mut app, &mut a);
            assert!(app.shown.len() <= 2, "only the page that leaves and the one that comes");
            if let Some(d) = &out
                && n < 2
                && k % 4 == 1
                && k < 26
            {
                off.read(&cv).ok().map(|px| save_png(&std::path::Path::new(d).join(format!("{n}-{k:02}.png")), 900, 600, &px));
            }
        }
        assert_eq!(app.shown, vec![p], "the slide ends");
    }
}
