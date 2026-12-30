//! 打开照片（CORE-20261216-02；正式界面经 `view_cmd.rs` 用它）：解码子进程解出照片 → 建缩小图金字塔 → 交给渲染线程；
//! 以及渲染线程按编辑文档出一帧（[`render_frame`]）。
//!
//! - 原图只读（铁律 1）：照片只经文件访问层（`shimmer-io`）以只读方式读，有期限、能取消；
//!   这里不写、不移动、不删除照片；解码缓存、原图副本只写在缓存目录里。
//! - 照片在网络位置或移动盘上时（`IO-20261216-01`），先整个复制到本机（[`Originals`]）再解码。以前打开过、
//!   缓存还在的照片，位置断开时照样打得开：凭项目里记着的指纹找解码缓存和副本，见 [`locate`]。
//! - 隐私（铁律 7）：日志只记扩展名、尺寸、耗时和错误种类，不记路径和文件名，不记像素。
//! - 解码子进程 `shimmer-decode-worker` 要和主程序放在同一目录（[`Config::next_to_current_exe`]）。
//! - 解码缓存（[`DecodeCache`]）：同一张照片第二次打开时读缓存，不再解码；缓存坏了、写不进去都改为直接解码，
//!   只记一条不含路径的警告。缓存在后台线程写，不拖慢第一帧。
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::Result;
use serde::Serialize;
use shimmer_contract::EditDocument;
use shimmer_core::{
    Rgba8Image, adjust,
    doc::Assets,
    fit_size,
    gpu_pipeline::AutoPipeline,
    output::OutputTransform,
    pipeline::{View, prepare, to_rgba8},
    source::{Pyramid, SourceColor, SourceImage},
    test_image,
};
use shimmer_decode::{
    Config, DecodeCache, Decoder, Failure, Format, Input, Meta, Want,
    cache::{CacheError, Key, PendingWrite, Stored},
    proto::Options,
    reason,
};
use shimmer_io::{
    CancelToken, ErrorKind, Fingerprint, Fs, IoError, Lease, Opts, Originals, Readable, SourcePath,
    fingerprint::{is_pending, quick_hash_of},
    project::PhotoTarget,
    time::rfc3339,
};

/// 启动时、还没打开照片时画的测试图（程序生成）。长边取预览的清晰尺寸，拖动和松手的出图成本与照片相同。
pub const TEST_IMAGE_EDGE: u32 = 2560;
const TEST_IMAGE_SEED: u64 = 20261216;

/// 渲染线程画的一张图：打开的照片，或启动时的测试图。
pub struct Photo {
    /// 每张图一个编号（进程内递增），渲染线程据此在新图的第一帧记一次日志
    pub id: u64,
    pub pyramid: Arc<Pyramid>,
    /// 文档引用的资产（像素图层、位图蒙版）。空壳应用的文档里没有资产，这里是空表
    pub assets: Arc<Assets>,
    pub is_test_image: bool,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Photo {
    fn new(source: SourceImage, is_test_image: bool) -> Result<Self> {
        Ok(Self::from_pyramid(Pyramid::build(Arc::new(source))?, is_test_image))
    }

    /// 已经有缩小图（读解码缓存）时直接用
    fn from_pyramid(pyramid: Pyramid, is_test_image: bool) -> Self {
        Self { id: next_id(), pyramid: Arc::new(pyramid), assets: Arc::new(Assets::new()), is_test_image }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.pyramid.source.width, self.pyramid.source.height)
    }
}

/// 程序生成的测试图（已成像的图：白平衡是相对值，不加 RAW 观感）。
pub fn test_photo() -> Result<Photo> {
    let (w, h) = fit_size(shimmer_core::TEST_IMAGE_SIZE.0, shimmer_core::TEST_IMAGE_SIZE.1, TEST_IMAGE_EDGE);
    let image = test_image(w, h, TEST_IMAGE_SEED)?;
    Photo::new(SourceImage::from_rgba_f32(image.width, image.height, image.data)?, true)
}

/// 给界面的照片说明。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoInfo {
    /// 文件名（只给界面显示，不进日志）
    pub name: String,
    /// "raw"、"jpeg"、"png"、"tiff"
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
    /// RAW 的白平衡：色温、色调滑块是绝对值（K），写进冲洗设置；其他格式为 null，滑块是相对值
    pub raw: Option<RawWhiteBalance>,
    /// 解码时的提示（如"内容可能已损坏"），原样给界面显示
    pub warnings: Vec<String>,
}

/// RAW 的拍摄白平衡和绝对白平衡的范围（内核的 `adjust::range`）。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RawWhiteBalance {
    pub as_shot_kelvin: f32,
    pub as_shot_tint: f32,
    pub kelvin: [f32; 2],
    pub tint: [f32; 2],
}

impl RawWhiteBalance {
    fn of(source: &SourceImage) -> Option<Self> {
        let SourceColor::Raw(raw) = &source.color else { return None };
        let (k, t) = adjust::as_shot_kelvin(raw);
        let r = |(lo, hi): (f32, f32)| [lo, hi];
        Some(Self {
            as_shot_kelvin: k.round(),
            as_shot_tint: (t * 10.0).round() / 10.0,
            kelvin: r(adjust::range::KELVIN),
            tint: r(adjust::range::TINT),
        })
    }
}

/// 打不开：`reason` 给界面（原因代码，见 `shimmer_decode::reason`，界面按语言取一句话），`code` 只给日志。
/// 两者都不带解码库给的原文。
#[derive(Debug, Clone)]
pub struct OpenError {
    pub reason: &'static str,
    pub code: String,
}

impl From<Failure> for OpenError {
    fn from(f: Failure) -> Self {
        Self { reason: f.reason(), code: failure_code(&f) }
    }
}

impl From<IoError> for OpenError {
    fn from(e: IoError) -> Self {
        let (reason, code) = match e.kind() {
            ErrorKind::Offline => (reason::OFFLINE, "io offline"),
            ErrorKind::Timeout => (reason::NO_RESPONSE, "io timeout"),
            ErrorKind::PermissionDenied => (reason::NO_PERMISSION, "io permissionDenied"),
            ErrorKind::NotFound => (reason::MISSING, "io notFound"),
            ErrorKind::Busy => (reason::BUSY, "io busy"),
            ErrorKind::Cancelled => (reason::OTHER, "cancelled"),
            ErrorKind::Corrupt => (reason::UNREADABLE, "io changed"),
            ErrorKind::DiskFull | ErrorKind::Other => (reason::UNREADABLE, "io other"),
        };
        Self { reason, code: code.into() }
    }
}

