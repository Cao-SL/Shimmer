//! 导出一张照片的整条链路：格式、色彩空间、不覆盖、失败不留文件、拍摄信息、尺寸和锐化的金样。
//! 编号 V1～V7 对应需求计划第 5 节的验收项。
#[path = "../../shimmer-core/tests/support/golden.rs"]
mod golden;

use golden::{Depth, Outcome, Tolerance};
use shimmer_contract::EditDocument;
use shimmer_core::{
    color, compare,
    doc::{
        Assets,
        build::{adjustment_layer, operation},
    },
    output::{OutputSpace, OutputTransform},
    pipeline::{Prepared, prepare, render_tiles, to_rgba8, to_rgba16},
    source::{Pyramid, SourceImage},
    synth,
};
use shimmer_export::{
    ExportSettings, Reason,
    exif::{Entry, Exif, read},
    job::{Env, Exported, Photo, export, read_exif},
    render::tile_rows,
    settings::{ColorSpace, Format, Medium, MetadataMode, Sharpen, SharpenLevel, Size, SizeMode},
};
use shimmer_io::{
    CancelToken, ExportDir, ExportHooks, Fs, FsConfig, SourcePath,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Barrier,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

// ---------------------------------------------------------------- 工具

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d =
            base.join(format!("shimmer-export-{name}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
    fn out(&self) -> ExportDir {
        ExportDir::new(&self.0)
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn env() -> Env {
    Env { fs: Fs::new(FsConfig::default()), hooks: ExportHooks::default() }
}

fn pyramid(s: SourceImage) -> Pyramid {
    Pyramid::build(Arc::new(s)).unwrap()
}

/// 提亮一点的编辑，确认导出的是修过的图
fn edited(p: &Pyramid) -> (EditDocument, Prepared) {
    let mut d = EditDocument::new();
    d.layers[0] =
        adjustment_layer("base", vec![operation("tone", "adjust.tone", &[("exposure", 0.4), ("contrast", 20.0)])]);
    let prep = prepare(&d, &p.source, &Assets::new(), None).unwrap();
    assert!(prep.skipped.is_empty());
    (d, prep)
}

fn plain(p: &Pyramid) -> Prepared {
    prepare(&EditDocument::new(), &p.source, &Assets::new(), None).unwrap()
}

fn off() -> Sharpen {
    Sharpen { level: SharpenLevel::Off, medium: Medium::Screen }
}

fn settings(format: Format, bit_depth: u8) -> ExportSettings {
    ExportSettings { format, bit_depth, sharpen: off(), ..Default::default() }
}

fn run(p: &Pyramid, prep: &Prepared, s: &ExportSettings, dir: &TempDir, stem: &str) -> Exported {
    let photo = Photo { pyramid: p, prep, exif: &Exif::default() };
    export(&env(), &photo, s, &dir.out(), stem, &CancelToken::new(), &|_| {}).unwrap()
}

/// 读回来的文件：RGB，统一成 16 位的编码值（8 位的 ×257）
struct Back {
    width: u32,
    height: u32,
    depth: u8,
    px: Vec<u16>,
    icc: Vec<u8>,
    exif: Vec<u8>,
}

fn riff(data: &[u8], id: &[u8; 4]) -> Option<Vec<u8>> {
    assert_eq!(&data[..4], b"RIFF");
    assert_eq!(u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize + 8, data.len(), "RIFF 总长不对");
    let mut at = 12;
    while at + 8 <= data.len() {
        let n = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
        if &data[at..at + 4] == id {
            return Some(data[at + 8..at + 8 + n].to_vec());
        }
        at += 8 + n + n % 2;
    }
    None
}

/// JPEG 里某种标记、以 `tag` 开头的段，去掉 `tag`
fn jpeg_segment(data: &[u8], marker: u8, tag: &[u8]) -> Option<Vec<u8>> {
    let mut at = 2;
    while data[at + 1] != 0xDA {
        let n = usize::from(u16::from_be_bytes([data[at + 2], data[at + 3]]));
        if data[at + 1] == marker && data[at + 4..].starts_with(tag) {
            return Some(data[at + 4 + tag.len()..at + 2 + n].to_vec());
        }
        at += 2 + n;
    }
    None
}

fn read_back(path: &Path) -> Back {
    let data = std::fs::read(path).unwrap();
    let wide = |v: &[u8]| v.iter().map(|&b| u16::from(b) * 257).collect::<Vec<_>>();
    match path.extension().unwrap().to_str().unwrap() {
        "png" => {
            let mut r = png::Decoder::new(std::io::Cursor::new(&data)).read_info().unwrap();
            let mut buf = vec![0; r.output_buffer_size().unwrap()];
            let info = r.next_frame(&mut buf).unwrap();
            assert_eq!(info.color_type, png::ColorType::Rgb);
            let depth = if info.bit_depth == png::BitDepth::Sixteen { 16 } else { 8 };
            let px = if depth == 16 {
                buf.as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b)).collect()
            } else {
                wide(&buf)
            };
            let i = r.info();
            Back {
                width: info.width,
                height: info.height,
                depth,
                px,
                icc: i.icc_profile.clone().unwrap().into_owned(),
                exif: i.exif_metadata.clone().unwrap().into_owned(),
            }
        }
        "tif" => {
            use tiff::{decoder::DecodingResult, tags::Tag};
            let mut r = tiff::decoder::Decoder::new(std::io::Cursor::new(&data)).unwrap();
            let (width, height) = r.dimensions().unwrap();
            let icc = r.get_tag_u8_vec(Tag::IccProfile).unwrap();
            let (depth, px) = match r.read_image().unwrap() {
                DecodingResult::U8(v) => (8, wide(&v)),
                DecodingResult::U16(v) => (16, v),
                _ => panic!("意外的像素类型"),
            };
            // TIFF 本身就是那套目录结构，整个文件直接交给读取器
            Back { width, height, depth, px, icc, exif: data }
        }
        "jpg" => {
            use zune_jpeg::{JpegDecoder, zune_core::bytestream::ZCursor};
            let mut d = JpegDecoder::new(ZCursor::new(&data));
            let px = wide(&d.decode().unwrap());
            let (w, h) = d.dimensions().unwrap();
            Back {
                width: w as u32,
                height: h as u32,
                depth: 8,
                px,
                icc: d.icc_profile().unwrap(),
                exif: jpeg_segment(&data, 0xE1, b"Exif\0\0").unwrap(),
            }
        }
        "webp" => {
            let (mut w, mut h) = (0, 0);
            // SAFETY: 传入的指针和长度来自同一个切片；返回的内存用完由 WebPFree 释放
            let px = unsafe {
                let p = libwebp_sys::WebPDecodeRGB(data.as_ptr(), data.len(), &mut w, &mut h);
                assert!(!p.is_null(), "WebP 解不开");
                let v = wide(std::slice::from_raw_parts(p, w as usize * h as usize * 3));
                libwebp_sys::WebPFree(p.cast());
                v
            };
            Back {
                width: w as u32,
                height: h as u32,
                depth: 8,
                px,
                icc: riff(&data, b"ICCP").unwrap(),
                exif: riff(&data, b"EXIF").unwrap(),
            }
        }
        e => panic!("{e}"),
    }
}

/// 内核直接出的全尺寸结果，按位深量化
fn kernel(p: &Pyramid, prep: &Prepared, space: OutputSpace, depth: u8) -> Vec<u16> {
    let t = OutputTransform::builtin(space);
    let mut out = Vec::new();
    render_tiles(p, prep, &t, tile_rows(p.source.width), 0, |_, _, px| {
        if depth == 16 {
            out.extend(to_rgba16(px).as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1], c[2]]));
        } else {
            let d = to_rgba8(px.len() as u32, 1, px).data;
            out.extend(d.as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1], c[2]]).map(|v| u16::from(v) * 257));
        }
        Ok(())
    })
    .unwrap();
    out
}

