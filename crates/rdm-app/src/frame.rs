//! One frame of a window: begin the motion clock, run the app's housekeeping, build the `Ui`, paint, keep the hits.
//! The live windows and the pictures tool both paint through here.

use crate::anim::Anims;
use crate::app::App;
use crate::gfx::{Canvas, R};
use crate::ui::{Hit, Ui};

pub struct Input {
    pub size: (f32, f32),
    pub hover: Option<Hit>,
    pub pressed: Option<Hit>,
    pub kb_focus: Option<Hit>,
    pub mouse: (f32, f32),
    pub active: bool,
}

pub struct Painted {
    pub hits: Vec<(R, Hit)>,
    pub ibeam: Vec<R>,
}

fn begin(app: &mut App, cv: &Canvas, a: &mut Anims) {
    a.begin();
    app.tick();
    cv.fa_ui.set(app.lang.fa());
    if let Some((_, t0)) = app.theme_from {
        if a.now - t0 < 0.3 {
            a.keep();
        } else {
            app.theme_from = None;
        }
    }
}

fn ui<'a, 'b>(app: &App, cv: &'a Canvas<'b>, a: &'a mut Anims, i: &Input) -> Ui<'a, 'b> {
    Ui {
        cv,
        t: app.current_theme(),
        a,
        hits: Vec::with_capacity(256),
        hover: i.hover,
        pressed: i.pressed,
        kb_focus: i.kb_focus,
        mouse: i.mouse,
        lang: app.lang,
        tr: app.t(),
        active: i.active,
        size: i.size,
        tip: None,
        cursor_ibeam: vec![],
    }
}

/// The main window.
pub fn main(app: &mut App, cv: &Canvas, a: &mut Anims, i: &Input) -> Painted {
    begin(app, cv, a);
    let mut u = ui(app, cv, a, i);
    crate::view::paint(app, &mut u);
    let hits = std::mem::take(&mut u.hits);
    let ibeam = std::mem::take(&mut u.cursor_ibeam);
    app.set_frame_hits(&hits, i.mouse);
    Painted { hits, ibeam }
}

/// An Add window showing card `card_id`. Returns the card's wanted height too.
pub fn ask(app: &mut App, cv: &Canvas, a: &mut Anims, i: &Input, card_id: u64, margin: f32) -> (Painted, f32) {
    begin(app, cv, a);
    let mut u = ui(app, cv, a, i);
    cv.clear(crate::gfx::C(0.0, 0.0, 0.0, 0.0));
    let mut want = 0.0;
    if let Some(pos) = app.asks.iter().position(|x| x.0.id == card_id) {
        let card = app.asks[pos].0.clone();
        let r = R::new(margin, margin, i.size.0 - margin * 2.0, 0.0);
        let t = u.t;
        // the window's card has its own shadow inside the see-through margin
        let hh = u.a.spring(crate::anim::key(("card-h", card.id)), 0.0, crate::anim::Spring::Snappy);
        if hh > 1.0 {
            u.cv.shadow(R::new(r.x, r.y, r.w, hh), 16.0, 8.0, margin - 2.0, t.shadow * 0.9);
        }
        want = crate::add_view::card(app, &mut u, &card, r, true);
        if let Some(ps) = app.popup.clone()
            && matches!(ps.p, crate::app::Popup::Drop(_) | crate::app::Popup::EditMenu(_))
        {
            u.hit(R::new(0.0, 0.0, i.size.0, i.size.1), Hit::Scrim);
            match ps.p {
                crate::app::Popup::Drop(d) => crate::details::dropdown_popup(app, &mut u, &ps, d),
                crate::app::Popup::EditMenu(f) => {
                    let rows = crate::view::edit_menu(app, f);
                    let r = crate::view::place(&u, ps.anchor, 230.0, crate::ui::menu_h(&rows), false);
                    u.menu(r, ps.t0, &rows, crate::anim::key("ask-edit"));
                }
                _ => {}
            }
        }
    }
    u.draw_tip();
    let hits = std::mem::take(&mut u.hits);
    let ibeam = std::mem::take(&mut u.cursor_ibeam);
    app.set_frame_hits(&hits, i.mouse);
    (Painted { hits, ibeam }, want)
}

/// The tray panel (`menu`: the right-click menu instead), opened at `t0`.
pub fn tray(app: &mut App, cv: &Canvas, a: &mut Anims, i: &Input, menu: bool, t0: f64) -> Painted {
    begin(app, cv, a);
    let mut u = ui(app, cv, a, i);
    cv.clear(crate::gfx::C(0.0, 0.0, 0.0, 0.0));
    let m = crate::tray_view::MARGIN;
    let r = R::new(m, m, i.size.0 - 2.0 * m, i.size.1 - 2.0 * m);
    if menu {
        crate::tray_view::menu(app, &mut u, r, t0);
    } else {
        crate::tray_view::panel(app, &mut u, r, t0);
    }
    u.draw_tip();
    let hits = std::mem::take(&mut u.hits);
    Painted { hits, ibeam: vec![] }
}
