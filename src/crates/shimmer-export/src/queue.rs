//! 排队导出：一个后台线程，一张一张地做（内存只放得下一张大图）。
//!
//! 一张失败记下原因、接着做下一张；可以随时取消，已经导出完的留着；再加新的一批就排在后面。
//! 照片怎么打开、记录写到哪里由应用给（[`Source`]），这里不知道项目的事，所以能单独测。
use crate::{
    error::{ExportError, Reason, Result},
    exif::Exif,
    job::{Env, Exported, Photo, export},
    name::{NameParts, expand},
    settings::ExportSettings,
};
use serde::Serialize;
use shimmer_core::{pipeline::Prepared, source::Pyramid};
use shimmer_io::{CancelToken, ExportDir};
use std::{
    collections::VecDeque,
    panic::AssertUnwindSafe,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// 打开照片大约占一张的这么多
const OPEN_SHARE: f32 = 0.15;
/// 进度最快这么久报一次
const REPORT_EVERY: Duration = Duration::from_millis(100);

/// 打开好、可以导出的一张。用完就放掉。
pub struct Ready {
    pub pyramid: Arc<Pyramid>,
    pub prep: Prepared,
    pub exif: Exif,
    /// 原文件名，不含扩展名
    pub stem: String,
    /// 有这个版本做不了的修改，出图时跳过了
    pub incomplete: bool,
}

/// 应用提供的：打开照片、写导出记录。`T` 是一张照片的标识。
pub trait Source<T>: Send + Sync {
    fn open(&self, item: &T, cancel: &CancelToken) -> Result<Ready>;
    /// 导出成功之后。返回 false 表示导出记录没写成（成片不受影响）
    fn exported(&self, item: &T, settings: &ExportSettings, done: &Exported) -> bool;
}

/// 要导出的一批。
pub struct Batch<T> {
    pub items: Vec<T>,
    pub settings: ExportSettings,
    pub dir: ExportDir,
    /// 当天日期 `YYYYMMDD`：读不到拍摄日期时用
    pub today: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Waiting,
    Running,
    /// 做完了（可能有几张失败）
    Finished,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure<T> {
    pub item: T,
    pub reason: Reason,
}

/// 一批的进展，给界面看。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status<T> {
    pub id: u64,
    pub phase: Phase,
    pub total: usize,
    pub succeeded: usize,
    pub failures: Vec<Failure<T>>,
    /// 正在做的那张
    pub current: Option<T>,
    /// 0～1，整批
    pub progress: f32,
    /// 有几张的导出记录没写进项目
    pub unrecorded: usize,
    /// 导出成功的里面，有几张含有这个版本做不了、因此没有应用的修改
    pub incomplete: usize,
}

struct Entry<T> {
    batch: Option<Batch<T>>,
    status: Status<T>,
    cancel: CancelToken,
    last: Option<ExportedFile>,
}

type ExportedFile = shimmer_io::ExportPath;

struct State<T> {
    entries: VecDeque<Entry<T>>,
    next: u64,
    working: bool,
}

type Listener<T> = Box<dyn Fn(&Status<T>) + Send + Sync>;
/// 开一个后台线程。单独拿出来是为了测试开不出来的情形
type Spawn = fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()>;

fn spawn_thread(f: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    std::thread::Builder::new().name("shimmer-export".into()).spawn(f).map(drop)
}

struct Inner<T> {
    env: Env,
    source: Arc<dyn Source<T>>,
    listener: Listener<T>,
    spawn: Spawn,
    state: Mutex<State<T>>,
    idle: Condvar,
}

/// 导出队列。可以克隆，克隆的是同一个。
pub struct Queue<T>(Arc<Inner<T>>);

impl<T> Clone for Queue<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Inner<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<T: Clone + Send + Sync + 'static> Queue<T> {
    /// `listener` 在后台线程上收到进展，应当马上返回。
    pub fn new(env: Env, source: Arc<dyn Source<T>>, listener: impl Fn(&Status<T>) + Send + Sync + 'static) -> Self {
        Self::with_spawn(env, source, listener, spawn_thread)
    }

    fn with_spawn(
        env: Env,
        source: Arc<dyn Source<T>>,
        listener: impl Fn(&Status<T>) + Send + Sync + 'static,
        spawn: Spawn,
    ) -> Self {
        Self(Arc::new(Inner {
            env,
            source,
            listener: Box::new(listener),
            spawn,
            state: Mutex::new(State { entries: VecDeque::new(), next: 1, working: false }),
            idle: Condvar::new(),
        }))
    }

    /// 加一批，返回它的编号和现在的状态。开不出后台线程时这一批直接结束，每一张都算失败。
    pub fn add(&self, batch: Batch<T>) -> Status<T> {
        let mut st = self.0.lock();
        let mut status = Status {
            id: st.next,
            phase: Phase::Waiting,
            total: batch.items.len(),
            succeeded: 0,
            failures: Vec::new(),
            current: None,
            progress: 0.0,
            unrecorded: 0,
            incomplete: 0,
        };
        st.next += 1;
        let mut batch = Some(batch);
        // 拿着锁开线程：它要等这把锁，看到的一定是已经放进去的这一批
        if !st.working {
            let inner = self.0.clone();
            match (self.0.spawn)(Box::new(move || work(&inner))) {
                Ok(()) => st.working = true,
                Err(e) => {
                    log::error!("开不出导出线程，这一批没有导出：{:?}", e.kind());
                    let items = batch.take().map(|b| b.items).unwrap_or_default();
                    status.failures = items.into_iter().map(|item| Failure { item, reason: Reason::Other }).collect();
                    (status.phase, status.progress) = (Phase::Finished, 1.0);
                }
            }
        }
        st.entries.push_back(Entry { batch, status: status.clone(), cancel: CancelToken::new(), last: None });
        status
    }

    /// 取消一批。正在做的那张马上停，不留半截文件；还没开始的不做了。
    pub fn cancel(&self, id: u64) {
        let token = self.0.lock().entries.iter().find(|e| e.status.id == id).map(|e| e.cancel.clone());
        // 取消会叫醒正在等的写盘，不要拿着锁做
        if let Some(t) = token {
            t.cancel();
        }
    }

    /// 还在的各批（做完的一直留到 [`Queue::dismiss`]）。
    pub fn statuses(&self) -> Vec<Status<T>> {
        self.0.lock().entries.iter().map(|e| e.status.clone()).collect()
    }

    /// 这一批里最后导出的文件，"在文件夹中显示"用
    pub fn last_file(&self, id: u64) -> Option<ExportedFile> {
        self.0.lock().entries.iter().find(|e| e.status.id == id)?.last.clone()
    }

    /// 界面收起了一批的结果。没做完的不受影响。
    pub fn dismiss(&self, id: u64) {
        self.0
            .lock()
            .entries
            .retain(|e| e.status.id != id || matches!(e.status.phase, Phase::Waiting | Phase::Running));
    }

    pub fn is_busy(&self) -> bool {
        self.0.lock().working
    }

    /// 全部取消，最多等 `limit` 让正在做的收尾（退出程序前用）。
    pub fn stop(&self, limit: Duration) {
        let tokens: Vec<_> = self.0.lock().entries.iter().map(|e| e.cancel.clone()).collect();
        tokens.iter().for_each(CancelToken::cancel);
        let st = self.0.lock();
        let _ = self.0.idle.wait_timeout_while(st, limit, |s| s.working);
    }
}

