//! 文件夹扫描和分类。
//!
//! - 只列这一层（计划第 8 节第 1 项）：子文件夹作为一项列出，点进去再扫。
//! - 隐藏的文件夹和浮光自己的项目包不列（UI-20261216-02 变更单 2，见 [`skip_folder`]）；隐藏的照片文件照旧列出。
//! - 先列文件名，**不读任何文件的内容**；大小和修改时间来自列目录本身。
//! - 按扩展名分为照片（RAW 和普通图片）、视频、其他。视频和其他只列名字。
//! - 忽略 Mac 留下的 `._文件名` 和 `.DS_Store`，以及本程序的临时文件。
//! - 边扫边给：第一批最多 [`ScanOptions::first_batch`] 项就送出，之后按批送出；可以暂停、继续、取消。
//! - 列目录卡住时（网络路径），消费方在 [`ScanOptions::stall_timeout`] 后收到"超时"，扫描被放弃。
use crate::{
    backend::RawKind,
    error::{ErrorKind, IoError, Op},
    fs::{Fs, TEMP_SUFFIX},
    location::SourcePath,
    project::is_package,
};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// RAW 格式的扩展名（小写）。是否真能解码由内核在运行时报告。
pub const RAW_EXTENSIONS: &[&str] = &[
    "arw", "srf", "sr2", "cr2", "cr3", "crw", "nef", "nrw", "raf", "orf", "rw2", "pef", "dng", "srw", "x3f", "3fr",
    "iiq", "rwl", "erf", "mef", "mos", "kdc", "dcr", "raw",
];
/// 普通图片的扩展名（小写）。
pub const RASTER_EXTENSIONS: &[&str] =
    &["jpg", "jpeg", "jpe", "png", "tif", "tiff", "heic", "heif", "hif", "webp", "avif", "bmp", "jxl"];
/// 视频的扩展名（小写）。只列名字，不读内容。
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "avi", "mts", "m2ts", "mkv", "wmv", "mpg", "mpeg", "3gp", "webm", "flv", "mxf", "insv", "lrv",
];

/// 一项的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    Folder,
    /// 照片；`raw` 为真表示 RAW 格式
    Photo {
        raw: bool,
    },
    /// 视频：只列名字
    Video,
    /// 其他文件：只列名字
    Other,
}

/// 按名字分类；返回 None 表示应当忽略（不出现在列表里）。
pub fn classify_name(name: &str, is_dir: bool) -> Option<EntryKind> {
    if name == ".DS_Store" || name.starts_with("._") {
        return None;
    }
    if name.starts_with('.') && name.ends_with(TEMP_SUFFIX) {
        return None;
    }
    if is_dir {
        return Some(EntryKind::Folder);
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    Some(if RAW_EXTENSIONS.contains(&ext.as_str()) {
        EntryKind::Photo { raw: true }
    } else if RASTER_EXTENSIONS.contains(&ext.as_str()) {
        EntryKind::Photo { raw: false }
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        EntryKind::Video
    } else {
        EntryKind::Other
    })
}

/// 这个子文件夹是不是不该列出来：名字以 `.` 开头（所有系统）、带系统的"隐藏"属性（Windows）、是浮光的项目包。
/// 只管扫描时列不列，用户自己直接选这样的文件夹照常打开。
fn skip_folder(name: &str, hidden: bool) -> bool {
    hidden || name.starts_with('.') || is_package(Path::new(name))
}

/// 扫描到的一项。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanEntry {
    /// 显示用的名字（不是合法 Unicode 的部分会被替换）
    pub name: String,
    #[serde(skip)]
    pub path: PathBuf,
    pub kind: EntryKind,
    pub size: Option<u64>,
    /// Unix 毫秒
    pub modified_ms: Option<i64>,
}

/// 扫描过程中送出的事件。
#[derive(Clone, Debug)]
pub enum ScanEvent {
    Batch(Vec<ScanEntry>),
    /// 正常结束。`listed` 是列出的项数，`ignored` 是被忽略的项数（`._*`、`.DS_Store`、隐藏的文件夹等）
    Finished {
        listed: usize,
        ignored: usize,
    },
    Failed(IoError),
    Cancelled,
}

/// 扫描的选项。
#[derive(Clone, Debug)]
pub struct ScanOptions {
    /// 第一批的项数上限：凑够就先送出去，让界面尽快有东西显示
    pub first_batch: usize,
    /// 之后每批的项数上限
    pub batch: usize,
    /// 距上一次送出超过这么久，也把手里的先送出去
    pub flush_every: Duration,
    /// 这么久没有任何进展就算卡住
    pub stall_timeout: Duration,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            first_batch: 64,
            batch: 512,
            flush_every: Duration::from_millis(100),
            stall_timeout: Duration::from_secs(15),
        }
    }
}

