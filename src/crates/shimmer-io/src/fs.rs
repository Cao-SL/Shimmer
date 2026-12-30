//! 文件访问层的入口 [`Fs`]：所有文件读写都经过它（计划 2.1 第 1 条）。
//!
//! - 每个操作都在后台线程执行，返回 [`IoTask`]；带超时（默认 [`FsConfig::default_timeout`]），可以用
//!   [`CancelToken`] 取消；错误按 [`ErrorKind`] 分类。调用方最晚在"期限 + 很短的调度时间"内拿到结果。
//! - 读类操作接受任何 [`Readable`]；写类操作只接受 [`WritablePath`]（项目包、缓存），导出只能新建。
//!   另外，登记过的照片文件夹（[`Fs::protect_source`]）里一律拒绝写入，即使有人把可写根目录建在了里面。
//! - 不做内存映射：读进内存或分段读。
//! - 原子写：先写同目录下的临时文件并落盘，再改名换上；临时文件名以 `.` 开头、以 [`TEMP_SUFFIX`] 结尾，
//!   遗留的由 [`Fs::cleanup_temp_files`] 清理。同一个目标上的改名、删除按先后排队（`commit.rs`）：
//!   卡住、调用方已经拿到"超时"的那次可能以后才完成，但不会盖掉后来写成的内容。
use crate::{
    CancelToken,
    backend::{FsBackend, HiddenAttribute, RawEntry, RawKind, RawMeta, ReadHandle, StdBackend},
    commit::{Commit, Commits},
    error::{ErrorKind, IoError, Op, OsErrorClassifier},
    ids,
    location::{ExportPath, Readable, SourcePath, WritablePath, WritableRoot, path_segments},
    pathtag::PathTag,
    pool::Pool,
    project::OpenTable,
    task::{Ctx, Expire, IoTask, Slot, arm_deadline},
    volume::{LocationClassifier, volume_key},
};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, Weak},
    time::{Duration, SystemTime},
};

/// 临时文件名的结尾。
pub const TEMP_SUFFIX: &str = ".shimmer-tmp";
/// 分段读写的块大小：块与块之间检查一次是否该停下。
pub(crate) const CHUNK: usize = 1 << 20;

/// 访问层的设置。
#[derive(Clone, Debug)]
pub struct FsConfig {
    /// 没有单独指定时，每个操作的期限
    pub default_timeout: Duration,
    /// 后台线程数的下限和上限（见 `pool.rs`）。每个卷（盘符、共享目录）各有一组线程，这是一组的数目
    pub min_threads: usize,
    pub max_threads: usize,
    /// 平台的系统错误码表，由应用从 `shimmer-platform` 装上；None 时只按标准库的错误种类分类
    pub os_error_classifier: Option<OsErrorClassifier>,
    /// 平台判断"隐藏"属性的办法，由应用从 `shimmer-platform` 装上；None 时扫描只看名字，不看属性
    pub hidden_attribute: Option<HiddenAttribute>,
    /// 平台判断"网络位置、移动盘还是本机硬盘"的办法，由应用从 `shimmer-platform` 装上；
    /// None 时只认得 `\\服务器\共享` 写法，其余都当本机硬盘
    pub location_classifier: Option<LocationClassifier>,
}

impl Default for FsConfig {
    fn default() -> Self {
        Self {
            default_timeout: Duration::from_secs(15),
            min_threads: 2,
            max_threads: 32,
            os_error_classifier: None,
            hidden_attribute: None,
            location_classifier: None,
        }
    }
}

/// 单次操作的选项。
#[derive(Clone, Debug, Default)]
pub struct Opts {
    pub timeout: Option<Duration>,
    pub cancel: Option<CancelToken>,
}

impl Opts {
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = Some(d);
        self
    }
    pub fn cancel(mut self, token: &CancelToken) -> Self {
        self.cancel = Some(token.clone());
        self
    }
}

/// 元数据。
pub type FileMeta = RawMeta;
/// 目录里的一项。
pub type DirItem = RawEntry;
pub use crate::backend::RawKind as FileKind;

