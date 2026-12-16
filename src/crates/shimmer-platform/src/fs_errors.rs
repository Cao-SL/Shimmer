//! 文件访问错误的系统错误码表（IO-20261216-02）。
//!
//! 标准库不认识 Windows 的"共享冲突""锁冲突"和多数网络错误码，会把它们都归成"其他"。
//! 应用启动时把 [`classify_os_error`] 装进 `shimmer_io::FsConfig::os_error_classifier`，访问层先查这张表，
//! 查不到再按标准库的错误种类分类。
use shimmer_io::ErrorKind;

/// 把系统错误码翻译成访问层的错误分类；不认识的返回 None。
pub fn classify_os_error(code: i32) -> Option<ErrorKind> {
    #[cfg(windows)]
    {
        windows_table(code)
    }
    #[cfg(target_os = "macos")]
    {
        macos_table(code)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = code;
        None
    }
}

#[cfg(windows)]
fn windows_table(code: i32) -> Option<ErrorKind> {
    use ErrorKind::*;
    Some(match code {
        // ERROR_FILE_NOT_FOUND、ERROR_PATH_NOT_FOUND
        2 | 3 => NotFound,
        // ERROR_ACCESS_DENIED、ERROR_WRITE_PROTECT
        5 | 19 => PermissionDenied,
        // ERROR_SHARING_VIOLATION、ERROR_LOCK_VIOLATION
        32 | 33 => Busy,
        // ERROR_INVALID_DRIVE（映射的盘符断开）、ERROR_NOT_READY
        15 | 21 => Offline,
        // 远程计算机不可用、网络路径找不到、网络忙、设备不存在、意外的网络错误、网络名不再可用、网络名找不到
        51 | 53 | 54 | 55 | 59 | 64 | 67 => Offline,
        // ERROR_FILE_INVALID：卷被外部改变（网络断开后重连常见）
        1006 => Offline,
        // 没有网络、网络不可达、主机不可达、连接中止
        1222 | 1231 | 1232 | 1236 => Offline,
        // ERROR_SEM_TIMEOUT、ERROR_TIMEOUT
        121 | 1460 => Timeout,
        // ERROR_HANDLE_DISK_FULL、ERROR_DISK_FULL、ERROR_DISK_QUOTA_EXCEEDED
        39 | 112 | 1295 => DiskFull,
        // ERROR_CRC
        23 => Corrupt,
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
fn macos_table(code: i32) -> Option<ErrorKind> {
    use ErrorKind::*;
    Some(match code {
        // ENXIO：设备不在了（卸载的网络卷）；EHOSTDOWN
        6 | 64 => Offline,
        // EBUSY
        16 => Busy,
        // EDQUOT
        69 => DiskFull,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn 真实的共享冲突被分成被占用() {
        use shimmer_io::{Fs, FsConfig, Opts, SourcePath};
        use std::os::windows::fs::OpenOptionsExt;
        let path = std::env::var_os("SHIMMER_TEST_TMP")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("shimmer-platform-busy-{}.jpg", shimmer_io::random_id()));
        std::fs::write(&path, b"x").unwrap();
        // 别的程序以"不许别人读写"的方式打开着它
        let holder = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let fs = Fs::new(FsConfig { os_error_classifier: Some(classify_os_error), ..FsConfig::default() });
        let e = fs.read_all(&SourcePath::new(&path), 100, Opts::default()).wait().unwrap_err();
        assert_eq!((e.kind(), e.os_code()), (ErrorKind::Busy, Some(32)), "{e}");
        // 不装错误码表时只能分成"其他"：这正是需要这张表的原因
        let plain = Fs::new(FsConfig::default());
        let e = plain.read_all(&SourcePath::new(&path), 100, Opts::default()).wait().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Other);
        drop(holder);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn 不认识的错误码返回空() {
        assert_eq!(classify_os_error(987_654), None);
    }
}