struct Control {
    paused: Mutex<bool>,
    cv: Condvar,
    cancelled: AtomicBool,
}

/// 暂停、继续、取消。可以克隆，交给界面的按钮。
#[derive(Clone)]
pub struct ScanControl(Arc<Control>);

impl Default for ScanControl {
    fn default() -> Self {
        Self::new()
    }
}

impl ScanControl {
    /// 新的控制柄（没有暂停、没有取消）。一个控制柄可以管几段先后进行的工作（见 [`Fs::scan_folder_with`]）。
    pub fn new() -> Self {
        Self(Arc::new(Control { paused: Mutex::new(false), cv: Condvar::new(), cancelled: AtomicBool::new(false) }))
    }

    pub fn pause(&self) {
        *self.0.paused.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }
    pub fn resume(&self) {
        *self.0.paused.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.0.cv.notify_all();
    }
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        self.0.cv.notify_all();
    }
    pub fn is_paused(&self) -> bool {
        *self.0.paused.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }
    /// 暂停时在这里等；返回 false 表示已取消。
    pub(crate) fn checkpoint(&self) -> bool {
        let mut p = self.0.paused.lock().unwrap_or_else(|e| e.into_inner());
        while *p && !self.is_cancelled() {
            p = self.0.cv.wait_timeout(p, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
        }
        !self.is_cancelled()
    }
}

/// 一次扫描。用 [`Scan::next_event`] 取事件，直到收到结束类的事件（完成、失败、取消）。
pub struct Scan {
    rx: mpsc::Receiver<ScanEvent>,
    control: ScanControl,
    stall_timeout: Duration,
    last_progress: Instant,
    ended: bool,
    path: PathBuf,
}

impl Scan {
    pub fn control(&self) -> ScanControl {
        self.control.clone()
    }

    /// 等下一个事件，最多等 `wait`。在 `wait` 内没有事件时返回 None。
    ///
    /// 扫描没暂停、却超过 `stall_timeout` 没有任何进展时，返回一次"超时"失败并放弃扫描。
    pub fn next_event(&mut self, wait: Duration) -> Option<ScanEvent> {
        if self.ended {
            return None;
        }
        match self.rx.recv_timeout(wait) {
            Ok(ev) => {
                self.last_progress = Instant::now();
                if !matches!(ev, ScanEvent::Batch(_)) {
                    self.ended = true;
                }
                Some(ev)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if self.control.is_paused() {
                    self.last_progress = Instant::now();
                    return None;
                }
                if self.last_progress.elapsed() >= self.stall_timeout {
                    self.control.cancel();
                    self.ended = true;
                    return Some(ScanEvent::Failed(IoError::new(
                        ErrorKind::Timeout,
                        Op::Scan,
                        Some(self.path.clone()),
                        "列目录没有进展",
                    )));
                }
                None
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.ended = true;
                Some(ScanEvent::Failed(IoError::new(
                    ErrorKind::Other,
                    Op::Scan,
                    Some(self.path.clone()),
                    "扫描线程意外结束",
                )))
            }
        }
    }

    /// 一直取到结束，把全部项收齐（测试和命令行工具用）。
    pub fn collect(mut self) -> Result<(Vec<ScanEntry>, usize), IoError> {
        let mut all = Vec::new();
        loop {
            match self.next_event(Duration::from_millis(100)) {
                Some(ScanEvent::Batch(b)) => all.extend(b),
                Some(ScanEvent::Finished { ignored, .. }) => return Ok((all, ignored)),
                Some(ScanEvent::Failed(e)) => return Err(e),
                Some(ScanEvent::Cancelled) => {
                    return Err(IoError::new(ErrorKind::Cancelled, Op::Scan, Some(self.path.clone()), ""));
                }
                None => {}
            }
        }
    }
}

impl Fs {
    /// 扫描一个照片文件夹（只这一层）。扫描在单独的后台线程里进行，结果分批送出。
    pub fn scan_folder(&self, dir: &SourcePath, opts: ScanOptions) -> Scan {
        self.scan_folder_with(dir, opts, ScanControl::new())
    }

