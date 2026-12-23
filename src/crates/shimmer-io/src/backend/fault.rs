//! 故障注入的底层（只在测试和 `fault-injection` 特性下编译）。
//!
//! 包在真实的底层外面：按规则给匹配的操作加延迟、返回指定的错误、读到一定字节数后断开；
//! 并记录每一次访问（操作种类 + 路径），测试用它证明"没有读过视频的内容""没有往照片目录写东西"。
use super::{DirIter, FsBackend, RawMeta, ReadHandle, StdBackend, TryLock, WriteHandle};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

/// 底层操作的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackendOp {
    Metadata,
    ReadDir,
    /// 列目录时取下一项
    ReadDirNext,
    OpenRead,
    /// 从已打开的文件里读一段
    Read,
    WriteNew,
    /// 新建一个供分段写入的文件（导出）
    CreateWrite,
    /// 往这样的文件里写一段
    WriteAt,
    /// 让它落盘
    SyncWrite,
    Rename,
    Link,
    Remove,
    RemoveDir,
    CreateDir,
    SyncDir,
    SetModified,
    Lock,
}

impl BackendOp {
    /// 会改变磁盘内容的操作。
    pub fn is_mutation(self) -> bool {
        matches!(
            self,
            Self::WriteNew
                | Self::CreateWrite
                | Self::WriteAt
                | Self::Rename
                | Self::Link
                | Self::Remove
                | Self::RemoveDir
                | Self::CreateDir
                | Self::SetModified
                | Self::Lock
        )
    }
}

/// 要制造的故障。
#[derive(Clone, Debug)]
pub enum Fault {
    /// 先等这么久再照常执行（高延迟；比超时长就是"卡住"）
    Delay(Duration),
    /// 直接返回这种错误
    Fail(io::ErrorKind),
    /// 直接返回这个系统错误码（测试平台错误码表用）
    FailOs(i32),
    /// 读：累计读到这么多字节后返回"连接被重置"（读到一半断开）
    CutAfter(u64),
}

/// 一条规则：路径里含 `path_contains`（为空表示任何路径）、操作在 `ops` 里（为空表示任何操作）时生效。
#[derive(Clone, Debug)]
pub struct Rule {
    pub path_contains: String,
    pub ops: Vec<BackendOp>,
    pub fault: Fault,
    /// 生效次数上限；None 表示一直生效
    pub times: Option<u32>,
    /// 前这么多次匹配不生效（例如"列到第 5 项以后卡住"）
    pub skip: u32,
}

impl Rule {
    pub fn new(fault: Fault) -> Self {
        Self { path_contains: String::new(), ops: Vec::new(), fault, times: None, skip: 0 }
    }
    pub fn after(mut self, n: u32) -> Self {
        self.skip = n;
        self
    }
    pub fn path(mut self, s: impl Into<String>) -> Self {
        self.path_contains = s.into();
        self
    }
    pub fn ops(mut self, ops: &[BackendOp]) -> Self {
        self.ops = ops.to_vec();
        self
    }
    pub fn times(mut self, n: u32) -> Self {
        self.times = Some(n);
        self
    }
    fn matches(&self, op: BackendOp, path: &Path) -> bool {
        (self.ops.is_empty() || self.ops.contains(&op))
            && (self.path_contains.is_empty() || path.to_string_lossy().contains(&self.path_contains))
            && self.times != Some(0)
    }
}

/// 一次访问的记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub op: BackendOp,
    pub path: PathBuf,
}

struct State {
    rules: Vec<Rule>,
    log: Vec<Access>,
}

/// 故障注入的底层。
pub struct FaultBackend {
    inner: Arc<dyn FsBackend>,
    state: Arc<Mutex<State>>,
}

impl Default for FaultBackend {
    fn default() -> Self {
        Self::new(Arc::new(StdBackend))
    }
}

impl FaultBackend {
    pub fn new(inner: Arc<dyn FsBackend>) -> Self {
        Self { inner, state: Arc::new(Mutex::new(State { rules: Vec::new(), log: Vec::new() })) }
    }
    pub fn add_rule(&self, rule: Rule) {
        self.state.lock().unwrap().rules.push(rule);
    }
    pub fn clear_rules(&self) {
        self.state.lock().unwrap().rules.clear();
    }
    /// 到目前为止的全部访问记录。
    pub fn accesses(&self) -> Vec<Access> {
        self.state.lock().unwrap().log.clone()
    }
    pub fn clear_accesses(&self) {
        self.state.lock().unwrap().log.clear();
    }

    /// 记一笔访问并找出要制造的故障（延迟在锁外执行）。
    fn enter(&self, op: BackendOp, path: &Path) -> io::Result<Option<u64>> {
        enter(&self.state, op, path)
    }
}

