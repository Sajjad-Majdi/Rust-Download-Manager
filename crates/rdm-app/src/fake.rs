//! An engine and a system in memory, with downloads copied from real ones (real file names, sizes, mirrors), for
//! the pictures tool and the UI tests. Actions change the records the way the engine does.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rdm_core::{
    AddRequest, DownloadId, DownloadInfo, ErrorKind, FileProbe, Lane, ProxyConfig, Queue, QueueId, QueueState, RetryInfo, Route, SegmentView, Settings, Source,
    SourceKind, StartMode, Status,
};

use crate::api::{Backend, Sys};

#[derive(Default)]
pub struct FakeState {
    pub list: Vec<DownloadInfo>,
    pub settings: Settings,
    /// The queues that run.
    pub running: Vec<QueueId>,
    pub removed: Vec<(usize, DownloadInfo)>,
    pub probes: Vec<(AddRequest, u64)>,
    pub log: Vec<String>,
    pub next: u64,
}

#[derive(Clone, Default)]
pub struct FakeBackend(pub Rc<RefCell<FakeState>>);

fn find(st: &mut FakeState, id: DownloadId) -> Result<&mut DownloadInfo, String> {
    st.list.iter_mut().find(|i| i.id == id).ok_or_else(|| format!("download {} not found", id.0))
}

