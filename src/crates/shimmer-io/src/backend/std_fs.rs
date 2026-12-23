//! 标准库实现的底层。整个仓库的产品代码里，只有这个文件直接调用标准库的文件系统接口。
//!
//! - 读：`open_read` 只用只读方式打开（`OpenOptions::new().read(true)`），不做内存映射。
//! - 写：建文件只有 `write_new` 和 `create_write`（都用 `create_new`，已存在就失败）；覆盖已有文件只能通过
//!   `rename_replace` 把自己写好的临时文件换上去。上层保证这些操作只落在项目包、缓存和导出目录里。
//! - 超长路径：标准库在 Windows 上会自动给超过 260 个字符的路径加 `\\?\` 前缀，这里不用另外处理。
use super::{DirIter, FsBackend, LockHandle, RawEntry, RawKind, RawMeta, ReadHandle, TryLock, WriteHandle};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    time::SystemTime,
};

/// 写入时每一块的大小：块与块之间检查一次是否要放弃。
const WRITE_CHUNK: usize = 1 << 20;

#[derive(Clone, Copy, Debug, Default)]
pub struct StdBackend;

fn kind_of(t: fs::FileType) -> RawKind {
    if t.is_symlink() {
        RawKind::Symlink
    } else if t.is_dir() {
        RawKind::Dir
    } else if t.is_file() {
        RawKind::File
    } else {
        RawKind::Other
    }
}

/// 列目录时拿到的原始元数据（[`RawEntry::os_meta`]）。
pub type EntryMetadata = fs::Metadata;

struct StdRead {
    file: File,
    pos: Option<u64>,
}

impl ReadHandle for StdRead {
    fn size(&mut self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos != Some(offset) {
            self.file.seek(SeekFrom::Start(offset))?;
        }
        let n = loop {
            match self.file.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => break r,
            }
        };
        self.pos = n.as_ref().ok().map(|n| offset + *n as u64);
        n
    }
}

struct StdWrite {
    file: File,
    pos: u64,
}

impl WriteHandle for StdWrite {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        if self.pos != offset {
            self.file.seek(SeekFrom::Start(offset))?;
        }
        // 写到一半失败时位置不确定，下次一定重新定位
        self.pos = u64::MAX;
        self.file.write_all(data)?;
        self.pos = offset + data.len() as u64;
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }
}

struct StdLock(#[allow(dead_code)] File);
impl LockHandle for StdLock {}

impl FsBackend for StdBackend {
    fn metadata(&self, path: &Path) -> io::Result<RawMeta> {
        let m = fs::metadata(path)?;
        Ok(RawMeta {
            kind: kind_of(m.file_type()),
            size: m.len(),
            modified: m.modified().ok(),
            readonly: m.permissions().readonly(),
        })
    }

    fn read_dir(&self, path: &Path) -> io::Result<DirIter> {
        let it = fs::read_dir(path)?;
        Ok(Box::new(it.map(|e| {
            let e = e?;
            // file_type 和 metadata 在 Windows 上来自列目录的结果，不打开文件；
            // 在 macOS 上 metadata 是一次 stat，也不读内容。某一项拿不到元数据时照样列出
            let kind = e.file_type().map(kind_of).unwrap_or(RawKind::Other);
            let meta = e.metadata().ok();
            Ok(RawEntry {
                name: e.file_name(),
                kind,
                size: meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()),
                modified: meta.as_ref().and_then(|m| m.modified().ok()),
                os_meta: meta,
            })
        })))
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn ReadHandle>> {
        let file = OpenOptions::new().read(true).open(path)?;
        Ok(Box::new(StdRead { file, pos: Some(0) }))
    }

    fn write_new(&self, path: &Path, data: &[u8], stop: &dyn Fn() -> bool) -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
        for chunk in data.chunks(WRITE_CHUNK) {
            if stop() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "已放弃"));
            }
            f.write_all(chunk)?;
        }
        f.sync_all()
    }

    fn create_write(&self, path: &Path) -> io::Result<Box<dyn WriteHandle>> {
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Box::new(StdWrite { file, pos: 0 }))
    }

    fn rename_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn link_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::hard_link(from, to)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn remove_empty_dir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    fn sync_dir(&self, path: &Path) -> io::Result<()> {
        // macOS、Linux 上打开目录再 fsync 能让改名落盘；Windows 打不开目录，这一步跳过
        match File::open(path) {
            Ok(d) => {
                let _ = d.sync_all();
                Ok(())
            }
            Err(_) => Ok(()),
        }
    }

    fn set_modified(&self, path: &Path, time: SystemTime) -> io::Result<()> {
        OpenOptions::new().write(true).open(path)?.set_modified(time)
    }

    fn try_lock(&self, path: &Path) -> io::Result<TryLock> {
        let f = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        match f.try_lock() {
            Ok(()) => Ok(TryLock::Acquired(Box::new(StdLock(f)))),
            Err(fs::TryLockError::WouldBlock) => Ok(TryLock::HeldByOther),
            Err(fs::TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => Ok(TryLock::Unsupported),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }
}
