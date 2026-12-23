//! 访问层下面可替换的底层：一组同步的、最原始的文件操作。
//!
//! 正式版只有 [`StdBackend`]（标准库实现）。测试时换成 `FaultBackend`，按脚本制造延迟和错误，
//! 并记录每一次访问（只在 `fault-injection` 特性下编译，正式版里没有注入入口）。
//!
//! 底层只做"怎么碰文件"，不管"能不能碰"：只读、可写的区分，超时、取消、错误分类都在上层（`Fs`）。
//! 整个仓库里只有 `std_fs.rs` 直接调用标准库的文件系统接口（`tests/fs_access_static.rs` 检查）。
use std::{io, path::Path, time::SystemTime};

#[cfg(any(test, feature = "fault-injection"))]
pub mod fault;
mod std_fs;

pub use std_fs::{EntryMetadata, StdBackend};

/// 看目录里一项的原始元数据，判断系统有没有把它标成隐藏（Windows 的"隐藏"属性）。只看已经拿到的元数据，不碰磁盘。
/// 平台各自的实现在 `shimmer-platform` 里，由应用在启动时装上（[`crate::FsConfig::hidden_attribute`]）。
pub type HiddenAttribute = fn(&EntryMetadata) -> bool;

/// 目录里一项的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawKind {
    File,
    Dir,
    Symlink,
    Other,
}

/// 目录里的一项。大小和修改时间来自列目录本身（Windows 上不需要打开文件），拿不到时为 None。
#[derive(Clone, Debug)]
pub struct RawEntry {
    pub name: std::ffi::OsString,
    pub kind: RawKind,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    /// 系统给的原始元数据，也来自列目录本身。这里不解释，由平台的函数看（例如 [`HiddenAttribute`]）
    pub os_meta: Option<EntryMetadata>,
}

/// 文件的元数据。
#[derive(Clone, Copy, Debug)]
pub struct RawMeta {
    pub kind: RawKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub readonly: bool,
}

/// 列目录的结果：一项一项地取，取每一项都可能阻塞（网络路径）。
pub type DirIter = Box<dyn Iterator<Item = io::Result<RawEntry>> + Send>;

/// 打开的只读文件。不做内存映射：按偏移量读进调用方的缓冲区。
pub trait ReadHandle: Send {
    /// 文件现在的大小。
    fn size(&mut self) -> io::Result<u64>;
    /// 从 `offset` 开始读，最多填满 `buf`；返回读到的字节数，0 表示到了文件末尾。
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
}

/// 正在写的新文件（导出，`IO-20261216-03`）：按偏移量写，可以回头改写前面的内容。
pub trait WriteHandle: Send {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()>;
    /// 落盘
    fn sync(&mut self) -> io::Result<()>;
}

/// 持有中的锁。释放（drop）时解锁。
pub trait LockHandle: Send {}

/// 尝试加锁的结果。
pub enum TryLock {
    Acquired(Box<dyn LockHandle>),
    /// 别的进程正持有
    HeldByOther,
    /// 这个文件系统不支持加锁（例如某些网络共享）
    Unsupported,
}

/// 底层文件操作。所有方法都是阻塞的，由上层放到后台线程执行。
pub trait FsBackend: Send + Sync + 'static {
    fn metadata(&self, path: &Path) -> io::Result<RawMeta>;
    fn read_dir(&self, path: &Path) -> io::Result<DirIter>;
    /// 以只读方式打开。这是唯一一个打开文件读取内容的入口。
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn ReadHandle>>;
    /// 新建文件（已存在则失败）、写入、落盘。`stop` 返回 true 时尽早放弃（文件留给上层清理）。
    fn write_new(&self, path: &Path, data: &[u8], stop: &dyn Fn() -> bool) -> io::Result<()>;
    /// 新建文件（已存在则失败）并保持打开，供分段写入。
    fn create_write(&self, _path: &Path) -> io::Result<Box<dyn WriteHandle>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// 改名；目标已存在时替换它。
    fn rename_replace(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// 给 `from` 建一个新名字 `to`；`to` 已存在时失败（不覆盖）。用于"不覆盖"的原子写入。
    fn link_no_replace(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_empty_dir(&self, path: &Path) -> io::Result<()>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    /// 让目录里的改名落盘。尽力而为：做不到的平台返回 Ok。
    fn sync_dir(&self, path: &Path) -> io::Result<()>;
    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()>;
    /// 对文件加独占锁（文件不存在时新建）。锁随进程结束自动释放。
    fn try_lock(&self, path: &Path) -> io::Result<TryLock>;
}
