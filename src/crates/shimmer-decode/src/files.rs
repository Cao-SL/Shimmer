//! 解码缓存碰自己目录里的文件，都在这里（`cache.rs` 只管内容和规则）。
//!
//! 除了 `shimmer-io` 的访问层，这是产品里少数直接碰文件系统的地方，所以范围收得很窄：
//! - 读写的只有**解码缓存目录**里由本缓存命名的文件，路径都由 `cache.rs` 用缓存目录加哈希文件名拼成；
//! - 和照片有关的只有一处：[`create_dir`] 对照片所在的目录调 `canonicalize`，用来判断缓存目录是不是恰好就是它（是就不写）。
//!   只读元数据，不打开照片；不经访问层，所以没有期限，调用方只在照片在本机硬盘上时才把目录给它；
//! - 为什么不用访问层：整张图要按文件映射给内核（几百 MB，不占私有内存），访问层按设计没有映射接口
//!   （网络文件映射断线时会让程序崩溃）。缓存目录在本机，没有这个问题。
//!
//! 登记在 `shimmer-io/tests/fs_access_static.rs` 的例外清单里。
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 目录里的一个文件
pub(crate) struct Item {
    pub path: PathBuf,
    pub name: OsString,
    pub len: u64,
    pub modified: SystemTime,
}

/// 映射整个文件；空文件返回 None。
pub(crate) fn map(path: &Path) -> io::Result<Option<Mapping>> {
    let file = File::open(path)?;
    match file.metadata()?.len() {
        0 => Ok(None),
        len => Mapping::new(&file, len).map(Some),
    }
}

/// 文件开头的 `N` 个字节；不够长时为 None。
pub(crate) fn head<const N: usize>(path: &Path) -> Option<[u8; N]> {
    let mut b = [0; N];
    File::open(path).ok()?.read_exact(&mut b).ok()?;
    Some(b)
}

pub(crate) fn remove(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

/// 把修改时间改成现在。失败无所谓。
pub(crate) fn touch(path: &Path) {
    if let Ok(f) = File::options().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// 新建 `tmp`、写好、刷到磁盘，再改名成 `to`。失败时删掉 `tmp`。
pub(crate) fn write_then_rename(
    tmp: &Path,
    to: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    let written = (|| {
        let file = File::options().write(true).create_new(true).open(tmp)?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        write(&mut w)?;
        w.flush()?;
        let file = w.into_inner().map_err(|e| e.into_error())?;
        // 先刷到磁盘再改名：断电后不会出现长度对、内容却是空的缓存文件
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, to)
    })();
    if written.is_err() {
        let _ = fs::remove_file(tmp);
    }
    written
}

/// 建好缓存目录。它和 `other`（照片所在目录）是不是同一个目录；`other` 认不出来时算不是。
pub(crate) fn create_dir(dir: &Path, other: Option<&Path>) -> io::Result<bool> {
    fs::create_dir_all(dir)?;
    let here = fs::canonicalize(dir)?;
    Ok(other.and_then(|o| fs::canonicalize(o).ok()).is_some_and(|o| o == here))
}

/// 目录里的文件（不含子目录）。
pub(crate) fn list(dir: &Path) -> io::Result<Vec<Item>> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let Ok(meta) = item.metadata() else { continue };
        if meta.is_file() {
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            out.push(Item { path: item.path(), name: item.file_name(), len: meta.len(), modified });
        }
    }
    Ok(out)
}

/// 整个文件的只读映射。映射建好之后文件句柄就关了；我们自己从不原地改缓存文件（只写新文件再改名），
/// 所以映射着的内容不会变。
pub(crate) struct Mapping {
    ptr: *const u8,
    len: usize,
}

// 只读的一段内存
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    pub(crate) fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

#[cfg(windows)]
mod imp {
    use super::Mapping;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
    };

    impl Mapping {
        pub(super) fn new(file: &File, len: u64) -> io::Result<Self> {
            let len = usize::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            if len == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let section = unsafe {
                CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null())
            };
            if section.is_null() {
                return Err(io::Error::last_os_error());
            }
            let view = unsafe { MapViewOfFile(section, FILE_MAP_READ, 0, 0, len) };
            let error = io::Error::last_os_error();
            // 映射视图会自己引用这个对象，句柄可以先关
            unsafe { CloseHandle(section) };
            if view.Value.is_null() {
                return Err(error);
            }
            Ok(Self { ptr: view.Value.cast(), len })
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr.cast_mut().cast() }) };
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::Mapping;
    use std::fs::File;
    use std::io;
    use std::os::unix::io::AsRawFd;

    impl Mapping {
        pub(super) fn new(file: &File, len: u64) -> io::Result<Self> {
            let len = usize::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            if len == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let ptr = unsafe {
                libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0)
            };
            if ptr == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { ptr: ptr.cast_const().cast(), len })
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe { libc::munmap(self.ptr.cast_mut().cast(), self.len) };
        }
    }
}