/// 色彩配置里除去生成时间和跟着它变的校验号
fn undated(mut icc: Vec<u8>) -> Vec<u8> {
    icc[24..36].fill(0);
    icc[84..100].fill(0);
    icc
}

fn rgba(px: &[u16]) -> Vec<[f32; 4]> {
    px.as_chunks::<3>()
        .0
        .iter()
        .map(|c| [f32::from(c[0]) / 65535.0, f32::from(c[1]) / 65535.0, f32::from(c[2]) / 65535.0, 1.0])
        .collect()
}

// ---------------------------------------------------------------- V1 V2

/// 一张当作 RAW 的图：`cell` 见方的色块，从很暗到远超过白，含饱和色（会触发显示曲线里的向灰靠拢）
fn raw(cell: u32) -> SourceImage {
    use shimmer_core::source::{RawColor, SourceColor, SourceLayout};
    const HUES: [[f32; 3]; 6] =
        [[1.0; 3], [1.0, 0.05, 0.02], [0.1, 1.0, 0.1], [0.05, 0.1, 1.0], [1.0, 0.7, 0.05], [0.9, 0.1, 1.0]];
    let (w, h) = (cell * 8, cell * 6);
    let px = |x: u32, y: u32| {
        let level = ((x / cell) as f32 * 1.5 - 8.0).exp2();
        let [r, g, b] = HUES[(y / cell) as usize].map(|v| v * level);
        [r, g, b, 1.0]
    };
    let data: Vec<f32> = (0..h).flat_map(|y| (0..w).flat_map(move |x| px(x, y))).collect();
    let color = RawColor {
        as_shot_mul: [1.0; 3],
        cam_to_working: shimmer_core::color::to_f32(&shimmer_core::color::IDENTITY),
        xyz_to_cam: None,
        monochrome: false,
    };
    SourceImage::new(w, h, SourceLayout::RgbaF32, SourceColor::Raw(color), Arc::new(data)).unwrap()
}

/// RAW 的显示曲线在目标空间里做、缩放和锐化在工作空间里做：缩放、锐化之后，色块中间的颜色仍与内核出的相同
#[test]
fn raw_缩放和锐化后颜色与内核一致() {
    let dir = TempDir::new("raw-look");
    let p = pyramid(raw(32));
    let prep = plain(&p);
    assert!(prep.raw_look);
    for space in ColorSpace::ALL {
        let mut s = ExportSettings { color_space: space, ..settings(Format::Png, 16) };
        s.sharpen = Sharpen { level: SharpenLevel::High, medium: Medium::Screen };
        s.size.mode = SizeMode::Percent;
        s.size.value = 50;
        let back = read_back(run(&p, &prep, &s, &dir, "raw").path.as_path());
        let full = kernel(&p, &prep, space.output(), 16);
        assert_eq!((back.width, back.height), (128, 96));
        for by in 0..6usize {
            for bx in 0..8usize {
                let small = ((by * 16 + 8) * 128 + bx * 16 + 8) * 3;
                let big = ((by * 32 + 16) * 256 + bx * 32 + 16) * 3;
                for c in 0..3 {
                    let (a, b) = (back.px[small + c], full[big + c]);
                    assert!(a.abs_diff(b) <= 24, "{space:?} 第 {by} 行第 {bx} 块：{a} {b}");
                }
            }
        }
    }
}