fn enter(state: &Mutex<State>, op: BackendOp, path: &Path) -> io::Result<Option<u64>> {
    let mut delay = Duration::ZERO;
    let mut fail = None;
    let mut cut = None;
    {
        let mut s = state.lock().unwrap();
        s.log.push(Access { op, path: path.to_path_buf() });
        for r in s.rules.iter_mut().filter(|r| r.matches(op, path)) {
            if r.skip > 0 {
                r.skip -= 1;
                continue;
            }
            if let Some(n) = &mut r.times {
                *n -= 1;
            }
            match &r.fault {
                Fault::Delay(d) => delay += *d,
                Fault::Fail(k) => fail = fail.or(Some(io::Error::from(*k))),
                Fault::FailOs(c) => fail = fail.or(Some(io::Error::from_raw_os_error(*c))),
                Fault::CutAfter(n) => cut = Some(*n),
            }
        }
    }
    if !delay.is_zero() {
        std::thread::sleep(delay);
    }
    match fail {
        Some(e) => Err(e),
        None => Ok(cut),
    }
}

struct FaultRead {
    inner: Box<dyn ReadHandle>,
    state: Arc<Mutex<State>>,
    path: PathBuf,
    cut: Option<u64>,
    total: u64,
}

impl ReadHandle for FaultRead {
    fn size(&mut self) -> io::Result<u64> {
        self.inner.size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let cut = enter(&self.state, BackendOp::Read, &self.path)?.or(self.cut);
        if let Some(limit) = cut {
            if self.total >= limit {
                return Err(io::Error::from(io::ErrorKind::ConnectionReset));
            }
            let room = (limit - self.total).min(buf.len() as u64) as usize;
            let n = self.inner.read_at(offset, &mut buf[..room])?;
            self.total += n as u64;
            return Ok(n);
        }
        let n = self.inner.read_at(offset, buf)?;
        self.total += n as u64;
        Ok(n)
    }
}

struct FaultWrite {
    inner: Box<dyn WriteHandle>,
    state: Arc<Mutex<State>>,
    path: PathBuf,
}

impl WriteHandle for FaultWrite {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        enter(&self.state, BackendOp::WriteAt, &self.path)?;
        self.inner.write_at(offset, data)
    }
    fn sync(&mut self) -> io::Result<()> {
        enter(&self.state, BackendOp::SyncWrite, &self.path)?;
        self.inner.sync()
    }
}

impl FsBackend for FaultBackend {
    fn metadata(&self, path: &Path) -> io::Result<RawMeta> {
        self.enter(BackendOp::Metadata, path)?;
        self.inner.metadata(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<DirIter> {
        self.enter(BackendOp::ReadDir, path)?;
        let it = self.inner.read_dir(path)?;
        let state = self.state.clone();
        let dir = path.to_path_buf();
        Ok(Box::new(it.map(move |e| {
            enter(&state, BackendOp::ReadDirNext, &dir)?;
            e
        })))
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn ReadHandle>> {
        let cut = self.enter(BackendOp::OpenRead, path)?;
        let inner = self.inner.open_read(path)?;
        Ok(Box::new(FaultRead { inner, state: self.state.clone(), path: path.to_path_buf(), cut, total: 0 }))
    }

    fn write_new(&self, path: &Path, data: &[u8], stop: &dyn Fn() -> bool) -> io::Result<()> {
        self.enter(BackendOp::WriteNew, path)?;
        self.inner.write_new(path, data, stop)
    }

    fn create_write(&self, path: &Path) -> io::Result<Box<dyn WriteHandle>> {
        self.enter(BackendOp::CreateWrite, path)?;
        let inner = self.inner.create_write(path)?;
        Ok(Box::new(FaultWrite { inner, state: self.state.clone(), path: path.to_path_buf() }))
    }

    fn rename_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.enter(BackendOp::Rename, to)?;
        self.inner.rename_replace(from, to)
    }

    fn link_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.enter(BackendOp::Link, to)?;
        self.inner.link_no_replace(from, to)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.enter(BackendOp::Remove, path)?;
        self.inner.remove_file(path)
    }

    fn remove_empty_dir(&self, path: &Path) -> io::Result<()> {
        self.enter(BackendOp::RemoveDir, path)?;
        self.inner.remove_empty_dir(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.enter(BackendOp::CreateDir, path)?;
        self.inner.create_dir_all(path)
    }

    fn sync_dir(&self, path: &Path) -> io::Result<()> {
        self.enter(BackendOp::SyncDir, path)?;
        self.inner.sync_dir(path)
    }

    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()> {
        self.enter(BackendOp::SetModified, path)?;
        self.inner.set_modified(path, time)
    }

    fn try_lock(&self, path: &Path) -> io::Result<TryLock> {
        match self.enter(BackendOp::Lock, path) {
            // 与真实底层一样：文件系统不支持加锁不算错误，由上层改用心跳
            Err(e) if e.kind() == io::ErrorKind::Unsupported => return Ok(TryLock::Unsupported),
            r => r?,
        };
        self.inner.try_lock(path)
    }
}
