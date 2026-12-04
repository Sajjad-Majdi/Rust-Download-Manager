//! `rdm-app --screenshots [dir]`: renders the window with sample downloads to
//! PNG files, without a display. For checking the design.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use rdm_core::{Checksum, DownloadId, DownloadInfo, Lane, SegmentView, Status};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::fmt::{self, Lang};
use crate::view;
use crate::{AddInfo, AppWindow, Fmt, ToastData, Ui};

struct Headless {
    win: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.win.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

const GB: u64 = 1024 * 1024 * 1024;
const MB: u64 = 1024 * 1024;

fn segs(total: u64, parts: &[(f64, f64, f64, bool)]) -> Vec<SegmentView> {
    let t = total as f64;
    parts
        .iter()
        .map(|&(s, p, e, active)| SegmentView {
            start: (s * t) as u64,
            pos: (p * t) as u64,
            end: (e * t) as u64,
            active,
        })
        .collect()
}

fn sample() -> Vec<DownloadInfo> {
    let now = chrono::Local::now().timestamp();
    let base = |id: u64, name: &str, cat: &str, status: Status| DownloadInfo {
        id: DownloadId(id),
        url: format!("https://downloads.example.org/files/{name}"),
        file_name: Some(name.into()),
        path: Some(PathBuf::from(format!(r"C:\Users\you\Downloads\{name}"))),
        category: cat.into(),
        status,
        lane: Lane::Now,
        total: None,
        downloaded: 0,
        speed: 0.0,
        eta: None,
        connections: 8,
        resumable: true,
        segments: vec![],
        error: None,
        checksum: None,
        checksum_ok: None,
        speed_limit: 0,
        added_at: now - id as i64 * 60,
        completed_at: None,
    };
    let iso_total = 5_046_586_573;
    let mut iso = base(1, "ubuntu-24.04.2-desktop-amd64.iso", "archive", Status::Running);
    iso.total = Some(iso_total);
    iso.downloaded = 2_254_857_830;
    iso.speed = 12.4 * MB as f64;
    iso.eta = Some(225);
    iso.added_at = now;
    iso.segments = segs(
        iso_total,
        &[
            (0.0, 0.125, 0.125, false),
            (0.125, 0.21, 0.25, true),
            (0.25, 0.33, 0.375, true),
            (0.375, 0.44, 0.5, true),
            (0.5, 0.57, 0.625, true),
            (0.625, 0.69, 0.75, true),
            (0.75, 0.80, 0.875, true),
            (0.875, 0.93, 1.0, true),
        ],
    );
    let mut film = base(2, "Nature-Documentary-2160p.mkv", "video", Status::Running);
    film.total = Some(3 * GB + 300 * MB);
    film.downloaded = 1_100 * MB;
    film.speed = 6.1 * MB as f64;
    film.eta = Some(370);
    film.segments = segs(film.total.unwrap(), &[(0.0, 0.25, 0.25, false), (0.25, 0.4, 0.5, true), (0.5, 0.6, 0.75, true), (0.75, 0.85, 1.0, true)]);
    let mut pod = base(3, "Podcast-Episode-142.mp3", "music", Status::Paused);
    pod.total = Some(86 * MB);
    pod.downloaded = 52 * MB;
    pod.segments = segs(pod.total.unwrap(), &[(0.0, 0.6, 1.0, false)]);
    let mut blender = base(4, "blender-4.3.2-windows-x64.msi", "program", Status::Queued);
    blender.lane = Lane::Later;
    blender.total = Some(372 * MB);
    let mut report = base(5, "Annual-Report-2025.pdf", "document", Status::Completed);
    report.total = Some(14 * MB + 300 * 1024);
    report.downloaded = report.total.unwrap();
    report.completed_at = Some(now - 3600);
    report.checksum = Checksum::parse("sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08");
    report.checksum_ok = Some(true);
    let mut photos = base(6, "photos-backup-2024.zip", "archive", Status::Failed);
    photos.total = Some(2 * GB);
    photos.downloaded = 700 * MB;
    photos.error = Some("HTTP 403: access denied (the link may have expired)".into());
    photos.segments = segs(photos.total.unwrap(), &[(0.0, 0.35, 1.0, false)]);
    let mut wall = base(7, "mountain-wallpaper-8k.png", "image", Status::Completed);
    wall.total = Some(23 * MB);
    wall.downloaded = wall.total.unwrap();
    wall.completed_at = Some(now - 26 * 3600);
    vec![iso, film, pod, blender, report, photos, wall]
}

struct Shot {
    app: AppWindow,
    win: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
    dir: PathBuf,
}

impl Shot {
    fn advance(&self, ms: u64) {
        for _ in 0..(ms / 16) {
            self.clock.set(self.clock.get() + Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
        }
    }

    fn save(&self, name: &str, width: u32, height: u32) {
        self.win.set_size(slint::PhysicalSize::new(width, height));
        self.win.request_redraw();
        self.advance(1200);
        let mut buf = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
        self.win.draw_if_needed(|r| {
            r.render(&mut buf, width as usize);
        });
        let mut img = image::RgbaImage::new(width, height);
        for (i, p) in buf.iter().enumerate() {
            img.put_pixel(i as u32 % width, i as u32 / width, image::Rgba([p.red, p.green, p.blue, 255]));
        }
        let path = self.dir.join(format!("{name}.png"));
        img.save(&path).expect("save png");
        println!("{}", path.display());
    }

    fn fill(&self, lang: Lang, dark: bool) {
        let a = &self.app;
        let ui = a.global::<Ui>();
        ui.set_fa(lang.fa());
        ui.set_dark(dark);
        ui.set_live(true);
        let list = sample();
        let items: Vec<_> = list.iter().map(|i| view::item(i, lang)).collect();
        a.set_items(ModelRc::new(VecModel::from(items)));
        let mut counts = [0; 4];
        for i in &list {
            counts[view::tab_of(i) as usize] += 1;
        }
        a.set_tab_counts(ModelRc::new(VecModel::from(vec![0, counts[1], counts[2], counts[3]])));
        let cats: Vec<SharedString> = view::CATEGORIES
            .iter()
            .filter(|c| list.iter().any(|i| i.category == **c))
            .map(|c| (*c).into())
            .collect();
        a.set_cats(ModelRc::new(VecModel::from(cats)));
        let speed = 18.5 * MB as f64;
        a.set_speed_text(fmt::speed(speed, lang).into());
        let spark: Vec<f64> = (0..40).map(|i| 12.0 + 6.0 * ((i as f64) / 4.0).sin() + (i as f64 / 6.0)).collect();
        a.set_spark(view::sparkline(&spark).into());
        a.set_status_text(view::status_text(2, 0, lang).into());
        a.set_limit_options(ModelRc::new(VecModel::from(view::limit_options(lang))));
        a.set_limit_index(0);
        a.set_limit_text(view::tr(lang, "No limit", "بدون محدودیت").into());
        let later = view::tr(lang, "Later", "بعداً");
        a.set_later_text(format!("{later}{}{}", view::sep(lang), fmt::clock(120, lang)).into());
        a.set_later_count(1);
        a.set_version(env!("CARGO_PKG_VERSION").into());
        a.set_s_lang(lang.fa() as i32);
        a.set_s_folder(r"C:\Users\you\Downloads".into());
        a.set_s_sort(true);
        a.set_browser_ready(true);
        a.set_sch_on(true);
        a.set_tab(0);
        a.set_expanded_id(-1);
        a.set_add_open(false);
        a.set_settings_open(false);
        a.set_later_open(false);
        a.set_speed_open(false);
        a.set_clip_url("".into());
        a.set_toasts(ModelRc::new(VecModel::from(Vec::<ToastData>::new())));
    }
}

pub fn run(dir: Option<PathBuf>) {
    let dir = dir.unwrap_or_else(|| PathBuf::from("screenshots"));
    std::fs::create_dir_all(&dir).expect("create screenshot folder");
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(Headless { win: win.clone(), clock: clock.clone() })).expect("platform");
    let app = AppWindow::new().expect("window");
    let f = app.global::<Fmt>();
    f.on_time(|m, fa| fmt::clock(m as i64, if fa { Lang::Fa } else { Lang::En }).into());
    f.on_int(|n, fa| fmt::int(n as i64, if fa { Lang::Fa } else { Lang::En }).into());
    app.show().expect("show");
    let s = Shot { app, win, clock, dir };
    let (w, h) = (1000, 660);