#[test]
fn v1_无损格式与内核逐像素相同() {
    let dir = TempDir::new("lossless");
    for (name, src) in [("ramps", synth::ramps()), ("checker", synth::checker()), ("raw", raw(16))] {
        let p = pyramid(src);
        let (_, prep) = edited(&p);
        for space in ColorSpace::ALL {
            let mut cases = vec![settings(Format::Png, 8), settings(Format::Png, 16)];
            for depth in [8, 16] {
                for tiff_compress in [false, true] {
                    cases.push(ExportSettings { tiff_compress, ..settings(Format::Tiff, depth) });
                }
            }
            cases.push(ExportSettings { webp_lossless: true, ..settings(Format::Webp, 8) });
            for mut s in cases {
                s.color_space = space;
                let done = run(&p, &prep, &s, &dir, name);
                let back = read_back(done.path.as_path());
                let what = format!("{name} {:?} {} 位 {space:?} 压缩 {}", s.format, s.depth(), s.tiff_compress);
                assert_eq!(
                    (back.width, back.height, back.depth),
                    (p.source.width, p.source.height, s.depth()),
                    "{what}"
                );
                assert!(back.px == kernel(&p, &prep, space.output(), s.depth()), "{what}：像素不同");
                assert!(undated(back.icc) == undated(space.output().icc().unwrap()), "{what}：内嵌配置不对");
                assert_eq!(done.bytes, std::fs::metadata(done.path.as_path()).unwrap().len());
            }
        }
    }
}

#[test]
fn 隔几秒再导出一次_文件完全相同() {
    let dir = TempDir::new("same");
    let p = pyramid(synth::checker());
    let (_, prep) = edited(&p);
    let all =
        [settings(Format::Jpeg, 8), settings(Format::Png, 8), settings(Format::Tiff, 16), settings(Format::Webp, 8)];
    let once = || all.each_ref().map(|s| std::fs::read(run(&p, &prep, s, &dir, "same").path.as_path()).unwrap());
    let first = once();
    // 色彩配置的生成时间精确到秒
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(first == once());
}

/// 像照片那样有粗有细的纹理，颜色缓慢变化
fn texture() -> SourceImage {
    let (w, h) = (320u32, 240u32);
    let data = (0..w * h)
        .flat_map(|i| {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let t = 0.5
                + 0.2 * (x * 0.05 + y * 0.03).sin()
                + 0.12 * (x * 0.6 - y * 0.4).sin()
                + 0.08 * (x * 1.9 + y * 1.3).sin();
            let warm = 0.15 * (x / w as f32 - 0.5);
            [(t + warm) * 0.5, t * 0.5, (t - warm) * 0.5, 1.0]
        })
        .collect();
    SourceImage::from_rgba_f32(w, h, data).unwrap()
}

