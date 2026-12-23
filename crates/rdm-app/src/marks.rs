//! The pictures drawn by hand: the app's own mark (an R whose leg is an arrow) and the side bar's
//! icons. `assets/icon.py` draws the same mark for the program file.

use crate::gfx::{C, Canvas, R};

const GROUND: (u32, u32) = (0x1FB3B8, 0x0A5470);

/// The ground of the mark.
pub fn ground(cv: &Canvas, r: R) {
    let k = r.w / 256.0;
    cv.fill_round_grad(r, r.w * 0.235, (r.x + 30.0 * k, r.y), (r.r() - 36.0 * k, r.b()), &[(0.0, C::hex(GROUND.0)), (1.0, C::hex(GROUND.1))]);
}

/// The app's mark, for small sizes.
pub fn logo(cv: &Canvas, r: R) {
    ground(cv, r);
    let k = r.w / 256.0;
    let p = |x: f32, y: f32| (r.x + x * k, r.y + y * k);
    let (x, top, bot, rad, w, c) = (72.0, 58.0, 198.0, 40.0, 32.0 * k, C::hex(0xFFFFFF));
    // stem and bowl
    let mut b = vec![p(x, bot), p(x, top)];
    b.extend((0..=16).map(|i| {
        let a = i as f32 / 16.0 * std::f32::consts::PI;
        p(x + 52.0 + rad * a.sin(), top + rad - rad * a.cos())
    }));
    b.push(p(x, top + 2.0 * rad));
    cv.polyline(&b, 1.0, c, w);
    // the leg ends in an arrow head
    cv.polyline(&[p(x + 52.0, top + 2.0 * rad), p(196.0, bot)], 1.0, c, w);
    cv.polyline(&[p(196.0, bot - 50.0), p(196.0, bot), p(146.0, bot)], 1.0, c, w);
}

/// A window with a side bar; the bar fills while it is open (`open` 0..1).
pub fn pane(cv: &Canvas, r: R, open: f32, c: C) {
    let b = r.center(17.0, 13.0);
    let x = b.x + 5.8;
    cv.push_clip_round(b, 3.2);
    cv.fill(R::new(b.x, b.y, x - b.x, b.h), c.fade(0.45 * open));
    cv.pop_layer();
    cv.stroke_round(b, 3.2, c, 1.1);
    cv.line(x, b.y, x, b.b(), c, 1.1);
}

/// Downloads: an arrow into a tray. While something comes in, the tray fills with how far it all is (`pct` 0..1).
pub fn downloads(cv: &Canvas, r: R, k: f32, pct: Option<f32>, c: C) {
    let (x, y, w) = (r.cx(), r.cy(), 1.4 * k);
    let p = |a: f32, b: f32| (x + a * k, y + b * k);
    let tray = [p(-7.6, 2.6), p(-7.6, 5.4), p(-7.0, 7.0), p(-5.4, 7.6), p(5.4, 7.6), p(7.0, 7.0), p(7.6, 5.4), p(7.6, 2.6)];
    cv.polyline(&tray, 1.0, if pct.is_some() { c.fade(0.32) } else { c }, w);
    if let Some(v) = pct {
        cv.polyline(&tray, v.clamp(0.03, 1.0), c, w * 1.3);
    }
    cv.polyline(&[p(0.0, -8.0), p(0.0, 3.0)], 1.0, c, w);
    cv.polyline(&[p(-4.0, -0.8), p(0.0, 3.2), p(4.0, -0.8)], 1.0, c, w);
}