    /// 同 [`Fs::scan_folder`]，用调用方给的控制柄（暂停、取消对它也起作用）。
    pub fn scan_folder_with(&self, dir: &SourcePath, opts: ScanOptions, control: ScanControl) -> Scan {
        self.protect_source(dir);
        let (tx, rx) = mpsc::channel();
        let path = dir.as_path().to_path_buf();
        let scan = Scan {
            rx,
            control: control.clone(),
            stall_timeout: opts.stall_timeout,
            last_progress: Instant::now(),
            ended: false,
            path: path.clone(),
        };
        let fs = self.clone();
        let spawned = std::thread::Builder::new()
            .name("shimmer-scan".into())
            .spawn(move || run_scan(&fs, &path, &opts, &control, &tx));
        if spawned.is_err() {
            log::warn!("建不了扫描线程");
        }
        scan
    }
}

fn run_scan(fs: &Fs, dir: &Path, opts: &ScanOptions, control: &ScanControl, tx: &mpsc::Sender<ScanEvent>) {
    let i = &fs.inner;
    let it = match i.backend.read_dir(dir) {
        Ok(it) => it,
        Err(e) => {
            let _ = tx.send(ScanEvent::Failed(i.err(Op::Scan, dir, &e)));
            return;
        }
    };
    let mut batch = Vec::new();
    let mut limit = opts.first_batch.max(1);
    let mut last_flush = Instant::now();
    let (mut listed, mut ignored) = (0usize, 0usize);
    for item in it {
        if !control.checkpoint() {
            let _ = tx.send(ScanEvent::Cancelled);
            return;
        }
        let e = match item {
            Ok(e) => e,
            Err(e) => {
                let err = i.err(Op::Scan, dir, &e);
                // 单独一项出错（例如扫描中途被删）跳过；整个目录连不上则结束
                if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied | ErrorKind::Busy) {
                    continue;
                }
                let _ = tx.send(ScanEvent::Failed(err));
                return;
            }
        };
        let name = e.name.to_string_lossy().into_owned();
        let is_dir = e.kind == RawKind::Dir;
        // 只看列目录时已经拿到的属性，不为每一项再访问一次磁盘
        let hidden = || fs.config().hidden_attribute.is_some_and(|f| e.os_meta.as_ref().is_some_and(f));
        let kind = classify_name(&name, is_dir).filter(|_| !(is_dir && skip_folder(&name, hidden())));
        let Some(kind) = kind else {
            ignored += 1;
            continue;
        };
        batch.push(ScanEntry {
            path: dir.join(&e.name),
            name,
            kind,
            size: e.size,
            modified_ms: e
                .modified
                .and_then(|t: SystemTime| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64),
        });
        listed += 1;
        if batch.len() >= limit || last_flush.elapsed() >= opts.flush_every {
            if tx.send(ScanEvent::Batch(std::mem::take(&mut batch))).is_err() {
                return; // 没人要了
            }
            limit = opts.batch.max(1);
            last_flush = Instant::now();
        }
    }
    if !batch.is_empty() && tx.send(ScanEvent::Batch(batch)).is_err() {
        return;
    }
    let _ = tx.send(ScanEvent::Finished { listed, ignored });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 按名字分类() {
        assert_eq!(classify_name("._IMG_0001.ARW", false), None);
        assert_eq!(classify_name(".DS_Store", false), None);
        assert_eq!(classify_name(".a.json.0123456789abcdef.shimmer-tmp", false), None);
        assert_eq!(classify_name("IMG_0001.ARW", false), Some(EntryKind::Photo { raw: true }));
        assert_eq!(classify_name("img_0001.jpg", false), Some(EntryKind::Photo { raw: false }));
        assert_eq!(classify_name("C0001.MP4", false), Some(EntryKind::Video));
        assert_eq!(classify_name("说明.txt", false), Some(EntryKind::Other));
        assert_eq!(classify_name("无扩展名", false), Some(EntryKind::Other));
        assert_eq!(classify_name("子文件夹.jpg", true), Some(EntryKind::Folder));
    }

    #[test]
    fn 不列出的子文件夹() {
        for name in [".git", ".隐藏的", ".shimmer", "旧项目.shimmer", "旧项目.SHIMMER", "a.b.Shimmer"] {
            assert!(skip_folder(name, false), "{name}");
        }
        for name in ["第 2 天", "2026.12.23", "shimmer", "旧项目.shimmer 备份", "旧项目.shimmer.bak"] {
            assert!(!skip_folder(name, false), "{name}");
            assert!(skip_folder(name, true), "带隐藏属性：{name}");
        }
    }
}
