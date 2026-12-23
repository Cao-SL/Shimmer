//! 打开照片（CORE-20261216-02；正式界面经 `view_cmd.rs` 用它）：解码子进程解出照片 → 建缩小图金字塔 → 交给渲染线程；
//! 以及渲染线程按编辑文档出一帧（[`render_frame`]）。
//!
//! - 原图只读（铁律 1）：照片只经 `shimmer_decode::Decoder::decode_file` 以只读方式读一次（另外算缓存的键时
//!   以只读方式读开头和末尾各 64 KiB），这里不写、不移动、不删除照片；解码缓存只写在缓存目录里。
//! - 隐私（铁律 7）：日志只记扩展名、尺寸、耗时和错误种类，不记路径和文件名，不记像素。
//! - 解码子进程 `shimmer-decode-worker` 要和主程序放在同一目录（[`Config::next_to_current_exe`]）。
//! - 解码缓存（[`DecodeCache`]）：同一张照片第二次打开时读缓存，不再解码；缓存坏了、写不进去都改为直接解码，
//!   只记一条不含路径的警告。缓存在后台线程写，不拖慢第一帧。
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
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
    CancelToken, Config, DecodeCache, Decoder, Failure, Format, Meta, Want,
    cache::{CacheError, Key, PendingWrite, Stored},
    reason,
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

impl OpenError {
    fn decode(f: &Failure) -> Self {
        Self { reason: f.reason(), code: failure_code(f) }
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

/// 打开一张照片并建好缩小图：有解码缓存时先查缓存，命中就不解码。失败时返回"打不开"的原因，不影响已经打开的照片。
pub fn open_path(
    decoder: &mut Decoder,
    cache: Option<&DecodeCache>,
    path: &Path,
    cancel: &CancelToken,
) -> Result<Opened, OpenError> {
    let ext = extension(path);
    let start = Instant::now();
    let key = cache.and_then(|_| match Key::of(path, &decoder.config.options) {
        Ok(key) => Some(key),
        // 照片本身不存在、读不了：后面解码会报"打不开"，这里不重复记
        Err(e) if matches!(e.io, Some(std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied)) => None,
        Err(e) => {
            cache_warning(&ext, "算不出键", &e);
            None
        }
    });
    if let (Some(cache), Some(key)) = (cache, &key) {
        match cache.load(key) {
            Ok(Some(cached)) => {
                let photo = Photo::from_pyramid(cached.pyramid, false);
                let (width, height) = photo.size();
                log::info!(
                    "打开照片：{ext}，{width}x{height}，{}，读解码缓存 {:.0} 毫秒（{:.0} MB），提示 {} 条",
                    format_name(cached.meta.format),
                    ms(start),
                    cached.bytes as f64 / 1048576.0,
                    cached.meta.warnings.len()
                );
                let info = photo_info(path, &cached.meta, &photo);
                return Ok(Opened { photo, info, from_cache: true, pending: None });
            }
            Ok(None) => {}
            Err(e) => cache_warning(&ext, "不能用（已删掉）", &e),
        }
    }
    let decode_start = Instant::now();
    let decoded = decoder.decode_file(path, Want::Image, cancel).map_err(|f| {
        let e = OpenError::decode(&f);
        // 用户换了照片而取消的不算失败
        let level = if matches!(f, Failure::Cancelled) { log::Level::Info } else { log::Level::Warn };
        log::log!(level, "打开照片失败：{ext}，{}，{:.0} 毫秒", e.code, ms(start));
        e
    })?;
    let decode_ms = ms(decode_start);
    let fail = |what: &str, e: anyhow::Error| {
        // 不记 e 的内容：可能带着解码库给的文字
        drop(e);
        log::warn!("打开照片失败：{ext}，{what}");
        OpenError { reason: reason::OTHER, code: what.into() }
    };
    let source = decoded.to_source().map_err(|e| fail("source", e))?;
    let built = Instant::now();
    let photo = Photo::new(source, false).map_err(|e| fail("pyramid", e))?;
    let pending = match (cache, key) {
        (Some(cache), Some(key)) => cache.prepare(key, path, &decoded.meta, photo.pyramid.clone()),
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
    let info = photo_info(path, &decoded.meta, &photo);
    Ok(Opened { photo, info, from_cache: false, pending })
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
    cache: Option<DecodeCache>,
    /// 正在后台写的解码缓存。同一时间只写一条（写的时候照片一直占着内存）
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl Opener {
    /// `cache` 为 None 时不用解码缓存
    pub fn new(cache: Option<DecodeCache>) -> Self {
        let config = Config::next_to_current_exe().ok();
        match &config {
            Some(c) if c.worker.is_file() => log::info!("解码子进程在主程序旁边"),
            // 不记路径：路径里可能有用户名
            _ => log::warn!("主程序所在目录里没有解码子进程 shimmer-decode-worker，照片会打不开"),
        }
        Self::with_config(config, cache)
    }

    pub fn with_config(config: Option<Config>, cache: Option<DecodeCache>) -> Self {
        Self { decoder: Mutex::new(None), config, cache, writer: Mutex::new(None) }
    }

    pub fn cache(&self) -> Option<&DecodeCache> {
        self.cache.as_ref()
    }

    /// 同一时间只解一张；第二个请求排队。没命中解码缓存时，解码完在后台线程写缓存。
    /// 用户已经换到别的照片时用 `cancel` 停下来，不必等它解完。
    pub fn open(&self, path: &Path, cancel: &CancelToken) -> Result<Opened, OpenError> {
        self.open_with(path, cancel, true)
    }

    /// 只用这一次（IO-20261216-03 导出）：缓存里有就读，没有也不写。一批导出几百张时，
    /// 写缓存要多写几十 GB，还会挤掉用户正在修的那些。
    pub fn open_once(&self, path: &Path, cancel: &CancelToken) -> Result<Opened, OpenError> {
        self.open_with(path, cancel, false)
    }

    fn open_with(&self, path: &Path, cancel: &CancelToken, store: bool) -> Result<Opened, OpenError> {
        let mut slot = self.decoder.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            let config = self
                .config
                .clone()
                .ok_or_else(|| OpenError { reason: reason::DECODER_UNAVAILABLE, code: "workerPath".into() })?;
            *slot = Some(Decoder::new(config));
        }
        let mut opened = open_path(slot.as_mut().expect("刚放进去"), self.cache.as_ref(), path, cancel)?;
        if let Some(pending) = opened.pending.take().filter(|_| store) {
            let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            // 上一条还没写完就等它写完（一般早就写完了：这张照片的解码比写缓存慢）
            if let Some(previous) = writer.take() {
                let _ = previous.join();
            }
            let ext = extension(path);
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

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_core::{AdapterChoice, output::OutputSpace};
    use std::path::PathBuf;

    fn decoder() -> Decoder {
        Decoder::new(test_config())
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
        assert_eq!(missing.code, "io");
        assert_eq!(missing.reason, reason::UNREADABLE);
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