fn work<T: Clone + Send + Sync + 'static>(q: &Inner<T>) {
    loop {
        let (id, batch, cancel) = {
            let mut st = q.lock();
            let Some(e) = st.entries.iter_mut().find(|e| e.batch.is_some()) else {
                st.working = false;
                q.idle.notify_all();
                return;
            };
            let Some(batch) = e.batch.take() else { continue };
            (e.status.id, batch, e.cancel.clone())
        };
        run_batch(q, id, &batch, &cancel);
    }
}

/// 改这一批的进展，再告诉界面。
fn update<T: Clone>(q: &Inner<T>, id: u64, f: impl FnOnce(&mut Entry<T>)) {
    let status = {
        let mut st = q.lock();
        let Some(e) = st.entries.iter_mut().find(|e| e.status.id == id) else { return };
        f(e);
        e.status.clone()
    };
    (q.listener)(&status);
}

fn run_batch<T: Clone + Send + Sync + 'static>(q: &Inner<T>, id: u64, batch: &Batch<T>, cancel: &CancelToken) {
    let total = batch.items.len().max(1) as f32;
    let started = Instant::now();
    update(q, id, |e| e.status.phase = Phase::Running);
    for (i, item) in batch.items.iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        update(q, id, |e| {
            e.status.current = Some(item.clone());
            e.status.progress = i as f32 / total;
        });
        let last = Mutex::new(Instant::now());
        let progress = |p: f32| {
            let mut t = last.lock().unwrap_or_else(|e| e.into_inner());
            if t.elapsed() >= REPORT_EVERY {
                *t = Instant::now();
                update(q, id, |e| e.status.progress = (i as f32 + OPEN_SHARE + p * (1.0 - OPEN_SHARE)) / total);
            }
        };
        // 一张照片触发程序错误，也只算这一张失败
        let r = std::panic::catch_unwind(AssertUnwindSafe(|| one(q, batch, i, item, cancel, &progress)))
            .unwrap_or_else(|_| Err(ExportError::new(Reason::Other, "导出时程序出错")));
        match r {
            Ok((done, recorded, incomplete)) => update(q, id, |e| {
                e.status.succeeded += 1;
                e.status.unrecorded += usize::from(!recorded);
                e.status.incomplete += usize::from(incomplete);
                e.last = Some(done.path);
            }),
            Err(_) if cancel.is_cancelled() => break,
            Err(err) => {
                log::warn!("第 {} 张导出失败：{err}", i + 1);
                update(q, id, |e| e.status.failures.push(Failure { item: item.clone(), reason: err.reason }));
            }
        }
    }
    update(q, id, |e| {
        let s = &mut e.status;
        s.current = None;
        // 最后一张刚做完才点的取消，按做完算
        if s.succeeded + s.failures.len() < s.total {
            s.phase = Phase::Cancelled;
        } else {
            s.phase = Phase::Finished;
            s.progress = 1.0;
        }
        log::info!(
            "导出一批（{:?}）：共 {} 张，成功 {}，失败 {}，{:?}，用时 {:.1} 秒",
            batch.settings.format,
            s.total,
            s.succeeded,
            s.failures.len(),
            s.phase,
            started.elapsed().as_secs_f32()
        );
    });
}