/// 日志用的错误种类，不带任何文字说明（说明里可能有解码库给的内容）。
pub fn failure_code(f: &Failure) -> String {
    match f {
        Failure::EmptyInput => "empty".into(),
        Failure::Io(_) => "io".into(),
        Failure::Rejected { code, .. } => format!("rejected {code}"),
        Failure::Crashed { exit_code, .. } => format!("crashed {exit_code:?}"),
        Failure::TimedOut { .. } => "timeout".into(),
        Failure::Cancelled => "cancelled".into(),
        Failure::BadReply(_) => "badReply".into(),
        Failure::Unavailable(_) => "unavailable".into(),
        Failure::Resource(_) => "resource".into(),
    }
}

/// 日志里只写扩展名：字母数字、最多 8 个字符。
pub fn extension(path: &Path) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    if ext.is_empty() || ext.len() > 8 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return "（无扩展名或不常见）".into();
    }
    format!(".{}", ext.to_ascii_lowercase())
}

fn format_name(f: Format) -> &'static str {
    match f {
        Format::Raw => "raw",
        Format::Jpeg => "jpeg",
        Format::Png => "png",
        Format::Tiff => "tiff",
    }
}

pub struct Opened {
    pub photo: Photo,
    pub info: PhotoInfo,
    /// 读的解码缓存（没有解码）。应用里只记日志（在 `open_path` 里），测试据此核对
    #[cfg_attr(not(test), allow(dead_code))]
    pub from_cache: bool,
    /// 要写进解码缓存的内容（直接解码、且这种格式进缓存时才有）。由调用方决定在哪个线程写
    pub pending: Option<PendingWrite>,
    /// 原图的本机副本。拿着它期间不会被淘汰；导出时从它读拍摄信息
    pub copy: Option<Lease>,
}

/// 要打开哪张照片。
pub struct Request<'a> {
    pub src: &'a SourcePath,
    /// 项目里记着的指纹：照片所在的位置连不上时凭它找缓存
    pub known: Option<&'a Fingerprint>,
    /// 已经知道那个位置连不上：先看缓存，不去等
    pub offline: bool,
    pub cancel: &'a CancelToken,
    /// 进展（给界面显示"正在连接""正在复制到本机"）。只有可能断开的位置才会报
    pub progress: &'a (dyn Fn(Progress) + Sync),
}

impl<'a> Request<'a> {
    pub fn new(src: &'a SourcePath, cancel: &'a CancelToken) -> Self {
        Self { src, known: None, offline: false, cancel, progress: &|_| {} }
    }

    pub fn of(target: &'a PhotoTarget, cancel: &'a CancelToken) -> Self {
        Self { known: Some(&target.fingerprint), offline: target.offline, ..Self::new(&target.src, cancel) }
    }
}

/// 打开照片的进展。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum Progress {
    /// 正在等照片所在的位置回应
    Connecting,
    /// 正在复制到本机（字节数）
    Copying { done: u64, total: u64 },
    /// 复制好了，正在解码
    Decoding,
}

/// 照片从哪里读，见 [`locate`]。
pub struct Located {
    src: PathBuf,
    ext: String,
    start: Instant,
    /// 解码缓存里就有，不用再解
    cached: Option<Opened>,
    copy: Option<Lease>,
    /// 照片在可能断开的位置上
    remote: bool,
    /// 刚看到的指纹；原来的位置读不了、用的是缓存时为 None
    pub seen: Option<Fingerprint>,
}

fn photo_info(path: &Path, meta: &Meta, photo: &Photo) -> PhotoInfo {
    let (width, height) = photo.size();
    PhotoInfo {
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        format: format_name(meta.format),
        width,
        height,
        raw: RawWhiteBalance::of(&photo.pyramid.source),
        warnings: meta.warnings.clone(),
    }
}

/// 解码缓存出的问题：记一条警告（只有错误代码），改为直接解码
fn cache_warning(ext: &str, what: &str, e: &CacheError) {
    log::warn!("解码缓存{what}，改为直接解码：{ext}，{e}");
}

/// 可能断开的位置上，等第一次回应最多等多久；到时间先看缓存里有没有，没有再接着等
const FIRST_ANSWER: Duration = Duration::from_secs(3);

impl Located {
    pub fn is_remote(&self) -> bool {
        self.remote
    }
}

/// 按指纹在本机找：解码缓存、原图副本。`fp` 是刚看到的（`fresh`）时，解码、复制那时原图的修改时间也要和它相同，
/// 不同就当没有：快速哈希看不出只改了中间的。原图够不着、`fp` 是项目里记着的时不比，有几个版本就用修改时间最晚的。
fn find_local(
    originals: Option<&Originals>,
    cache: Option<&DecodeCache>,
    options: &Options,
    fp: &Fingerprint,
    fresh: bool,
    at: &mut Located,
) -> bool {
    at.copy = originals.and_then(|o| if fresh { o.get(fp) } else { o.get_any(fp) });
    let key = Key::new(fp.size, &fp.quick_hash, options);
    at.cached = cache.and_then(|c| match c.load(&key, fresh.then_some(fp.modified_at.as_str())) {
        // 导出过改了之后的照片：副本是新的，解码缓存还是旧的
        Ok(Some(cached)) if at.copy.as_ref().is_some_and(|c| c.modified() > cached.modified.as_str()) => None,
        Ok(Some(cached)) => {
            let photo = Photo::from_pyramid(cached.pyramid, false);
            let (width, height) = photo.size();
            log::info!(
                "打开照片：{}，{width}x{height}，{}，读解码缓存 {:.0} 毫秒（{:.0} MB），提示 {} 条",
                at.ext,
                format_name(cached.meta.format),
                ms(at.start),
                cached.bytes as f64 / 1048576.0,
                cached.meta.warnings.len()
            );
            let info = photo_info(&at.src, &cached.meta, &photo);
            Some(Opened { photo, info, from_cache: true, pending: None, copy: None })
        }
        Ok(None) => None,
        Err(e) => {
            cache_warning(&at.ext, "不能用（已删掉）", &e);
            None
        }
    });
    at.copy.is_some() || at.cached.is_some()
}