#[test]
fn v1_有损格式的误差在容差内() {
    let dir = TempDir::new("lossy");
    let mut bad = Vec::new();
    for (name, src) in [("ramps", synth::ramps()), ("checker", synth::checker()), ("texture", texture())] {
        let p = pyramid(src);
        let (_, prep) = edited(&p);
        let want = rgba(&kernel(&p, &prep, OutputSpace::Srgb, 8));
        for (format, tolerance) in [(Format::Webp, WEBP_TOLERANCE), (Format::Jpeg, JPEG_TOLERANCE)] {
            let mut last = u64::MAX;
            for (quality, max_de, min_ssim) in tolerance {
                let s = ExportSettings { quality, ..settings(format, 8) };
                let done = run(&p, &prep, &s, &dir, name);
                let back = read_back(done.path.as_path());
                let d = compare::diff(back.width, back.height, &want, &rgba(&back.px));
                let what = format!("{format:?} {name} 质量 {quality}");
                eprintln!("{what}：{} 字节，平均 ΔE {:.3}，SSIM {:.5}", done.bytes, d.mean_de, d.ssim);
                if d.mean_de > max_de || d.ssim < min_ssim {
                    bad.push(format!("{what}：{d:?}"));
                }
                // 大片纯色的色卡例外：最高质量下平坦的块几乎不占字节，WebP 反而更小
                assert!(name == "checker" || done.bytes < last, "{what}：质量降低，文件应当变小");
                last = done.bytes;
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// (质量, 平均 ΔE2000 上限, 亮度 SSIM 下限)。依据是首次实测（libwebp 1.6.0）三张图里最差的值，约留三成余地：
/// ΔE 0.972 / 1.246 / 1.957（都在 texture），SSIM 0.9785 / 0.9752 / 0.9485（都在 checker）。
/// WebP 有损的颜色只存一半分辨率，色卡上不同颜色紧挨着的边会串色，SSIM 因此在最高质量下也到不了 0.99
const WEBP_TOLERANCE: [(u8, f64, f64); 3] = [(100, 1.25, 0.972), (90, 1.6, 0.968), (60, 2.5, 0.934)];
/// JPEG 同样取三张图里最差的（都在 texture），ΔE 0.618 / 1.162 / 2.345，SSIM 0.9987（ramps）/ 0.9896 / 0.9169，约留一成余地
const JPEG_TOLERANCE: [(u8, f64, f64); 3] = [(100, 0.7, 0.997), (90, 1.3, 0.987), (60, 2.6, 0.907)];

/// 按文件里内嵌的配置，用 Little CMS 把像素转成 Lab，四种色彩空间应当得到同样的颜色。
#[test]
fn v2_四种色彩空间按内嵌配置转回来一致() {
    // 都在 sRGB 色域以内的颜色，四种空间都放得下
    let (w, h) = (64u32, 48u32);
    let to_working = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
    let mut data = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let v = [x as f32 / w as f32, y as f32 / h as f32, (x + y) as f32 / (w + h) as f32];
            data.extend(color::apply(&to_working, v.map(|c| color::srgb_decode(0.1 + 0.8 * c))));
            data.push(1.0);
        }
    }
    let p = pyramid(SourceImage::from_rgba_f32(w, h, data).unwrap());
    let prep = plain(&p);
    let dir = TempDir::new("spaces");
    let lab = |back: &Back| -> Vec<[f64; 3]> {
        use lcms2::{Intent, PixelFormat, Profile, Transform};
        let from = Profile::new_icc(&back.icc).unwrap();
        let to =
            Profile::new_lab4_context(lcms2::GlobalContext::new(), &lcms2::CIExyY { x: 0.3457, y: 0.3585, Y: 1.0 })
                .unwrap();
        let t: Transform<[u16; 3], [f64; 3]> =
            Transform::new(&from, PixelFormat::RGB_16, &to, PixelFormat::Lab_DBL, Intent::RelativeColorimetric)
                .unwrap();
        let src: Vec<[u16; 3]> = back.px.as_chunks::<3>().0.to_vec();
        let mut out = vec![[0.0; 3]; src.len()];
        t.transform_pixels(&src, &mut out);
        out
    };
    let mut reference: Option<Vec<[f64; 3]>> = None;
    for space in ColorSpace::ALL {
        for format in [Format::Tiff, Format::Png] {
            let s = ExportSettings { color_space: space, ..settings(format, 16) };
            let got = lab(&read_back(run(&p, &prep, &s, &dir, "c").path.as_path()));
            let Some(want) = &reference else {
                reference = Some(got);
                continue;
            };
            let worst = got.iter().zip(want).map(|(a, b)| compare::delta_e2000(*a, *b)).fold(0.0, f64::max);
            eprintln!("{space:?} {format:?}：最大 ΔE {worst:.4}");
            assert!(worst < 0.3, "{space:?} {format:?}：{worst}");
        }
    }
}

// ---------------------------------------------------------------- V3 V4

#[test]
fn v3_同时导出同名文件_全都在_谁也没盖掉谁() {
    let dir = TempDir::new("race");
    let p = Arc::new(pyramid(synth::ramps()));
    // 用户自己放在这里的原图，和导出的名字、格式都一样
    let original = dir.0.join("photo.png");
    std::fs::write(&original, b"this is the original photo").unwrap();
    let n = 12;
    let (gate, out) = (Barrier::new(n), dir.out());
    let mut paths: Vec<PathBuf> = std::thread::scope(|t| {
        let hs: Vec<_> = (0..n)
            .map(|i| {
                let (p, gate, out) = (p.clone(), &gate, out.clone());
                t.spawn(move || {
                    // 每个线程各用一个访问层，和两个窗口各自导出一样；内容不同，认得出是谁的
                    let env = env();
                    let mut d = EditDocument::new();
                    d.layers[0] = adjustment_layer(
                        "base",
                        vec![operation("tone", "adjust.tone", &[("exposure", i as f64 * 0.1)])],
                    );
                    let prep = prepare(&d, &p.source, &Assets::new(), None).unwrap();
                    let photo = Photo { pyramid: &p, prep: &prep, exif: &Exif::default() };
                    let s = settings(Format::Png, 8);
                    gate.wait();
                    let done = export(&env, &photo, &s, &out, "photo", &CancelToken::new(), &|_| {}).unwrap();
                    assert!(
                        read_back(done.path.as_path()).px == kernel(&p, &prep, OutputSpace::Srgb, 8),
                        "{i} 被盖掉了"
                    );
                    done.path.as_path().to_path_buf()
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), n);
    assert_eq!(std::fs::read(&original).unwrap(), b"this is the original photo");
    let mut want: Vec<String> = (1..=n).map(|i| format!("photo-{i}.png")).chain(["photo.png".into()]).collect();
    want.sort();
    assert_eq!(dir.names(), want);
}

/// 满是杂色，怎么压都大：四种格式写出来都不止一块（1 MB）
fn noise() -> SourceImage {
    let edge = 1600u32;
    let mut seed = 0x9E37_79B9_u32;
    let data = (0..edge * edge * 4)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            if i % 4 == 3 { 1.0 } else { (seed >> 16) as f32 / 65535.0 }
        })
        .collect();
    SourceImage::from_rgba_f32(edge, edge, data).unwrap()
}

#[test]
fn v4_任何一步出错或取消都不留文件() {
    let p = pyramid(synth::ramps());
    let prep = plain(&p);
    let big = pyramid(noise());
    let big_prep = plain(&big);
    let all =
        [settings(Format::Jpeg, 8), settings(Format::Png, 16), settings(Format::Tiff, 16), settings(Format::Webp, 8)];
    use std::io::ErrorKind as K;
    // 第三项：前面几次照常，之后才出错
    let faults: [(&str, BackendOp, u32, K, Reason); 8] = [
        ("建临时文件被拒绝", BackendOp::CreateWrite, 0, K::PermissionDenied, Reason::PermissionDenied),
        ("第一次写盘就满", BackendOp::WriteAt, 0, K::StorageFull, Reason::NoSpace),
        ("写到一半断开", BackendOp::WriteAt, 1, K::HostUnreachable, Reason::Offline),
        ("落盘失败", BackendOp::SyncWrite, 0, K::StorageFull, Reason::NoSpace),
        ("出图前试着换名字就被拒绝", BackendOp::Link, 0, K::PermissionDenied, Reason::PermissionDenied),
        ("写完了换名字被拒绝", BackendOp::Link, 1, K::PermissionDenied, Reason::PermissionDenied),
        ("文件夹没了", BackendOp::CreateWrite, 0, K::NotFound, Reason::FolderMissing),
        ("文件夹建不出来", BackendOp::CreateDir, 0, K::PermissionDenied, Reason::PermissionDenied),
    ];
    for (what, op, after, kind, want) in faults {
        for s in &all {
            let dir = TempDir::new("fault");
            let fb = Arc::new(FaultBackend::default());
            // 换名字：硬链接被拒绝后会退回普通改名，那一步也要失败
            let ops: &[BackendOp] = if op == BackendOp::Link { &[BackendOp::Link, BackendOp::Rename] } else { &[op] };
            fb.add_rule(Rule::new(Fault::Fail(kind)).ops(ops).after(after));
            let env = Env { fs: Fs::with_backend(fb.clone(), FsConfig::default()), hooks: ExportHooks::default() };
            let half = op == BackendOp::WriteAt && after > 0;
            let (pyramid, prep) = if half { (&big, &big_prep) } else { (&p, &prep) };
            let photo = Photo { pyramid, prep, exif: &Exif::default() };
            let e = export(&env, &photo, s, &dir.out(), "a", &CancelToken::new(), &|_| {}).unwrap_err();
            assert_eq!(e.reason, want, "{what} {:?}：{e}", s.format);
            let writes = fb.accesses().iter().filter(|a| a.op == BackendOp::WriteAt).count();
            match (op, after) {
                // 真的写进去过一块，不是第一次就失败
                (BackendOp::WriteAt, 1) => assert_eq!(writes, 2, "{what} {:?}", s.format),
                (BackendOp::Link, 0) => assert_eq!(writes, 0, "{what} {:?}：不该等到写完", s.format),
                (BackendOp::Link, _) => assert!(writes > 0, "{what} {:?}", s.format),
                _ => {}
            }
            assert_eq!(dir.names(), Vec::<String>::new(), "{what} {:?}", s.format);
        }
    }
    // 取消：出图途中和压缩途中
    for s in &all {
        for at in [0.0, 0.6, 0.9] {
            let dir = TempDir::new("cancel");
            let cancel = CancelToken::new();
            let photo = Photo { pyramid: &p, prep: &prep, exif: &Exif::default() };
            let r = export(&env(), &photo, s, &dir.out(), "a", &cancel, &|v| {
                if v >= at {
                    cancel.cancel();
                }
            });
            assert_eq!(r.unwrap_err().reason, Reason::Cancelled, "{:?} {at}", s.format);
            assert_eq!(dir.names(), Vec::<String>::new(), "{:?} {at}", s.format);
        }
    }
}

/// 硬链接和平台的改名都不行的位置：出图之前就说，不退回会替换文件的做法
#[test]
fn v4_位置不支持安全写入时提前说() {
    let p = pyramid(synth::ramps());
    let prep = plain(&p);
    let dir = TempDir::new("unsupported");
    let fb = Arc::new(FaultBackend::default());
    fb.add_rule(Rule::new(Fault::Fail(std::io::ErrorKind::Unsupported)).ops(&[BackendOp::Link]));
    let hooks = ExportHooks {
        rename_no_replace: Some(|_, _| Err(std::io::ErrorKind::Unsupported.into())),
        ..Default::default()
    };
    let env = Env { fs: Fs::with_backend(fb, FsConfig::default()), hooks };
    let photo = Photo { pyramid: &p, prep: &prep, exif: &Exif::default() };
    let s = settings(Format::Jpeg, 8);
    let e = export(&env, &photo, &s, &dir.out(), "a", &CancelToken::new(), &|_| panic!("不该开始出图")).unwrap_err();
    assert_eq!(e.reason, Reason::UnsupportedFolder);
    assert!(dir.names().is_empty());
}

#[test]
fn v4_写入卡住时取消能马上返回() {
    let p = pyramid(synth::ramps());
    let prep = plain(&p);
    let dir = TempDir::new("stuck");
    let fb = Arc::new(FaultBackend::default());
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_secs(4))).ops(&[BackendOp::WriteAt]));
    let env = Env { fs: Fs::with_backend(fb, FsConfig::default()), hooks: ExportHooks::default() };
    let cancel = CancelToken::new();
    let photo = Photo { pyramid: &p, prep: &prep, exif: &Exif::default() };
    let t = std::time::Instant::now();
    let e = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            cancel.cancel();
        });
        export(&env, &photo, &settings(Format::Tiff, 16), &dir.out(), "a", &cancel, &|_| {}).unwrap_err()
    });
    assert_eq!(e.reason, Reason::Cancelled);
    assert!(t.elapsed() < Duration::from_secs(8), "{:?}", t.elapsed());
    assert!(!dir.names().iter().any(|n| n.ends_with(".tif")), "{:?}", dir.names());
}