pub(crate) struct Inner {
    pub(crate) backend: Arc<dyn FsBackend>,
    /// 每个卷一组后台线程（键见 [`volume_key`]）：卡住的共享目录只占满自己那一组，别的位置照常
    pools: Mutex<HashMap<String, Arc<Pool>>>,
    cfg: FsConfig,
    /// 登记过的照片文件夹和照片，规整成路径段（见 [`path_segments`]）：一次打开上万张时登记和检查都不能逐条比
    protected: RwLock<HashSet<Vec<String>>>,
    /// 程序自己的目录（项目目录、缓存目录），见 [`Fs::own_dir`]
    owned: RwLock<HashSet<Vec<String>>>,
    /// 正在进行的改名、删除：同一个目标上先发出的做完，后来的才发出
    pub(crate) commits: Commits,
    /// 本进程里打开的项目，由 [`crate::Library`] 用。放在这里而不是 `Library` 里：改了项目存放位置要换一个
    /// `Library`，已经打开的项目还得认得出来，否则会被自己的项目锁挡成只读
    pub(crate) opened: OpenTable,
}

impl Inner {
    /// 这个路径所在的卷的线程组。
    fn pool_of(&self, path: Option<&Path>) -> Arc<Pool> {
        let key = path.map(volume_key).unwrap_or_default();
        let new = || Arc::new(Pool::new(self.cfg.min_threads, self.cfg.max_threads));
        self.pools.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_insert_with(new).clone()
    }

    /// 占住要改名、删除的路径（见 [`Commits`]）；调用方已经放弃时返回"已取消"。
    fn commit(&self, op: Op, ctx: &Ctx, paths: &[&Path]) -> Result<Commit<'_>, IoError> {
        self.commits.begin(ctx, paths).ok_or_else(|| {
            IoError::new(ErrorKind::Cancelled, op, paths.last().map(|p| p.to_path_buf()), "调用方已放弃")
        })
    }

    pub(crate) fn err(&self, op: Op, path: &Path, e: &io::Error) -> IoError {
        IoError::from_io(op, Some(path.to_path_buf()), e, self.cfg.os_error_classifier)
    }

    /// 写入前的最后一道检查：目标不能落在登记过的照片文件夹（或照片）里。
    ///
    /// 唯一的例外：目标在程序自己的目录（[`Fs::own_dir`]）里，而这个目录**整个在**那个照片文件夹之内
    /// （用户打开了"文档"、主目录或盘根，项目目录恰好在里面）。项目目录和照片文件夹是同一个、
    /// 或照片文件夹在项目目录里面时不算例外，照样拒绝；登记过的照片文件本身永远拒绝。
    pub(crate) fn check_not_protected(&self, op: Op, path: &Path) -> Result<(), IoError> {
        let protected = self.protected.read().unwrap_or_else(|e| e.into_inner());
        let owned = self.owned.read().unwrap_or_else(|e| e.into_inner());
        let segments = path_segments(path);
        // 路径的每一级上级（含自己）：照片文件夹是第 n 级，程序自己的目录是更深的第 m 级时算例外
        let innermost_own = (1..=segments.len()).rev().find(|&m| owned.contains(&segments[..m])).unwrap_or(0);
        if (1..=segments.len()).any(|n| protected.contains(&segments[..n]) && innermost_own <= n) {
            log::error!("拒绝写入照片文件夹：{}（{:?}）", PathTag::of(path), op);
            return Err(IoError::new(
                ErrorKind::PermissionDenied,
                op,
                Some(path.to_path_buf()),
                "目标在照片文件夹里，访问层拒绝写入",
            ));
        }
        Ok(())
    }
}

/// 文件访问层。可以克隆，克隆的是同一个（共用线程池和设置）。
#[derive(Clone)]
pub struct Fs {
    pub(crate) inner: Arc<Inner>,
}

