//! Colours. The chosen accent tints the whole window in tonal steps (background, surfaces, lines and text all
//! carry its hue). Light has nothing pure white; dark is tinted, a few steps above black. State and file-type
//! colours are fixed hues so they read the same under every accent.

use crate::gfx::C;

/// The accents Settings offers (the first is the default, the approved Isfahan turquoise).
pub const ACCENTS: [(&str, u32, u32); 6] = [
    // (key, colour in dark, colour in light)
    ("turquoise", 0x2EC4B6, 0x0F8F84),
    ("ocean", 0x5B9DFF, 0x2468D8),
    ("violet", 0x9A86FF, 0x6A4FE6),
    ("rose", 0xF27AA6, 0xC63E72),
    ("ember", 0xF5935A, 0xC95A1E),
    ("moss", 0x86C46A, 0x4C8A2E),
];

pub fn accent_index(key: &str) -> usize {
    ACCENTS.iter().position(|a| a.0 == key).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// Window background (also the title bar).
    pub bg: C,
    /// Raised: an opened row card, the add card, popovers.
    pub surface: C,
    /// Menus and floating pills (one step above `surface`).
    pub surface2: C,
    /// Inside text fields.
    pub field: C,
    /// Hairlines and quiet borders.
    pub line: C,
    /// Field borders and stronger lines.
    pub line2: C,
    /// Hover plate.
    pub hover: C,
    /// Pressed plate.
    pub press: C,
    /// Selected row plate.
    pub sel: C,
    pub text: C,
    pub text2: C,
    pub text3: C,
    pub accent: C,
    /// Brighter accent: connection heads, glows.
    pub accent_hi: C,
    /// Text on an accent fill.
    pub on_accent: C,
    /// Accent wash for tinted fills (selection, active tab).
    pub accent_soft: C,
    pub later: C,
    pub warn: C,
    pub fail: C,
    pub done: C,
    pub wait: C,
    pub paused: C,
    pub track: C,
    pub shadow: f32,
    pub scrim: C,
}

fn hsl(h: f32, s: f32, l: f32) -> C {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h / 60.0).rem_euclid(6.0);
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    C(r + m, g + m, b + m, 1.0)
}

fn hue_of(c: C) -> f32 {
    let (r, g, b) = (c.0, c.1, c.2);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    if d < 1e-4 {
        return 180.0;
    }
    let h = if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    h.rem_euclid(360.0)
}

impl Theme {
    pub fn new(dark: bool, accent: usize) -> Theme {
        let (_, ad, al) = ACCENTS[accent.min(ACCENTS.len() - 1)];
        let accent = C::hex(if dark { ad } else { al });
        let h = hue_of(accent);
        if dark {
            Theme {
                dark,
                bg: hsl(h, 0.24, 0.085),
                surface: hsl(h, 0.21, 0.122),
                surface2: hsl(h, 0.2, 0.15),
                field: hsl(h, 0.24, 0.07),
                line: hsl(h, 0.16, 0.19),
                line2: hsl(h, 0.14, 0.27),
                hover: hsl(h, 0.3, 0.8).a(0.065),
                press: hsl(h, 0.3, 0.8).a(0.11),
                sel: accent.a(0.13),
                text: hsl(h, 0.14, 0.93),
                text2: hsl(h, 0.1, 0.70),
                text3: hsl(h, 0.08, 0.50),
                accent,
                accent_hi: accent.mix(C(1.0, 1.0, 1.0, 1.0), 0.45),
                on_accent: hsl(h, 0.5, 0.08),
                accent_soft: accent.a(0.16),
                later: C::hex(0x8F96FF),
                warn: C::hex(0xF2B347),
                fail: C::hex(0xFF7D70),
                done: C::hex(0x52D08E),
                wait: C::hex(0x95A6B8),
                paused: C::hex(0xD9BA8E),
                track: hsl(h, 0.2, 0.2),
                shadow: 0.55,
                scrim: hsl(h, 0.3, 0.03).a(0.5),
            }
        } else {
            Theme {
                dark,
                bg: hsl(h, 0.30, 0.925),
                surface: hsl(h, 0.36, 0.962),
                surface2: hsl(h, 0.42, 0.972),
                field: hsl(h, 0.40, 0.972),
                line: hsl(h, 0.18, 0.855),
                line2: hsl(h, 0.16, 0.76),
                hover: hsl(h, 0.4, 0.2).a(0.055),
                press: hsl(h, 0.4, 0.2).a(0.10),
                sel: accent.a(0.12),
                text: hsl(h, 0.32, 0.12),
                text2: hsl(h, 0.13, 0.36),
                text3: hsl(h, 0.09, 0.52),
                accent,
                accent_hi: accent.mix(C(1.0, 1.0, 1.0, 1.0), 0.35),
                on_accent: hsl(h, 0.5, 0.975),
                accent_soft: accent.a(0.13),
                later: C::hex(0x5A5FD8),
                warn: C::hex(0xB06F12),
                fail: C::hex(0xD0453A),
                done: C::hex(0x1C9656),
                wait: C::hex(0x5E6E80),
                paused: C::hex(0x95744A),
                track: hsl(h, 0.22, 0.85),
                shadow: 0.22,
                scrim: hsl(h, 0.3, 0.1).a(0.25),
            }
        }
    }