#[test]
fn v4_空间不够时提前说() {
    let p = pyramid(synth::ramps());
    let prep = plain(&p);
    let dir = TempDir::new("space");
    let env = Env {
        fs: Fs::new(FsConfig::default()),
        hooks: ExportHooks { free_space: Some(|_| Ok(1000)), ..Default::default() },
    };
    let photo = Photo { pyramid: &p, prep: &prep, exif: &Exif::default() };
    let s = ExportSettings { tiff_compress: false, ..settings(Format::Tiff, 16) };
    let e = export(&env, &photo, &s, &dir.out(), "a", &CancelToken::new(), &|_| panic!("不该开始出图")).unwrap_err();
    assert_eq!(e.reason, Reason::NoSpace);
    assert!(dir.names().is_empty());
}

#[test]
fn 目标文件夹不存在时建出来() {
    let p = pyramid(synth::ramps());
    let prep = plain(&p);
    let dir = TempDir::new("mkdir");
    let sub = ExportDir::new(dir.0.join("甲/乙"));
    let photo = Photo { pyramid: &p, prep: &prep, exif: &Exif::default() };
    let done = export(&env(), &photo, &settings(Format::Jpeg, 8), &sub, "照片", &CancelToken::new(), &|_| {});
    assert!(done.unwrap().path.as_path().ends_with("甲/乙/照片.jpg"));
}

