//! 空壳应用的"打开照片"（CORE-20261216-02）：解码子进程解出照片 → 建缩小图金字塔 → 交给渲染线程；
//! 以及渲染线程按编辑文档出一帧（[`render_frame`]）。
//!
//! - 原图只读（铁律 1）：照片只经 `shimmer_decode::Decoder::decode_file` 以只读方式读一次，这里不写、不移动、不删除任何文件。
//! - 隐私（铁律 7）：日志只记扩展名、尺寸、耗时和错误种类，不记路径和文件名，不记像素。
//! - 解码子进程 `shimmer-decode-worker` 要和主程序放在同一目录（[`Config::next_to_current_exe`]）。
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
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
use shimmer_decode::{CancelToken, Config, Decoder, Failure, Format, Want};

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
        let pyramid = Arc::new(Pyramid::build(Arc::new(source))?);
        Ok(Self { id: next_id(), pyramid, assets: Arc::new(Assets::new()), is_test_image })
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
#[derive(Clone, Debug, Serialize)]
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

/// 打不开：`message` 给界面（`Failure` 的 `Display`），`code` 只给日志。
#[derive(Debug, Clone)]
pub struct OpenError {
    pub message: String,
    pub code: String,
}

impl OpenError {
    fn decode(f: &Failure) -> Self {
        Self { message: f.to_string(), code: failure_code(f) }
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
}

/// 解码一张照片并建好缩小图。失败时返回"打不开"的原因，不影响已经打开的照片。
pub fn open_path(decoder: &mut Decoder, path: &Path, cancel: &CancelToken) -> Result<Opened, OpenError> {
    let ext = extension(path);
    let start = Instant::now();
    let decoded = decoder.decode_file(path, Want::Image, cancel).map_err(|f| {
        let e = OpenError::decode(&f);
        log::warn!("打开照片失败：{ext}，{}，{:.0} 毫秒", e.code, ms(start));
        e
    })?;
    let decode_ms = ms(start);
    let fail = |what: &str, e: anyhow::Error| {
        log::warn!("打开照片失败：{ext}，{what}");
        OpenError { message: format!("{e:#}"), code: what.into() }
    };
    let source = decoded.to_source().map_err(|e| fail("source", e))?;
    let raw = RawWhiteBalance::of(&source);
    let built = Instant::now();
    let photo = Photo::new(source, false).map_err(|e| fail("pyramid", e))?;
    let (width, height) = photo.size();
    log::info!(
        "打开照片：{ext}，{width}x{height}，{}，解码 {decode_ms:.0} 毫秒，缩小图 {:.0} 毫秒，提示 {} 条",
        format_name(decoded.meta.format),
        ms(built),
        decoded.meta.warnings.len()
    );
    let info = PhotoInfo {
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        format: format_name(decoded.meta.format),
        width,
        height,
        raw,
        warnings: decoded.meta.warnings.clone(),
    };
    Ok(Opened { photo, info })
}

/// 应用里共用的一个解码器：子进程按需启动、复用，出错时换新的（见 `shimmer_decode::Decoder`）。
pub struct Opener {
    decoder: Mutex<Option<Decoder>>,
}

impl Opener {
    pub fn new() -> Self {
        match Config::next_to_current_exe() {
            Ok(c) if c.worker.is_file() => log::info!("解码子进程在主程序旁边"),
            // 不记路径：路径里可能有用户名
            _ => log::warn!("主程序所在目录里没有解码子进程 shimmer-decode-worker，照片会打不开"),
        }
        Self { decoder: Mutex::new(None) }
    }

    /// 同一时间只解一张；第二个请求排队。
    pub fn open(&self, path: &Path) -> Result<Opened, OpenError> {
        let mut slot = self.decoder.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            let config = Config::next_to_current_exe()
                .map_err(|e| OpenError {
                    message: format!("找不到主程序的位置：{e}"), code: "workerPath".into()
                })?;
            *slot = Some(Decoder::new(config));
        }
        open_path(slot.as_mut().expect("刚放进去"), path, &CancelToken::new())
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

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_core::{AdapterChoice, output::OutputSpace};
    use std::path::PathBuf;

    /// 解码子进程在 <编译目录>\<debug|release>\，测试程序在它下面的某一层（如 deps\），往上找。
    /// `cargo test --workspace` 会编出它（shimmer-decode 自己的测试要用）；只测本包时要先 `cargo build -p shimmer-decode`。
    fn decoder() -> Decoder {
        let exe = std::env::current_exe().unwrap();
        let name = format!("{}{}", shimmer_decode::WORKER_NAME, std::env::consts::EXE_SUFFIX);
        let worker = exe.ancestors().skip(1).map(|d| d.join(&name)).find(|p| p.is_file());
        let worker =
            worker.unwrap_or_else(|| panic!("没有解码子进程（先 cargo build -p shimmer-decode）：{}", exe.display()));
        let mut config = Config::new(worker);
        // 新编出的子进程第一次启动可能被杀毒软件扫描好几秒
        config.startup_timeout = std::time::Duration::from_secs(60);
        Decoder::new(config)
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

        let opened = open_path(&mut d, &good, &CancelToken::new()).expect("程序生成的 PNG 应能打开");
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

        let failed = open_path(&mut d, &bad, &CancelToken::new()).err().expect("坏文件应打不开");
        assert!(!failed.message.is_empty() && !failed.code.is_empty());

        let again = open_path(&mut d, &good, &CancelToken::new()).expect("坏文件之后还能再打开别的照片");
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
        let missing = open_path(&mut d, &dir.join("没有这个文件.png"), &CancelToken::new()).err().unwrap();
        assert_eq!(missing.code, "io");
        let empty = dir.join("empty.png");
        std::fs::write(&empty, []).unwrap();
        assert_eq!(open_path(&mut d, &empty, &CancelToken::new()).err().unwrap().code, "empty");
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