impl Fs {
    /// 用标准库的底层。
    pub fn new(cfg: FsConfig) -> Self {
        Self::build(Arc::new(StdBackend), cfg)
    }

    /// 换一个底层（测试里用故障注入的底层）。正式构建里没有这个入口。
    #[cfg(any(test, feature = "fault-injection"))]
    pub fn with_backend(backend: Arc<dyn FsBackend>, cfg: FsConfig) -> Self {
        Self::build(backend, cfg)
    }

    fn build(backend: Arc<dyn FsBackend>, cfg: FsConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                backend,
                pools: Mutex::default(),
                cfg,
                protected: RwLock::default(),
                owned: RwLock::default(),
                commits: Commits::default(),
                opened: OpenTable::default(),
            }),
        }
    }

    pub fn config(&self) -> &FsConfig {
        &self.inner.cfg
    }

    /// 登记一个照片文件夹（或单张照片）：之后任何写入落在它里面都会被拒绝。
    /// 打开文件夹、加入照片时调用；重复登记无害。路径按 [`path_segments`] 规整，同一位置的不同写法都算。
    pub fn protect_source(&self, src: &SourcePath) {
        self.inner.protected.write().unwrap_or_else(|e| e.into_inner()).insert(path_segments(src.as_path()));
    }

    /// 登记程序自己的目录（项目目录、缓存目录）：用户打开的照片文件夹包含它时（"文档"、主目录、盘根），
    /// 它里面照样能写，否则同一进程里所有项目的自动保存都会失败。只在本模块里由 [`crate::Library`]
    /// 和 [`crate::ThumbCache`] 调用，不对外开放，免得被拿来给照片文件夹开口子。规则见 `check_not_protected`。
    pub(crate) fn own_dir(&self, dir: &Path) {
        self.inner.owned.write().unwrap_or_else(|e| e.into_inner()).insert(path_segments(dir));
    }

    /// 某个路径是否在程序自己的目录（项目目录、缓存目录）里，包括目录本身。
    pub(crate) fn is_owned(&self, path: &Path) -> bool {
        let o = self.inner.owned.read().unwrap_or_else(|e| e.into_inner());
        let s = path_segments(path);
        (1..=s.len()).any(|n| o.contains(&s[..n]))
    }

    /// 某个路径是否落在登记过的照片文件夹里（写入会被拒绝）。
    pub fn is_protected(&self, path: &Path) -> bool {
        self.inner.check_not_protected(Op::Write, path).is_err()
    }

    /// 在后台执行 `f`，带期限和取消。模块内部的各种操作都由它派发。
    pub(crate) fn run<T, F>(&self, op: Op, path: Option<PathBuf>, o: Opts, f: F) -> IoTask<T>
    where
        T: Send + 'static,
        F: FnOnce(&Inner, &Ctx) -> Result<T, IoError> + Send + 'static,
    {
        let pool = self.inner.pool_of(path.as_deref());
        let slot: Arc<Slot<T>> = Slot::new(op, path);
        let expire: Arc<dyn Expire> = slot.clone();
        let weak: Weak<dyn Expire> = Arc::downgrade(&expire);
        arm_deadline(weak.clone(), o.timeout.unwrap_or(self.inner.cfg.default_timeout));
        if let Some(c) = &o.cancel {
            c.register(weak);
        }
        let ctx = Ctx::new(expire, o.cancel);
        let inner = self.inner.clone();
        let s = slot.clone();
        pool.submit(Box::new(move || {
            // 排队期间已经超时或取消了：不再去碰文件
            if ctx.should_stop() {
                return;
            }
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&inner, &ctx)));
            let r = r.unwrap_or_else(|_| {
                log::error!("文件访问层的后台操作出现内部错误（{op:?}）");
                Err(IoError::new(ErrorKind::Other, op, None, "内部错误"))
            });
            s.complete(r);
        }));
        IoTask::new(slot)
    }

    // ---------- 读 ----------

    pub fn metadata(&self, p: &impl Readable, o: Opts) -> IoTask<FileMeta> {
        let path = p.path().to_path_buf();
        self.run(Op::Metadata, Some(path.clone()), o, move |i, _| {
            i.backend.metadata(&path).map_err(|e| i.err(Op::Metadata, &path, &e))
        })
    }

    /// 存在吗。只有"不存在"算 false；离线、超时等仍然是错误。
    pub fn exists(&self, p: &impl Readable, o: Opts) -> IoTask<bool> {
        let path = p.path().to_path_buf();
        self.run(Op::Metadata, Some(path.clone()), o, move |i, _| match i.backend.metadata(&path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(i.err(Op::Metadata, &path, &e)),
        })
    }

    /// 列出一个目录（一次全部取回）。大目录请用 [`Fs::scan_folder`]，它分批给出结果、能暂停。
    pub fn list_dir(&self, p: &impl Readable, o: Opts) -> IoTask<Vec<DirItem>> {
        let path = p.path().to_path_buf();
        self.run(Op::ListDir, Some(path.clone()), o, move |i, ctx| {
            let it = i.backend.read_dir(&path).map_err(|e| i.err(Op::ListDir, &path, &e))?;
            let mut out = Vec::new();
            for e in it {
                if out.len() % 256 == 0 && ctx.should_stop() {
                    return Err(IoError::new(ErrorKind::Cancelled, Op::ListDir, Some(path.clone()), ""));
                }
                out.push(e.map_err(|e| i.err(Op::ListDir, &path, &e))?);
            }
            Ok(out)
        })
    }

    /// 读一段：从 `offset` 起最多 `len` 字节；文件比这短时返回实际读到的部分。
    pub fn read_range(&self, p: &impl Readable, offset: u64, len: usize, o: Opts) -> IoTask<Vec<u8>> {
        let path = p.path().to_path_buf();
        self.run(Op::Read, Some(path.clone()), o, move |i, ctx| {
            let mut h = i.backend.open_read(&path).map_err(|e| i.err(Op::Read, &path, &e))?;
            read_span(&mut *h, offset, len, ctx).map_err(|e| i.err(Op::Read, &path, &e))
        })
    }

    /// 读全部。文件大于 `max_bytes` 时返回"其他"错误，不读。
    pub fn read_all(&self, p: &impl Readable, max_bytes: u64, o: Opts) -> IoTask<Vec<u8>> {
        let path = p.path().to_path_buf();
        self.run(Op::Read, Some(path.clone()), o, move |i, ctx| {
            let err = |e: &io::Error| i.err(Op::Read, &path, e);
            let mut h = i.backend.open_read(&path).map_err(|e| err(&e))?;
            let len = h.size().map_err(|e| err(&e))?;
            if len > max_bytes {
                return Err(IoError::new(
                    ErrorKind::Other,
                    Op::Read,
                    Some(path.clone()),
                    format!("文件有 {len} 字节，超过上限 {max_bytes}"),
                ));
            }
            // 读的过程中文件变大了也只读到上限加一个字节，用来发现这种情况
            let data =
                read_span(&mut *h, 0, (max_bytes.min(len + CHUNK as u64) + 1) as usize, ctx).map_err(|e| err(&e))?;
            if data.len() as u64 > max_bytes {
                return Err(IoError::new(
                    ErrorKind::Other,
                    Op::Read,
                    Some(path.clone()),
                    "读取过程中文件变大，超过上限",
                ));
            }
            Ok(data)
        })
    }

    // ---------- 写（只限项目包和缓存） ----------

    /// 原子写：写完之前，原来的文件保持原样；程序在任何时刻被强制结束，目标要么是旧内容，要么是新内容。
    pub fn write_atomic(&self, p: &WritablePath, data: Vec<u8>, o: Opts) -> IoTask<()> {
        let path = p.as_path().to_path_buf();
        self.run(Op::Write, Some(path.clone()), o, move |i, ctx| {
            i.check_not_protected(Op::Write, &path)?;
            atomic_write(i, ctx, &path, &data, true)
        })
    }

    /// 原子地新建：目标已存在时失败（`is_already_exists()` 为真），不覆盖。
    pub fn write_new_atomic(&self, p: &WritablePath, data: Vec<u8>, o: Opts) -> IoTask<()> {
        let path = p.as_path().to_path_buf();
        self.run(Op::Write, Some(path.clone()), o, move |i, ctx| {
            i.check_not_protected(Op::Write, &path)?;
            atomic_write(i, ctx, &path, &data, false)
        })
    }

    /// 改名（同一个可写根目录之内）；目标已存在时替换。
    pub fn rename(&self, from: &WritablePath, to: &WritablePath, o: Opts) -> IoTask<()> {
        let (src, dst) = (from.as_path().to_path_buf(), to.as_path().to_path_buf());
        if from.root() != to.root() || from.is_root() || to.is_root() {
            return IoTask::ready(Err(IoError::new(
                ErrorKind::PermissionDenied,
                Op::Rename,
                Some(dst),
                "只能在同一个可写根目录之内改名",
            )));
        }
        self.run(Op::Rename, Some(dst.clone()), o, move |i, ctx| {
            i.check_not_protected(Op::Rename, &src)?;
            i.check_not_protected(Op::Rename, &dst)?;
            let _commit = i.commit(Op::Rename, ctx, &[&src, &dst])?;
            i.backend.rename_replace(&src, &dst).map_err(|e| i.err(Op::Rename, &dst, &e))
        })
    }

    pub fn remove_file(&self, p: &WritablePath, o: Opts) -> IoTask<()> {
        let path = p.as_path().to_path_buf();
        self.run(Op::Remove, Some(path.clone()), o, move |i, ctx| {
            i.check_not_protected(Op::Remove, &path)?;
            let _commit = i.commit(Op::Remove, ctx, &[&path])?;
            i.backend.remove_file(&path).map_err(|e| i.err(Op::Remove, &path, &e))
        })
    }

    /// 删除一个子目录和它里面的全部内容（例如删掉一种修法）。不能删可写根目录本身。
    pub fn remove_tree(&self, p: &WritablePath, o: Opts) -> IoTask<()> {
        let path = p.as_path().to_path_buf();
        if p.is_root() {
            return IoTask::ready(Err(IoError::new(
                ErrorKind::PermissionDenied,
                Op::Remove,
                Some(path),
                "不能删除可写根目录本身",
            )));
        }
        self.run(Op::Remove, Some(path.clone()), o, move |i, ctx| {
            i.check_not_protected(Op::Remove, &path)?;
            let _commit = i.commit(Op::Remove, ctx, &[&path])?;
            remove_tree(i, ctx, &path)
        })
    }

    pub fn create_dir_all(&self, p: &WritablePath, o: Opts) -> IoTask<()> {
        let path = p.as_path().to_path_buf();
        self.run(Op::CreateDir, Some(path.clone()), o, move |i, _| {
            i.check_not_protected(Op::CreateDir, &path)?;
            i.backend.create_dir_all(&path).map_err(|e| i.err(Op::CreateDir, &path, &e))
        })
    }

    /// 清理可写根目录里遗留的临时文件（程序被强制结束时留下的）。只删修改时间早于 `older_than` 之前的，
    /// 免得删掉别的实例正在写的。返回删掉的个数。
    pub fn cleanup_temp_files(&self, root: &WritableRoot, older_than: Duration, o: Opts) -> IoTask<usize> {
        let path = root.path().to_path_buf();
        self.run(Op::Cleanup, Some(path.clone()), o, move |i, ctx| {
            i.check_not_protected(Op::Cleanup, &path)?;
            let mut n = 0;
            cleanup_dir(i, ctx, &path, older_than, &mut n, 0)?;
            if n > 0 {
                log::info!("清理了 {n} 个遗留的临时文件");
            }
            Ok(n)
        })
    }

    // ---------- 导出（只能新建） ----------

    /// 在导出文件夹里原子地新建文件，**不覆盖**已有文件：目标已存在时失败（`is_already_exists()` 为真），
    /// 由调用方换个名字再试。
    pub fn export_new(&self, p: &ExportPath, data: Vec<u8>, o: Opts) -> IoTask<()> {
        let path = p.as_path().to_path_buf();
        self.run(Op::Write, Some(path.clone()), o, move |i, ctx| atomic_write(i, ctx, &path, &data, false))
    }
}