// ---------------------------------------------------------------- V5

fn e(tag: u16, kind: u16, data: &[u8]) -> Entry {
    Entry { tag, kind, data: data.to_vec() }
}

/// 什么都带着的拍摄信息，每一项隐私内容都有认得出的标记
fn rich() -> Exif {
    let mut all = Exif {
        ifd0: vec![
            Entry::ascii(0x010E, "DESCRIPTION-mark"),
            Entry::ascii(0x010F, "TestMaker"),
            Entry::ascii(0x0110, "TestModel X"),
            Entry::short(0x0112, 6),
            Entry::ascii(0x013B, "ARTIST-mark"),
            Entry::ascii(0x8298, "COPYRIGHT-mark"),
            Entry::ascii(0xC614, "DNGMODEL-mark"),
            e(0xC634, Entry::BYTE, b"DNGPRIVATE-mark"),
        ],
        exif: vec![
            Entry::rational(0x829A, 1, 250),
            Entry::rational(0x829D, 28, 10),
            Entry::short(0x8827, 400),
            Entry::ascii(0x9003, "2026:05:04 03:02:01"),
            Entry::rational(0x920A, 35, 1),
            e(0x927C, Entry::UNDEFINED, b"MAKERNOTE-mark"),
            e(0x9286, Entry::UNDEFINED, b"ASCII\0\0\0COMMENT-mark"),
            Entry::ascii(0xA420, "UNIQUEID-mark"),
            Entry::ascii(0xA430, "OWNER-mark"),
            Entry::ascii(0xA431, "BODYSERIAL-mark"),
            Entry::ascii(0xA434, "Lens 35mm"),
            Entry::ascii(0xA435, "LENSSERIAL-mark"),
            Entry::ascii(0xA500, "FUTURE-mark"),
        ],
        gps: vec![Entry::ascii(1, "N"), e(2, Entry::RATIONAL, &[7; 24]), Entry::ascii(0x1D, "GPSDATE-mark")],
    };
    // 厂商型号字段后面藏东西
    all.ifd0[1].data.extend(b"HIDDEN-mark\0");
    all
}