    /// Every colour of `self` blended towards `o` (theme and accent changes cross-fade).
    pub fn mix(&self, o: &Theme, t: f32) -> Theme {
        if t <= 0.0 {
            return *self;
        }
        if t >= 1.0 {
            return *o;
        }
        Theme {
            dark: if t < 0.5 { self.dark } else { o.dark },
            bg: self.bg.mix(o.bg, t),
            surface: self.surface.mix(o.surface, t),
            surface2: self.surface2.mix(o.surface2, t),
            field: self.field.mix(o.field, t),
            line: self.line.mix(o.line, t),
            line2: self.line2.mix(o.line2, t),
            hover: self.hover.mix(o.hover, t),
            press: self.press.mix(o.press, t),
            sel: self.sel.mix(o.sel, t),
            text: self.text.mix(o.text, t),
            text2: self.text2.mix(o.text2, t),
            text3: self.text3.mix(o.text3, t),
            accent: self.accent.mix(o.accent, t),
            accent_hi: self.accent_hi.mix(o.accent_hi, t),
            on_accent: self.on_accent.mix(o.on_accent, t),
            accent_soft: self.accent_soft.mix(o.accent_soft, t),
            later: self.later.mix(o.later, t),
            warn: self.warn.mix(o.warn, t),
            fail: self.fail.mix(o.fail, t),
            done: self.done.mix(o.done, t),
            wait: self.wait.mix(o.wait, t),
            paused: self.paused.mix(o.paused, t),
            track: self.track.mix(o.track, t),
            shadow: self.shadow + (o.shadow - self.shadow) * t,
            scrim: self.scrim.mix(o.scrim, t),
        }
    }

    /// Colour of a file type (tile tint and glyph).
    pub fn kind(&self, cat: &str) -> C {
        let c = match cat {
            "video" => 0x8B5CF6,
            "music" => 0xE0559A,
            "document" => 0x3B82F6,
            "archive" => 0xE29A12,
            "program" => 0x13A97A,
            "image" => 0x0AAFCB,
            _ => 0x8B98AA,
        };
        let c = C::hex(c);
        if self.dark { c.mix(C(1.0, 1.0, 1.0, 1.0), 0.18) } else { c.mix(C(0.0, 0.0, 0.0, 1.0), 0.08) }
    }
}

/// Segoe Fluent Icons glyph of a file type.
pub fn kind_glyph(cat: &str) -> u32 {
    match cat {
        "video" => 0xE714,
        "music" => 0xE8D6,
        "document" => 0xE8A5,
        "archive" => 0xF012,
        "program" => 0xE7B8,
        "image" => 0xE91B,
        _ => 0xE7C3,
    }
}