/// 打开照片的第一步：弄清楚从哪里读，在网络位置或移动盘上的先复制到本机。不占解码器，可以取消。
///
/// 1. 看一眼原图，算出它现在的指纹（含修改时间）；
/// 2. 看不到（断开、没有回应、盘拔了）而项目里记着指纹时，用本机的解码缓存或副本；都没有就报告原因；
/// 3. 解码缓存里有、解码之后原图没有改过，就用它；没有、又在可能断开的位置上，就复制一份到本机。
pub fn locate(
    fs: &Fs,
    originals: Option<&Originals>,
    cache: Option<&DecodeCache>,
    options: &Options,
    req: &Request,
) -> Result<Located, OpenError> {
    let mut at = Located {
        src: req.src.as_path().to_path_buf(),
        ext: extension(req.src.as_path()),
        start: Instant::now(),
        cached: None,
        copy: None,
        remote: fs.location_kind(req.src.as_path()).may_disconnect(),
        seen: None,
    };
    let known = req.known.filter(|f| !is_pending(f));
    if req.offline
        && let Some(known) = known
        && find_local(originals, cache, options, known, false, &mut at)
    {
        log::info!("打开照片：{}，原来的位置连不上，用本机的缓存", at.ext);
        return Ok(at);
    }
    let look = |limit: Option<Duration>| {
        let mut o = Opts::default().cancel(req.cancel);
        o.timeout = limit;
        fs.quick_fingerprint(req.src, o).wait().map_err(|e| fs.explain(e))
    };
    if at.remote {
        (req.progress)(Progress::Connecting);
    }
    let mut first = look(at.remote.then_some(FIRST_ANSWER));
    if let Err(e) = &first
        && e.kind() != ErrorKind::Cancelled
        && (at.remote || e.kind() == ErrorKind::Offline)
    {
        if let Some(known) = known
            && find_local(originals, cache, options, known, false, &mut at)
        {
            log::info!("打开照片：{}，原来的位置读不了（{}），用本机的缓存", at.ext, e.kind().label());
            return Ok(at);
        }
        // 休眠的网络硬盘醒过来要十来秒：缓存里没有，就再等一次
        if at.remote && !req.offline && e.kind() == ErrorKind::Timeout {
            first = look(None);
        }
    }
    let fail = |e: IoError, start: Instant, ext: &str| {
        let e = OpenError::from(e);
        let level = if e.code == "cancelled" { log::Level::Info } else { log::Level::Warn };
        log::log!(level, "打开照片失败：{ext}，{}，{:.0} 毫秒", e.code, ms(start));
        e
    };
    let fp = first.map_err(|e| fail(e, at.start, &at.ext))?;
    at.seen = Some(fp.clone());
    // 本机硬盘上的照片不找副本
    find_local(originals.filter(|_| at.remote), cache, options, &fp, true, &mut at);
    if at.cached.is_none()
        && at.copy.is_none()
        && let Some(originals) = originals.filter(|o| o.wants(req.src))
    {
        let mut last = Instant::now();
        let mut report = |done, total| {
            // 开头和结尾都报，中间最多一秒十次
            if done == 0 || done == total || last.elapsed() >= Duration::from_millis(100) {
                last = Instant::now();
                (req.progress)(Progress::Copying { done, total });
            }
        };
        at.copy = originals
            .fetch(req.src, &fp, req.cancel, &mut report)
            .map_err(|e| fail(fs.explain(e), at.start, &at.ext))?;
        if let Some(c) = &at.copy {
            log::info!("原图已复制到本机：{}，{:.0} MB，{:.0} 毫秒", at.ext, c.size() as f64 / 1048576.0, ms(at.start));
        }
    }
    Ok(at)
}

/// 把照片读进和解码子进程共用的内存，一块一块地读：停住超过期限才算超时，随时能取消。第二个值是文件的修改时间。
fn read_input(fs: &Fs, from: &impl Readable, cancel: &CancelToken) -> Result<(Input, String), OpenError> {
    let mut stream = fs.open_stream(from, Opts::default().cancel(cancel))?;
    let modified = stream.modified().map(rfc3339).unwrap_or_default();
    let input = Input::filled(stream.size(), |buf| {
        stream.read_to(&mut |at, data| {
            buf[at as usize..at as usize + data.len()].copy_from_slice(data);
            Ok(())
        })?;
        Ok::<(), OpenError>(())
    })?;
    Ok((input, modified))
}

