//! The app's own icon, for the windows and the notification area, and its two short pictures there:
//! light that falls through the icon while something downloads, and a tick when a download is finished.
//! Both are drawn here point by point, so a frame costs next to nothing.

use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

/// The program's own icon (resource 1).
pub fn app_icon(size: i32) -> Option<HICON> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let h = LoadImageW(Some(inst.into()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).ok()?;
        Some(HICON(h.0))
    }
}

/// How long the tick stays, in seconds.
pub const TICK: f64 = 2.0;
/// One fall of light and the rest after it, in seconds.
const FALL: f64 = 1.1;
const ROUND: f64 = 1.7;

type Rgb = [f32; 3];
const TOP: Rgb = [31.0, 179.0, 184.0];
const END: Rgb = [10.0, 84.0, 112.0];
const GREEN_TOP: Rgb = [74.0, 222.0, 128.0];
const GREEN_END: Rgb = [15.0, 138.0, 80.0];
const DARK: Rgb = [7.0, 44.0, 58.0];
const LIGHT: Rgb = [170.0, 255.0, 244.0];
const WHITE: Rgb = [255.0, 255.0, 255.0];

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// How much of each point a shape covers (0..1). `inside` gets the 256-unit square of `icon.py`.
fn cover(n: usize, inside: impl Fn(f32, f32) -> bool) -> Vec<f32> {
    const S: usize = 4;
    let k = 256.0 / (n * S) as f32;
    (0..n * n)
        .map(|i| {
            let hits = (0..S * S).filter(|s| inside(((i % n * S + s % S) as f32 + 0.5) * k, ((i / n * S + s / S) as f32 + 0.5) * k)).count();
            hits as f32 / (S * S) as f32
        })
        .collect()
}

fn near(pts: &[(f32, f32)], x: f32, y: f32, r: f32) -> bool {
    pts.windows(2).any(|s| {
        let ((ax, ay), (bx, by)) = (s[0], s[1]);
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
        let (ex, ey) = (x - ax - dx * t, y - ay - dy * t);
        ex * ex + ey * ey <= r * r
    })
}

/// Draws the frames for one size.
pub struct Frames {
    n: usize,
    tile: Vec<f32>,
    mark: Vec<f32>,
}

impl Frames {
    pub fn new(size: i32) -> Frames {
        let n = size.clamp(16, 64) as usize;
        // the same numbers as in assets/icon.py
        let small = n <= 24;
        let (pad, rad) = if small { (4.0, 52.0) } else { (10.0, 58.0) };
        let tile = cover(n, |x, y| {
            let (dx, dy) = (((x - 128.0).abs() - (128.0 - pad - rad)).max(0.0), ((y - 128.0).abs() - (128.0 - pad - rad)).max(0.0));
            dx * dx + dy * dy <= rad * rad
        });
        let (x0, top, bot, r, w, tip, wing) = if small { (72.0, 58.0, 198.0, 40.0, 32.0, 196.0, 50.0) } else { (78.0, 62.0, 196.0, 39.0, 27.0, 192.0, 47.0) };
        let cx: f32 = x0 + 52.0;
        let mut b = vec![(x0, bot), (x0, top)];
        b.extend((0..=16).map(|i| {
            let a = i as f32 / 16.0 * std::f32::consts::PI;
            (cx + r * a.sin(), top + r - r * a.cos())
        }));
        b.push((x0, top + 2.0 * r));
        let leg = [(cx, top + 2.0 * r), (tip, bot)];
        let head = [(tip, bot - wing), (tip, bot), (tip - wing, bot)];
        let mark = cover(n, |x, y| near(&b, x, y, w / 2.0) || near(&leg, x, y, w / 2.0) || near(&head, x, y, w / 2.0));
        Frames { n, tile, mark }
    }

