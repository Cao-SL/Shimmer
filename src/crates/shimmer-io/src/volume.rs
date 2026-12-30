//! 照片所在的位置是什么：本机硬盘、网络位置还是移动盘（`IO-20261216-01`）；一个路径属于哪个卷。
//!
//! - 只看写法就知道的（`\\服务器\共享`、`\\?\UNC\…`）在这里判断；映射成盘符的共享、移动硬盘、macOS 上挂载的卷
//!   要问系统，由 `shimmer-platform` 提供函数，应用启动时装进 [`crate::FsConfig::location_classifier`]。
//! - 判断不访问照片所在的位置本身，断开的共享上也马上有结果。
use crate::{
    error::{ErrorKind, IoError},
    fs::{Fs, Opts},
    location::{SourcePath, path_segments},
};
use serde::Serialize;
use std::{
    path::{Component, Path, PathBuf, Prefix},
    time::Duration,
};

/// 看一个位置在不在时最多等多久
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// 位置的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocationKind {
    /// 本机硬盘
    Local,
    /// 网络位置：共享目录，或映射成盘符的共享
    Network,
    /// 移动硬盘、U 盘、存储卡、光盘
    Removable,
}

impl LocationKind {
    /// 可能突然连不上的位置：打开照片前先复制到本机，并定期看它在不在。
    pub fn may_disconnect(self) -> bool {
        self != Self::Local
    }
}

/// 问系统一个路径在什么样的位置上。平台各自的实现在 `shimmer-platform`。
pub type LocationClassifier = fn(&Path) -> LocationKind;

/// 只看写法：是 `\\服务器\共享` 或 `\\?\UNC\服务器\共享`。`\\?\C:\…` 不是。别的系统上没有这种写法。
pub fn is_unc(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

/// 路径所在的卷：Windows 上是盘符或 `\\服务器\共享`，别的系统上是 `/Volumes/<名字>` 或根。只看写法，不碰磁盘。
/// 同一个卷的不同写法得到同一个键。
pub(crate) fn volume_key(path: &Path) -> String {
    let s = path_segments(path);
    match s.first().map(String::as_str) {
        Some("/") if s.get(1).is_some_and(|x| x == "volumes") && s.len() > 2 => format!("/volumes/{}", s[2]),
        Some(first) => first.to_owned(),
        None => String::new(),
    }
}

/// 卷的根：`X:\`、`\\服务器\共享\`、`/Volumes/<名字>`。没有单独的根（别的系统上的普通路径）时为 None。
fn volume_root(path: &Path) -> Option<PathBuf> {
    let mut c = path.components();
    match (c.next()?, c.next()?) {
        (p @ Component::Prefix(_), r @ Component::RootDir) => Some([p, r].iter().collect()),
        (r @ Component::RootDir, Component::Normal(v)) if v.eq_ignore_ascii_case("volumes") => {
            Some([r, Component::Normal(v), c.next()?].iter().collect())
        }
        _ => None,
    }
}

impl Fs {
    /// 文件"不存在"时看一眼它所在的整个卷还在不在：盘拔掉、映射的盘符断开后，系统对里面的每个文件都报"不存在"，
    /// 那是离线，不是文件不见了。别的错误原样返回。
    pub fn explain(&self, e: IoError) -> IoError {
        let gone = e.kind() == ErrorKind::NotFound
            && e.path().and_then(volume_root).is_some_and(|root| {
                let look = self.metadata(&SourcePath::new(root), Opts::default().timeout(PROBE_TIMEOUT)).wait();
                look.is_err_and(|e| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::Offline | ErrorKind::Timeout))
            });
        if gone { e.with_kind(ErrorKind::Offline) } else { e }
    }

    /// 这个路径在什么样的位置上。
    pub fn location_kind(&self, path: &Path) -> LocationKind {
        if is_unc(path) {
            return LocationKind::Network;
        }
        self.config().location_classifier.map_or(LocationKind::Local, |f| f(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FsConfig;

    #[test]
    fn 看写法判断网络位置() {
        if std::env::consts::OS != "windows" {
            return;
        }
        let fs = Fs::new(FsConfig::default());
        let kind = |p: &str| fs.location_kind(Path::new(p));
        assert_eq!(kind(r"\\服务器\共享\照片"), LocationKind::Network);
        assert_eq!(kind(r"\\?\UNC\服务器\共享\照片"), LocationKind::Network);
        assert_eq!(kind("//服务器/共享/照片"), LocationKind::Network);
        assert_eq!(kind(r"\\?\C:\照片"), LocationKind::Local, "本机的长路径写法不是共享");
        assert_eq!(kind(r"C:\照片"), LocationKind::Local);
        // 写法看不出来的问系统
        fn all_removable(_: &Path) -> LocationKind {
            LocationKind::Removable
        }
        let fs = Fs::new(FsConfig { location_classifier: Some(all_removable), ..FsConfig::default() });
        assert_eq!(fs.location_kind(Path::new(r"E:\DCIM")), LocationKind::Removable);
        assert_eq!(fs.location_kind(Path::new(r"\\服务器\共享")), LocationKind::Network, "写法说得准的不问");
    }

    #[test]
    fn 卷的根() {
        let root = |p: &str| volume_root(Path::new(p));
        if std::env::consts::OS == "windows" {
            assert_eq!(root(r"C:\a\b"), Some(PathBuf::from(r"C:\")));
            assert_eq!(root(r"\\nas\照片\a\b"), Some(PathBuf::from(r"\\nas\照片\")));
            assert_eq!(root(r"相对\路径"), None);
            // 没有的盘符：里面的文件是"离线"，在的盘上没有的文件是"不存在"
            let fs = Fs::new(FsConfig::default());
            let look =
                |p: PathBuf| fs.explain(fs.metadata(&SourcePath::new(p), Opts::default()).wait().unwrap_err()).kind();
            assert_eq!(look(std::env::temp_dir().join("没有这个文件")), ErrorKind::NotFound);
            if let Some(free) = (b'A'..=b'Z').map(|c| format!("{}:\\", c as char)).find(|d| !Path::new(d).exists()) {
                assert_eq!(look(PathBuf::from(free).join("a.jpg")), ErrorKind::Offline);
            }
        } else {
            assert_eq!(root("/Volumes/NAS/a"), Some(PathBuf::from("/Volumes/NAS")));
            assert_eq!(root("/opt/x"), None);
        }
    }

    #[test]
    fn 同一个卷的不同写法得到同一个键() {
        if std::env::consts::OS == "windows" {
            let k = |p: &str| volume_key(Path::new(p));
            assert_eq!(k(r"C:\a\b"), k(r"\\?\c:\x"));
            assert_eq!(k(r"\\NAS\照片\a"), k(r"\\?\UNC\nas\照片\b\c"));
            assert_ne!(k(r"\\nas\照片"), k(r"\\nas\别的"));
            assert_ne!(k(r"C:\a"), k(r"D:\a"));
        } else {
            let k = |p: &str| volume_key(Path::new(p));
            assert_eq!(k("/Volumes/NAS/a"), k("/Volumes/NAS/b/c"));
            assert_ne!(k("/Volumes/NAS/a"), k("/Volumes/USB/a"));
            assert_eq!(k("/opt/x"), k("/tmp"));
        }
    }
}