/// 打开照片的第二步：读进内存、解码、建好缩小图（解码缓存里有时直接给）。失败时返回"打不开"的原因，不影响已经打开的照片。
pub fn decode_located(
    decoder: &mut Decoder,
    originals: Option<&Originals>,
    cache: Option<&DecodeCache>,
    fs: &Fs,
    mut at: Located,
    cancel: &CancelToken,
) -> Result<Opened, OpenError> {
    if let Some(mut opened) = at.cached.take() {
        opened.copy = at.copy;
        return Ok(opened);
    }
    let (ext, start) = (at.ext, at.start);
    let fail = |e: OpenError| {
        // 用户换了照片而取消的不算失败
        let level = if e.code == "cancelled" { log::Level::Info } else { log::Level::Warn };
        log::log!(level, "打开照片失败：{ext}，{}，{:.0} 毫秒", e.code, ms(start));
        e
    };
    let mut input = None;
    if let Some(copy) = &at.copy {
        match read_input(fs, copy.path(), cancel) {
            Ok((i, _)) if copy.holds(i.bytes()) => input = Some((i, copy.modified().to_owned())),
            Err(e) if e.code == "cancelled" => return Err(fail(e)),
            r => {
                log::warn!(
                    "原图的本机副本不能用（{}），改为直接读原来的位置",
                    r.err().map_or("内容不对".into(), |e| e.code)
                );
                if let (Some(o), Some(copy)) = (originals, at.copy.take()) {
                    o.discard(copy);
                }
            }
        }
    }
    let (input, modified) = match input {
        Some(i) => i,
        None => read_input(fs, &SourcePath::new(&at.src), cancel).map_err(&fail)?,
    };
    // 键和修改时间都按真正读到的那一份算：读之前刚好被换掉的照片不会存错
    let key =
        cache.map(|_| Key::new(input.bytes().len() as u64, &quick_hash_of(input.bytes()), &decoder.config.options));
    let decode_start = Instant::now();
    let hint = at.src.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let stop = {
        let cancel = cancel.clone();
        shimmer_decode::CancelToken::following(move || cancel.is_cancelled())
    };
    let decoded = decoder.decode_input(&input, &hint, Want::Image, &stop).map_err(|f| fail(f.into()))?;
    // 解完就放掉文件内容，建缩小图时要用内存
    drop(input);
    let decode_ms = ms(decode_start);
    let broken = |what: &str, e: anyhow::Error| {
        // 不记 e 的内容：可能带着解码库给的文字
        drop(e);
        log::warn!("打开照片失败：{ext}，{what}");
        OpenError { reason: reason::OTHER, code: what.into() }
    };
    let source = decoded.to_source().map_err(|e| broken("source", e))?;
    let built = Instant::now();
    let photo = Photo::new(source, false).map_err(|e| broken("pyramid", e))?;
    let pending = match (cache, key) {
        (Some(cache), Some(key)) => {
            // 照片在别的位置上时不用比较是不是同一个目录，也免得去问断开的共享
            let photo_dir = at.src.parent().filter(|_| !at.remote).map(Path::to_path_buf);
            cache.prepare(key, modified, photo_dir, &decoded.meta, photo.pyramid.clone())
        }
        _ => None,
    };
    let (width, height) = photo.size();
    log::info!(
        "打开照片：{ext}，{width}x{height}，{}，解码 {decode_ms:.0} 毫秒，缩小图 {:.0} 毫秒，提示 {} 条，解码缓存{}",
        format_name(decoded.meta.format),
        ms(built),
        decoded.meta.warnings.len(),
        match (cache.is_some(), pending.is_some()) {
            (false, _) => "未启用",
            (true, true) => "未命中",
            (true, false) => "不收这种格式或不可用",
        }
    );
    let info = photo_info(&at.src, &decoded.meta, &photo);
    Ok(Opened { photo, info, from_cache: false, pending, copy: at.copy })
}

/// 写一条解码缓存并记日志（不含路径）。在后台线程里调用。
pub fn write_cache(pending: PendingWrite, ext: &str) {
    match pending.write() {
        Ok(Stored::Written { bytes, elapsed, evicted }) => log::info!(
            "解码缓存：已写入 {ext}，{:.0} MB，{:.0} 毫秒；按上限删掉旧条目 {} 条，正在使用删不掉 {} 条，废弃临时文件 {} 个",
            bytes as f64 / 1048576.0,
            elapsed.as_secs_f64() * 1000.0,
            evicted.removed,
            evicted.busy,
            evicted.stale_temp
        ),
        Ok(Stored::Skipped(why)) => log::info!("解码缓存：没有写入 {ext}（{why}）"),
        Err(e) => log::warn!("解码缓存写入失败，不影响使用：{ext}，{e}"),
    }
}

/// 应用里共用的一个解码器：子进程按需启动、复用，出错时换新的（见 `shimmer_decode::Decoder`）。
pub struct Opener {
    decoder: Mutex<Option<Decoder>>,
    /// 解码子进程的位置和选项；None 时照片一律打不开
    config: Option<Config>,
    fs: Fs,
    /// 网络位置和移动盘上的照片的本机副本
    originals: Option<Originals>,
    cache: Option<DecodeCache>,
    /// 正在后台写的解码缓存。同一时间只写一条（写的时候照片一直占着内存）
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl Opener {
    /// `cache` 为 None 时不用解码缓存
    pub fn new(fs: Fs, originals: Option<Originals>, cache: Option<DecodeCache>) -> Self {
        let config = Config::next_to_current_exe().ok();
        match &config {
            Some(c) if c.worker.is_file() => log::info!("解码子进程在主程序旁边"),
            // 不记路径：路径里可能有用户名
            _ => log::warn!("主程序所在目录里没有解码子进程 shimmer-decode-worker，照片会打不开"),
        }
        Self::with_config(config, fs, originals, cache)
    }

    pub fn with_config(
        config: Option<Config>,
        fs: Fs,
        originals: Option<Originals>,
        cache: Option<DecodeCache>,
    ) -> Self {
        Self { decoder: Mutex::new(None), config, fs, originals, cache, writer: Mutex::new(None) }
    }

    pub fn originals(&self) -> Option<&Originals> {
        self.originals.as_ref()
    }

    pub fn cache(&self) -> Option<&DecodeCache> {
        self.cache.as_ref()
    }

    fn config(&self) -> Result<&Config, OpenError> {
        self.config.as_ref().ok_or_else(|| OpenError { reason: reason::DECODER_UNAVAILABLE, code: "workerPath".into() })
    }

    #[cfg(test)]
    pub(crate) fn wait_writer(&self) {
        if let Some(t) = self.writer.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = t.join();
        }
    }

    /// 第一步，见 [`locate`]。可能要等网络，不占解码器；几张照片可以同时做。
    pub fn locate(&self, req: &Request) -> Result<Located, OpenError> {
        locate(&self.fs, self.originals.as_ref(), self.cache.as_ref(), &self.config()?.options, req)
    }

    /// 第二步。同一时间只解一张；第二个请求排队。没命中解码缓存时，解码完在后台线程写缓存（`store` 为假时不写：
    /// 导出几百张时写缓存要多写几十 GB，还会挤掉用户正在修的那些）。
    /// 用户已经换到别的照片时用 `cancel` 停下来，不必等它解完。
    pub fn decode(&self, at: Located, cancel: &CancelToken, store: bool) -> Result<Opened, OpenError> {
        let mut slot = self.decoder.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(Decoder::new(self.config()?.clone()));
        }
        let decoder = slot.as_mut().expect("刚放进去");
        let mut opened = decode_located(decoder, self.originals.as_ref(), self.cache.as_ref(), &self.fs, at, cancel)?;
        if let Some(pending) = opened.pending.take().filter(|_| store) {
            let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            // 上一条还没写完就等它写完（一般早就写完了：这张照片的解码比写缓存慢）
            if let Some(previous) = writer.take() {
                let _ = previous.join();
            }
            let ext = format!(".{}", opened.info.format);
            let spawned = std::thread::Builder::new()
                .name("decode-cache-writer".into())
                .spawn(move || write_cache(pending, &ext));
            match spawned {
                Ok(handle) => *writer = Some(handle),
                Err(_) => log::warn!("解码缓存：起不了写入线程，这次不写"),
            }
        }
        Ok(opened)
    }
}

