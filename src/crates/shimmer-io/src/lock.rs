//! 项目锁：同一个项目同时只允许一个应用实例写入（计划 2.1 第 6 条）。
//!
//! 项目包里两个文件：
//! - [`LOCK_FILE`]：用操作系统的独占锁锁住。持有者进程结束（包括被强制结束、崩溃）时系统自动解锁，
//!   所以"对方已经不在"可以直接由能不能加上锁来判断，不靠猜。
//! - [`LOCK_INFO_FILE`]：持有者的信息（进程号、开始时间、心跳时间、程序版本、实例编号），原子写入。
//!   正常释放时删除；加锁时发现它还在，说明上一个持有者没有正常退出（报告为"接管"）。
//!
//! 文件系统不支持加锁时（某些网络共享），退回到心跳：信息文件里的心跳在 [`STALE_AFTER`] 内更新过，
//! 就认为对方还在，只读打开；否则接管。信息文件在、却读不出来时说不准对方在不在，按"还在"处理
//! （宁可只读，不能两个实例同时写）。项目包默认放本机，这只是兜底。
use crate::{
    backend::TryLock,
    error::{ErrorKind, IoError, Op},
    fs::{Fs, Inner, Opts},
    ids,
    location::{RootKind, WritableRoot},
    task::IoTask,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const LOCK_FILE: &str = ".shimmer-lock";
pub const LOCK_INFO_FILE: &str = ".shimmer-lock.json";
/// 心跳间隔。
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);
/// 心跳超过这么久没更新，认为持有者已经不在（只在不支持加锁的文件系统上用）。
pub const STALE_AFTER: Duration = Duration::from_secs(30);

/// 锁的持有者信息。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInfo {
    pub pid: u32,
    pub instance: String,
    pub started_ms: i64,
    pub heartbeat_ms: i64,
    pub app_version: String,
}

/// 尝试加锁的结果。
#[derive(Debug)]
pub enum LockOutcome {
    /// 拿到了锁，可以写。`took_over` 有值表示上一个持有者没有正常退出，锁被接管了
    Acquired { lock: ProjectLock, took_over: Option<LockInfo> },
    /// 别的实例正在写这个项目：只读打开，并提示用户。`holder` 是对方的信息（读得到时）
    ReadOnly { holder: Option<LockInfo> },
}

struct Heartbeat {
    stop: Mutex<bool>,
    cv: Condvar,
}

/// 持有中的项目锁。drop 时停止心跳、删除信息文件、释放系统锁。
pub struct ProjectLock {
    _handle: Option<Box<dyn crate::backend::LockHandle>>,
    info_path: PathBuf,
    instance: String,
    inner: Arc<Inner>,
    hb: Arc<Heartbeat>,
    thread: Option<JoinHandle<()>>,
    released: AtomicBool,
}

impl std::fmt::Debug for ProjectLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProjectLock({})", self.instance)
    }
}

impl ProjectLock {
    pub fn instance(&self) -> &str {
        &self.instance
    }

    /// 主动释放（与 drop 相同）。
    pub fn release(mut self) {
        self.do_release();
    }

    fn do_release(&mut self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.hb.stop.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.hb.cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // 先删信息文件再解锁：别人拿到锁时看到没有信息文件，就知道是正常交接
        let _ = self.inner.backend.remove_file(&self.info_path);
        self._handle = None;
    }
}

