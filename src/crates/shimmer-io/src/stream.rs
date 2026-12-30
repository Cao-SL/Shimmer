//! 一块一块地读一个大文件（`IO-20261216-01`）：打开照片、把原图复制到本机都走这里。
//!
//! [`Fs::read_all`] 给整个操作一个期限，几十 MB 的 RAW 在慢网络上可能正常地读上几十秒，所以大文件不用它。
//! 这里**每一块各有各的期限**：只要还在往前走就不算超时，停住超过期限才报"超时"；取消立即生效。
//! 每一块之后把进展交给调用方，界面据此显示进度。
use crate::{
    backend::ReadHandle,
    error::{ErrorKind, IoError, Op},
    fs::{CHUNK, Fs, Opts},
    location::Readable,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::SystemTime,
};

type Handle = Arc<Mutex<Option<Box<dyn ReadHandle>>>>;

/// 接住每一块的一方：位置、内容。
pub type ChunkSink<'a> = dyn FnMut(u64, &[u8]) -> Result<(), IoError> + 'a;

/// 正在读的文件。丢掉它就关闭（卡住的读取结束之后才真正关掉）。
pub struct ReadStream {
    fs: Fs,
    path: PathBuf,
    handle: Handle,
    size: u64,
    modified: Option<SystemTime>,
    opts: Opts,
}

impl Fs {
    /// 打开一个文件准备分块读。`o` 的期限是**打开和每一块**各自的期限，不是总共的。
    pub fn open_stream(&self, p: &impl Readable, o: Opts) -> Result<ReadStream, IoError> {
        let path = p.path().to_path_buf();
        let handle: Handle = Arc::default();
        let (slot, at) = (handle.clone(), path.clone());
        let (size, modified) = self
            .run(Op::Read, Some(path.clone()), o.clone(), move |i, _| {
                let err = |e: &std::io::Error| i.err(Op::Read, &at, e);
                let meta = i.backend.metadata(&at).map_err(|e| err(&e))?;
                if meta.kind != crate::backend::RawKind::File {
                    return Err(IoError::new(ErrorKind::Other, Op::Read, Some(at.clone()), "不是文件"));
                }
                let mut h = i.backend.open_read(&at).map_err(|e| err(&e))?;
                let size = h.size().map_err(|e| err(&e))?;
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
                Ok((size, meta.modified))
            })
            .wait()?;
        Ok(ReadStream { fs: self.clone(), path, handle, size, modified, opts: o })
    }
}

impl ReadStream {
    /// 打开时的大小（字节）。
    pub fn size(&self) -> u64 {
        self.size
    }

    /// 打开时的修改时间。
    pub fn modified(&self) -> Option<SystemTime> {
        self.modified
    }

    fn changed(&self, why: &str) -> IoError {
        IoError::new(ErrorKind::Corrupt, Op::Read, Some(self.path.clone()), why)
    }

    /// 从头读到尾，每一块依次交给 `sink`（位置、内容）。读到的总长度与打开时的大小不同
    /// （读的途中文件被改写）时返回"内容损坏"。
    pub fn read_to(&mut self, sink: &mut ChunkSink<'_>) -> Result<(), IoError> {
        let mut buf = Vec::new();
        let mut at = 0u64;
        while at < self.size {
            let want = (self.size - at).min(CHUNK as u64) as usize;
            buf = self.chunk(at, want, buf)?;
            if buf.len() != want {
                return Err(self.changed("读的途中文件变短了"));
            }
            sink(at, &buf)?;
            at += want as u64;
        }
        if !self.chunk(self.size, 1, buf)?.is_empty() {
            return Err(self.changed("读的途中文件变大了"));
        }
        Ok(())
    }

    fn chunk(&self, at: u64, want: usize, mut buf: Vec<u8>) -> Result<Vec<u8>, IoError> {
        let (handle, path) = (self.handle.clone(), self.path.clone());
        self.fs
            .run(Op::Read, Some(self.path.clone()), self.opts.clone(), move |i, ctx| {
                let mut slot = handle.lock().unwrap_or_else(|e| e.into_inner());
                let h = slot
                    .as_mut()
                    .ok_or_else(|| IoError::new(ErrorKind::Other, Op::Read, Some(path.clone()), "文件已经关闭"))?;
                buf.resize(want, 0);
                let mut n = 0;
                while n < want {
                    if ctx.should_stop() {
                        return Err(IoError::new(ErrorKind::Cancelled, Op::Read, Some(path.clone()), "调用方已放弃"));
                    }
                    match h.read_at(at + n as u64, &mut buf[n..]).map_err(|e| i.err(Op::Read, &path, &e))? {
                        0 => break,
                        k => n += k,
                    }
                }
                buf.truncate(n);
                Ok(buf)
            })
            .wait()
    }
}