/// 一帧：按编辑文档、整张图按长边缩放，sRGB 8 位。第二个值是文档里跳过（内核不支持）的项数。
pub fn render_frame(
    pipeline: &mut AutoPipeline,
    photo: &Photo,
    document: &EditDocument,
    long_edge: u32,
    display: &OutputTransform,
) -> Result<(Rgba8Image, usize)> {
    let source = &photo.pyramid.source;
    let prep = prepare(document, source, &photo.assets, None)?;
    let view = View::fit(source.width, source.height, long_edge);
    let encoded = pipeline.render(&photo.pyramid, &prep, view, display)?;
    Ok((to_rgba8(view.width, view.height, &encoded), prep.skipped.len()))
}

pub fn ms(from: Instant) -> f32 {
    from.elapsed().as_secs_f32() * 1000.0
}

/// 测试用的解码器设置。解码子进程在 <编译目录>\<debug|release>\，测试程序在它下面的某一层（如 deps\），往上找。
/// `cargo test --workspace` 会编出它（shimmer-decode 自己的测试要用）；只测本包时要先 `cargo build -p shimmer-decode`。
#[cfg(test)]
pub(crate) fn test_config() -> Config {
    let exe = std::env::current_exe().unwrap();
    let name = format!("{}{}", shimmer_decode::WORKER_NAME, std::env::consts::EXE_SUFFIX);
    let worker = exe.ancestors().skip(1).map(|d| d.join(&name)).find(|p| p.is_file());
    let worker =
        worker.unwrap_or_else(|| panic!("没有解码子进程（先 cargo build -p shimmer-decode）：{}", exe.display()));
    let mut config = Config::new(worker);
    // 新编出的子进程第一次启动可能被杀毒软件扫描好几秒
    config.startup_timeout = std::time::Duration::from_secs(60);
    config
}

