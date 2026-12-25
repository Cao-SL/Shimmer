//! 导出文件的分段写入（N09，`IO-20261216-03`）。
//!
//! [`crate::Fs::export_new`] 要求整个文件先在内存里；大图导出做不到，所以另有 [`ExportFile`]：
//! 编码器像写普通文件一样写它（`Write` + `Seek`），内容进同目录下的临时文件，全部写完、落盘之后
//! 才由 [`ExportFile::commit`] 换成正式名字。
//!
//! - **不覆盖**：正式名字只用"目标不存在才成功"的方式得到，被占了就让调用方给下一个名字。
//! - **不留半截文件**：正式名字出现时内容已经完整；失败、取消、丢弃都会删临时文件。程序被强制结束时
//!   留下的临时文件由 [`crate::Fs::cleanup_export_temp`] 清理，它只认自己起的名字。
//! - 每一次写盘都是一个带期限的后台操作，网络位置断开时调用方不会一直等。
use crate::{
    CancelToken,
    backend::{RawKind, WriteHandle},
    error::{ErrorKind, IoError, Op},
    fs::{CHUNK, Fs, Inner, Opts, TEMP_SUFFIX},
    ids,
    location::{ExportDir, ExportPath},
    task::IoTask,
};
use std::{
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

/// 导出临时文件名的开头。固定不带照片名：名字长短不受照片名影响，清理时也认得准。
pub const EXPORT_TEMP_PREFIX: &str = ".shimmer-export-";
/// 落盘（把几百 MB 真正写到磁盘或网络）的期限，比一般操作长。
const SYNC_TIMEOUT: Duration = Duration::from_secs(180);
/// 失败后等临时文件删掉最多等这么久；超过就留给以后清理。
const ABORT_WAIT: Duration = Duration::from_secs(5);

/// 改名，目标已存在时失败（`AlreadyExists`），一步完成、中间没有空档。
pub type RenameNoReplace = fn(&Path, &Path) -> io::Result<()>;
/// 查一个文件夹所在的盘还能写多少字节。
pub type FreeSpace = fn(&Path) -> io::Result<u64>;

/// 导出用到的平台能力，由应用从 `shimmer-platform` 传进来。应用里两样都有；测试可以不给。
#[derive(Clone, Copy, Debug, Default)]
pub struct ExportHooks {
    /// 不支持硬链接的位置（FAT、exFAT、部分网络共享）用它换名字，它的结果就是最终结果：它也不支持时
    /// 这个位置不能导出，不会退回会替换文件的改名。只有**没给**这个函数时才"先查再改名"，中间有极短的空档
    pub rename_no_replace: Option<RenameNoReplace>,
    pub free_space: Option<FreeSpace>,
}

type Handle = Arc<Mutex<Option<Box<dyn WriteHandle>>>>;

/// 正在写的导出文件。丢弃它等于放弃：临时文件会在后台删掉。
pub struct ExportFile {
    fs: Fs,
    dir: ExportDir,
    temp: PathBuf,
    handle: Handle,
    cancel: Option<CancelToken>,
    hooks: ExportHooks,
    /// 还没写下去的一段，从文件的 `buf_at` 开始
    buf: Vec<u8>,
    buf_at: u64,
    /// 文件目前的长度（含 `buf`）
    len: u64,
    pos: u64,
    error: Option<IoError>,
    finished: bool,
}

impl Fs {
    /// 建好导出文件夹（已存在就什么也不做）。
    pub fn export_create_dir(&self, dir: &ExportDir, o: Opts) -> IoTask<()> {
        let path = dir.as_path().to_path_buf();
        self.run(Op::CreateDir, Some(path.clone()), o, move |i, _| {
            i.backend.create_dir_all(&path).map_err(|e| i.err(Op::CreateDir, &path, &e))
        })
    }

    /// 导出文件夹所在的盘还能写多少字节；没有平台函数时为 None。文件夹还不存在时看它最近的、存在的上一级。
    pub fn export_free_space(&self, dir: &ExportDir, hooks: ExportHooks, o: Opts) -> IoTask<Option<u64>> {
        let Some(probe) = hooks.free_space else { return IoTask::ready(Ok(None)) };
        let path = dir.as_path().to_path_buf();
        self.run(Op::Metadata, Some(path.clone()), o, move |i, _| {
            let mut at: &Path = &path;
            loop {
                match i.backend.metadata(at) {
                    Ok(_) => return probe(at).map(Some).map_err(|e| i.err(Op::Metadata, &path, &e)),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => match at.parent() {
                        Some(p) if !p.as_os_str().is_empty() => at = p,
                        _ => return Err(i.err(Op::Metadata, &path, &e)),
                    },
                    Err(e) => return Err(i.err(Op::Metadata, &path, &e)),
                }
            }
        })
    }

    /// 在导出文件夹里开始写一个文件。文件夹须已存在。`cancel` 取消后，正在进行的写入立即以"已取消"结束。
    pub fn export_begin(
        &self,
        dir: &ExportDir,
        hooks: ExportHooks,
        cancel: Option<&CancelToken>,
    ) -> Result<ExportFile, IoError> {
        let temp = dir.as_path().join(format!("{EXPORT_TEMP_PREFIX}{}{TEMP_SUFFIX}", ids::short_random_id()));
        let handle: Handle = Arc::new(Mutex::new(None));
        let file = ExportFile {
            fs: self.clone(),
            dir: dir.clone(),
            temp: temp.clone(),
            handle: handle.clone(),
            cancel: cancel.cloned(),
            hooks,
            buf: Vec::with_capacity(CHUNK),
            buf_at: 0,
            len: 0,
            pos: 0,
            error: None,
            finished: false,
        };
        let shown = dir.as_path().to_path_buf();
        // 建文件成功但调用方已经等到超时的情形：`file` 被丢弃时会排队删除，删除排在这一步之后（同一把锁）
        self.run(Op::Write, Some(shown.clone()), file.opts(None), move |i, _| {
            let mut slot = handle.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(i.backend.create_write(&temp).map_err(|e| i.err(Op::Write, &shown, &e))?);
            Ok(())
        })
        .wait()?;
        Ok(file)
    }

    /// 试一下在这个文件夹里能不能"不覆盖地换成正式名字"：建一个空的临时文件，换一次名字，再删掉。
    /// 名字都用导出临时文件的样子，没删掉也会被 [`Fs::cleanup_export_temp`] 清理。
    /// 出图之前调用，免得整张图写完才发现放不下来。位置不支持时错误的 `io_kind()` 是 `Unsupported`。
    pub fn export_probe(&self, dir: &ExportDir, hooks: ExportHooks, o: Opts) -> IoTask<()> {
        let name = || dir.as_path().join(format!("{EXPORT_TEMP_PREFIX}{}{TEMP_SUFFIX}", ids::short_random_id()));
        let (from, to, shown) = (name(), name(), dir.as_path().to_path_buf());
        self.run(Op::Rename, Some(shown.clone()), o, move |i, _| {
            drop(i.backend.create_write(&from).map_err(|e| i.err(Op::Write, &shown, &e))?);
            let r = move_no_replace(i, hooks, &from, &to);
            let _ = i.backend.remove_file(if r.is_ok() { &to } else { &from });
            r
        })
    }

    /// 清理导出文件夹里遗留的临时文件：只看这一层，只删自己起的名字，只删 `older_than` 之前改动过的。
    pub fn cleanup_export_temp(&self, dir: &ExportDir, older_than: Duration, o: Opts) -> IoTask<usize> {
        let path = dir.as_path().to_path_buf();
        self.run(Op::Cleanup, Some(path.clone()), o, move |i, ctx| {
            let it = match i.backend.read_dir(&path) {
                Ok(it) => it,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
                Err(e) => return Err(i.err(Op::Cleanup, &path, &e)),
            };
            let cutoff = SystemTime::now().checked_sub(older_than);
            let mut n = 0;
            for e in it {
                if ctx.should_stop() {
                    break;
                }
                let Ok(e) = e else { continue };
                let name = e.name.to_string_lossy();
                let ours = name.starts_with(EXPORT_TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX);
                let old = match (cutoff, e.modified) {
                    (Some(c), Some(m)) => m <= c,
                    _ => older_than.is_zero(),
                };
                if e.kind == RawKind::File && ours && old && i.backend.remove_file(&path.join(&e.name)).is_ok() {
                    n += 1;
                }
            }
            if n > 0 {
                log::info!("清理了 {n} 个遗留的导出临时文件");
            }
            Ok(n)
        })
    }
}

impl ExportFile {
    /// 已经写了多少字节。
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 第一个写入错误。编码库只会转述一个笼统的错误，真正的原因从这里取。
    pub fn error(&self) -> Option<&IoError> {
        self.error.as_ref()
    }

    fn opts(&self, timeout: Option<Duration>) -> Opts {
        Opts { timeout, cancel: self.cancel.clone() }
    }

    fn on_handle(
        &self,
        timeout: Option<Duration>,
        f: impl FnOnce(&mut dyn WriteHandle) -> io::Result<()> + Send + 'static,
    ) -> Result<(), IoError> {
        let handle = self.handle.clone();
        let shown = self.dir.as_path().to_path_buf();
        self.fs
            .run(Op::Write, Some(shown.clone()), self.opts(timeout), move |i, _| {
                let mut slot = handle.lock().unwrap_or_else(|e| e.into_inner());
                let h = slot.as_mut().ok_or_else(|| {
                    IoError::new(ErrorKind::Other, Op::Write, Some(shown.clone()), "导出文件已经关闭")
                })?;
                f(&mut **h).map_err(|e| i.err(Op::Write, &shown, &e))
            })
            .wait()
    }

    fn flush_buf(&mut self) -> Result<(), IoError> {
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        if self.buf.is_empty() {
            return Ok(());
        }
        let at = self.buf_at;
        // 交出去的缓冲区在写完前归后台线程；这里换一块新的
        let data = std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK));
        self.buf_at = at + data.len() as u64;
        let r = self.on_handle(None, move |h| h.write_at(at, &data));
        if let Err(e) = &r {
            self.error = Some(e.clone());
        }
        r
    }

    /// 写完了：落盘、关闭，再换成正式名字。`names` 依次给出候选名字（第 0 次、第 1 次……），
    /// 被占用就要下一个；它返回 None 时以"目标已存在"失败。成功时返回最后用的名字。
    pub fn commit(mut self, mut names: impl FnMut(u32) -> Option<ExportPath>) -> Result<ExportPath, IoError> {
        let r = self.commit_inner(&mut names);
        match r {
            Ok(p) => {
                self.finished = true;
                Ok(p)
            }
            Err(e) => {
                self.abort();
                Err(e)
            }
        }
    }

    fn commit_inner(&mut self, names: &mut dyn FnMut(u32) -> Option<ExportPath>) -> Result<ExportPath, IoError> {
        self.flush_buf()?;
        self.on_handle(Some(SYNC_TIMEOUT), |h| h.sync())?;
        // 先关掉再改名：有的网络共享不许给打开着的文件换名字
        *self.handle.lock().unwrap_or_else(|e| e.into_inner()) = None;
        for n in 0.. {
            let Some(target) = names(n) else { break };
            if target.dir() != &self.dir {
                return Err(IoError::new(
                    ErrorKind::PermissionDenied,
                    Op::Rename,
                    Some(target.as_path().to_path_buf()),
                    "正式名字必须在同一个导出文件夹里",
                ));
            }
            let (tmp, dst, hooks) = (self.temp.clone(), target.as_path().to_path_buf(), self.hooks);
            let r = self
                .fs
                .run(Op::Rename, Some(dst.clone()), self.opts(None), move |i, ctx| {
                    if ctx.should_stop() {
                        return Err(IoError::new(ErrorKind::Cancelled, Op::Rename, Some(dst.clone()), "调用方已放弃"));
                    }
                    place_no_replace(i, hooks, &tmp, &dst)
                })
                .wait();
            match r {
                Ok(()) => return Ok(target),
                Err(e) if e.is_already_exists() => continue,
                Err(e) => return Err(e),
            }
        }
        let e = io::Error::from(io::ErrorKind::AlreadyExists);
        Err(IoError::from_io(Op::Rename, Some(self.dir.as_path().to_path_buf()), &e, None)
            .with_detail("候选的文件名都被占用"))
    }

    /// 放弃：删掉临时文件，最多等几秒。
    pub fn abort(mut self) {
        self.finished = true;
        let _ = self.discard().wait();
    }

    fn discard(&self) -> IoTask<()> {
        let (handle, temp) = (self.handle.clone(), self.temp.clone());
        self.fs.run(Op::Cleanup, Some(temp.clone()), Opts::default().timeout(ABORT_WAIT), move |i, _| {
            // 卡住的写入还占着这把锁时会等它结束，再关、再删
            *handle.lock().unwrap_or_else(|e| e.into_inner()) = None;
            match i.backend.remove_file(&temp) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    log::warn!("导出临时文件没删掉（{:?}），留给下次清理", e.kind());
                    Err(i.err(Op::Cleanup, &temp, &e))
                }
                _ => Ok(()),
            }
        })
    }
}

