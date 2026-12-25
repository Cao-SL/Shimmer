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

/// `path` 在不在 `dir` 里面（等于也算），规则见 [`path_segments`]。
#[cfg(test)]
pub(crate) fn is_within(path: &Path, dir: &Path) -> bool {
    let (p, d) = (path_segments(path), path_segments(dir));
    p.len() >= d.len() && p.iter().zip(&d).all(|(a, b)| a == b)
}

/// 把路径规整成用于比较的路径段：两个路径逐段比较，就知道一个在不在另一个里面。同一个位置的不同写法都认得出来：
/// - 相对路径按当前目录补全（`std::path::absolute`，只做字符串处理，不访问磁盘，网络路径上也不会卡）；
/// - `.` 去掉，`..` 按字面退一级（Windows 自己也是这样解释的）；
/// - Windows：`\\?\C:\` 与 `C:\`、`\\?\UNC\服务器\共享` 与 `\\服务器\共享` 视为同一个；`/` 与 `\` 相同；
///   路径段末尾的 `.` 和空格去掉（Windows 打开文件时也会忽略它们）；
/// - 大小写：按 Unicode 转小写后比较，不只是 ASCII。
///
/// 用于拒绝写到照片目录里：宁可多拒绝（大小写敏感的文件系统上，只差大小写的两个目录也会被当成同一个）。
/// 认不出的：符号链接、目录联接、Windows 的 8.3 短文件名、macOS 上同一文件名的两种 Unicode 写法
/// （要访问磁盘或引入 Unicode 规范化的库，见设计文档第 8 节）。
pub(crate) fn path_segments(path: &Path) -> Vec<String> {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let windows = std::env::consts::OS == "windows";
    let mut out: Vec<String> = Vec::new();
    for c in abs.components() {
        match c {
            Component::Prefix(p) => {
                use std::path::Prefix::*;
                let s = match p.kind() {
                    Disk(d) | VerbatimDisk(d) => format!("{}:", (d as char).to_ascii_lowercase()),
                    UNC(server, share) | VerbatimUNC(server, share) => {
                        format!(r"\\{}\{}", server.to_string_lossy(), share.to_string_lossy()).to_lowercase()
                    }
                    Verbatim(x) => format!(r"\\?\{}", x.to_string_lossy()).to_lowercase(),
                    DeviceNS(x) => format!(r"\\.\{}", x.to_string_lossy()).to_lowercase(),
                };
                out.push(s);
            }
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                // 不退出根目录和盘符
                if out.len() > 1 && out.last().is_some_and(|s| s != std::path::MAIN_SEPARATOR_STR) {
                    out.pop();
                }
            }
            Component::Normal(s) => {
                let s = s.to_string_lossy();
                // `\\?\` 形式的路径里 `/` 不是分隔符，但写进去的路径按普通路径理解时是；宁可多拆
                let parts: Vec<&str> = if windows { s.split('/').collect() } else { vec![&s] };
                for part in parts {
                    let part = if windows { part.trim_end_matches(['.', ' ']) } else { part };
                    match part {
                        "" | "." => {}
                        ".." => {
                            if out.len() > 1 && out.last().is_some_and(|s| s != std::path::MAIN_SEPARATOR_STR) {
                                out.pop();
                            }
                        }
                        _ => out.push(part.to_lowercase()),
                    }
                }
            }
        }
    }
    out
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
        // 不只是 ASCII：非 ASCII 字母的大小写也认得出
        assert!(is_within(Path::new("/Фото/ÉTÉ/a.jpg"), Path::new("/фото/été")));
        // `.` 和 `..`
        assert!(is_within(Path::new("/photos/./x/../trip/a.jpg"), Path::new("/photos/trip")));
        assert!(!is_within(Path::new("/photos/trip/../other/a.jpg"), Path::new("/photos/trip")));
        // 相对路径按当前目录补全
        let cwd = std::env::current_dir().unwrap();
        assert!(is_within(Path::new("相对/a.jpg"), &cwd.join("相对")));
    }

    #[test]
    fn 在目录里的判断_windows_的各种写法() {
        if std::env::consts::OS != "windows" {
            return;
        }
        let dir = Path::new(r"C:\资料\相册\Pictures");
        for p in [
            r"C:\资料\相册\Pictures\a.jpg",
            r"c:/资料/相册/pictures/a.jpg",
            r"\\?\C:\资料\相册\Pictures\a.jpg",
            r"\\?\c:\资料\相册\PICTURES\sub\a.jpg",
            r"C:\资料\相册\Pictures.\a.jpg",
            r"C:\资料\相册\Pictures \a.jpg",
            r"C:\资料\相册\Pictures\",
        ] {
            assert!(is_within(Path::new(p), dir), "{p}");
        }
        // 反过来：照片文件夹用 `\\?\` 写法登记，普通写法的目标也认得出
        assert!(is_within(Path::new(r"C:\资料\相册\Pictures\a.jpg"), Path::new(r"\\?\C:\资料\相册\Pictures")));
        // 共享目录的两种写法
        let unc = Path::new(r"\\NAS\Photos\2026");
        assert!(is_within(Path::new(r"\\?\UNC\nas\photos\2026\a.jpg"), unc));
        assert!(is_within(Path::new(r"//nas/photos/2026/a.jpg"), unc));
        // 不在里面的
        for p in [r"C:\资料\相册\Pictures2\a.jpg", r"D:\资料\相册\Pictures\a.jpg", r"\\?\D:\资料\相册\Pictures"]
        {
            assert!(!is_within(Path::new(p), dir), "{p}");
        }
        assert!(!is_within(Path::new(r"\\NAS\Other\2026\a.jpg"), unc));
    }
}
