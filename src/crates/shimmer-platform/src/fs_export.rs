//! 导出要用的两样平台能力：不覆盖的改名、查剩余空间。
//!
//! 应用启动时用 [`hooks`] 装进导出的环境（`shimmer_io::ExportHooks`）。
use shimmer_io::ExportHooks;
use std::{io, path::Path};

/// 本平台的两个函数。
pub fn hooks() -> ExportHooks {
    ExportHooks { rename_no_replace: Some(rename_no_replace), free_space: Some(free_space) }
}

#[cfg(windows)]
fn wide(p: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // 转成绝对路径再加 `\\?\` 前缀，超过 260 个字符也能用（标准库的文件函数也是这么做的）
    let full = std::path::absolute(p)?;
    let s: Vec<u16> = full.as_os_str().encode_wide().collect();
    let text = |t: &str| t.encode_utf16().collect::<Vec<u16>>();
    let mut v = if s.starts_with(&text(r"\\?\")) || s.starts_with(&text(r"\\.\")) {
        s
    } else if s.starts_with(&text(r"\\")) {
        [text(r"\\?\UNC\"), s[2..].to_vec()].concat()
    } else {
        [text(r"\\?\"), s].concat()
    };
    v.push(0);
    Ok(v)
}

/// 改名；目标已存在时失败，一步完成。文件系统不支持时返回"不支持"（`Unsupported`）。
#[cfg(windows)]
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use windows::{
        Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW},
        core::PCWSTR,
    };
    let (a, b) = (wide(from)?, wide(to)?);
    // SAFETY: 两个都是以 0 结尾的宽字符串，调用期间有效。标志为 0：不许替换，也不许跨盘复制
    unsafe { MoveFileExW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()), MOVE_FILE_FLAGS(0)) }
        .map_err(|e| unsupported(os_error(e), &[1, 50, 120])) // 功能不对、不支持这个请求、没有实现
}

/// 这几个系统错误码的意思是"这个文件系统做不到"，统一成 `Unsupported`：标准库不是每个都认得
#[cfg(any(windows, target_os = "macos"))]
fn unsupported(e: io::Error, codes: &[i32]) -> io::Error {
    if e.raw_os_error().is_some_and(|c| codes.contains(&c)) { io::ErrorKind::Unsupported.into() } else { e }
}

/// 当前用户在这个文件夹所在的盘上还能写多少字节（考虑配额）。
#[cfg(windows)]
pub fn free_space(dir: &Path) -> io::Result<u64> {
    use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::PCWSTR};
    let d = wide(dir)?;
    let mut free = 0u64;
    // SAFETY: 路径以 0 结尾；输出指针指向本地变量
    unsafe { GetDiskFreeSpaceExW(PCWSTR(d.as_ptr()), Some(&mut free), None, None) }.map_err(os_error)?;
    Ok(free)
}

/// 还原成系统错误码，访问层按它分类
#[cfg(windows)]
fn os_error(e: windows::core::Error) -> io::Error {
    let code = e.code().0 as u32;
    if code >> 16 == 0x8007 { io::Error::from_raw_os_error((code & 0xFFFF) as i32) } else { io::Error::other(e) }
}

#[cfg(unix)]
fn c_path(p: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::CString::new(p.as_os_str().as_bytes())?)
}

/// 改名；目标已存在时失败，一步完成。文件系统不支持时返回"不支持"。
#[cfg(target_os = "macos")]
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (c_path(from)?, c_path(to)?);
    // SAFETY: 两个都是以 0 结尾的字符串，调用期间有效
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(unsupported(io::Error::last_os_error(), &[libc::ENOTSUP, libc::EOPNOTSUPP, libc::ENOSYS]))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn rename_no_replace(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// 普通用户在这个文件夹所在的盘上还能写多少字节。
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // 各系统这两个字段的宽度不同
pub fn free_space(dir: &Path) -> io::Result<u64> {
    let d = c_path(dir)?;
    // SAFETY: statvfs 全是整数，全零是合法的初值
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: 路径以 0 结尾；输出指针指向本地变量
    if unsafe { libc::statvfs(d.as_ptr(), &mut s) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(not(any(windows, target_os = "macos")), ignore = "只有这两个平台有不覆盖的改名")]
    fn 改名不覆盖_剩余空间读得到_长路径也行() {
        let base =
            std::env::var_os("SHIMMER_TEST_TMP").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = base.join(format!("shimmer-platform-export-{}", shimmer_io::random_id()));
        // Windows 上超过 260 个字符
        let dir = (0..4).fold(root.clone(), |d, i| d.join(format!("{i}{}", "长".repeat(60))));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
        std::fs::write(&a, b"new").unwrap();
        std::fs::write(&b, b"old").unwrap();
        let e = rename_no_replace(&a, &b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e:?}");
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"new".to_vec(), b"old".to_vec()));
        rename_no_replace(&a, &c).unwrap();
        assert!(!a.exists() && std::fs::read(&c).unwrap() == b"new");
        assert_eq!(rename_no_replace(&a, &c).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(free_space(&dir).unwrap() > 0);
        assert!(free_space(&dir.join("没有")).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