/// 不压缩、没有校验和的 400×400 TIFF：中间一段（离头尾都超过 64 KiB）填 `middle`。
/// 只改这一段时，文件大小和快速哈希都不变。
#[cfg(test)]
pub(crate) fn flat_tiff(middle: u8) -> Vec<u8> {
    let (edge, data_at) = (400u32, 128u32);
    let len = edge * edge * 3;
    // 标签、类型（3 = 16 位，4 = 32 位）、个数、值
    let tags: [(u16, u16, u32, u32); 9] = [
        (256, 4, 1, edge),
        (257, 4, 1, edge),
        (258, 3, 3, 122),
        (259, 3, 1, 1),
        (262, 3, 1, 2),
        (273, 4, 1, data_at),
        (277, 3, 1, 3),
        (278, 4, 1, edge),
        (279, 4, 1, len),
    ];
    let mut b = b"II*\0\x08\0\0\0".to_vec();
    b.extend((tags.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in tags {
        b.extend(tag.to_le_bytes());
        b.extend(kind.to_le_bytes());
        b.extend(count.to_le_bytes());
        b.extend(value.to_le_bytes());
    }
    b.extend([0; 4]);
    b.extend([8, 0, 8, 0, 8, 0]);
    assert_eq!(b.len() as u32, data_at);
    b.resize((data_at + len) as usize, 100);
    b[160_000..320_000].fill(middle);
    b
}

/// [`flat_tiff`] 解码后（每像素 16 字节），中间那一段里的几个像素
#[cfg(test)]
pub(crate) const FLAT_MIDDLE: std::ops::Range<usize> = 200 * 400 * 16..200 * 400 * 16 + 64;

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_core::{AdapterChoice, output::OutputSpace};
    use shimmer_io::FsConfig;

    fn decoder() -> Decoder {
        Decoder::new(test_config())
    }

    /// 两步连着做，不用原图副本（本机硬盘上的照片就是这样打开的）
    fn open_path(
        d: &mut Decoder,
        cache: Option<&DecodeCache>,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Opened, OpenError> {
        let fs = Fs::new(FsConfig::default());
        let src = SourcePath::new(path);
        let at = locate(&fs, None, cache, &d.config.options, &Request::new(&src, cancel))?;
        decode_located(d, None, cache, &fs, at, cancel)
    }

    /// 本次测试自己的临时目录（`verify.ps1` 把 TMP 设在 .tmp\<分支>\tmp）
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shimmer-app-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 程序生成的 8 位 RGB PNG：左右是红到蓝的渐变，上下是亮度渐变
    fn gradient_png(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let (u, v) = (x as f32 / (width - 1) as f32, y as f32 / (height - 1) as f32);
                let l = 0.2 + 0.8 * v;
                data.extend([(255.0 * (1.0 - u) * l) as u8, (128.0 * l) as u8, (255.0 * u * l) as u8]);
            }
        }
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&data).unwrap();
        writer.finish().unwrap();
        out
    }

    fn write_read_only(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
        let mut p = std::fs::metadata(path).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(path, p).unwrap();
    }

    fn remove(path: &Path) {
        if let Ok(m) = std::fs::metadata(path) {
            let mut p = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)] // 只是让测试能删掉自己写的文件
            p.set_readonly(false);
            let _ = std::fs::set_permissions(path, p);
        }
        let _ = std::fs::remove_file(path);
    }

    fn cpu() -> AutoPipeline {
        AutoPipeline::new(false, AdapterChoice::Hardware)
    }

    /// 打开 → 出一帧；坏文件打不开、之后照样能打开别的；原图只读（文件设成只读也能打开，前后内容和修改时间都不变）
    #[test]
    fn 打开照片出一帧_坏文件打不开_原图不变() {
        let dir = temp_dir("open");
        let good = dir.join("gradient.png");
        let bad = dir.join("broken.jpg");
        let png = gradient_png(320, 200);
        write_read_only(&good, &png);
        // 截断的 PNG 改成 .jpg：扩展名和内容都对不上，后半截也没有
        let mut broken = png[..png.len() / 3].to_vec();
        broken[1] ^= 0xff;
        write_read_only(&bad, &broken);
        let stamp = |p: &Path| (std::fs::read(p).unwrap(), std::fs::metadata(p).unwrap().modified().unwrap());
        let (before_good, before_bad) = (stamp(&good), stamp(&bad));

        let mut d = decoder();
        let display = OutputTransform::builtin(OutputSpace::Srgb);
        let mut pipeline = cpu();

        let opened = open_path(&mut d, None, &good, &CancelToken::new()).expect("程序生成的 PNG 应能打开");
        assert_eq!((opened.info.width, opened.info.height, opened.info.format), (320, 200, "png"));
        assert_eq!(opened.info.name, "gradient.png");
        assert!(opened.info.raw.is_none() && opened.info.warnings.is_empty());
        assert!(!opened.photo.is_test_image);
        let doc = EditDocument::new();
        let (frame, skipped) = render_frame(&mut pipeline, &opened.photo, &doc, 1280, &display).unwrap();
        // 不放大：比 1280 小的图按原尺寸出
        assert_eq!((frame.width, frame.height, skipped), (320, 200, 0));
        let px = |x: u32, y: u32| {
            let i = ((y * frame.width + x) * 4) as usize;
            [frame.data[i], frame.data[i + 1], frame.data[i + 2]]
        };
        // 不做任何调整时，sRGB 进、sRGB 出：与原图的像素相差不超过 1
        let (l, r) = (px(0, 199), px(319, 199));
        assert!(l[0] >= 254 && l[2] <= 1 && r[2] >= 254 && r[0] <= 1, "{l:?} {r:?}");
        let (frame_small, _) = render_frame(&mut pipeline, &opened.photo, &doc, 160, &display).unwrap();
        assert_eq!((frame_small.width, frame_small.height), (160, 100), "拖动时的小图");

        let failed = open_path(&mut d, None, &bad, &CancelToken::new()).err().expect("坏文件应打不开");
        assert!(reason::ALL.contains(&failed.reason) && !failed.code.is_empty());

        let again = open_path(&mut d, None, &good, &CancelToken::new()).expect("坏文件之后还能再打开别的照片");
        assert_eq!((again.info.width, again.info.height), (320, 200));
        assert_ne!(again.photo.id, opened.photo.id);

        assert_eq!(stamp(&good), before_good, "原图只读：内容和修改时间不变");
        assert_eq!(stamp(&bad), before_bad, "坏文件也不能被改动");
        remove(&good);
        remove(&bad);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn 不存在的文件和空文件打不开() {
        let dir = temp_dir("missing");
        let mut d = decoder();
        let missing = open_path(&mut d, None, &dir.join("没有这个文件.png"), &CancelToken::new()).err().unwrap();
        assert_eq!((missing.code.as_str(), missing.reason), ("io notFound", reason::MISSING));
        let empty = dir.join("empty.png");
        std::fs::write(&empty, []).unwrap();
        let e = open_path(&mut d, None, &empty, &CancelToken::new()).err().unwrap();
        assert_eq!((e.code.as_str(), e.reason), ("empty", reason::CORRUPT));
        remove(&empty);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn 调整改变画面() {
        use shimmer_core::doc::build::{adjustment_layer, operation};
        let photo = test_photo().unwrap();
        assert!(photo.is_test_image);
        assert_eq!(photo.size(), (2560, 1707));
        let display = OutputTransform::builtin(OutputSpace::Srgb);
        let mut pipeline = cpu();
        let plain = render_frame(&mut pipeline, &photo, &EditDocument::new(), 320, &display).unwrap().0;
        let mut doc = EditDocument::new();
        doc.layers[0] = adjustment_layer("base", vec![operation("t", "adjust.tone", &[("exposure", 1.0)])]);
        let bright = render_frame(&mut pipeline, &photo, &doc, 320, &display).unwrap().0;
        assert_eq!((plain.width, plain.height), (bright.width, bright.height));
        let mean = |img: &Rgba8Image| img.data.iter().map(|&v| v as f64).sum::<f64>() / img.data.len() as f64;
        assert!(mean(&bright) > mean(&plain) + 5.0, "加一档曝光应明显变亮");
    }

    #[test]
    fn 日志只记扩展名() {
        assert_eq!(extension(Path::new("C:/某人/照片/DSC0001.NEF")), ".nef");
        assert_eq!(extension(Path::new("无扩展名")), "（无扩展名或不常见）");
        assert_eq!(extension(Path::new("a.很长的扩展名")), "（无扩展名或不常见）");
        assert_eq!(
            failure_code(&Failure::Rejected { stage: "s".into(), code: -300002, message: "x".into() }),
            "rejected -300002"
        );
    }

    /// 测试里收集日志（所有测试共用一个，按内容过滤）
    fn captured_logs() -> &'static Mutex<Vec<String>> {
        struct Capture;
        static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
        impl log::Log for Capture {
            fn enabled(&self, _: &log::Metadata) -> bool {
                true
            }
            fn log(&self, record: &log::Record) {
                LINES.lock().unwrap_or_else(|e| e.into_inner()).push(record.args().to_string());
            }
            fn flush(&self) {}
        }
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            if log::set_logger(&Capture).is_ok() {
                log::set_max_level(log::LevelFilter::Trace);
            }
        });
        &LINES
    }

    /// 一张照片打开两次：第一次解码并写缓存，第二次读缓存。照片源、缩小图、色彩信息、照片说明、出的一帧都逐字节相同。
    fn assert_hit_equals_miss(cache: &DecodeCache, path: &Path, edges: &[u32]) -> (Opened, Opened) {
        let mut d = decoder();
        let miss = open_path(&mut d, Some(cache), path, &CancelToken::new()).expect("应能打开");
        assert!(!miss.from_cache);
        let mut miss = miss;
        let pending = miss.pending.take().expect("没命中时要写缓存");
        assert!(matches!(write_cache_sync(pending), Stored::Written { .. }));
        // 换一个解码器（子进程都不用起）：命中时不解码
        let mut d2 = decoder();
        let hit = open_path(&mut d2, Some(cache), path, &CancelToken::new()).expect("应能打开");
        assert!(hit.from_cache && hit.pending.is_none());
        assert_eq!(d2.stats.started, 0, "命中时不启动解码子进程");
        assert_eq!(hit.info, miss.info, "照片说明相同（含 RAW 的色温、色调）");
        let (a, b) = (&miss.photo.pyramid, &hit.photo.pyramid);
        assert_eq!(
            (a.source.width, a.source.height, a.source.layout),
            (b.source.width, b.source.height, b.source.layout)
        );
        assert_eq!(a.source.color, b.source.color);
        assert!(a.source.bytes() == b.source.bytes(), "整图像素逐字节相同");
        assert_eq!(a.levels.len(), b.levels.len());
        for (x, y) in a.levels.iter().zip(&b.levels) {
            assert_eq!((x.width, x.height), (y.width, y.height));
            let bits = |d: &[[f32; 4]]| d.iter().flatten().map(|v| v.to_bits()).collect::<Vec<u32>>();
            assert!(bits(&x.data) == bits(&y.data), "缩小图逐字节相同");
        }
        let display = OutputTransform::builtin(OutputSpace::Srgb);
        let mut pipeline = cpu();
        let doc = EditDocument::new();
        for &edge in edges {
            let (fa, _) = render_frame(&mut pipeline, &miss.photo, &doc, edge, &display).unwrap();
            let (fb, _) = render_frame(&mut pipeline, &hit.photo, &doc, edge, &display).unwrap();
            assert_eq!((fa.width, fa.height), (fb.width, fb.height));
            assert!(fa.data == fb.data, "长边 {edge} 的一帧逐字节相同");
        }
        (miss, hit)
    }

    fn write_cache_sync(pending: PendingWrite) -> Stored {
        pending.write().expect("写缓存")
    }

    /// 程序生成的 PNG（默认不缓存这种格式，测试里明确打开）；日志里没有路径和文件名；原图不变
    #[test]
    fn 解码缓存_命中与不命中逐字节相同_日志不含路径() {
        let logs = captured_logs();
        let dir = temp_dir("cache-hit");
        let photo = dir.join("隐私文件名-secret.png");
        write_read_only(&photo, &gradient_png(2900, 300));
        let before = (std::fs::read(&photo).unwrap(), std::fs::metadata(&photo).unwrap().modified().unwrap());
        let cache_dir = dir.join("cache");
        let cache =
            DecodeCache::with_limits(cache_dir.clone(), shimmer_decode::cache::DEFAULT_MAX_BYTES, &[Format::Png]);
        let (_, hit) = assert_hit_equals_miss(&cache, &photo, &[2560, 1000, 300, 2900]);
        assert_eq!(hit.photo.pyramid.levels.len(), 3);
        assert_eq!(hit.info.name, "隐私文件名-secret.png", "界面上照常显示文件名");
        // 默认设置四种格式都收；只收 RAW 时 PNG 不写缓存
        let mut d = decoder();
        let default = DecodeCache::new(dir.join("default"));
        let opened = open_path(&mut d, Some(&default), &photo, &CancelToken::new()).unwrap();
        assert!(!opened.from_cache && opened.pending.is_some());
        let raw_only =
            DecodeCache::with_limits(dir.join("raw-only"), shimmer_decode::cache::DEFAULT_MAX_BYTES, &[Format::Raw]);
        let opened = open_path(&mut d, Some(&raw_only), &photo, &CancelToken::new()).unwrap();
        assert!(!opened.from_cache && opened.pending.is_none());

        assert_eq!(
            (std::fs::read(&photo).unwrap(), std::fs::metadata(&photo).unwrap().modified().unwrap()),
            before,
            "原图只读"
        );
        let names: Vec<String> = std::fs::read_dir(&cache_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 1);
        assert!(names.iter().all(|n| !n.contains("secret") && !n.contains("隐私")), "{names:?}");
        let lines = logs.lock().unwrap().clone();
        assert!(lines.iter().any(|l| l.contains("读解码缓存")), "命中要记日志");
        let dir_text = dir.to_string_lossy().into_owned();
        for l in &lines {
            assert!(
                !l.contains("secret") && !l.contains("隐私") && !l.contains(&dir_text),
                "日志里有路径或文件名：{l}"
            );
        }
        // 先放下映射着缓存文件的照片，才删得掉
        drop(hit);
        cache.clear();
        remove(&photo);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缓存目录写不进去（路径其实是个普通文件）、缓存文件坏了：照样能打开，只记一条警告
    #[test]
    fn 解码缓存坏了或写不进去照样打开() {
        let logs = captured_logs();
        let dir = temp_dir("cache-broken");
        let photo = dir.join("g.png");
        write_read_only(&photo, &gradient_png(400, 300));
        let not_dir = dir.join("cache-is-a-file");
        std::fs::write(&not_dir, b"x").unwrap();
        let cache = DecodeCache::with_limits(not_dir.clone(), 1 << 30, &[Format::Png]);
        let mut d = decoder();
        let mut opened = open_path(&mut d, Some(&cache), &photo, &CancelToken::new()).expect("照样打开");
        assert!(!opened.from_cache);
        write_cache(opened.pending.take().unwrap(), ".png");
        assert!(
            logs.lock().unwrap().iter().any(|l| l.starts_with("解码缓存写入失败") && l.contains("mkdir")),
            "写不进去记一条警告"
        );
        assert!(open_path(&mut d, Some(&cache), &photo, &CancelToken::new()).is_ok());

        // 写好的缓存文件被截断：改为直接解码，坏文件删掉，之后重建
        let good_dir = dir.join("cache");
        let cache = DecodeCache::with_limits(good_dir.clone(), 1 << 30, &[Format::Png]);
        let mut first = open_path(&mut d, Some(&cache), &photo, &CancelToken::new()).unwrap();
        write_cache_sync(first.pending.take().unwrap());
        let entry = std::fs::read_dir(&good_dir).unwrap().next().unwrap().unwrap().path();
        let bytes = std::fs::read(&entry).unwrap();
        std::fs::write(&entry, &bytes[..bytes.len() - 100]).unwrap();
        let mut again = open_path(&mut d, Some(&cache), &photo, &CancelToken::new()).expect("坏缓存照样打开");
        assert!(!again.from_cache);
        assert!(logs.lock().unwrap().iter().any(|l| l.starts_with("解码缓存不能用") && l.contains("truncated")));
        write_cache_sync(again.pending.take().unwrap());
        assert!(open_path(&mut d, Some(&cache), &photo, &CancelToken::new()).unwrap().from_cache, "重建之后命中");
        cache.clear();
        remove(&photo);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn set_modified(path: &Path, secs: u64) {
        let t = std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    /// 大小、头尾都没变，只改了中间：修改时间变了就不信缓存，重新解码
    #[test]
    fn 只改了中间_不用旧的缓存() {
        let dir = temp_dir("cache-middle");
        let photo = dir.join("a.tif");
        let cache = DecodeCache::new(dir.join("cache"));
        let mut d = decoder();
        let mut open = || {
            let mut o = open_path(&mut d, Some(&cache), &photo, &CancelToken::new()).unwrap();
            if let Some(p) = o.pending.take() {
                write_cache_sync(p);
            }
            (o.from_cache, o.photo.pyramid.source.bytes()[FLAT_MIDDLE].to_vec())
        };
        std::fs::write(&photo, flat_tiff(50)).unwrap();
        set_modified(&photo, 0);
        let (hit, old) = open();
        assert!(!hit);
        assert_eq!(open(), (true, old.clone()));
        std::fs::write(&photo, flat_tiff(200)).unwrap();
        assert_eq!(quick_hash_of(&flat_tiff(50)), quick_hash_of(&flat_tiff(200)), "快速指纹看不出来");
        set_modified(&photo, 60);
        let (hit, new) = open();
        assert!(!hit && new != old, "看到的是新的内容");
        assert_eq!(open(), (true, new.clone()));
        set_modified(&photo, 120);
        assert_eq!(open(), (false, new.clone()), "只是时间变了也看不出来，重新解码一次");
        assert_eq!(open(), (true, new.clone()));
        cache.clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 看过指纹之后、读之前照片被换掉：缓存的键按真正读到的内容算，不会把新照片的结果存在旧照片名下
    #[test]
    fn 看过之后照片被换掉_键按真正读到的内容算() {
        let dir = temp_dir("cache-swapped");
        let photo = dir.join("a.tif");
        let cache = DecodeCache::new(dir.join("cache"));
        let mut d = decoder();
        let old = flat_tiff(50);
        let mut new = flat_tiff(50);
        new[200] = 9;
        std::fs::write(&photo, &old).unwrap();
        let (fs, cancel) = (Fs::new(FsConfig::default()), CancelToken::new());
        let src = SourcePath::new(&photo);
        let options = d.config.options;
        let at = locate(&fs, None, Some(&cache), &options, &Request::new(&src, &cancel)).unwrap();
        std::fs::write(&photo, &new).unwrap();
        let mut opened = decode_located(&mut d, None, Some(&cache), &fs, at, &cancel).unwrap();
        write_cache_sync(opened.pending.take().unwrap());
        let find =
            |b: &[u8]| cache.load(&Key::new(b.len() as u64, &quick_hash_of(b), &options), None).unwrap().is_some();
        assert_eq!((find(&old), find(&new)), (false, true));
        cache.clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真 RAW（要样张）：命中与不命中逐字节相同，含 RAW 的色温、色调。记下两次的耗时。
    /// `SHIMMER_SAMPLES_DIR` 指向样张目录；用其中的 sony-a7m5.ARW。
    #[test]
    #[ignore = "要样张"]
    fn 解码缓存_真_raw_命中与不命中逐字节相同() {
        let Some(samples) = std::env::var_os("SHIMMER_SAMPLES_DIR") else { panic!("没有设 SHIMMER_SAMPLES_DIR") };
        let photo = PathBuf::from(samples).join("sony-a7m5.ARW");
        assert!(photo.is_file(), "样张目录里没有 sony-a7m5.ARW");
        let dir = temp_dir("cache-raw");
        let cache = DecodeCache::new(dir.join("cache"));
        let started = Instant::now();
        let (miss, hit) = assert_hit_equals_miss(&cache, &photo, &[2560, 1280]);
        assert!(miss.info.raw.is_some() && miss.info.format == "raw");
        eprintln!("两次打开和核对共 {:.0} 毫秒；缓存 {} 字节", ms(started), cache.usage());
        drop((miss, hit));
        cache.clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 打不开时给界面的原因代码，界面的每种语言里都有一句话（界面的 openFailure.ts 列的也是这几个）
    #[test]
    fn 打不开的原因代码在界面语言文件里都有() {
        let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui");
        let list = std::fs::read_to_string(ui.join("src/openFailure.ts")).unwrap();
        for locale in ["zh-CN", "en"] {
            let text = std::fs::read_to_string(ui.join(format!("locales/{locale}.json"))).unwrap();
            let table: serde_json::Value = serde_json::from_str(&text).unwrap();
            for r in reason::ALL {
                assert!(
                    table[format!("open.reason.{r}")].as_str().is_some_and(|s| !s.trim().is_empty()),
                    "{locale} 缺 {r}"
                );
                assert!(list.contains(&format!("'{r}'")), "openFailure.ts 缺 {r}");
            }
        }
    }

    #[test]
    fn 照片说明的字段名与网页一致() {
        let info = PhotoInfo {
            name: "a.nef".into(),
            format: "raw",
            width: 6000,
            height: 4000,
            raw: Some(RawWhiteBalance {
                as_shot_kelvin: 5200.0,
                as_shot_tint: 3.5,
                kelvin: [2000.0, 50000.0],
                tint: [-150.0, 150.0],
            }),
            warnings: vec!["内容可能已损坏".into()],
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["raw"]["asShotKelvin"], 5200.0);
        assert_eq!(v["raw"]["kelvin"][1], 50000.0);
        assert_eq!(v["warnings"][0], "内容可能已损坏");
    }
}
