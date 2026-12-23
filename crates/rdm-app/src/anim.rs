//! Motion: every curve and timing of the app in one place. Views ask the `Anims` store for values by key
//! (`fade`, `tween`, `spring`); a value that is still moving marks the frame as animating, so the window paints
//! again on the next compositor frame and stops (zero cost) once everything has settled.
//! Curves come from the Video Player (anim.rs) and the File Explorer (motion.rs).

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};

/// Durations in seconds.
pub const FAST: f32 = 0.09; // hover and press colour
pub const NORMAL: f32 = 0.17; // fades, small slides
pub const SLOW: f32 = 0.26; // pages, larger moves
pub const GLIDE: f32 = 0.45; // numbers and bars between engine ticks

static REDUCED: AtomicBool = AtomicBool::new(false);

/// Windows "Animation effects" off: slides become short fades.
pub fn set_reduced(v: bool) {
    REDUCED.store(v, Ordering::Relaxed);
}
pub fn reduced() -> bool {
    REDUCED.load(Ordering::Relaxed)
}

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

thread_local! {
    /// Time override for pictures and tests (this thread only).
    static FIXED: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Seconds since the app started (or the fixed time of a picture).
pub fn now() -> f64 {
    if let Some(t) = FIXED.with(Cell::get) {
        return t;
    }
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() + 1000.0
}

/// Pictures: freeze this thread's clock at `t` seconds (None = real time again).
pub fn fix_time(t: Option<f64>) {
    FIXED.with(|f| f.set(t));
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ease {
    /// cubic-bezier(.2,.8,.2,1): fast start, soft stop.
    Out,
    InOut,
    Linear,
    /// Light overshoot for pops.
    Back,
}

fn bezier(p1: f32, p2: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
}

fn bezier_d(p1: f32, p2: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * u * p1 + 6.0 * u * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

pub fn ease(e: Ease, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match e {
        Ease::Linear => t,
        Ease::InOut => t * t * (3.0 - 2.0 * t),
        Ease::Out => {
            let (x1, y1, x2, y2) = (0.2, 0.8, 0.2, 1.0);
            let mut s = t;
            for _ in 0..6 {
                let x = bezier(x1, x2, s) - t;
                let d = bezier_d(x1, x2, s);
                if x.abs() < 1e-4 || d.abs() < 1e-5 {
                    break;
                }
                s = (s - x / d).clamp(0.0, 1.0);
            }
            bezier(y1, y2, s)
        }
        Ease::Back => {
            let c1 = 1.4;
            let c3 = c1 + 1.0;
            let u = t - 1.0;
            1.0 + c3 * u * u * u + c1 * u * u
        }
    }
}

/// Spring kinds: (angular frequency rad/s, damping ratio).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spring {
    /// Critically damped, quick: selection, small moves.
    Snappy,
    /// A little bouncy (about 4 % overshoot): menus, thumbs, pills.
    Bouncy,
    /// Critically damped, soft: pages and large panels.
    Gentle,
}

impl Spring {
    fn params(self) -> (f32, f32) {
        match self {
            Spring::Snappy => (30.0, 1.0),
            Spring::Bouncy => (24.0, 0.72),
            Spring::Gentle => (18.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Tween {
    from: f32,
    to: f32,
    t0: f64,
    dur: f32,
    ease: Ease,
}

impl Tween {
    fn at(&self, now: f64) -> f32 {
        if self.dur <= 0.0 {
            return self.to;
        }
        let t = ((now - self.t0) as f32 / self.dur).clamp(0.0, 1.0);
        if t >= 1.0 { self.to } else { self.from + (self.to - self.from) * ease(self.ease, t) }
    }
    fn running(&self, now: f64) -> bool {
        self.dur > 0.0 && ((now - self.t0) as f32) < self.dur
    }
}

#[derive(Clone, Copy, Debug)]
struct Sp {
    v: f32,
    vel: f32,
    target: f32,
    t: f64,
}

struct Entry {
    kind: Kind,
    used: u64,
}

enum Kind {
    Tw(Tween),
    Sp(Sp),
}

/// Every moving value of one window, by key. A frame reads values through it; `animating()` tells whether
/// another frame is needed.
pub struct Anims {
    map: HashMap<u64, Entry>,
    frame: u64,
    pub now: f64,
    active: Cell<bool>,
    wake: Cell<f64>,
    /// where the last "still moving" came from (test log: what keeps the frame clock running)
    why: Cell<Option<&'static std::panic::Location<'static>>>,
    /// Pictures: every value is already at its target.
    pub instant: bool,
    /// What appears now is there at once (a whole page slides in with it).
    pub settled: bool,
    /// Height of the button lines in the opened row, as the last frame laid them out.
    pub last_flow: f32,
    /// Texts that change: key -> (the one before, the one now, when it changed).
    texts: HashMap<u64, (String, String, f64)>,
}

impl Default for Anims {
    fn default() -> Self {
        Anims { map: HashMap::new(), frame: 0, now: now(), active: Cell::new(false), wake: Cell::new(f64::INFINITY), why: Cell::new(None), instant: false, settled: false, texts: HashMap::new(), last_flow: 34.0 }
    }
}

/// A key for a moving value: hash anything that names it.
pub fn key<T: Hash>(t: T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

impl Anims {
    /// Start a frame: read the clock, forget values nobody read for a while.
    pub fn begin(&mut self) {
        self.now = now();
        self.frame += 1;
        self.active.set(false);
        self.wake.set(f64::INFINITY);
        if self.frame.is_multiple_of(600) {
            let f = self.frame;
            self.map.retain(|_, e| f - e.used < 600);
            if self.texts.len() > 800 {
                self.texts.clear();
            }
        }
    }

    /// Something moves this frame: paint again on the next frame.
    #[track_caller]
    pub fn keep(&self) {
        self.active.set(true);
        self.why.set(Some(std::panic::Location::caller()));
    }
    /// The code that asked for the last frame (tests).
    pub fn animating_keys(&self) -> String {
        if !self.active.get() {
            return String::new();
        }
        self.why.get().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default()
    }
    pub fn animating(&self) -> bool {
        self.active.get()
    }
    /// Ask for a one-shot paint at time `t` (a countdown, a fade that starts later).
    pub fn wake_at(&self, t: f64) {
        if t > self.now && t < self.wake.get() {
            self.wake.set(t);
        }
    }
    pub fn wake(&self) -> Option<f64> {
        let w = self.wake.get();
        w.is_finite().then_some(w)
    }

    /// Seconds since `t0`, keeping frames coming while `t < dur`.
    #[track_caller]
    pub fn since(&self, t0: f64, dur: f32) -> f32 {
        let t = (self.now - t0) as f32;
        if self.instant {
            return dur.max(t);
        }
        if t < dur {
            self.keep();
        }
        t
    }

    /// A value that glides to `target` over `dur` whenever the target changes. The first read snaps.
    #[track_caller]
    pub fn tween(&mut self, k: u64, target: f32, dur: f32, e: Ease) -> f32 {
        let now = self.now;
        let frame = self.frame;
        let instant = self.instant;
        let dur = if reduced() { dur.min(0.15) } else { dur };
        let e = if reduced() && e == Ease::Back { Ease::Out } else { e };
        let entry = self.map.entry(k).or_insert(Entry { kind: Kind::Tw(Tween { from: target, to: target, t0: now, dur: 0.0, ease: e }), used: frame });
        entry.used = frame;
        let tw = match &mut entry.kind {
            Kind::Tw(t) => t,
            other => {
                *other = Kind::Tw(Tween { from: target, to: target, t0: now, dur: 0.0, ease: e });
                let Kind::Tw(t) = other else { unreachable!() };
                t
            }
        };
        if instant {
            *tw = Tween { from: target, to: target, t0: now, dur: 0.0, ease: e };
            return target;
        }
        if (tw.to - target).abs() > 1e-5 {
            let cur = tw.at(now);
            *tw = Tween { from: cur, to: target, t0: now, dur, ease: e };
        }
        let v = tw.at(now);
        if tw.running(now) {
            self.keep();
        }
        v
    }

    /// A slow glide between two engine ticks (bars, numbers): it asks for a calm 30 frames a second, so a running
    /// download costs next to nothing.
    pub fn glide(&mut self, k: u64, target: f32) -> f32 {
        let was = (self.active.get(), self.why.get());
        let v = self.tween(k, target, GLIDE, Ease::Linear);
        if self.active.get() && !was.0 {
            self.active.set(false);
            self.why.set(was.1);
            self.wake_at(self.now + 1.0 / 31.0);
        }
        v
    }

    /// Like `tween`, but the first read starts from `from` (things that appear).
    #[track_caller]
    pub fn tween_from(&mut self, k: u64, from: f32, target: f32, dur: f32, e: Ease) -> f32 {
        if !self.map.contains_key(&k) && !self.instant {
            let dur = if reduced() { dur.min(0.15) } else { dur };
            self.map.insert(k, Entry { kind: Kind::Tw(Tween { from, to: target, t0: self.now, dur, ease: e }), used: self.frame });
        }
        self.tween(k, target, dur, e)
    }

    /// 0..1 that eases in when `on` and out when off (hover, press, open).
    #[track_caller]
    pub fn fade(&mut self, k: u64, on: bool, dur_in: f32, dur_out: f32) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        let cur = match self.map.get(&k) {
            Some(Entry { kind: Kind::Tw(t), .. }) => t.to,
            _ => target,
        };
        let dur = if target > cur { dur_in } else { dur_out };
        self.tween(k, target, dur, if on { Ease::Out } else { Ease::InOut })
    }

    /// Like `fade`, but the first read starts at 0 (things that appear with a fade).
    #[track_caller]
    pub fn appear(&mut self, k: u64, on: bool, dur: f32) -> f32 {
        if !self.map.contains_key(&k) && on {
            if self.settled {
                self.snap(k, 1.0);
                return 1.0;
            }
            return self.tween_from(k, 0.0, 1.0, dur, Ease::Out);
        }
        self.fade(k, on, dur, dur * 0.8)
    }

    /// A value that follows `target` with a spring (keeps its speed when the target moves again).
    #[track_caller]
    pub fn spring(&mut self, k: u64, target: f32, kind: Spring) -> f32 {
        let now = self.now;
        let frame = self.frame;
        if self.instant {
            self.map.insert(k, Entry { kind: Kind::Sp(Sp { v: target, vel: 0.0, target, t: now }), used: frame });
            return target;
        }
        if reduced() {
            return self.tween(k, target, 0.15, Ease::Out);
        }
        let entry = self.map.entry(k).or_insert(Entry { kind: Kind::Sp(Sp { v: target, vel: 0.0, target, t: now }), used: frame });
        entry.used = frame;
        let sp = match &mut entry.kind {
            Kind::Sp(s) => s,
            other => {
                *other = Kind::Sp(Sp { v: target, vel: 0.0, target, t: now });
                let Kind::Sp(s) = other else { unreachable!() };
                s
            }
        };
        sp.target = target;
        let (w, z) = kind.params();
        let mut dt = ((now - sp.t) as f32).clamp(0.0, 0.05);
        sp.t = now;
        while dt > 0.0 {
            let h = dt.min(0.004);
            let acc = w * w * (sp.target - sp.v) - 2.0 * z * w * sp.vel;
            sp.vel += acc * h;
            sp.v += sp.vel * h;
            dt -= h;
        }
        let scale = (sp.target.abs().max(1.0)) * 0.0005;
        let moving = if (sp.target - sp.v).abs() < scale.max(0.05) && sp.vel.abs() < 0.5 {
            sp.v = sp.target;
            sp.vel = 0.0;
            false
        } else {
            true
        };
        let v = sp.v;
        if moving {
            self.keep();
        }
        v
    }

    /// Like `spring`, but the first read starts at `from`.
    #[track_caller]
    pub fn spring_from(&mut self, k: u64, from: f32, target: f32, kind: Spring) -> f32 {
        if !self.map.contains_key(&k) && !self.instant {
            self.map.insert(k, Entry { kind: Kind::Sp(Sp { v: from, vel: 0.0, target, t: self.now }), used: self.frame });
        }
        self.spring(k, target, kind)
    }

    /// Jump a value to `v` (no motion), e.g. when a list is rebuilt.
    pub fn snap(&mut self, k: u64, v: f32) {
        self.map.insert(k, Entry { kind: Kind::Tw(Tween { from: v, to: v, t0: self.now, dur: 0.0, ease: Ease::Out }), used: self.frame });
    }

    /// A text that cross-fades when it changes: (the old one while it leaves, 0..1 of the way).
    #[track_caller]
    pub fn text(&mut self, k: u64, s: &str) -> (Option<String>, f32) {
        let now = self.now;
        let e = self.texts.entry(k).or_insert_with(|| (String::new(), s.to_string(), f64::MIN));
        if e.1 != s {
            e.0 = std::mem::replace(&mut e.1, s.to_string());
            e.2 = now;
        }
        let t = ((now - e.2) as f32 / 0.2).clamp(0.0, 1.0);
        if t >= 1.0 || self.instant {
            return (None, 1.0);
        }
        let old = e.0.clone();
        self.keep();
        (Some(old), ease(Ease::Out, t))
    }

    /// Seconds since the text under `k` changed last.
    pub fn text_age(&self, k: u64) -> f64 {
        self.texts.get(&k).map(|e| self.now - e.2).unwrap_or(f64::MAX)
    }

    pub fn forget(&mut self, k: u64) {
        self.map.remove(&k);
    }

    pub fn has(&self, k: u64) -> bool {
        self.map.contains_key(&k)
    }

    /// A repeating phase 0..1 with period `secs` (pulses, shimmer, spinners); keeps frames coming.
    #[track_caller]
    pub fn phase(&self, secs: f32) -> f32 {
        if self.instant {
            return 0.3;
        }
        self.keep();
        ((self.now / secs as f64).fract()) as f32
    }
}

/// Shake offset for an error, `t` seconds after it started (0 when done).
pub fn shake(t: f32) -> f32 {
    if !(0.0..0.36).contains(&t) || reduced() {
        return 0.0;
    }
    let k = 1.0 - t / 0.36;
    (t * 48.0).sin() * 6.0 * k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_hit_their_ends() {
        for e in [Ease::Out, Ease::InOut, Ease::Linear, Ease::Back] {
            assert!(ease(e, 0.0).abs() < 1e-3, "{e:?}");
            assert!((ease(e, 1.0) - 1.0).abs() < 1e-3, "{e:?}");
        }
        assert!(ease(Ease::Out, 0.5) > 0.7);
        assert!((0..100).map(|i| ease(Ease::Back, i as f32 / 100.0)).fold(0.0, f32::max) > 1.0);
    }

    fn at(a: &mut Anims, t: f64) {
        fix_time(Some(t));
        a.begin();
    }

    #[test]
    fn tween_glides_and_settles() {
        let mut a = Anims::default();
        at(&mut a, 10.0);
        assert_eq!(a.tween(1, 0.0, 0.2, Ease::Out), 0.0);
        assert!(!a.animating());
        at(&mut a, 10.0);
        a.tween(1, 1.0, 0.2, Ease::Out);
        at(&mut a, 10.1);
        let v = a.tween(1, 1.0, 0.2, Ease::Out);
        assert!(v > 0.0 && v < 1.0);
        assert!(a.animating());
        at(&mut a, 10.5);
        assert_eq!(a.tween(1, 1.0, 0.2, Ease::Out), 1.0);
        assert!(!a.animating(), "settled values stop the frames");
        fix_time(None);
    }

    #[test]
    fn spring_reaches_target_and_stops() {
        let mut a = Anims::default();
        let mut t = 50.0;
        at(&mut a, t);
        a.spring(7, 0.0, Spring::Bouncy);
        let mut peak = 0.0f32;
        for _ in 0..200 {
            t += 1.0 / 60.0;
            at(&mut a, t);
            let v = a.spring(7, 100.0, Spring::Bouncy);
            peak = peak.max(v);
            if !a.animating() {
                break;
            }
        }
        assert_eq!(a.spring(7, 100.0, Spring::Bouncy), 100.0);
        assert!(!a.animating());
        assert!(peak > 100.0 && peak < 110.0, "a little overshoot, never much: {peak}");
        fix_time(None);
    }

    #[test]
    fn fades_and_appear() {
        let mut a = Anims::default();
        at(&mut a, 5.0);
        assert_eq!(a.appear(3, true, 0.2), 0.0, "appears from nothing");
        at(&mut a, 5.1);
        let v = a.appear(3, true, 0.2);
        assert!(v > 0.3 && v < 1.0);
        at(&mut a, 6.0);
        assert_eq!(a.appear(3, true, 0.2), 1.0);
        at(&mut a, 6.0);
        a.fade(3, false, 0.1, 0.2);
        at(&mut a, 6.3);
        assert_eq!(a.fade(3, false, 0.1, 0.2), 0.0);
        let mut b = Anims { instant: true, ..Default::default() };
        b.begin();
        assert_eq!(b.appear(4, true, 0.2), 1.0, "pictures show the settled state");
        assert_eq!(b.spring(5, 40.0, Spring::Gentle), 40.0);
        fix_time(None);
    }

    #[test]
    fn shake_ends() {
        assert_eq!(shake(0.5), 0.0);
        assert!(shake(0.03).abs() > 0.5);
    }
}