/// Glyph codes used across the app (Segoe Fluent Icons).
pub mod ico {
    pub const PAUSE: u32 = 0xE769;
    pub const PLAY: u32 = 0xE768;
    pub const RETRY: u32 = 0xE72C;
    pub const LINK: u32 = 0xE71B;
    pub const SEARCH: u32 = 0xE721;
    pub const SETTINGS: u32 = 0xE713;
    pub const BACK: u32 = 0xE72B;
    pub const CLOSE: u32 = 0xE711;
    pub const MIN: u32 = 0xE921;
    pub const MAX: u32 = 0xE922;
    pub const RESTORE: u32 = 0xE923;
    pub const WIN_CLOSE: u32 = 0xE8BB;
    pub const MORE: u32 = 0xE712;
    pub const FOLDER: u32 = 0xE8B7;
    pub const OPEN_FILE: u32 = 0xE8E5;
    pub const MOON: u32 = 0xE708;
    pub const DOWNLOAD: u32 = 0xE896;
    pub const CHECK: u32 = 0xE73E;
    pub const DELETE: u32 = 0xE74D;
    pub const COPY: u32 = 0xE8C8;
    pub const PASTE: u32 = 0xE77F;
    pub const CUT: u32 = 0xE8C6;
    pub const UNDO: u32 = 0xE7A7;
    pub const SELECT_ALL: u32 = 0xE8B3;
    pub const EYE: u32 = 0xE890;
    pub const EYE_OFF: u32 = 0xED1A;
    pub const DOWN: u32 = 0xE70D;
    pub const UP: u32 = 0xE70E;
    pub const RIGHT: u32 = 0xE76C;
    pub const GLOBE: u32 = 0xE774;
    pub const WARN: u32 = 0xE7BA;
    pub const SPEED: u32 = 0xEC4A;
    pub const SORT: u32 = 0xE8CB;
    pub const CLEAR: u32 = 0xE894;
    pub const RENAME: u32 = 0xE8AC;
    pub const CALENDAR: u32 = 0xE787;
    pub const CLOCK: u32 = 0xE823;
    pub const POWER: u32 = 0xE7E8;
    pub const ADD: u32 = 0xE710;
    pub const MINUS: u32 = 0xE738;
    pub const LIST: u32 = 0xEA37;
    pub const SHIELD: u32 = 0xEA18;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lum(c: C) -> f32 {
        0.2126 * c.0 + 0.7152 * c.1 + 0.0722 * c.2
    }

    #[test]
    fn nothing_pure_white_and_dark_is_tinted() {
        for a in 0..ACCENTS.len() {
            let l = Theme::new(false, a);
            for c in [l.bg, l.surface, l.surface2, l.field] {
                assert!(lum(c) < 0.985, "light surfaces are never pure white");
                assert!((c.0 - c.1).abs() + (c.1 - c.2).abs() > 0.01, "light surfaces carry the accent hue");
            }
            let d = Theme::new(true, a);
            assert!(lum(d.bg) > 0.03 && lum(d.bg) < 0.13, "dark is a few steps above black");
            assert!((d.bg.0 - d.bg.1).abs() + (d.bg.1 - d.bg.2).abs() > 0.005, "dark is tinted");
            assert!(lum(d.text) - lum(d.bg) > 0.6 && lum(l.bg) - lum(l.text) > 0.6, "text reads in both themes");
        }
    }

    #[test]
    fn accent_tints_the_window() {
        let a = Theme::new(false, 0);
        let b = Theme::new(false, 3);
        assert_ne!(a.bg, b.bg);
        assert!((hue_of(a.bg) - hue_of(a.accent)).abs() < 2.0);
        let m = a.mix(&b, 0.5);
        assert!(m.bg != a.bg && m.bg != b.bg);
        assert_eq!(a.mix(&b, 1.0), b);
    }
}
