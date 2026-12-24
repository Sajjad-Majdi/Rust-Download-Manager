//! Every colour of the app, worked out from one accent hue in OKLCH steps: the whole window carries the tint, light
//! is never pure white, dark stays a few steps above black. A change of theme or accent blends (`mix`).

use crate::gfx::C;

/// The accents to choose from: key, hue in degrees, chroma factor.
pub const ACCENTS: [(&str, f32, f32); 8] = [
    ("turquoise", 205.0, 1.0),
    ("blue", 252.0, 1.1),
    ("violet", 296.0, 1.1),
    ("rose", 356.0, 1.05),
    ("coral", 36.0, 1.05),
    ("amber", 76.0, 1.0),
    ("green", 154.0, 1.0),
    ("slate", 250.0, 0.32),
];

pub fn accent_index(key: &str) -> usize {
    ACCENTS.iter().position(|a| a.0 == key).unwrap_or(DEFAULT_ACCENT)
}

/// Blue.
pub const DEFAULT_ACCENT: usize = 1;
static NOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(DEFAULT_ACCENT);

/// The accent the window wears now, for other threads (the browser extension asks for it).
pub fn set_accent_now(k: usize) {
    NOW.store(k.min(ACCENTS.len() - 1), std::sync::atomic::Ordering::Relaxed);
}

pub fn accent_now() -> &'static str {
    ACCENTS[NOW.load(std::sync::atomic::Ordering::Relaxed)].0
}

/// OKLCH to sRGB (clipped to the gamut by lowering the chroma).
pub fn lch(l: f32, c: f32, h: f32) -> C {
    let mut c = c;
    for _ in 0..24 {
        let (r, g, b) = lin(l, c, h);
        let ok = |v: f32| (-0.002..=1.002).contains(&v);
        if ok(r) && ok(g) && ok(b) {
            break;
        }
        c *= 0.93;
    }
    let (r, g, b) = lin(l, c, h);
    let gm = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
    };
    C(gm(r), gm(g), gm(b), 1.0)
}

fn lin(l: f32, c: f32, h: f32) -> (f32, f32, f32) {
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    (
        4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_,
        -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_4 * s_,
        -0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_,
    )
}

macro_rules! theme {
    ($($f:ident),* $(,)?) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct Theme { pub dark: bool, $(pub $f: C),* }
        impl Theme {
            /// Between two themes (`t` 0..1), for the blend when the theme or the accent changes.
            pub fn mix(&self, o: &Theme, t: f32) -> Theme {
                let mut m = Theme { dark: if t < 0.5 { self.dark } else { o.dark }, $($f: self.$f.mix(o.$f, t)),* };
                if self.dark != o.dark {
                    // light to dark: the texts change at once in the middle; blended they would sink into the grey
                    let s = if t < 0.5 { self } else { o };
                    (m.text, m.text2, m.text3, m.on_accent, m.bad_text, m.warn_text) = (s.text, s.text2, s.text3, s.on_accent, s.bad_text, s.warn_text);
                }
                m
            }
        }
    };
}

theme! {
    // surfaces, back to front
    bg, card, card_hi, raised, field, scrim,
    // lines
    line, line2,
    // text
    text, text2, text3,
    // progress: track, done, the working tip, done but still
    track, fill, tip, still,
    // accent for controls, and text on it
    accent, accent_hi, on_accent, tint, tint_hi,
    // failed
    bad, bad_text, bad_bg,
    // warnings
    warn_text, warn_bg,
    good,
    sel, row_hi, row_sel,
}