    fn paint(&self, point: impl Fn(usize, f32, f32) -> Rgb) -> Vec<u8> {
        let n = self.n;
        let mut out = vec![0u8; n * n * 4];
        for i in 0..n * n {
            let (x, y) = (((i % n) as f32 + 0.5) / n as f32, ((i / n) as f32 + 0.5) / n as f32);
            let c = point(i, x, y);
            for (o, v) in [c[2], c[1], c[0], self.tile[i] * 255.0].into_iter().enumerate() {
                out[i * 4 + o] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
        out
    }

    fn slope(x: f32, y: f32) -> f32 {
        ((x * 256.0 - 30.0) * 190.0 + (y * 256.0 - 10.0) * 236.0) / (190.0 * 190.0 + 236.0 * 236.0)
    }

    /// While something downloads: the ground is bright up to how far it all is, and light falls through it.
    /// `t`: seconds since it began, `None` holds still (animations are off in Windows). BGRA, straight alpha.
    pub fn loading(&self, done: Option<f64>, t: Option<f64>) -> Vec<u8> {
        let edge = 1.0 - done.unwrap_or(1.0).clamp(0.0, 1.0) as f32;
        let fall = t.map(|t| (t % ROUND / FALL) as f32).filter(|f| *f < 1.0).map(|f| -0.15 + 1.5 * f);
        self.paint(|i, x, y| {
            let g = mix(TOP, END, Self::slope(x, y));
            let left = ((edge - y) * self.n as f32 + 0.5).clamp(0.0, 1.0);
            let mut c = mix(g, DARK, 0.62 * left);
            if let Some(f) = fall {
                // a short front below, a long tail above
                let d = f - y;
                let a = if d < 0.0 { 1.0 + d / 0.10 } else { 1.0 - d / 0.38 };
                c = mix(c, LIGHT, 0.65 * a.max(0.0));
            }
            mix(c, WHITE, self.mark[i])
        })
    }

    /// A download is finished: the ground turns green and a tick stands in for the R, then the icon is back.
    pub fn finished(&self, t: f64) -> Vec<u8> {
        let ease = |a: f64, b: f64| {
            let v = ((t - a) / (b - a)).clamp(0.0, 1.0) as f32;
            v * v * (3.0 - 2.0 * v)
        };
        let on = ease(0.0, 0.25) * (1.0 - ease(TICK - 0.35, TICK));
        // it comes in small, a little too big for a moment, then rests
        let p = ((t - 0.1) / 0.45).clamp(0.0, 1.0) as f32 - 1.0;
        let k = (1.0 + 2.7 * p * p * p + 1.7 * p * p).max(0.05);
        let pts = [(66.0, 134.0), (110.0, 178.0), (192.0, 86.0)].map(|(x, y): (f32, f32)| (128.0 + (x - 128.0) * k, 128.0 + (y - 128.0) * k));
        let tick = cover(self.n, |x, y| near(&pts, x, y, 18.0 * k));
        self.paint(|i, x, y| {
            let s = Self::slope(x, y);
            let g = mix(mix(TOP, END, s), mix(GREEN_TOP, GREEN_END, s), on);
            mix(mix(g, WHITE, self.mark[i] * (1.0 - on)), WHITE, tick[i] * on)
        })
    }

    pub fn icon(&self, bgra: &[u8]) -> Option<HICON> {
        let n = self.n;
        // the old style mask is not looked at when the picture has its own alpha
        let mask = vec![0u8; n.div_ceil(16) * 2 * n];
        unsafe { CreateIcon(None, n as i32, n as i32, 1, 32, mask.as_ptr(), bgra.as_ptr()).ok() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_move_and_come_back_to_the_icon() {
        for size in [16, 24, 32] {
            let f = Frames::new(size);
            let rest = f.loading(None, None);
            assert_eq!(rest.len(), (size * size * 4) as usize);
            assert_ne!(f.loading(Some(0.5), None), rest, "how far it is shows");
            assert_ne!(f.loading(None, Some(0.5)), rest, "the light falls");
            assert_eq!(f.loading(None, Some(FALL + 0.1)), rest, "and rests");
            assert_ne!(f.finished(1.0), rest);
            assert_eq!(f.finished(TICK), rest, "the end of the tick is the icon again");
            assert!(f.icon(&rest).is_some_and(|i| unsafe { DestroyIcon(i) }.is_ok()));
        }
    }
}