impl Backend for FakeBackend {
    fn list(&self) -> Vec<DownloadInfo> {
        self.0.borrow().list.clone()
    }
    fn settings(&self) -> Settings {
        self.0.borrow().settings.clone()
    }
    fn queues(&self) -> Vec<QueueState> {
        let st = self.0.borrow();
        st.settings.queues.iter().map(|q| QueueState { queue: q.clone(), running: st.running.contains(&q.id) }).collect()
    }
    fn add_queue(&self, name: &str) -> Result<QueueId, String> {
        let mut st = self.0.borrow_mut();
        let name = name.trim();
        if name.is_empty() || st.settings.queues.iter().any(|q| q.name.to_lowercase() == name.to_lowercase()) {
            return Err("there is a queue with this name".into());
        }
        let id = st.settings.queues.iter().map(|q| q.id).max().unwrap_or(1) + 1;
        st.settings.queues.push(Queue { id, name: name.into(), ..Default::default() });
        Ok(id)
    }
    fn update_queue(&self, q: Queue) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        let old = st.settings.queues.iter_mut().find(|x| x.id == q.id).ok_or("no such queue")?;
        *old = q;
        Ok(())
    }
    fn remove_queue(&self, id: QueueId) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        st.settings.queues.retain(|q| q.id != id || id == rdm_core::DEFAULT_QUEUE);
        for i in st.list.iter_mut().filter(|i| i.queue == Some(id)) {
            i.queue = Some(rdm_core::DEFAULT_QUEUE);
        }
        Ok(())
    }
    fn update_settings(&self, s: Settings) -> Result<(), String> {
        self.0.borrow_mut().settings = s;
        Ok(())
    }
    fn pause(&self, id: DownloadId) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        st.log.push(format!("pause {}", id.0));
        let i = find(&mut st, id)?;
        if matches!(i.status, Status::Running | Status::Queued | Status::Failed) {
            i.status = Status::Paused;
            i.speed = 0.0;
            i.retry = None;
            for s in i.segments.iter_mut() {
                s.active = false;
            }
        }
        Ok(())
    }
    fn resume(&self, id: DownloadId) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        st.log.push(format!("resume {}", id.0));
        let i = find(&mut st, id)?;
        if matches!(i.status, Status::Paused | Status::Failed | Status::Queued) {
            i.status = Status::Running;
            i.lane = Lane::Now;
            i.error = None;
            i.error_kind = None;
        }
        Ok(())
    }
    fn start_now(&self, id: DownloadId) -> Result<(), String> {
        self.resume(id)
    }
    fn pause_all(&self) {
        self.0.borrow_mut().running.clear();
        let ids: Vec<DownloadId> = self.0.borrow().list.iter().map(|i| i.id).collect();
        for id in ids {
            let _ = self.pause(id);
        }
    }
    fn remove(&self, id: DownloadId, delete_file: bool) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        st.log.push(format!("remove {} {delete_file}", id.0));
        let pos = st.list.iter().position(|i| i.id == id).ok_or("not found")?;
        let i = st.list.remove(pos);
        st.removed.push((pos, i));
        Ok(())
    }
    fn undo_remove(&self, id: DownloadId) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        st.log.push(format!("undo {}", id.0));
        let p = st.removed.iter().position(|r| r.1.id == id).ok_or("not found")?;
        let (pos, i) = st.removed.remove(p);
        let at = pos.min(st.list.len());
        st.list.insert(at, i);
        Ok(())
    }
    fn set_queue(&self, id: DownloadId, queue: QueueId) -> Result<(), String> {
        find(&mut self.0.borrow_mut(), id)?.queue = Some(queue);
        Ok(())
    }
    fn set_lane(&self, id: DownloadId, lane: Lane) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        let i = find(&mut st, id)?;
        i.lane = lane;
        if lane == Lane::Later && i.status == Status::Running {
            i.status = Status::Queued;
            i.speed = 0.0;
        }
        Ok(())
    }
    fn move_to(&self, id: DownloadId, index: usize) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        let pos = st.list.iter().position(|i| i.id == id).ok_or("not found")?;
        let i = st.list.remove(pos);
        let at = index.min(st.list.len());
        st.list.insert(at, i);
        Ok(())
    }
    fn rename(&self, id: DownloadId, name: &str) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        let i = find(&mut st, id)?;
        if name.trim().is_empty() {
            return Err("the name is empty".into());
        }
        i.file_name = Some(name.trim().into());
        Ok(())
    }
    fn move_to_folder(&self, id: DownloadId, dir: PathBuf) {
        let mut st = self.0.borrow_mut();
        st.log.push(format!("move_folder {} {}", id.0, dir.display()));
        if let Ok(i) = find(&mut st, id) {
            let name = i
                .file_name
                .clone()
                .or_else(|| i.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| crate::model::name_from_url(&i.url));
            i.path = Some(dir.join(name));
        }
    }
    fn set_link(&self, id: DownloadId, url: &str) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        find(&mut st, id)?.url = url.into();
        Ok(())
    }
    fn set_speed_limit(&self, id: DownloadId, bps: u64) -> Result<(), String> {
        let mut st = self.0.borrow_mut();
        find(&mut st, id)?.speed_limit = bps;
        Ok(())
    }
    fn set_global_limit(&self, bps: u64) -> Result<(), String> {
        self.0.borrow_mut().settings.speed_limit = bps;
        Ok(())
    }
    fn start_queue(&self, id: QueueId) {
        let mut st = self.0.borrow_mut();
        st.running.push(id);
        for i in st.list.iter_mut().filter(|i| i.queue.unwrap_or(rdm_core::DEFAULT_QUEUE) == id && matches!(i.status, Status::Paused | Status::Failed)) {
            i.status = Status::Queued;
            i.lane = Lane::Later;
            i.error = None;
            i.error_kind = None;
        }
    }
    fn stop_queue(&self, id: QueueId) {
        let mut st = self.0.borrow_mut();
        st.running.retain(|q| *q != id);
        for i in st.list.iter_mut().filter(|i| i.queue.unwrap_or(rdm_core::DEFAULT_QUEUE) == id && (i.retry.is_some() || matches!(i.status, Status::Running | Status::Queued))) {
            i.status = Status::Queued;
            i.lane = Lane::Later;
            i.speed = 0.0;
            i.retry = None;
        }
    }
    fn verify(&self, id: DownloadId, checksum: &str) -> Result<(), String> {
        let ck = rdm_core::Checksum::parse(checksum).ok_or_else(|| format!("invalid checksum: {checksum}"))?;
        let mut st = self.0.borrow_mut();
        let i = find(&mut st, id)?;
        i.checksum = Some(ck);
        i.checksum_ok = Some(true);
        Ok(())
    }
    fn add(&self, req: AddRequest) -> Result<DownloadId, String> {
        if !(req.url.starts_with("http://") || req.url.starts_with("https://")) {
            return Err(format!("invalid URL: {}", req.url));
        }
        let mut st = self.0.borrow_mut();
        st.next += 1;
        let id = DownloadId(1000 + st.next);
        let name = req.file_name.clone().unwrap_or_else(|| crate::model::name_from_url(&req.url));
        let mut i = info(id.0, &name, "other", None, 0, Status::Queued);
        i.url = req.url.clone();
        i.category = crate::model::cat_of_ext(name.rsplit_once('.').map(|x| x.1).unwrap_or("")).into();
        i.status = if req.start == StartMode::Paused { Status::Paused } else { Status::Queued };
        i.lane = if req.start == StartMode::Later { Lane::Later } else { Lane::Now };
        i.queue = Some(req.queue.unwrap_or(rdm_core::DEFAULT_QUEUE));
        i.source = req.source.clone();
        st.log.push(format!("add {}", req.url));
        st.list.push(i);
        Ok(id)
    }
    fn find_duplicates(&self, url: &str, name: Option<&str>) -> Vec<DownloadInfo> {
        self.0
            .borrow()
            .list
            .iter()
            .filter(|i| i.url == url || (name.is_some() && i.status == Status::Completed && i.file_name.as_deref() == name))
            .cloned()
            .collect()
    }
    fn probe(&self, req: AddRequest, tag: u64) {
        self.0.borrow_mut().probes.push((req, tag));
    }
    fn test_proxy(&self, _proxy: ProxyConfig, _tag: u64) {}
    fn check_update(&self) {}
    fn get_update(&self, _offer: crate::update::Offer) {}
    fn log_path(&self) -> PathBuf {
        PathBuf::from("engine.log")
    }
    fn check_files(&self) {}
}

