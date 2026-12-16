//! 命名共享内存。Windows 用页面文件支持的映射，Unix 用 shm_open。

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Shm {
    ptr: *mut u8,
    len: usize,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
    /// 只有创建方负责删除名字
    #[cfg(unix)]
    unlink: Option<std::ffi::CString>,
}

// 只是一段内存，读写由 &self / &mut self 约束；跨进程的先后由协议保证。
unsafe impl Send for Shm {}
unsafe impl Sync for Shm {}

/// 本进程内不重复的名字。macOS 限制 31 个字符，这里最长 1+4+8+1+8=22。
pub fn unique_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed) as u32;
    let prefix = if cfg!(windows) { "Local\\" } else { "/" };
    format!("{prefix}tvd-{:08x}-{n:08x}", std::process::id())
}

impl Shm {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// 只能用于以可写方式打开的映射
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    /// 每页读一次，让系统提前把内存页备好。6000 万像素的结果有近 9 万页，
    /// 等到写图、读图时才逐页申请要多花两百毫秒以上。
    pub fn touch(&self) {
        for i in (0..self.len).step_by(4096) {
            unsafe { self.ptr.add(i).read_volatile() };
        }
    }

    /// 映射按页对齐，可以直接当 16 位数组用；末尾不足两字节的部分舍去
    pub fn words(&self) -> &[u16] {
        unsafe { std::slice::from_raw_parts(self.ptr.cast(), self.len / 2) }
    }

    pub fn words_mut(&mut self) -> &mut [u16] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr.cast(), self.len / 2) }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS,
        MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    impl Shm {
        pub fn create(name: &str, len: usize) -> io::Result<Self> {
            if len == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let size = len as u64;
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    (size >> 32) as u32,
                    size as u32,
                    wide(name).as_ptr(),
                )
            };
            let error = unsafe { GetLastError() };
            if handle.is_null() {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
            if error == ERROR_ALREADY_EXISTS {
                // 名字被别的程序占了，大小不由我们决定，不能用
                unsafe { CloseHandle(handle) };
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Self::map(handle, len, true)
        }

        /// 实际大小不足 len 时，映射这一步由系统拒绝
        pub fn open(name: &str, len: usize, writable: bool) -> io::Result<Self> {
            if len == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let access = if writable {
                FILE_MAP_WRITE
            } else {
                FILE_MAP_READ
            };
            let handle = unsafe { OpenFileMappingW(access, 0, wide(name).as_ptr()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            Self::map(handle, len, writable)
        }

        fn map(
            handle: windows_sys::Win32::Foundation::HANDLE,
            len: usize,
            writable: bool,
        ) -> io::Result<Self> {
            let access = if writable {
                FILE_MAP_WRITE
            } else {
                FILE_MAP_READ
            };
            let view = unsafe { MapViewOfFile(handle, access, 0, 0, len) };
            if view.Value.is_null() {
                let e = io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                return Err(e);
            }
            Ok(Self {
                ptr: view.Value.cast(),
                len,
                handle,
            })
        }
    }

    impl Drop for Shm {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.ptr.cast(),
                });
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::ffi::CString;

    impl Shm {
        pub fn create(name: &str, len: usize) -> io::Result<Self> {
            if len == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let name = CString::new(name)?;
            let flags = libc::O_CREAT | libc::O_EXCL | libc::O_RDWR;
            // shm_open 是变参函数，mode 要按 c_uint 传
            let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0o600 as libc::c_uint) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let sized = unsafe { libc::ftruncate(fd, len as libc::off_t) } == 0;
            let result = if sized {
                Self::map(fd, len, true)
            } else {
                Err(io::Error::last_os_error())
            };
            unsafe { libc::close(fd) };
            match result {
                Ok(mut shm) => {
                    shm.unlink = Some(name);
                    Ok(shm)
                }
                Err(e) => {
                    unsafe { libc::shm_unlink(name.as_ptr()) };
                    Err(e)
                }
            }
        }

        pub fn open(name: &str, len: usize, writable: bool) -> io::Result<Self> {
            let name = CString::new(name)?;
            let flags = if writable {
                libc::O_RDWR
            } else {
                libc::O_RDONLY
            };
            let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0 as libc::c_uint) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // 访问超出实际大小的映射会触发 SIGBUS，先核对大小
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            let big_enough = unsafe { libc::fstat(fd, stat.as_mut_ptr()) } == 0
                && unsafe { stat.assume_init() }.st_size as u64 >= len as u64;
            let result = if big_enough && len > 0 {
                Self::map(fd, len, writable)
            } else {
                Err(io::ErrorKind::InvalidInput.into())
            };
            unsafe { libc::close(fd) };
            result
        }

        fn map(fd: libc::c_int, len: usize, writable: bool) -> io::Result<Self> {
            let prot = libc::PROT_READ | if writable { libc::PROT_WRITE } else { 0 };
            let ptr =
                unsafe { libc::mmap(std::ptr::null_mut(), len, prot, libc::MAP_SHARED, fd, 0) };
            if ptr == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                ptr: ptr.cast(),
                len,
                unlink: None,
            })
        }
    }

    impl Drop for Shm {
        fn drop(&mut self) {
            unsafe {
                libc::munmap(self.ptr.cast(), self.len);
                if let Some(name) = &self.unlink {
                    libc::shm_unlink(name.as_ptr());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_is_visible_through_the_second_mapping() {
        let name = unique_name();
        assert!(name.len() < 31, "{name}");
        let mut a = Shm::create(&name, 100_000).unwrap();
        let mut b = Shm::open(&name, 100_000, true).unwrap();
        a.bytes_mut()[99_999] = 7;
        assert_eq!(b.bytes()[99_999], 7);
        b.words_mut()[0] = 0x1234;
        assert_eq!(a.words()[0], 0x1234);
    }

    #[test]
    fn opening_more_than_exists_is_refused() {
        let name = unique_name();
        let _a = Shm::create(&name, 4096).unwrap();
        assert!(Shm::open(&name, 1 << 30, false).is_err());
    }

    #[test]
    fn names_cannot_be_taken_twice_and_disappear_after_drop() {
        let name = unique_name();
        let a = Shm::create(&name, 4096).unwrap();
        assert!(Shm::create(&name, 4096).is_err());
        drop(a);
        assert!(Shm::open(&name, 4096, false).is_err());
    }

    #[test]
    fn zero_size_is_an_error() {
        assert!(Shm::create(&unique_name(), 0).is_err());
    }

    /// macOS 不测：它的 ftruncate 会真的按大小逐块分配内核对象
    #[cfg(windows)]
    #[test]
    fn not_enough_memory_is_an_error() {
        assert!(Shm::create(&unique_name(), 1 << 44).is_err());
    }
}