impl Theme {
    pub fn new(dark: bool, accent: usize) -> Theme {
        let (_, h, k) = ACCENTS[accent.min(ACCENTS.len() - 1)];
        let t = |l: f32, c: f32| lch(l, c * k, h);
        if dark {
            Theme {
                dark,
                bg: t(0.236, 0.019),
                card: t(0.284, 0.025),
                card_hi: t(0.306, 0.028),
                raised: t(0.318, 0.029),
                field: t(0.262, 0.023),
                scrim: t(0.13, 0.02).a(0.5),
                line: t(0.335, 0.028),
                line2: t(0.43, 0.036),
                text: t(0.96, 0.010),
                text2: t(0.80, 0.022),
                text3: t(0.72, 0.026),
                track: t(0.37, 0.034),
                fill: t(0.745, 0.118),
                tip: t(0.93, 0.06),
                still: t(0.56, 0.040),
                accent: t(0.795, 0.115),
                accent_hi: t(0.85, 0.10),
                on_accent: t(0.215, 0.05),
                tint: t(0.378, 0.048),
                tint_hi: t(0.425, 0.054),
                bad: lch(0.72, 0.155, 25.0),
                bad_text: lch(0.80, 0.115, 25.0),
                bad_bg: lch(0.295, 0.040, 22.0),
                warn_text: lch(0.87, 0.11, 85.0),
                warn_bg: lch(0.325, 0.045, 80.0),
                good: lch(0.82, 0.14, 155.0),
                sel: t(0.80, 0.115).a(0.34),
                row_hi: t(0.90, 0.04).a(0.055),
                row_sel: t(0.80, 0.10).a(0.13),
            }
        } else {
            Theme {
                dark,
                bg: t(0.950, 0.013),
                card: t(0.982, 0.007),
                card_hi: t(0.990, 0.005),
                raised: t(0.985, 0.006),
                field: t(0.975, 0.008),
                scrim: t(0.45, 0.04).a(0.26),
                line: t(0.895, 0.020),
                line2: t(0.80, 0.032),
                text: t(0.255, 0.035),
                text2: t(0.42, 0.042),
                text3: t(0.485, 0.040),
                track: t(0.885, 0.026),
                fill: t(0.595, 0.118),
                tip: t(0.40, 0.095),
                still: t(0.70, 0.045),
                accent: t(0.515, 0.108),
                accent_hi: t(0.455, 0.103),
                on_accent: t(0.985, 0.008),
                tint: t(0.905, 0.036),
                tint_hi: t(0.875, 0.048),
                bad: lch(0.57, 0.185, 27.0),
                bad_text: lch(0.475, 0.170, 27.0),
                bad_bg: lch(0.945, 0.024, 20.0),
                warn_text: lch(0.42, 0.095, 70.0),
                warn_bg: lch(0.935, 0.055, 88.0),
                good: lch(0.50, 0.12, 155.0),
                sel: t(0.70, 0.11).a(0.42),
                row_hi: t(0.35, 0.06).a(0.045),
                row_sel: t(0.55, 0.11).a(0.12),
            }
        }
    }
}

/// WCAG contrast of two opaque colours.
pub fn contrast(a: C, b: C) -> f32 {
    let l = |c: C| {
        let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * f(c.0) + 0.7152 * f(c.1) + 0.0722 * f(c.2)
    };
    let (x, y) = (l(a), l(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_readable_on_every_surface_for_every_accent() {
        for dark in [false, true] {
            for (i, a) in ACCENTS.iter().enumerate() {
                let t = Theme::new(dark, i);
                let over = |b: C, c: C| C(b.0 + (c.0 - b.0) * c.3, b.1 + (c.1 - b.1) * c.3, b.2 + (c.2 - b.2) * c.3, 1.0);
                for (n, bg) in [("bg", t.bg), ("card", t.card), ("raised", t.raised), ("field", t.field), ("selected", over(t.bg, t.row_sel)), ("tint", t.tint)] {
                    for (m, fg) in [("text", t.text), ("text2", t.text2), ("text3", t.text3)] {
                        if n == "tint" && m == "text3" {
                            continue;
                        }
                        let c = contrast(fg, bg);
                        assert!(c >= 4.5, "{m} on {n}, dark {dark}, {}: {c:.2}", a.0);
                    }
                }
                assert!(contrast(t.on_accent, t.accent) >= 4.5, "on accent, dark {dark}, {}", a.0);
                for bg in [t.bad_bg, t.bg, t.card] {
                    assert!(contrast(t.bad_text, bg) >= 4.5, "bad text");
                }
                assert!(contrast(t.warn_text, t.warn_bg) >= 4.5, "warn text");
                assert!(contrast(t.fill, t.track) >= 1.9, "bar on track, dark {dark}, {}: {:.2}", a.0, contrast(t.fill, t.track));
                // nothing pure white or black
                for c in [t.bg, t.card, t.card_hi, t.raised, t.field] {
                    assert!(c.0.min(c.1).min(c.2) > 0.05 && c != C(1.0, 1.0, 1.0, 1.0));
                }
            }
        }
    }
}