/// 从 `offset` 起读 `len` 字节，分块读，块与块之间检查是否该停。
pub(crate) fn read_span(h: &mut dyn ReadHandle, offset: u64, len: usize, ctx: &Ctx) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len.min(64 << 20));
    let mut pos = offset;
    while out.len() < len {
        if ctx.should_stop() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "已放弃"));
        }
        let want = (len - out.len()).min(CHUNK);
        let start = out.len();
        out.resize(start + want, 0);
        let n = h.read_at(pos, &mut out[start..])?;
        out.truncate(start + n);
        if n == 0 {
            break;
        }
        pos += n as u64;
    }
    Ok(out)
}

fn temp_path(target: &Path) -> PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // 文件名太长时截短，免得临时文件名超过文件系统的单段长度上限（255）
    let short: String = name.chars().take(80).collect();
    target.with_file_name(format!(".{short}.{}{TEMP_SUFFIX}", ids::short_random_id()))
}

fn atomic_write(i: &Inner, ctx: &Ctx, target: &Path, data: &[u8], replace: bool) -> Result<(), IoError> {
    let b = &i.backend;
    let tmp = temp_path(target);
    let cleanup = |e: IoError| {
        let _ = b.remove_file(&tmp);
        e
    };
    b.write_new(&tmp, data, &|| ctx.should_stop()).map_err(|e| cleanup(i.err(Op::Write, target, &e)))?;
    // 最后一个可以放弃的时刻：调用方已经拿到超时或取消，就不要再换上去了。
    // 同一个目标上一次的改名还卡着时在这里等它，免得它晚到、把这次的内容盖掉
    let commit = i.commit(Op::Write, ctx, &[target]).map_err(cleanup)?;
    if replace {
        // Windows 上目标刚被别的程序（杀毒、索引）短暂打开时改名会失败，稍等重试几次
        let mut attempt = 0;
        loop {
            match b.rename_replace(&tmp, target) {
                Ok(()) => break,
                Err(e) => {
                    let err = i.err(Op::Write, target, &e);
                    let transient = matches!(err.kind(), ErrorKind::PermissionDenied | ErrorKind::Busy);
                    if !transient || attempt >= 5 || ctx.should_stop() {
                        return Err(cleanup(err));
                    }
                    std::thread::sleep(Duration::from_millis(10 << attempt));
                    attempt += 1;
                }
            }
        }
    } else {
        match b.link_no_replace(&tmp, target) {
            Ok(()) => {
                let _ = b.remove_file(&tmp);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(cleanup(i.err(Op::Write, target, &e).with_detail("目标已存在，不覆盖")));
            }
            Err(link_err) => {
                // 不支持硬链接的文件系统（FAT、部分网络共享）：先确认目标不存在再改名。
                // 这两步之间有极短的空档，别的程序恰好在此时建了同名文件会被覆盖；已在设计文档注明
                match b.metadata(target) {
                    Ok(_) => {
                        let e = io::Error::from(io::ErrorKind::AlreadyExists);
                        return Err(cleanup(i.err(Op::Write, target, &e).with_detail("目标已存在，不覆盖")));
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        b.rename_replace(&tmp, target).map_err(|e| cleanup(i.err(Op::Write, target, &e)))?;
                    }
                    Err(_) => return Err(cleanup(i.err(Op::Write, target, &link_err))),
                }
            }
        }
    }
    drop(commit);
    if let Some(dir) = target.parent() {
        let _ = b.sync_dir(dir);
    }
    Ok(())
}

