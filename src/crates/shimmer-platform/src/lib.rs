//! 平台适配层。Windows 和 macOS 的差异只放在这里和应用外壳（铁律 5）。
//!
//! - [`window`]：创建主窗口。Windows 上自建 WebView2 环境（关掉联网和崩溃上传）。
//! - [`preview`]：把内核画面送到屏幕的接口和各平台实现。
//! - [`paths`]：用户数据目录。
//! - [`logging`]：有大小上限、不记照片内容和密钥的日志。
//! - [`fs_errors`]：文件访问错误的系统错误码表，应用启动时装进 `shimmer_io::FsConfig`。
//! - [`fs_export`]：导出用的不覆盖改名和剩余空间，装进 `shimmer_io::ExportHooks`。
//! - [`volumes`]：一个路径在本机硬盘、网络位置还是移动盘上，也装进 `shimmer_io::FsConfig`。
//! - [`reveal`]：在资源管理器或访达里显示一个文件。
//! - `device_info`：处理器、内存、显卡，只在测试版里有（`device-info` 功能）。
//! - [`fs_attrs`]：文件夹有没有系统的"隐藏"属性，也在启动时装进 `shimmer_io::FsConfig`。
#[cfg(feature = "device-info")]
pub mod device_info; // ARCH-20261216-02
pub mod fs_attrs;
pub mod fs_errors;
pub mod fs_export;
pub mod logging;
pub mod paths;
pub mod preview;
pub mod reveal;
pub mod volumes;
pub mod window;

#[cfg(windows)]
mod webview2;

/// 系统名称和版本，写日志用。
pub fn os_version() -> String {
    #[cfg(windows)]
    {
        let v = windows_version::OsVersion::current();
        format!("Windows {}.{}.{}", v.major, v.minor, v.build)
    }
    #[cfg(not(windows))]
    {
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
    }
}