fn contains(data: &[u8], needle: &str) -> bool {
    data.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// 老软件按 Latin-1、GBK 写的文字不是 UTF-8："全部保留"原样带走，别的档照旧不要
#[test]
fn v5_不是_utf8_的文字_全部保留时按原样() {
    let p = pyramid(synth::ramps());
    let prep = plain(&p);
    let dir = TempDir::new("exif-bytes");
    let (latin, gbk) = (b"Ren\xE9 M\xFCller", b"\xD5\xC5\xC8\xFD"); // "René Müller"、"张三"
    let src = Exif {
        ifd0: vec![
            e(0x010F, Entry::ASCII, b"Mak\xE9r\0"),
            e(0x013B, Entry::ASCII, &[&latin[..], b" \0HIDDEN-mark\0"].concat()),
            e(0x8298, Entry::ASCII, &[&gbk[..], b"\0"].concat()),
        ],
        exif: vec![e(0xA434, Entry::ASCII, b"L\xE9ns\0"), e(0xA430, Entry::ASCII, b"  \0")],
        gps: Vec::new(),
    };
    for format in Format::ALL {
        for mode in [MetadataMode::All, MetadataMode::Shooting] {
            let s = ExportSettings { metadata: mode, ..settings(format, 8) };
            let photo = Photo { pyramid: &p, prep: &prep, exif: &src };
            let done = export(&env(), &photo, &s, &dir.out(), "m", &CancelToken::new(), &|_| {}).unwrap();
            let back = read::read(&mut read_back(done.path.as_path()).exif.as_slice());
            let get = |v: &[Entry], t: u16| v.iter().find(|e| e.tag == t).map(|e| e.data.clone());
            let kept = |text: &[u8]| (mode == MetadataMode::All).then(|| [text, b"\0"].concat());
            let what = format!("{format:?} {mode:?}");
            assert_eq!(get(&back.ifd0, 0x013B), kept(latin), "{what}");
            assert_eq!(get(&back.ifd0, 0x8298), kept(gbk), "{what}");
            assert_eq!(get(&back.ifd0, 0x010F), kept(b"Mak\xE9r"), "{what}");
            assert_eq!(get(&back.exif, 0xA434), kept(b"L\xE9ns"), "{what}");
            assert_eq!(get(&back.exif, 0xA430), None, "{what}：空的不写");
            assert!(!contains(&std::fs::read(done.path.as_path()).unwrap(), "HIDDEN-mark"), "{what}");
        }
    }
}

/// 照片不可信：CR3 里写一个大到加起来会溢出的长度，当作没有拍摄信息，不能崩溃
#[test]
fn 拍摄信息的位置大到溢出_当作读不到() {
    let dir = TempDir::new("exif-overflow");
    let path = dir.0.join("bad.cr3");
    for size in [u64::MAX, u64::MAX - 4, u64::MAX - (64 << 10)] {
        let mut data = b"\0\0\0\x01ftyp".to_vec();
        data.extend(size.to_be_bytes());
        data.extend([0; 64]);
        std::fs::write(&path, data).unwrap();
        assert_eq!(read_exif(&env().fs, &SourcePath::new(&path), &CancelToken::new()), Exif::default());
    }
}

#[test]
fn v5_拍摄信息三档() {
    let p = pyramid(synth::ramps());
    let prep = plain(&p);
    let dir = TempDir::new("exif");
    let src = rich();
    const PRIVATE: [&str; 14] = [
        "DESCRIPTION",
        "ARTIST",
        "COPYRIGHT",
        "DNGMODEL",
        "DNGPRIVATE",
        "MAKERNOTE",
        "COMMENT",
        "UNIQUEID",
        "OWNER",
        "BODYSERIAL",
        "LENSSERIAL",
        "FUTURE",
        "GPSDATE",
        "HIDDEN",
    ];
    for format in Format::ALL {
        for mode in [MetadataMode::All, MetadataMode::Shooting, MetadataMode::None] {
            let s = ExportSettings { metadata: mode, ..settings(format, 8) };
            let photo = Photo { pyramid: &p, prep: &prep, exif: &src };
            let done = export(&env(), &photo, &s, &dir.out(), "m", &CancelToken::new(), &|_| {}).unwrap();
            let file = std::fs::read(done.path.as_path()).unwrap();
            let back = read::read(&mut read_back(done.path.as_path()).exif.as_slice());
            let find = |v: &[Entry], t: u16| v.iter().find(|e| e.tag == t).cloned();
            let what = format!("{format:?} {mode:?}");
            // 每一档都有：软件名和版本、转正后的方向、成片的尺寸
            let software = find(&back.ifd0, 0x0131).unwrap();
            assert!(software.text().unwrap().starts_with("Shimmer "), "{what}");
            assert_eq!(find(&back.ifd0, 0x0112), Some(Entry::short(0x0112, 1)), "{what}");
            assert_eq!(find(&back.exif, 0xA002), Some(Entry::long(0xA002, p.source.width)), "{what}");
            let keeps = mode != MetadataMode::None;
            for (dir, tag) in [
                (&back.ifd0, 0x010F),
                (&back.ifd0, 0x0110),
                (&back.exif, 0x829A),
                (&back.exif, 0x9003),
                (&back.exif, 0xA434),
            ] {
                assert_eq!(find(dir, tag).is_some(), keeps, "{what} {tag:04X}");
            }
            assert_eq!(back.gps.is_empty(), mode != MetadataMode::All, "{what}");
            let found: Vec<_> = PRIVATE.iter().filter(|m| contains(&file, &format!("{m}-mark"))).copied().collect();
            if mode == MetadataMode::All {
                // 厂商私有块和原文件自己的结构字段，哪一档都不带
                assert_eq!(
                    found,
                    [
                        "DESCRIPTION",
                        "ARTIST",
                        "COPYRIGHT",
                        "COMMENT",
                        "UNIQUEID",
                        "OWNER",
                        "BODYSERIAL",
                        "LENSSERIAL",
                        "FUTURE",
                        "GPSDATE"
                    ],
                    "{what}"
                );
            } else {
                assert_eq!(found, Vec::<&str>::new(), "{what}");
                assert!(find(&back.ifd0, 0x8825).is_none(), "{what}：不该有位置目录");
            }
            if mode == MetadataMode::None {
                assert!(!contains(&file, "TestM") && !contains(&file, "2026:05:04"), "{what}");
            }
        }
    }
}

// ---------------------------------------------------------------- V6 和边界

#[test]
fn v6_尺寸与锐化的金样() {
    let mut out: Vec<Outcome> = Vec::new();
    let dir = TempDir::new("golden");
    let size = |mode, value, enlarge| Size { mode, value, enlarge };
    let screen = |level| Sharpen { level, medium: Medium::Screen };
    let print = |level| Sharpen { level, medium: Medium::Print };
    use SharpenLevel as L;
    use SizeMode::*;
    let cases: [(&str, &str, bool, Size, Sharpen); 7] = [
        ("resize_long_edge", "色卡缩到长边 151（奇数），不锐化", true, size(LongEdge, 151, false), off()),
        ("resize_percent_ramps", "渐变缩到 37%，不锐化", false, size(Percent, 37, false), off()),
        ("enlarge", "色卡放大到 140%，不锐化", true, size(Percent, 140, true), off()),
        ("sharpen_screen_low", "色卡长边 151，屏幕低锐化（默认档）", true, size(LongEdge, 151, false), screen(L::Low)),
        ("sharpen_screen_high", "色卡长边 151，屏幕高锐化", true, size(LongEdge, 151, false), screen(L::High)),
        ("sharpen_print_medium", "色卡原尺寸，打印中锐化", true, size(Original, 0, false), print(L::Medium)),
        ("sharpen_ramps", "渐变 50%，打印高锐化：平缓处不应起变化", false, size(Percent, 50, false), print(L::High)),
    ];
    for (case, text, checker, size, sharpen) in cases {
        let p = pyramid(if checker { synth::checker() } else { synth::ramps() });
        let prep = plain(&p);
        let s = ExportSettings { size, sharpen, ..settings(Format::Png, 16) };
        let back = read_back(run(&p, &prep, &s, &dir, case).path.as_path());
        out.push(golden::check(
            "export",
            case,
            text,
            back.width,
            back.height,
            &rgba(&back.px),
            Tolerance::SYNTHETIC,
            Depth::Eight,
        ));
    }
    golden::assert_all(&out);
}

#[test]
fn v6_极端尺寸都能导出_结果是有限的数() {
    let dir = TempDir::new("odd");
    for (w, h) in [(1u32, 1u32), (1, 700), (3000, 1), (7, 5), (2, 2)] {
        let data = (0..w * h).flat_map(|i| [(i % 7) as f32 * 0.2, 0.5, (i % 3) as f32 * 0.4, 1.0]).collect();
        let p = pyramid(SourceImage::from_rgba_f32(w, h, data).unwrap());
        let prep = plain(&p);
        for (mode, value) in [(SizeMode::Original, 0), (SizeMode::Percent, 33), (SizeMode::Percent, 300)] {
            for format in Format::ALL {
                let s = ExportSettings {
                    size: Size { mode, value, enlarge: true },
                    sharpen: Sharpen { level: SharpenLevel::High, medium: Medium::Print },
                    ..settings(format, 16)
                };
                let done = run(&p, &prep, &s, &dir, "o");
                let back = read_back(done.path.as_path());
                assert_eq!((back.width, back.height), s.target_size(w, h).unwrap(), "{w}x{h} {mode:?} {format:?}");
            }
        }
    }
}

/// 缩小时分块的方式不影响结果：高图（很多块）和它的一段应当对得上，由"逐行 = 整张"间接保证——
/// 这里核对进度单调、结束在 1，以及大比例缩小时不会一次要太多行。
#[test]
fn 进度单调_大比例缩小也正常() {
    let (w, h) = (4096u32, 3000u32);
    let data = (0..w * h)
        .flat_map(|i| [0.2 + 0.3 * (i % w) as f32 / w as f32, 0.2 + 0.1 * (i / w) as f32 / h as f32, 0.2, 1.0])
        .collect();
    let p = pyramid(SourceImage::from_rgba_f32(w, h, data).unwrap());
    let prep = plain(&p);
    let dir = TempDir::new("progress");
    let seen = std::sync::Mutex::new(vec![0.0f32]);
    let s = ExportSettings {
        size: Size { mode: SizeMode::LongEdge, value: 20, enlarge: false },
        ..settings(Format::Png, 8)
    };
    let photo = Photo { pyramid: &p, prep: &prep, exif: &Exif::default() };
    let done =
        export(&env(), &photo, &s, &dir.out(), "p", &CancelToken::new(), &|v| seen.lock().unwrap().push(v)).unwrap();
    assert_eq!((done.width, done.height), (20, 15));
    let seen = seen.into_inner().unwrap();
    assert!(seen.windows(2).all(|w| w[0] <= w[1]) && seen.len() > 5 && seen.last() == Some(&1.0), "{seen:?}");
    // 横向渐变缩小后仍是渐变
    let px = read_back(done.path.as_path()).px;
    assert!((1..20).all(|x| px[x * 3] > px[(x - 1) * 3]));
}

#[test]
fn 透明的地方衬白底() {
    let data = [[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 0.5]].concat();
    let p = pyramid(SourceImage::from_rgba_f32(3, 1, data).unwrap());
    let dir = TempDir::new("alpha");
    let px = read_back(run(&p, &plain(&p), &settings(Format::Png, 8), &dir, "a").path.as_path()).px;
    assert_eq!((px[0], px[3]), (65535, 0));
    // 线性空间里各一半，sRGB 编码约 188
    assert!((i32::from(px[6] / 257) - 188).abs() <= 1, "{}", px[6] / 257);
}