/// 把写好的临时文件换成正式名字，不覆盖，并让目录项落盘。
fn place_no_replace(i: &Inner, hooks: ExportHooks, tmp: &Path, dst: &Path) -> Result<(), IoError> {
    move_no_replace(i, hooks, tmp, dst)?;
    if let Some(dir) = dst.parent() {
        let _ = i.backend.sync_dir(dir);
    }
    Ok(())
}

/// 换名字，不覆盖。目标存在时返回的错误 `is_already_exists()` 为真。
fn move_no_replace(i: &Inner, hooks: ExportHooks, tmp: &Path, dst: &Path) -> Result<(), IoError> {
    let b = &i.backend;
    let fail = |e: &io::Error| i.err(Op::Rename, dst, e);
    match b.link_no_replace(tmp, dst) {
        Ok(()) => {
            let _ = b.remove_file(tmp);
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(fail(&e)),
        // 源文件没了、断线、磁盘满、没权限之类：换一种改名方式也一样，但"不支持硬链接"各系统报的错五花八门，
        // 分不清，所以都再试一次一步完成的改名，由它给出最终结果
        Err(link_err) => match hooks.rename_no_replace {
            Some(rename) => rename(tmp, dst).map_err(|e| fail(&e))?,
            None => match b.metadata(dst) {
                Ok(_) => return Err(fail(&io::Error::from(io::ErrorKind::AlreadyExists))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => b.rename_replace(tmp, dst).map_err(|e| fail(&e))?,
                Err(_) => return Err(fail(&link_err)),
            },
        },
    }
    Ok(())
}

impl Write for ExportFile {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // 不接着上一段，或攒够了一块：先把攒着的写下去
        if self.pos != self.buf_at + self.buf.len() as u64 || self.buf.len() >= CHUNK {
            self.flush_buf().map_err(io::Error::other)?;
            self.buf_at = self.pos;
        }
        if let Some(e) = &self.error {
            return Err(io::Error::other(e.clone()));
        }
        let n = data.len().min(CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        self.pos += n as u64;
        self.len = self.len.max(self.pos);
        Ok(n)
    }

    /// 编码库会在很多地方调用 flush；真正写盘按块进行，这里不用做什么。
    fn flush(&mut self) -> io::Result<()> {
        match &self.error {
            Some(e) => Err(io::Error::other(e.clone())),
            None => Ok(()),
        }
    }
}

impl Seek for ExportFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = pos.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

impl Drop for ExportFile {
    fn drop(&mut self) {
        if !self.finished {
            // 不等结果：丢弃可能发生在任何线程上
            drop(self.discard());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FsConfig;
    use crate::backend::fault::{BackendOp, Fault, FaultBackend, Rule};

    fn temp_dir(name: &str) -> PathBuf {
        let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = base.join(format!("shimmer-export-{name}-{}", ids::short_random_id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// a.bin、a-1.bin、a-2.bin……
    fn numbered(dir: &ExportDir) -> impl FnMut(u32) -> Option<ExportPath> + use<> {
        let dir = dir.clone();
        move |n| dir.file(if n == 0 { "a.bin".into() } else { format!("a-{n}.bin") }).ok()
    }

    fn fault_fs(timeout_ms: u64) -> (Arc<FaultBackend>, Fs) {
        let fb = Arc::new(FaultBackend::default());
        let cfg = FsConfig { default_timeout: Duration::from_millis(timeout_ms), ..FsConfig::default() };
        (fb.clone(), Fs::with_backend(fb, cfg))
    }

    #[test]
    fn 分段写和回头改写后内容正确() {
        let dir = temp_dir("seek");
        let fs = Fs::new(FsConfig::default());
        let out = ExportDir::new(&dir);
        let mut f = fs.export_begin(&out, ExportHooks::default(), None).unwrap();
        let mut want: Vec<u8> = (0..3 * CHUNK + 123).map(|i| (i * 7 % 251) as u8).collect();
        for part in want.chunks(70_001) {
            f.write_all(part).unwrap();
        }
        // 写着的时候只有临时文件
        assert!(names(&dir).iter().all(|n| n.starts_with(EXPORT_TEMP_PREFIX)));
        f.seek(SeekFrom::Start(4)).unwrap();
        f.write_all(b"HEAD").unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        f.write_all(b"TAIL").unwrap();
        want[4..8].copy_from_slice(b"HEAD");
        want.extend(b"TAIL");
        assert_eq!(f.len(), want.len() as u64);
        let p = f.commit(numbered(&out)).unwrap();
        assert_eq!(std::fs::read(p.as_path()).unwrap(), want);
        assert_eq!(names(&dir), ["a.bin"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 名字被占就换下一个_已有文件不变() {
        let dir = temp_dir("taken");
        std::fs::write(dir.join("a.bin"), b"old").unwrap();
        std::fs::write(dir.join("a-1.bin"), b"old1").unwrap();
        // 正常情况、不支持硬链接且没有平台函数、不支持硬链接但有平台函数
        fn rename(a: &Path, b: &Path) -> io::Result<()> {
            // 测试用的替身：真正的实现在 shimmer-platform
            if b.exists() { Err(io::ErrorKind::AlreadyExists.into()) } else { std::fs::rename(a, b) }
        }
        for (i, (link_ok, hook)) in
            [(true, None), (false, None), (false, Some(rename as RenameNoReplace))].into_iter().enumerate()
        {
            let (fb, fs) = fault_fs(5000);
            if !link_ok {
                fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::Unsupported)).ops(&[BackendOp::Link]));
            }
            let out = ExportDir::new(&dir);
            let hooks = ExportHooks { rename_no_replace: hook, ..ExportHooks::default() };
            let mut f = fs.export_begin(&out, hooks, None).unwrap();
            f.write_all(format!("new{i}").as_bytes()).unwrap();
            let p = f.commit(numbered(&out)).unwrap();
            assert_eq!(p.as_path(), dir.join(format!("a-{}.bin", i + 2)));
            assert_eq!(std::fs::read(p.as_path()).unwrap(), format!("new{i}").as_bytes());
        }
        assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), b"old");
        assert_eq!(std::fs::read(dir.join("a-1.bin")).unwrap(), b"old1");
        assert_eq!(names(&dir).len(), 5);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 硬链接和平台的改名都不行：不退回会替换的做法，说得出是位置不支持；试一下就能提前知道
    #[test]
    fn 位置不支持不覆盖的改名_不替换_试一下就知道() {
        let dir = temp_dir("unsupported");
        std::fs::write(dir.join("b.bin"), b"old").unwrap();
        let out = ExportDir::new(&dir);
        let (fb, fs) = fault_fs(5000);
        fs.export_probe(&out, ExportHooks::default(), Opts::default()).wait().unwrap();
        assert_eq!(names(&dir), ["b.bin"], "试过之后不留东西");

        fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::Unsupported)).ops(&[BackendOp::Link]));
        fn no(_: &Path, _: &Path) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        let hooks = ExportHooks { rename_no_replace: Some(no), ..ExportHooks::default() };
        fb.clear_accesses();
        let e = fs.export_probe(&out, hooks, Opts::default()).wait().unwrap_err();
        assert_eq!(e.io_kind(), Some(io::ErrorKind::Unsupported));
        let mut f = fs.export_begin(&out, hooks, None).unwrap();
        f.write_all(b"new").unwrap();
        let e = f.commit(numbered(&out)).unwrap_err();
        assert_eq!(e.io_kind(), Some(io::ErrorKind::Unsupported));
        assert!(!fb.accesses().iter().any(|a| a.op == BackendOp::Rename), "不能用会替换的改名");
        assert_eq!(names(&dir), ["b.bin"]);
        assert_eq!(std::fs::read(dir.join("b.bin")).unwrap(), b"old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 许多线程同时抢一个名字_每个都完整() {
        let dir = temp_dir("race");
        let fs = Fs::new(FsConfig { max_threads: 64, ..FsConfig::default() });
        let out = ExportDir::new(&dir);
        let n = 16;
        let gate = std::sync::Barrier::new(n);
        std::thread::scope(|s| {
            for i in 0..n {
                let (fs, out, gate) = (&fs, &out, &gate);
                s.spawn(move || {
                    let mut f = fs.export_begin(out, ExportHooks::default(), None).unwrap();
                    f.write_all(&vec![i as u8; 200_000]).unwrap();
                    gate.wait();
                    f.commit(numbered(out)).unwrap();
                });
            }
        });
        let mut seen: Vec<u8> = names(&dir)
            .iter()
            .map(|f| {
                let d = std::fs::read(dir.join(f)).unwrap();
                assert!(d.len() == 200_000 && d.iter().all(|&b| b == d[0]), "{f} 内容不完整");
                d[0]
            })
            .collect();
        seen.sort();
        assert_eq!(seen, (0..n as u8).collect::<Vec<_>>());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 各种失败都不留文件() {
        use io::ErrorKind as K;
        let cases = [
            ("磁盘满", BackendOp::WriteAt, K::StorageFull, ErrorKind::DiskFull),
            ("写到一半断开", BackendOp::WriteAt, K::ConnectionReset, ErrorKind::Offline),
            ("落盘时磁盘满", BackendOp::SyncWrite, K::StorageFull, ErrorKind::DiskFull),
            ("建文件没权限", BackendOp::CreateWrite, K::PermissionDenied, ErrorKind::PermissionDenied),
            ("换名字时断开", BackendOp::Link, K::ConnectionReset, ErrorKind::Offline),
        ];
        for (what, op, fault, want) in cases {
            let dir = temp_dir("fail");
            let (fb, fs) = fault_fs(5000);
            let skip = if op == BackendOp::WriteAt { 1 } else { 0 };
            fb.add_rule(Rule::new(Fault::Fail(fault)).ops(&[op]).after(skip));
            if op == BackendOp::Link {
                // 断开了，后备的办法也都不行
                fb.add_rule(Rule::new(Fault::Fail(fault)).ops(&[BackendOp::Metadata, BackendOp::Rename]));
            }
            let out = ExportDir::new(&dir);
            let r = (|| {
                let mut f = fs.export_begin(&out, ExportHooks::default(), None)?;
                for _ in 0..3 {
                    if f.write_all(&vec![1; CHUNK]).is_err() {
                        let e = f.error().unwrap().clone();
                        f.abort();
                        return Err(e);
                    }
                }
                f.commit(numbered(&out))
            })();
            assert_eq!(r.unwrap_err().kind(), want, "{what}");
            assert_eq!(names(&dir), Vec::<String>::new(), "{what}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn 取消和卡住都能按时返回并清掉临时文件() {
        for cancel in [true, false] {
            let dir = temp_dir("stuck");
            // 300 毫秒的期限只管"卡住"那一轮要测的写入：建临时文件用平常的期限，机器忙时它自己就可能超过 300 毫秒；
            // 取消那一轮也用平常的期限，不然取消来晚一点就先到了期限，分不清是谁让它返回的
            let (fb, fs) = fault_fs(5000);
            let short = FsConfig { default_timeout: Duration::from_millis(300), ..FsConfig::default() };
            let short = Fs::with_backend(fb.clone(), short);
            fb.add_rule(Rule::new(Fault::Delay(Duration::from_millis(900))).ops(&[BackendOp::WriteAt]).times(1));
            let token = CancelToken::new();
            let out = ExportDir::new(&dir);
            let mut f = fs.export_begin(&out, ExportHooks::default(), Some(&token)).unwrap();
            if cancel {
                let t = token.clone();
                // 等这个线程真的跑起来再开始量：机器忙时新线程可能过一秒多才开始跑
                let started = Arc::new(std::sync::Barrier::new(2));
                let s = started.clone();
                std::thread::spawn(move || {
                    s.wait();
                    std::thread::sleep(Duration::from_millis(50));
                    t.cancel();
                });
                started.wait();
            } else {
                f.fs = short;
            }
            let t0 = std::time::Instant::now();
            assert!(f.write_all(&vec![1; 2 * CHUNK + 1]).is_err());
            assert!(t0.elapsed() < Duration::from_millis(700), "{:?}", t0.elapsed());
            let want = if cancel { ErrorKind::Cancelled } else { ErrorKind::Timeout };
            assert_eq!(f.error().unwrap().kind(), want);
            f.abort();
            assert_eq!(names(&dir), Vec::<String>::new());
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn 清理只删自己起的名字() {
        let dir = temp_dir("cleanup");
        let ours = format!("{EXPORT_TEMP_PREFIX}abc{TEMP_SUFFIX}");
        for n in [ours.as_str(), "a.jpg", ".别人的.shimmer-tmp", ".shimmer-export-x.jpg"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let fs = Fs::new(FsConfig::default());
        let out = ExportDir::new(&dir);
        // 刚写的不删：可能是另一个正在进行的导出
        assert_eq!(fs.cleanup_export_temp(&out, Duration::from_secs(3600), Opts::default()).wait().unwrap(), 0);
        assert_eq!(fs.cleanup_export_temp(&out, Duration::ZERO, Opts::default()).wait().unwrap(), 1);
        assert_eq!(names(&dir).len(), 3);
        // 文件夹不存在不算错
        let gone = ExportDir::new(dir.join("没有"));
        assert_eq!(fs.cleanup_export_temp(&gone, Duration::ZERO, Opts::default()).wait().unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 剩余空间_文件夹还不存在时看上一级() {
        let dir = temp_dir("space");
        let fs = Fs::new(FsConfig::default());
        let hooks = ExportHooks { free_space: Some(|p| if p.exists() { Ok(42) } else { Ok(0) }), ..Default::default() };
        let gone = ExportDir::new(dir.join("甲").join("乙"));
        assert_eq!(fs.export_free_space(&gone, hooks, Opts::default()).wait().unwrap(), Some(42));
        assert_eq!(fs.export_free_space(&gone, ExportHooks::default(), Opts::default()).wait().unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
