//! 导出一张照片：从准备好的照片到一个完整的文件。
//!
//! 顺序：核对设置和尺寸 → 建文件夹、看空间 → 写临时文件 → 换成正式名字。任何一步失败或取消，
//! 都不会留下半截文件，也不会碰到已有的文件（保证见 `shimmer_io` 的 `export.rs`）。
use crate::{
    encode::{Head, encode},
    error::{ExportError, Reason, Result},
    exif::{Exif, NewFile, read},
    name::Candidates,
    render::Renderer,
    settings::{ExportSettings, Format, Medium},
};
use shimmer_core::{pipeline::Prepared, source::Pyramid};
use shimmer_io::{CancelToken, ExportDir, ExportHooks, ExportPath, Fs, Opts, SourcePath};
use std::time::Duration;

/// 上一次被强制结束时留下的临时文件，过了这么久就清掉。别的窗口正在写的文件不会这么旧
const STALE_TEMP: Duration = Duration::from_secs(3600);

/// 写文件要用的环境。
#[derive(Clone)]
pub struct Env {
    pub fs: Fs,
    pub hooks: ExportHooks,
}

/// 要导出的照片。`exif` 是原文件的拍摄信息（见 [`read_exif`]）。
pub struct Photo<'a> {
    pub pyramid: &'a Pyramid,
    pub prep: &'a Prepared,
    pub exif: &'a Exif,
}

/// 导出成功的结果。
#[derive(Clone, Debug)]
pub struct Exported {
    pub path: ExportPath,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

/// 读原文件的拍摄信息。读不到（断线、不认识的格式）时是空的，不算失败。
pub fn read_exif(fs: &Fs, path: &SourcePath, cancel: &CancelToken) -> Exif {
    struct File<'a>(&'a Fs, &'a SourcePath, &'a CancelToken, Vec<u8>, u64);
    impl read::Bytes for File<'_> {
        fn read(&mut self, offset: u64, len: usize) -> Vec<u8> {
            // 拍摄信息的读取都是零碎的小段，一次多取一点，网络位置上少跑几趟
            let within = |start: u64, have: usize| offset >= start && offset + len as u64 <= start + have as u64;
            if !within(self.4, self.3.len()) {
                let take = len.max(64 << 10);
                self.3 =
                    self.0.read_range(self.1, offset, take, Opts::default().cancel(self.2)).wait().unwrap_or_default();
                self.4 = offset;
            }
            let a = ((offset - self.4) as usize).min(self.3.len());
            self.3[a..(a + len).min(self.3.len())].to_vec()
        }
    }
    read::read(&mut File(fs, path, cancel, Vec::new(), 0))
}

/// 目标位置剩余的空间够不够。`None` 表示查不到。
pub fn free_space(env: &Env, dir: &ExportDir) -> Option<u64> {
    env.fs.export_free_space(dir, env.hooks, Opts::default()).wait().ok().flatten()
}

/// 导出一张。`stem` 是文件名主干（已由 `name::expand` 展开）；`progress` 收到 0～1。
pub fn export(
    env: &Env,
    photo: &Photo<'_>,
    settings: &ExportSettings,
    dir: &ExportDir,
    stem: &str,
    cancel: &CancelToken,
    progress: &(dyn Fn(f32) + '_),
) -> Result<Exported> {
    if !settings.format.available() {
        return Err(ExportError::new(Reason::FormatUnavailable, format!("{:?}", settings.format)));
    }
    let source = &photo.pyramid.source;
    let (width, height) = settings.target_size(source.width, source.height)?;
    let opts = || Opts::default().cancel(cancel);
    env.fs.export_create_dir(dir, opts()).wait()?;
    let _ = env.fs.cleanup_export_temp(dir, STALE_TEMP, opts()).wait();
    // 只有大小说得准的时候才提前判失败；其余写到放不下时自然会报"空间不够"
    let need = settings.estimate_bytes(width, height);
    if need.exact && free_space(env, dir).is_some_and(|free| free < need.bytes) {
        return Err(ExportError::new(Reason::NoSpace, format!("需要约 {} MB", need.bytes >> 20)));
    }

    let space = settings.color_space.output();
    let icc = fixed_date(space.icc().map_err(|e| ExportError::new(Reason::Other, format!("{e:#}")))?);
    let ppi = if settings.sharpen.medium == Medium::Print { 300 } else { 72 };
    let exif =
        Exif::build(photo.exif, settings.metadata, NewFile { width, height, color_space: settings.color_space, ppi });
    let head = Head { width, height, depth: settings.depth(), icc: &icc, exif: &exif, ppi };

    // WebP 要等整张图出完才开始压缩，两段各算一半进度
    let two_steps = settings.format == Format::Webp;
    let render_tick = |p: f32| {
        progress(if two_steps { p * 0.5 } else { p * 0.98 });
        !cancel.is_cancelled()
    };
    let encode_tick = |p: f32| {
        progress(0.5 + p * 0.48);
        !cancel.is_cancelled()
    };
    let mut rows = Renderer::new(photo.pyramid, photo.prep, space, (width, height), settings.sharpen, &render_tick);
    let mut file = env.fs.export_begin(dir, env.hooks, Some(cancel))?;
    if let Err(e) = encode(settings, &head, &mut rows, &mut file, &encode_tick) {
        // 编码库只转述笼统的写入错误，真正的原因在文件那边
        let e = match file.error() {
            _ if cancel.is_cancelled() => ExportError::cancelled(),
            Some(io) => ExportError::from(io),
            None => e,
        };
        file.abort();
        return Err(e);
    }
    if cancel.is_cancelled() {
        file.abort();
        return Err(ExportError::cancelled());
    }
    let bytes = file.len();
    let mut names = Candidates::new(dir, stem, settings.format.extension());
    let path = file.commit(|_| names.next(|| env.fs.list_dir(&SourcePath::new(dir.as_path()), opts()).wait().ok()))?;
    progress(1.0);
    Ok(Exported { path, width, height, bytes })
}

/// Little CMS 把"现在"写进配置文件头，同一张照片两次导出就会差几个字节。生成时间改成固定值，
/// 由它算出的编号清零（规范允许：表示没有算）。
fn fixed_date(mut icc: Vec<u8>) -> Vec<u8> {
    const DATE: [u16; 6] = [2026, 1, 1, 0, 0, 0];
    if icc.len() >= 128 {
        for (to, v) in icc[24..36].chunks_exact_mut(2).zip(DATE) {
            to.copy_from_slice(&v.to_be_bytes());
        }
        icc[84..100].fill(0);
    }
    icc
}
