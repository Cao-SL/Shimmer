//! 一个路径在什么样的位置上：本机硬盘、网络位置，还是移动盘（`IO-20261216-01`）。
//!
//! 应用启动时把 [`classify`] 装进 `shimmer_io::FsConfig::location_classifier`。`\\服务器\共享` 这种看写法就知道的
//! 由访问层自己判断，这里回答写法看不出来的：映射成盘符的共享、移动硬盘、macOS 上挂载的卷。
//!
//! 只问系统，不访问那个位置里的文件：共享断开、硬盘休眠时也马上有结果。问不出来的按本机硬盘算
//! （后果只是照片不先复制到本机，和以前一样）。
use shimmer_io::LocationKind;
use std::path::Path;

/// 问系统。
pub fn classify(path: &Path) -> LocationKind {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    imp::classify(&full)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::path::{Component, Prefix};
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE},
            Storage::FileSystem::{
                BusType1394, BusTypeMmc, BusTypeSd, BusTypeUsb, CreateFileW, FILE_FLAGS_AND_ATTRIBUTES,
                FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, OPEN_EXISTING,
            },
            System::{
                IO::DeviceIoControl,
                Ioctl::{
                    IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
                    STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
                },
            },
        },
        core::PCWSTR,
    };

    // GetDriveTypeW 的返回值（系统头文件里的定义）
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;

    pub(super) fn classify(path: &Path) -> LocationKind {
        let Some(Component::Prefix(p)) = path.components().next() else { return LocationKind::Local };
        let letter = match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => d as char,
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => return LocationKind::Network,
            _ => return LocationKind::Local,
        };
        let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain([0]).collect();
        // SAFETY: 以 0 结尾的宽字符串，调用期间有效
        match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
            DRIVE_REMOTE => LocationKind::Network,
            DRIVE_REMOVABLE | DRIVE_CDROM => LocationKind::Removable,
            // 移动硬盘在系统眼里也是"固定磁盘"，要看它接在什么总线上
            DRIVE_FIXED if on_external_bus(letter) => LocationKind::Removable,
            _ => LocationKind::Local,
        }
    }

    /// 这个盘是不是经 USB、1394、存储卡接口接上的。
    fn on_external_bus(letter: char) -> bool {
        struct Owned(HANDLE);
        impl Drop for Owned {
            fn drop(&mut self) {
                // SAFETY: 句柄是下面打开的，只关一次
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
        let name: Vec<u16> = format!(r"\\.\{letter}:").encode_utf16().chain([0]).collect();
        // SAFETY: 名字以 0 结尾。访问权限为 0：只问设备属性，读不了也写不了盘上的任何内容
        let opened = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        };
        let Ok(device) = opened.map(Owned) else { return false };
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            ..Default::default()
        };
        // 描述符后面还跟着厂商名等文字，只取开头固定的部分；用 u64 数组保证对齐
        let mut out = [0u64; 128];
        let mut got = 0u32;
        // SAFETY: 输入输出缓冲区都是本地变量，长度如实给出
        let r = unsafe {
            DeviceIoControl(
                device.0,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some((&raw const query).cast()),
                size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                Some(out.as_mut_ptr().cast()),
                size_of_val(&out) as u32,
                Some(&mut got),
                None,
            )
        };
        if r.is_err() || (got as usize) < std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawDeviceProperties) {
            return false;
        }
        let at = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
        // SAFETY: 上面核对过系统填到了这个字段之后；它是 4 字节整数，缓冲区按 8 字节对齐
        let bus = unsafe { out.as_ptr().cast::<u8>().add(at).cast::<i32>().read() };
        [BusTypeUsb, BusType1394, BusTypeSd, BusTypeMmc].iter().any(|b| b.0 == bus)
    }
}

/// macOS：看挂载表。`MNT_NOWAIT` 只取系统记着的，不去问网络卷，断开的共享上也不会卡住。
#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::{ffi::CStr, os::unix::ffi::OsStrExt};

    pub(super) fn classify(path: &Path) -> LocationKind {
        // 多留几项，免得两次调用之间又挂上新的卷
        // SAFETY: 第一次只问个数；第二次给的长度就是缓冲区的长度
        let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        if count <= 0 {
            return LocationKind::Local;
        }
        // SAFETY: statfs 全是整数和字符数组，全零是合法的初值
        let mut all: Vec<libc::statfs> = vec![unsafe { std::mem::zeroed() }; count as usize + 8];
        let bytes = (all.len() * size_of::<libc::statfs>()) as libc::c_int;
        let got = unsafe { libc::getfsstat(all.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
        all.truncate(got.max(0) as usize);
        let mut best: Option<(usize, LocationKind)> = None;
        for m in &all {
            // SAFETY: 系统给的是以 0 结尾的字符串
            let at = unsafe { CStr::from_ptr(m.f_mntonname.as_ptr()) };
            let mount = Path::new(std::ffi::OsStr::from_bytes(at.to_bytes()));
            if !path.starts_with(mount) {
                continue;
            }
            let kind = if m.f_flags & libc::MNT_LOCAL as u32 == 0 {
                LocationKind::Network
            } else if mount.starts_with("/Volumes") {
                LocationKind::Removable
            } else {
                LocationKind::Local
            };
            let depth = mount.components().count();
            if best.is_none_or(|(d, _)| depth > d) {
                best = Some((depth, kind));
            }
        }
        best.map_or(LocationKind::Local, |(_, k)| k)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub(super) fn classify(_: &Path) -> LocationKind {
        LocationKind::Local
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 系统盘是本机硬盘() {
        let system = if cfg!(windows) { r"C:\Windows" } else { "/usr" };
        assert_eq!(classify(Path::new(system)), LocationKind::Local);
        if cfg!(windows) {
            assert_eq!(classify(Path::new(r"\\?\C:\Windows")), LocationKind::Local, "长路径写法不是共享");
            assert_eq!(classify(Path::new(r"\\虚构的服务器\共享\a.jpg")), LocationKind::Network);
            assert_eq!(classify(Path::new(r"\\?\UNC\虚构的服务器\共享")), LocationKind::Network);
        }
    }

    /// 每个盘符都问一遍，没有的盘符也要马上答得出来。真的映射共享、插移动硬盘在自动测试里做不了，列入待实测。
    #[test]
    #[cfg_attr(not(windows), ignore = "只有 Windows 有盘符")]
    fn 没有的盘符按本机算_不卡() {
        let start = std::time::Instant::now();
        for letter in b'A'..=b'Z' {
            let _ = classify(Path::new(&format!("{}:\\照片", letter as char)));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
    }
}