#[derive(Clone, Default)]
pub struct FakeSys {
    pub clip: Rc<RefCell<Option<String>>>,
    pub opened: Rc<RefCell<Vec<String>>>,
    pub dark: bool,
    pub bridge: [bool; 2],
}

impl Sys for FakeSys {
    fn open(&self, path: &Path) {
        self.opened.borrow_mut().push(format!("open {}", path.display()));
    }
    fn show_in_folder(&self, path: &Path) {
        self.opened.borrow_mut().push(format!("folder {}", path.display()));
    }
    fn open_url(&self, url: &str) {
        self.opened.borrow_mut().push(format!("url {url}"));
    }
    fn clipboard(&self) -> Option<String> {
        self.clip.borrow().clone()
    }
    fn set_clipboard(&self, text: &str) {
        *self.clip.borrow_mut() = Some(text.into());
    }
    fn pick_folder(&self, _start: &Path) -> Option<PathBuf> {
        None
    }
    fn set_autostart(&self, _on: bool) {}
    fn free_space(&self, _dir: &Path) -> Option<u64> {
        Some(118 * 1024 * 1024 * 1024)
    }
    fn bridge_state(&self) -> [bool; 2] {
        self.bridge
    }
    fn register_bridge(&self) -> bool {
        true
    }
    fn extension_dir(&self) -> Option<PathBuf> {
        None
    }
    fn cli_path(&self) -> Option<PathBuf> {
        Some(PathBuf::from(r"C:\Users\You\AppData\Local\Programs\RDM\cli\rdm.exe"))
    }
    fn system_dark(&self) -> bool {
        self.dark
    }
}

/// A download record.
pub fn info(id: u64, name: &str, cat: &str, total: Option<u64>, done: u64, status: Status) -> DownloadInfo {
    DownloadInfo {
        id: DownloadId(id),
        url: format!("https://mirrors.example.org/pub/{}", name.replace(' ', "%20")),
        file_name: Some(name.into()),
        path: Some(PathBuf::from(format!(r"C:\Users\You\Downloads\{name}"))),
        category: cat.into(),
        status,
        lane: Lane::Now,
        queue: None,
        total,
        downloaded: done,
        speed: 0.0,
        eta: None,
        connections: 0,
        resumable: true,
        segments: vec![],
        error: None,
        error_kind: None,
        retry: None,
        file_missing: false,
        route: Route::Default,
        source: Source::default(),
        referrer: None,
        checksum: None,
        checksum_ok: None,
        speed_limit: 0,
        added_at: chrono::Local::now().timestamp() - 3600,
        completed_at: None,
        active_ms: 0,
        finishing: false,
    }
}

const GB: u64 = 1024 * 1024 * 1024;
const MB: u64 = 1024 * 1024;

/// Segments for a running download: `n` connections, each with its head somewhere in its part.
fn split(total: u64, done_frac: f64, n: usize, active: usize) -> Vec<SegmentView> {
    let part = total / n as u64;
    (0..n)
        .map(|k| {
            let start = part * k as u64;
            let end = if k + 1 == n { total } else { start + part };
            let f = (done_frac + (k as f64 * 0.37).sin() * 0.18).clamp(0.02, 0.98);
            let pos = start + ((end - start) as f64 * f) as u64;
            SegmentView { start, pos, end, active: k < active }
        })
        .collect()
}