    for (lang, ln) in [(Lang::En, "en"), (Lang::Fa, "fa")] {
        for (dark, th) in [(false, "light"), (true, "dark")] {
            s.fill(lang, dark);
            s.save(&format!("list-{ln}-{th}"), w, h);
        }

        s.fill(lang, false);
        s.app.set_expanded_id(1);
        s.save(&format!("expanded-{ln}"), w, h);

        s.fill(lang, false);
        s.app.set_clip_url("https://cdn.example.net/releases/app-setup-2.4.exe".into());
        s.app.set_toasts(ModelRc::new(VecModel::from(vec![ToastData {
            id: 1,
            text: (if lang.fa() { "دانلود شد: Annual-Report-2025.pdf" } else { "Done: Annual-Report-2025.pdf" }).into(),
            kind: 1,
            action: view::tr(lang, "Open", "باز کن").into(),
            target: 0,
        }])));
        s.save(&format!("clip-toast-{ln}"), w, h);

        s.fill(lang, false);
        s.app.set_add_name("Fedora-Workstation-Live-x86_64-41.iso".into());
        s.app.set_add_info(AddInfo {
            state: 1,
            url: "https://download.example.org/fedora/41/Fedora-Workstation-Live-x86_64-41.iso".into(),
            name: "Fedora-Workstation-Live-x86_64-41.iso".into(),
            meta: fmt::size(2_300_000_000, lang).into(),
            category: "archive".into(),
            folder: r"C:\Users\you\Downloads\Compressed".into(),
            resumable: true,
            ..Default::default()
        });
        s.app.set_add_open(true);
        s.save(&format!("add-{ln}"), w, h);
        s.app.set_add_more(true);
        s.save(&format!("add-more-{ln}"), w, h);

        s.fill(lang, false);
        s.app.set_settings_open(true);
        s.save(&format!("settings-{ln}"), w, h);

        s.fill(lang, true);
        s.app.set_later_open(true);
        s.save(&format!("later-{ln}-dark"), w, h);

        s.fill(lang, false);
        s.app.set_speed_open(true);
        s.save(&format!("speed-{ln}"), w, h);

        s.fill(lang, false);
        s.app.set_items(ModelRc::new(VecModel::from(Vec::new())));
        s.app.set_cats(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
        s.app.set_speed_text("".into());
        s.app.set_spark("".into());
        s.app.set_status_text("".into());
        s.save(&format!("empty-{ln}"), w, h);
    }
    s.fill(Lang::En, false);
    s.save("small-en", 720, 480);
}