impl Drop for ProjectLock {
    fn drop(&mut self) {
        self.do_release();
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// 信息文件的内容。
enum Info {
    /// 确实没有
    Missing,
    /// 有，但读不了或认不出内容（可能是更新版本的程序写的）
    Unknown,
    Known(LockInfo),
}

impl Info {
    fn known(self) -> Option<LockInfo> {
        match self {
            Self::Known(i) => Some(i),
            _ => None,
        }
    }
}

fn read_info(i: &Inner, path: &Path) -> Info {
    let read = || {
        let mut buf = vec![0u8; 4096];
        let n = i.backend.open_read(path)?.read_at(0, &mut buf)?;
        buf.truncate(n);
        Ok::<_, std::io::Error>(buf)
    };
    match read() {
        Ok(b) => serde_json::from_slice(&b).map_or(Info::Unknown, Info::Known),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Info::Missing,
        Err(_) => Info::Unknown,
    }
}

/// 不能加锁时按心跳判断对方还在不在。
fn alive_by_heartbeat(i: &Inner, path: &Path, info: &Info) -> bool {
    let last = match info {
        Info::Missing => return false,
        Info::Known(p) => Some(p.heartbeat_ms),
        // 认不出内容：每次心跳都重写这个文件，看它的修改时间
        Info::Unknown => i
            .backend
            .metadata(path)
            .ok()
            .and_then(|m| m.modified)
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64),
    };
    // 连修改时间都拿不到：说不准，当作还在
    last.is_none_or(|t| now_ms().saturating_sub(t) < STALE_AFTER.as_millis() as i64)
}

fn write_info(i: &Inner, path: &Path, info: &LockInfo) -> Result<(), IoError> {
    // 心跳在自己的线程里写，不经过线程池；同样是临时文件加改名
    let data = serde_json::to_vec(info).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{LOCK_INFO_FILE}.{}{}", ids::short_random_id(), crate::fs::TEMP_SUFFIX));
    i.backend.write_new(&tmp, &data, &|| false).map_err(|e| i.err(Op::Lock, path, &e))?;
    i.backend.rename_replace(&tmp, path).map_err(|e| {
        let _ = i.backend.remove_file(&tmp);
        i.err(Op::Lock, path, &e)
    })
}

impl Fs {
    /// 给项目包加锁。项目包目录必须已经存在。
    pub fn lock_project(&self, root: &WritableRoot, app_version: &str, o: Opts) -> IoTask<LockOutcome> {
        let dir = root.path().to_path_buf();
        if root.kind() != RootKind::ProjectPackage {
            return IoTask::ready(Err(IoError::new(ErrorKind::Other, Op::Lock, Some(dir), "只有项目包能加项目锁")));
        }
        let version = app_version.to_string();
        let inner = self.inner.clone();
        self.run(Op::Lock, Some(dir.clone()), o, move |i, _| {
            i.check_not_protected(Op::Lock, &dir)?;
            let lock_path = dir.join(LOCK_FILE);
            let info_path = dir.join(LOCK_INFO_FILE);
            let previous = read_info(i, &info_path);
            let handle = match i.backend.try_lock(&lock_path).map_err(|e| i.err(Op::Lock, &lock_path, &e))? {
                TryLock::Acquired(h) => Some(h),
                TryLock::HeldByOther => return Ok(LockOutcome::ReadOnly { holder: previous.known() }),
                TryLock::Unsupported => {
                    if alive_by_heartbeat(i, &info_path, &previous) {
                        return Ok(LockOutcome::ReadOnly { holder: previous.known() });
                    }
                    log::warn!("项目包所在的文件系统不支持加锁，改用心跳判断");
                    None
                }
            };
            let previous = previous.known();
            let instance = ids::random_id();
            let started = now_ms();
            let info = LockInfo {
                pid: std::process::id(),
                instance: instance.clone(),
                started_ms: started,
                heartbeat_ms: started,
                app_version: version.clone(),
            };
            write_info(i, &info_path, &info)?;
            if let Some(p) = &previous {
                log::warn!("上一个实例（进程 {}）没有正常释放项目锁，已接管", p.pid);
            }
            let hb = Arc::new(Heartbeat { stop: Mutex::new(false), cv: Condvar::new() });
            let thread = {
                let (hb, inner, info_path, mut info) = (hb.clone(), inner.clone(), info_path.clone(), info);
                std::thread::Builder::new()
                    .name("shimmer-lock-heartbeat".into())
                    .spawn(move || {
                        let mut stop = hb.stop.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            // 等之前先看一眼：刚加锁就释放时，通知可能早于这个线程开始等，不看就要白等一个心跳间隔
                            if *stop {
                                return;
                            }
                            stop = hb.cv.wait_timeout(stop, HEARTBEAT_EVERY).unwrap_or_else(|e| e.into_inner()).0;
                            if *stop {
                                return;
                            }
                            info.heartbeat_ms = now_ms();
                            if let Err(e) = write_info(&inner, &info_path, &info) {
                                log::warn!("项目锁心跳写入失败：{e}");
                            }
                        }
                    })
                    .ok()
            };
            let lock = ProjectLock {
                _handle: handle,
                info_path,
                instance,
                inner,
                hb,
                thread,
                released: AtomicBool::new(false),
            };
            Ok(LockOutcome::Acquired { lock, took_over: previous })
        })
    }
}
