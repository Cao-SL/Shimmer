//! 位置的类型：哪些地方只能读、哪些地方能写，由类型决定（计划 3.1）。
//!
//! - [`SourcePath`]：用户的照片和照片所在的文件夹。**只能读**：访问层的写入、改名、删除都不接受它，
//!   写错地方编译不过。
//! - [`WritableRoot`] / [`WritablePath`]：程序自己的地方——项目包和本机缓存。可以写、改名、删除，
//!   路径只能从根目录往下拼，不能用 `..` 跳出去。
//! - [`ExportDir`] / [`ExportPath`]：用户选的导出位置。只能"新建文件"，**永远不覆盖**已有文件，
//!   也不能改名、删除别的文件。
//!
//! 下面这段代码编译不过，证明照片路径不能拿来写：
//!
//! ```compile_fail
//! use shimmer_io::{Fs, FsConfig, Opts, SourcePath};
//! let fs = Fs::new(FsConfig::default());
//! let photo = SourcePath::new("IMG_0001.ARW");
//! fs.write_atomic(&photo, b"x".to_vec(), Opts::default());
//! ```
//!
//! 导出位置也不能用覆盖式的写入：
//!
//! ```compile_fail
//! use shimmer_io::{ExportDir, Fs, FsConfig, Opts};
//! let fs = Fs::new(FsConfig::default());
//! let out = ExportDir::new("导出").file("a.jpg").unwrap();
//! fs.write_atomic(&out, b"x".to_vec(), Opts::default());
//! ```
use crate::error::{ErrorKind, IoError, Op};
use std::{
    fmt,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

mod sealed {
    pub trait Sealed {}
}

/// 能读的位置：照片、项目包和缓存里的文件、导出位置里的文件。外部不能再实现。
pub trait Readable: sealed::Sealed + Send + Sync {
    fn path(&self) -> &Path;
}

/// 用户的照片或照片所在的文件夹。只读。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SourcePath(PathBuf);

impl SourcePath {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }
    pub fn as_path(&self) -> &Path {
        &self.0
    }
    /// 文件夹里的一项（还是只读）。
    pub fn join(&self, name: impl AsRef<Path>) -> Self {
        Self(self.0.join(name))
    }
    pub fn parent(&self) -> Option<Self> {
        self.0.parent().map(|p| Self(p.to_path_buf()))
    }
    pub fn file_name(&self) -> Option<&std::ffi::OsStr> {
        self.0.file_name()
    }
}

impl sealed::Sealed for SourcePath {}
impl Readable for SourcePath {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl fmt::Debug for SourcePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SourcePath({})", crate::pathtag::PathTag::of(&self.0))
    }
}

/// 可写的根目录属于哪一类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RootKind {
    /// 项目包（`xxx.shimmer\`）
    ProjectPackage,
    /// 本机缓存目录：缩略图、扫描结果等可以随时删除重建的东西
    Cache,
}

/// 程序自己的可写根目录。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WritableRoot(Arc<(RootKind, PathBuf)>);

impl WritableRoot {
    pub fn project_package(path: impl Into<PathBuf>) -> Self {
        Self(Arc::new((RootKind::ProjectPackage, path.into())))
    }
    pub fn cache(path: impl Into<PathBuf>) -> Self {
        Self(Arc::new((RootKind::Cache, path.into())))
    }
    pub fn kind(&self) -> RootKind {
        self.0.0
    }
    pub fn path(&self) -> &Path {
        &self.0.1
    }
    /// 根目录本身。
    pub fn as_writable(&self) -> WritablePath {
        WritablePath { root: self.clone(), full: self.path().to_path_buf() }
    }
    /// 根目录下的相对路径。只接受普通的路径段：不能是绝对路径、不能有 `..`、盘符或 `.`。
    pub fn join(&self, rel: impl AsRef<Path>) -> Result<WritablePath, IoError> {
        let rel = rel.as_ref();
        check_relative(rel)
            .map_err(|why| IoError::new(ErrorKind::PermissionDenied, Op::Write, Some(self.path().join(rel)), why))?;
        Ok(WritablePath { root: self.clone(), full: self.path().join(rel) })
    }
}

impl fmt::Debug for WritableRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WritableRoot({:?}, {})", self.kind(), crate::pathtag::PathTag::of(self.path()))
    }
}

fn check_relative(rel: &Path) -> Result<(), &'static str> {
    if rel.as_os_str().is_empty() {
        return Err("相对路径为空");
    }
    for c in rel.components() {
        match c {
            Component::Normal(_) => {}
            _ => return Err("只能在可写根目录之内拼路径"),
        }
    }
    Ok(())
}

/// 可写根目录里的一个位置。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WritablePath {
    root: WritableRoot,
    full: PathBuf,
}