fn one<T>(
    q: &Inner<T>,
    batch: &Batch<T>,
    index: usize,
    item: &T,
    cancel: &CancelToken,
    progress: &dyn Fn(f32),
) -> Result<(Exported, bool, bool)> {
    let started = Instant::now();
    let ready = q.source.open(item, cancel)?;
    progress(0.0);
    let date = ready.exif.capture_date().unwrap_or_else(|| batch.today.clone());
    let stem = expand(
        &batch.settings.name_template,
        NameParts { original: &ready.stem, index: index as u32 + 1, date: &date },
    );
    let photo = Photo { pyramid: &ready.pyramid, prep: &ready.prep, exif: &ready.exif };
    let done = export(&q.env, &photo, &batch.settings, &batch.dir, &stem, cancel, progress)?;
    log::info!(
        "导出 {:?} {}x{}，{} KB，用时 {:.1} 秒",
        batch.settings.format,
        done.width,
        done.height,
        done.bytes >> 10,
        started.elapsed().as_secs_f32()
    );
    let incomplete = ready.incomplete;
    drop(ready);
    let recorded = q.source.exported(item, &batch.settings, &done);
    Ok((done, recorded, incomplete))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::{ExportHooks, Fs, FsConfig};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Never;
    impl Source<u32> for Never {
        fn open(&self, _: &u32, _: &CancelToken) -> Result<Ready> {
            Err(ExportError::new(Reason::CannotOpen, "测试"))
        }
        fn exported(&self, _: &u32, _: &ExportSettings, _: &Exported) -> bool {
            true
        }
    }

    #[test]
    fn 开不出线程_这一批算失败_以后还能再试() {
        static OUT_OF_THREADS: AtomicBool = AtomicBool::new(true);
        let spawn: Spawn = |f| {
            if OUT_OF_THREADS.load(Ordering::SeqCst) {
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            spawn_thread(f)
        };
        let env = Env { fs: Fs::new(FsConfig::default()), hooks: ExportHooks::default() };
        let (tx, rx) = std::sync::mpsc::channel();
        let q = Queue::with_spawn(env, Arc::new(Never), move |s| drop(tx.send(s.clone())), spawn);
        let batch = || Batch {
            items: vec![1, 2],
            settings: ExportSettings::default(),
            dir: ExportDir::new("."),
            today: String::new(),
        };
        let s = q.add(batch());
        assert_eq!((s.phase, s.succeeded, s.progress), (Phase::Finished, 0, 1.0));
        assert_eq!(s.failures, [1, 2].map(|item| Failure { item, reason: Reason::Other }));
        assert_eq!(q.statuses(), std::slice::from_ref(&s));
        // 不会一直占着：能收起，退出时不用等
        assert!(!q.is_busy());
        q.dismiss(s.id);
        assert!(q.statuses().is_empty());

        OUT_OF_THREADS.store(false, Ordering::SeqCst);
        let id = q.add(batch()).id;
        let last = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(30)).ok())
            .find(|s| s.phase == Phase::Finished)
            .unwrap();
        assert_eq!((last.id, last.failures.len()), (id, 2));
    }
}