const MAX_DEPTH: usize = 32;

fn remove_tree(i: &Inner, ctx: &Ctx, path: &Path) -> Result<(), IoError> {
    fn go(i: &Inner, ctx: &Ctx, path: &Path, depth: usize) -> Result<(), IoError> {
        if depth > MAX_DEPTH {
            return Err(IoError::new(ErrorKind::Other, Op::Remove, Some(path.to_path_buf()), "目录层级过深"));
        }
        let it = i.backend.read_dir(path).map_err(|e| i.err(Op::Remove, path, &e))?;
        for e in it {
            if ctx.should_stop() {
                return Err(IoError::new(ErrorKind::Cancelled, Op::Remove, Some(path.to_path_buf()), ""));
            }
            let e = e.map_err(|e| i.err(Op::Remove, path, &e))?;
            let child = path.join(&e.name);
            match e.kind {
                RawKind::Dir => go(i, ctx, &child, depth + 1)?,
                // 链接只删链接本身，不跟进去
                _ => i.backend.remove_file(&child).map_err(|e| i.err(Op::Remove, &child, &e))?,
            }
        }
        i.backend.remove_empty_dir(path).map_err(|e| i.err(Op::Remove, path, &e))
    }
    go(i, ctx, path, 0)
}

fn cleanup_dir(
    i: &Inner,
    ctx: &Ctx,
    dir: &Path,
    older_than: Duration,
    n: &mut usize,
    depth: usize,
) -> Result<(), IoError> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    let it = match i.backend.read_dir(dir) {
        Ok(it) => it,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(i.err(Op::Cleanup, dir, &e)),
    };
    let cutoff = SystemTime::now().checked_sub(older_than);
    for e in it {
        if ctx.should_stop() {
            return Err(IoError::new(ErrorKind::Cancelled, Op::Cleanup, Some(dir.to_path_buf()), ""));
        }
        let Ok(e) = e else { continue };
        let child = dir.join(&e.name);
        match e.kind {
            RawKind::Dir => cleanup_dir(i, ctx, &child, older_than, n, depth + 1)?,
            RawKind::File => {
                let name = e.name.to_string_lossy();
                let old_enough = match (cutoff, e.modified) {
                    (Some(c), Some(m)) => m <= c,
                    _ => older_than.is_zero(),
                };
                if name.starts_with('.')
                    && name.ends_with(TEMP_SUFFIX)
                    && old_enough
                    && i.backend.remove_file(&child).is_ok()
                {
                    *n += 1;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::fault::{BackendOp, Fault, FaultBackend, Rule};
    use std::time::Instant;

    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = base.join(format!("shimmer-io-unit-{name}-{}", ids::short_random_id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fs_with(fb: &Arc<FaultBackend>, timeout_ms: u64) -> Fs {
        Fs::with_backend(
            fb.clone(),
            FsConfig { default_timeout: Duration::from_millis(timeout_ms), ..FsConfig::default() },
        )
    }

    #[test]
    fn 原子写_读回_替换() {
        let dir = temp_dir("atomic");
        let fs = Fs::new(FsConfig::default());
        let root = WritableRoot::project_package(&dir);
        let p = root.join("a/b.json").unwrap();
        fs.create_dir_all(&p.parent().unwrap(), Opts::default()).wait().unwrap();
        fs.write_atomic(&p, b"one".to_vec(), Opts::default()).wait().unwrap();
        fs.write_atomic(&p, b"two".to_vec(), Opts::default()).wait().unwrap();
        assert_eq!(fs.read_all(&p, 100, Opts::default()).wait().unwrap(), b"two");
        let e = fs.write_new_atomic(&p, b"three".to_vec(), Opts::default()).wait().unwrap_err();
        assert!(e.is_already_exists(), "{e}");
        assert_eq!(fs.read_all(&p, 100, Opts::default()).wait().unwrap(), b"two");
        // 没有遗留的临时文件
        let names: Vec<_> =
            fs.list_dir(&p.parent().unwrap(), Opts::default()).wait().unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names.len(), 1, "{names:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 延迟超过期限时按时返回超时() {
        let dir = temp_dir("timeout");
        std::fs::write(dir.join("x.jpg"), b"data").unwrap();
        let fb = Arc::new(FaultBackend::default());
        fb.add_rule(Rule::new(Fault::Delay(Duration::from_secs(3))).ops(&[BackendOp::OpenRead]));
        let fs = fs_with(&fb, 300);
        let t0 = Instant::now();
        let e = fs.read_all(&SourcePath::new(dir.join("x.jpg")), 100, Opts::default()).wait().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Timeout);
        assert!(t0.elapsed() < Duration::from_millis(1300), "{:?}", t0.elapsed());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn 照片文件夹里拒绝写入() {
        let dir = temp_dir("protect");
        let fs = Fs::new(FsConfig::default());
        fs.protect_source(&SourcePath::new(&dir));
        // 有人把项目包建在照片文件夹里：写入被拒绝
        let root = WritableRoot::project_package(dir.join("x.shimmer"));
        let e = fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        let e = fs.write_atomic(&root.join("a").unwrap(), vec![1], Opts::default()).wait().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 程序自己的目录在照片文件夹里时能写_其他情况照样拒绝() {
        let fs = Fs::new(FsConfig::default());
        let home = std::env::temp_dir().join("虚构主目录");
        let own = home.join("文档").join("浮光").join("项目");
        fs.own_dir(&own);
        // 还没登记照片文件夹：哪里都能写
        assert!(!fs.is_protected(&home.join("a.shimmer")));
        // 用户打开了主目录：项目目录里能写，主目录里其他地方不能
        fs.protect_source(&SourcePath::new(&home));
        assert!(!fs.is_protected(&own.join("x.shimmer").join("project.json")));
        assert!(fs.is_protected(&home.join("a.shimmer")));
        assert!(fs.is_protected(&home.join("文档").join("浮光").join("别处.json")));
        assert!(fs.is_protected(&home.join("IMG_0001.JPG")));
        // 项目目录里有一张被登记的照片：照片本身照样拒绝
        let photo = own.join("IMG_7.JPG");
        fs.protect_source(&SourcePath::new(&photo));
        assert!(fs.is_protected(&photo));
        assert!(!fs.is_protected(&own.join("x.shimmer").join("project.json")));
        // 照片文件夹在项目目录之内、或就是项目目录：不算例外
        let inner = own.join("照片");
        fs.protect_source(&SourcePath::new(&inner));
        assert!(fs.is_protected(&inner.join("y.shimmer")));
        let fs2 = Fs::new(FsConfig::default());
        fs2.own_dir(&own);
        fs2.protect_source(&SourcePath::new(&own));
        assert!(fs2.is_protected(&own.join("x.shimmer")));
        // 项目目录用另一种写法登记也一样（大小写、`..`）
        let fs3 = Fs::new(FsConfig::default());
        fs3.own_dir(&home.join("文档").join("x").join("..").join("浮光").join("项目"));
        fs3.protect_source(&SourcePath::new(&home));
        assert!(!fs3.is_protected(&own.join("x.shimmer")));
    }

    #[test]
    fn 照片文件夹换一种写法也拒绝写入() {
        // 只在 Windows 上有 `\\?\` 写法和不分大小写
        if std::env::consts::OS != "windows" {
            return;
        }
        let dir = temp_dir("protect-forms");
        let fs = Fs::new(FsConfig::default());
        // 登记的是普通写法，可写根目录用 `\\?\` 写法和大写：修正前认不出、会写进去
        fs.protect_source(&SourcePath::new(&dir));
        let upper = dir.to_string_lossy().to_uppercase();
        for form in [format!(r"\\?\{}", dir.display()), upper.replace('\\', "/")] {
            let root = WritableRoot::project_package(PathBuf::from(&form).join("x.shimmer"));
            let e = fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap_err();
            assert_eq!(e.kind(), ErrorKind::PermissionDenied, "{form}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