impl WritablePath {
    pub fn root(&self) -> &WritableRoot {
        &self.root
    }
    pub fn as_path(&self) -> &Path {
        &self.full
    }
    /// 相对根目录的路径；根目录本身是空路径。
    pub fn relative(&self) -> &Path {
        self.full.strip_prefix(self.root.path()).unwrap_or(Path::new(""))
    }
    pub fn is_root(&self) -> bool {
        self.relative().as_os_str().is_empty()
    }
    pub fn join(&self, rel: impl AsRef<Path>) -> Result<WritablePath, IoError> {
        let rel = rel.as_ref();
        check_relative(rel)
            .map_err(|why| IoError::new(ErrorKind::PermissionDenied, Op::Write, Some(self.full.join(rel)), why))?;
        Ok(WritablePath { root: self.root.clone(), full: self.full.join(rel) })
    }
    /// 上一级；已经是根目录时返回 None。
    pub fn parent(&self) -> Option<WritablePath> {
        if self.is_root() {
            return None;
        }
        self.full.parent().map(|p| WritablePath { root: self.root.clone(), full: p.to_path_buf() })
    }
    pub fn file_name(&self) -> Option<&std::ffi::OsStr> {
        if self.is_root() { None } else { self.full.file_name() }
    }
}

impl sealed::Sealed for WritablePath {}
impl Readable for WritablePath {
    fn path(&self) -> &Path {
        &self.full
    }
}

impl fmt::Debug for WritablePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WritablePath({:?}, {})", self.root.kind(), crate::pathtag::PathTag::of(&self.full))
    }
}

/// 用户选的导出文件夹。只能在里面新建文件，不覆盖、不改名、不删除已有文件。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ExportDir(PathBuf);

impl ExportDir {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }
    pub fn as_path(&self) -> &Path {
        &self.0
    }
    /// 导出文件夹里的一个文件名（只能是一个路径段）。
    pub fn file(&self, name: impl AsRef<Path>) -> Result<ExportPath, IoError> {
        let name = name.as_ref();
        let mut comps = name.components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => Ok(ExportPath { dir: self.clone(), full: self.0.join(name) }),
            _ => Err(IoError::new(
                ErrorKind::PermissionDenied,
                Op::Write,
                Some(self.0.join(name)),
                "导出文件名只能是一个路径段",
            )),
        }
    }
}

impl sealed::Sealed for ExportDir {}
impl Readable for ExportDir {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl fmt::Debug for ExportDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExportDir({})", crate::pathtag::PathTag::of(&self.0))
    }
}

/// 导出文件夹里的一个文件。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ExportPath {
    dir: ExportDir,
    full: PathBuf,
}

impl ExportPath {
    pub fn dir(&self) -> &ExportDir {
        &self.dir
    }
    pub fn as_path(&self) -> &Path {
        &self.full
    }
}

impl sealed::Sealed for ExportPath {}
impl Readable for ExportPath {
    fn path(&self) -> &Path {
        &self.full
    }
}

impl fmt::Debug for ExportPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExportPath({})", crate::pathtag::PathTag::of(&self.full))
    }
}

/// 只读路径之间的"是否在里面"判断：逐段比较，ASCII 字母不分大小写。
/// 用于拒绝写到照片目录里：宁可多拒绝（大小写敏感的文件系统上，只差大小写的两个目录也会被当成同一个）。
pub(crate) fn is_within(path: &Path, dir: &Path) -> bool {
    let mut p = path.components();
    for d in dir.components() {
        match p.next() {
            Some(c) if c.as_os_str().eq_ignore_ascii_case(d.as_os_str()) => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 可写路径不能跳出根目录() {
        let root = WritableRoot::project_package("项目.shimmer");
        assert!(root.join("photos/abc/edit.json").is_ok());
        for bad in ["../x", "a/../../x", "", "."] {
            assert!(root.join(bad).is_err(), "{bad}");
        }
        let abs = std::env::temp_dir().join("x");
        assert!(root.join(&abs).is_err());
        let p = root.join("a/b").unwrap();
        assert_eq!(p.relative(), Path::new("a/b"));
        assert_eq!(p.parent().unwrap().relative(), Path::new("a"));
        assert!(p.parent().unwrap().parent().unwrap().is_root());
        assert!(root.as_writable().parent().is_none());
        assert!(p.join("..").is_err());
    }

    #[test]
    fn 导出文件名只能是一段() {
        let d = ExportDir::new("导出");
        assert!(d.file("a.jpg").is_ok());
        assert!(d.file("sub/a.jpg").is_err());
        assert!(d.file("..").is_err());
    }

    #[test]
    fn 在目录里的判断不分大小写() {
        assert!(is_within(Path::new("/Photos/Trip/a.jpg"), Path::new("/photos/trip")));
        assert!(is_within(Path::new("/photos/trip"), Path::new("/photos/trip")));
        assert!(!is_within(Path::new("/photos/trip2/a.jpg"), Path::new("/photos/trip")));
        assert!(!is_within(Path::new("/photos"), Path::new("/photos/trip")));
    }
}