/// A busy queue and a history, copied in shape from real downloads.
pub fn sample() -> Vec<DownloadInfo> {
    let now = chrono::Local::now().timestamp();
    let mut v = vec![];
    let mut a = info(1, "ubuntu-24.04.1-desktop-amd64.iso", "archive", Some(6_114_656_256), 0, Status::Running);
    a.url = "https://mirrors.aliyun.com/ubuntu-releases/24.04.1/ubuntu-24.04.1-desktop-amd64.iso".into();
    a.segments = split(6_114_656_256, 0.38, 8, 6);
    a.downloaded = 6_114_656_256 - a.segments.iter().map(|s| s.end - s.pos).sum::<u64>();
    a.speed = 12.4 * MB as f64;
    a.eta = Some(285);
    a.connections = 8;
    v.push(a);
    let mut b = info(2, "Tears.of.Steel.2160p.mkv", "video", Some(9 * GB / 2), 0, Status::Running);
    b.segments = split(9 * GB / 2, 0.71, 4, 4);
    b.downloaded = 9 * GB / 2 - b.segments.iter().map(|s| s.end - s.pos).sum::<u64>();
    b.speed = 3.2 * MB as f64;
    b.eta = Some(540);
    b.connections = 4;
    v.push(b);
    let mut c = info(3, "node-v24.11.0-x64.msi", "program", None, 0, Status::Running);
    c.url = "https://npmmirror.com/mirrors/node/v24.11.0/node-v24.11.0-x64.msi".into();
    v.push(c);
    let mut d = info(4, "The Rust Programming Language.pdf", "document", Some(14 * MB), 3 * MB, Status::Running);
    d.retry = Some(RetryInfo { attempt: 3, of: 8, in_secs: 8, whole: true });
    v.push(d);
    let mut e = info(5, "photos-2026-11.zip", "archive", Some(2 * GB), 900 * MB, Status::Failed);
    e.error_kind = Some(ErrorKind::LinkExpired);
    e.error = Some("403".into());
    e.referrer = Some("https://drive.example.com/folder/photos".into());
    v.push(e);
    let mut f = info(6, "VSCodeUserSetup-x64-1.106.0.exe", "program", Some(102 * MB), 102 * MB, Status::Verifying);
    f.checksum = rdm_core::Checksum::parse("sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08");
    v.push(f);
    v.push(info(7, "gradle-9.2-bin.zip", "archive", Some(140 * MB), 0, Status::Queued));
    v.push(info(8, "android-studio-2026.1.1-windows.exe", "program", Some(1_300 * MB), 0, Status::Queued));
    let mut g = info(9, "گزارش سالانه ۱۴۰۴.pdf", "document", Some(48 * MB), 22 * MB, Status::Paused);
    g.segments = vec![SegmentView { start: 0, pos: 22 * MB, end: 48 * MB, active: false }];
    v.push(g);
    let mut h = info(10, "dataset-train-00001-of-00008.parquet", "other", Some(512 * MB), 0, Status::Queued);
    h.source = Source { kind: SourceKind::Agent, by: Some("Claude".into()) };
    v.push(h);
    let mut l1 = info(11, "debian-13.2.0-amd64-netinst.iso", "archive", Some(754 * MB), 0, Status::Queued);
    l1.lane = Lane::Later;
    l1.queue = Some(rdm_core::DEFAULT_QUEUE);
    v.push(l1);
    let mut l2 = info(12, "Big.Buck.Bunny.4K.60fps.mp4", "video", Some(3 * GB), 0, Status::Queued);
    l2.lane = Lane::Later;
    l2.queue = Some(rdm_core::DEFAULT_QUEUE);
    v.push(l2);
    // history
    let fin = [
        (20, "Rust Taskbar setup 0.4.19.exe", "program", 3 * MB, now - 1200, false, Some(true)), // time not known
        (21, "Vazirmatn-v33.003.zip", "archive", 31 * MB, now - 5400, false, None),
        (22, "سخنرانی کامل.mp3", "music", 64 * MB, now - 86_400 - 3600, false, None),
        (23, "wallpaper-isfahan-8k.jpg", "image", 22 * MB, now - 86_400 * 3, false, None),
        (24, "LibreOffice_25.8.2_Win_x86-64.msi", "program", 350 * MB, now - 86_400 * 9, true, None),
        (25, "thesis-final-v7.docx", "document", 2 * MB, now - 86_400 * 20, false, None),
    ];
    for (id, n, cat, size, at, missing, ck) in fin {
        let mut i = info(id, n, cat, Some(size), size, Status::Completed);
        i.completed_at = Some(at);
        i.added_at = at - 300;
        i.active_ms = if id == 20 { 0 } else { size / (2100 + id * 410) };
        i.file_missing = missing;
        i.checksum_ok = ck;
        if ck.is_some() {
            i.checksum = rdm_core::Checksum::parse("sha256:2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae");
        }
        v.push(i);
    }
    v
}

pub fn probe_of(name: &str, size: u64, resumable: bool) -> FileProbe {
    let cat = crate::model::cat_of_ext(name.rsplit_once('.').map(|x| x.1).unwrap_or(""));
    FileProbe {
        file_name: name.into(),
        size: Some(size),
        resumable,
        category: cat.into(),
        folder: PathBuf::from(format!(r"C:\Users\You\Downloads\{}", match cat {
            "video" => "Video",
            "music" => "Music",
            "document" => "Documents",
            "archive" => "Compressed",
            "program" => "Programs",
            "image" => "Images",
            _ => "",
        })),
        mime: None,
    }
}

pub fn settings() -> Settings {
    Settings {
        download_dir: PathBuf::from(r"C:\Users\You\Downloads"),
        language: "en".into(),
        theme: rdm_core::Theme::Light,
        ..Settings::default()
    }
}
