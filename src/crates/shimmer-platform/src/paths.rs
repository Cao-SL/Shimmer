use anyhow::{Context, Result};
use std::path::PathBuf;
use tauri::{AppHandle, Manager, Runtime};

/// 程序自己的数据放在哪里。都在用户数据目录里，不碰照片所在的目录。
#[derive(Clone, Debug)]
pub struct DataDirs {
    pub root: PathBuf,
    /// 日志
    pub logs: PathBuf,
    /// WebView2 的数据目录（Windows）
    pub webview: PathBuf,
    /// 缓存（解码缓存等）：随时可以整个删掉，下次自动重建
    pub cache: PathBuf,
}

impl DataDirs {
    /// `root` 为 None 时用系统规定的位置：
    /// Windows `%LOCALAPPDATA%\<标识符>\`，日志在其下 `logs\`，缓存在其下 `cache\`；
    /// macOS `~/Library/Application Support/<标识符>/`，日志在 `~/Library/Logs/<标识符>/`，
    /// 缓存在 `~/Library/Caches/<标识符>/`。
    ///
    /// `root` 来自命令行 `--data-dir`，给测试用：所有数据都放进这个目录。
    pub fn resolve<R: Runtime>(app: &AppHandle<R>, root: Option<PathBuf>) -> Result<Self> {
        Ok(match root {
            Some(root) => Self::under(root),
            None => {
                let path = app.path();
                let root = path.app_local_data_dir().context("找不到用户数据目录")?;
                // Windows 上 app_cache_dir 和 app_local_data_dir 是同一个目录，所以另开子目录
                let cache = if cfg!(target_os = "macos") {
                    path.app_cache_dir().context("找不到缓存目录")?
                } else {
                    root.join("cache")
                };
                Self {
                    logs: path.app_log_dir().context("找不到日志目录")?,
                    webview: root.join("webview2"),
                    cache,
                    root,
                }
            }
        })
    }

    pub fn under(root: PathBuf) -> Self {
        Self { logs: root.join("logs"), webview: root.join("webview2"), cache: root.join("cache"), root }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 指定根目录时全部放在里面() {
        let d = DataDirs::under(PathBuf::from("x"));
        assert!(d.logs.starts_with("x") && d.webview.starts_with("x") && d.cache.starts_with("x"));
        assert_ne!(d.logs, d.webview);
        assert!(d.cache != d.logs && d.cache != d.webview && d.cache != d.root);
    }
}
