//! JPEG、PNG、TIFF 经子进程解码：格式、位深、色彩配置文件、方向。V8 的配置文件往返也在这里。

mod common;

use common::{PngSpec, be16, decoder, jpeg, pattern_rgb8, png, tiff_rgb16};
use shimmer_core::color;
use shimmer_core::output::{OutputSpace, OutputTransform};
use shimmer_core::source::{SourceImage, SourceLayout};
use shimmer_decode::{CancelToken, Decoded, Failure, Want};

fn decode(data: &[u8], hint: &str) -> Decoded {
    let mut d = decoder();
    match d.decode_bytes(data, hint, Want::Image, &CancelToken::new()) {
        Ok(img) => img,
        Err(e) => panic!("解码失败：{e}"),
    }
}

fn pixels(img: &Decoded) -> (SourceImage, Vec<[f32; 4]>) {
    let src = img.to_source().unwrap();
    let plane = src.read_rect(0, 0, src.width, src.height).unwrap();
    (src, plane.data)
}

/// 工作空间 → 目标空间的 8 位值
fn encode8(t: &OutputTransform, p: [f32; 4]) -> [u8; 3] {
    t.encode([p[0], p[1], p[2]]).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn max_diff8(a: &[u8], b: &[u8]) -> u8 {
    a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0)
}

/// 16×16×16 个均匀分布的 8 位颜色，排成 64×64
fn cube_colors() -> Vec<u8> {
    let mut v = Vec::new();
    for r in 0..16u32 {
        for g in 0..16u32 {
            for b in 0..16u32 {
                v.extend([r * 17, g * 17, b * 17].map(|c| c as u8));
            }
        }
    }
    v
}

#[test]
fn 没有配置文件的_png_按_srgb() {
    let data = pattern_rgb8(64, 48);
    let img = decode(&png(PngSpec::rgb8(64, 48, &data)), "png");
    assert_eq!((img.width, img.height), (64, 48));
    assert_eq!(img.meta.profile_source, "assumed_srgb");
    assert_eq!(img.meta.source_format, "8 位 RGB");
    let (src, px) = pixels(&img);
    assert_eq!(src.layout, SourceLayout::RgbaF32);
    assert!(!src.is_raw());
    let t = OutputTransform::builtin(OutputSpace::Srgb);
    let back: Vec<u8> = px.iter().flat_map(|p| encode8(&t, *p)).collect();
    assert!(max_diff8(&back, &data) <= 1);
    assert!(px.iter().all(|p| p[3] == 1.0));

    // 带 sRGB 块、带 sRGB 配置文件的结果与没有时一致
    let with_chunk = decode(&png(PngSpec { srgb: true, ..PngSpec::rgb8(64, 48, &data) }), "png");
    assert_eq!(with_chunk.meta.profile_source, "srgb_chunk");
    let with_icc =
        decode(&png(PngSpec { icc: Some(OutputSpace::Srgb.icc().unwrap()), ..PngSpec::rgb8(64, 48, &data) }), "png");
    assert_eq!(with_icc.meta.profile_source, "icc");
    for other in [with_chunk, with_icc] {
        let (_, q) = pixels(&other);
        let worst =
            px.iter().zip(&q).flat_map(|(a, b)| (0..3).map(move |c| (a[c] - b[c]).abs())).fold(0.0f32, f32::max);
        assert!(worst < 2e-3, "{worst}");
    }
}

/// V8：sRGB、Display P3、Adobe RGB、ProPhoto 的配置文件嵌进 PNG（8 位）和 TIFF（16 位），
/// 解码到工作空间再按同一空间编码回去，8 位误差不超过 1。
#[test]
fn 配置文件往返误差不超过一() {
    let data = cube_colors();
    let data16: Vec<u16> = data.iter().map(|&v| u16::from(v) * 257).collect();
    for space in [OutputSpace::Srgb, OutputSpace::DisplayP3, OutputSpace::AdobeRgb, OutputSpace::ProPhoto] {
        let icc = space.icc().unwrap();
        let t = OutputTransform::builtin(space);
        let from_icc = OutputTransform::from_icc(&icc, space.name()).unwrap();
        let png_file = png(PngSpec { icc: Some(icc.clone()), ..PngSpec::rgb8(64, 64, &data) });
        let tiff_file = tiff_rgb16(64, 64, &data16, Some(&icc), None);
        for (file, hint) in [(png_file, "png"), (tiff_file, "tif")] {
            let img = decode(&file, hint);
            assert_eq!(img.meta.profile_source, "icc", "{}", space.name());
            let (_, px) = pixels(&img);
            for transform in [&t, &from_icc] {
                let back: Vec<u8> = px.iter().flat_map(|p| encode8(transform, *p)).collect();
                let worst = max_diff8(&back, &data);
                let at = back.iter().zip(&data).position(|(x, y)| x.abs_diff(*y) == worst).unwrap_or(0) / 3 * 3;
                assert!(
                    worst <= 1,
                    "{} {hint} {}：最大误差 {worst}，原值 {:?}，往返 {:?}，工作空间 {:?}",
                    space.name(),
                    transform.name,
                    &data[at..at + 3],
                    &back[at..at + 3],
                    px[at / 3]
                );
            }
        }
    }
}

#[test]
fn 宽色域的颜色不被截断() {
    // ProPhoto 的纯绿在 Rec.2020 之外：工作空间里应出现负值，而不是被截成色域边界
    let data = [0u8, 255, 0].repeat(16);
    let icc = OutputSpace::ProPhoto.icc().unwrap();
    let img = decode(&png(PngSpec { icc: Some(icc), ..PngSpec::rgb8(4, 4, &data) }), "png");
    let raw = img.data.bytes();
    let floats: Vec<f32> = raw.as_chunks::<4>().0.iter().map(|&b| f32::from_ne_bytes(b)).collect();
    assert!(floats[0] < -0.01 || floats[2] < -0.01, "{:?}", &floats[..4]);
}

#[test]
fn png_的_gama_按指定的曲线() {
    let data: Vec<u8> = (0..=255u8).flat_map(|v| [v, v, v]).collect();
    let img = decode(&png(PngSpec { gamma: Some(1.0 / 1.8), ..PngSpec::rgb8(16, 16, &data) }), "png");
    assert_eq!(img.meta.profile_source, "gama_chrm");
    let (_, px) = pixels(&img);
    for (i, p) in px.iter().enumerate() {
        let want = (i as f32 / 255.0).powf(1.8);
        // 灰色在两个空间里都是灰色，亮度不变
        assert!((p[1] - want).abs() < 2e-3, "{i}: {} vs {want}", p[1]);
    }
}

#[test]
fn 十六位灰度加透明() {
    let (w, h) = (32u32, 8u32);
    let mut values = Vec::new();
    for y in 0..h {
        for x in 0..w {
            values.extend([(x * 2000) as u16, (y * 9000) as u16]);
        }
    }
    let spec =
        PngSpec { color: png::ColorType::GrayscaleAlpha, depth: png::BitDepth::Sixteen, ..PngSpec::rgb8(w, h, &[]) };
    let bytes = be16(&values);
    let img = decode(&png(PngSpec { data: &bytes, ..spec }), "png");
    assert_eq!(img.meta.source_format, "16 位 灰度+透明");
    let (_, px) = pixels(&img);
    for (i, p) in px.iter().enumerate() {
        assert!((p[0] - p[1]).abs() < 1e-4 && (p[1] - p[2]).abs() < 1e-4, "灰色要保持中性");
        let want = color::srgb_decode(f32::from(values[i * 2]) / 65535.0);
        assert!((p[1] - want).abs() < 1e-3);
        assert!((p[3] - f32::from(values[i * 2 + 1]) / 65535.0).abs() < 1e-6);
    }
}

#[test]
fn 浮点_tiff_按线性_srgb_且不截断() {
    let data: Vec<f32> = vec![0.0, 0.5, 1.0, 3.0, 3.0, 3.0, 0.18, 0.18, 0.18, -1.0, f32::NAN, 0.25];
    let img = decode(&common::tiff_rgb_f32(4, 1, &data), "tif");
    assert_eq!(img.meta.profile_source, "assumed_linear_srgb");
    let (_, px) = pixels(&img);
    let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
    let want = color::apply(&m, [0.0, 0.5, 1.0]);
    for c in 0..3 {
        assert!((px[0][c] - want[c]).abs() < 1e-3);
    }
    assert!((px[1][1] - 3.0).abs() < 1e-3, "超过 1 的值要保留：{:?}", px[1]);
    assert!((px[2][1] - 0.18).abs() < 1e-3);
    assert!(px[3].iter().all(|v| v.is_finite()), "NaN 不能进工作空间");
}

#[test]
fn 按_exif_方向转正() {
    // 4×2 的图，每个像素不同
    let (w, h) = (4u32, 2u32);
    let data: Vec<u8> = (0..w * h).flat_map(|i| [(i * 30) as u8, 0, 0]).collect();
    // 工作空间是 Rec.2020，要先转回 sRGB 再看红色通道
    let srgb = OutputTransform::builtin(OutputSpace::Srgb);
    let red_at = |px: &[[f32; 4]], i: usize| u32::from(encode8(&srgb, px[i])[0]);
    let check = |img: Decoded, o: u16, what: &str| {
        assert_eq!(img.meta.orientation, o);
        let (src, px) = pixels(&img);
        // 原图左上角 (0,0) 的位置
        let (ow, oh) = if o >= 5 { (h, w) } else { (w, h) };
        assert_eq!((src.width, src.height), (ow, oh), "{what} 方向 {o}");
        let (x, y) = match o {
            3 => (ow - 1, oh - 1),
            6 => (ow - 1, 0),
            8 => (0, oh - 1),
            _ => (0, 0),
        };
        assert!(red_at(&px, (y * ow + x) as usize) <= 2, "{what} 方向 {o}");
        // 原图第二个像素 (1,0)
        let (x, y) = match o {
            3 => (ow - 2, oh - 1),
            6 => (ow - 1, 1),
            8 => (0, oh - 2),
            _ => (1, 0),
        };
        let v = red_at(&px, (y * ow + x) as usize);
        let all: Vec<u32> = (0..px.len()).map(|i| red_at(&px, i)).collect();
        assert!(v.abs_diff(30) <= 3, "{what} 方向 {o}：{v}，全部 {all:?}");
    };
    for o in [1u16, 3, 6, 8] {
        let file = png(PngSpec { exif: Some(common::exif_orientation(o)), ..PngSpec::rgb8(w, h, &data) });
        check(decode(&file, "png"), o, "png");
        let jpg = jpeg::encode(w, h, 3, &data, &[jpeg::exif_app(&common::exif_orientation(o))]);
        check(decode(&jpg, "jpg"), o, "jpeg");
        let data16: Vec<u16> = data.iter().map(|&v| u16::from(v) * 257).collect();
        check(decode(&tiff_rgb16(w, h, &data16, None, Some(o)), "tif"), o, "tiff");
    }
}

#[test]
fn jpeg_带配置文件() {
    let data = pattern_rgb8(48, 40);
    let icc = OutputSpace::DisplayP3.icc().unwrap();
    let img = decode(&jpeg::encode(48, 40, 3, &data, &[jpeg::icc_app(&icc)]), "jpg");
    assert_eq!(img.meta.format, shimmer_decode::proto::Format::Jpeg);
    assert_eq!(img.meta.profile_source, "icc");
    let (_, px) = pixels(&img);
    let t = OutputTransform::builtin(OutputSpace::DisplayP3);
    let back: Vec<u8> = px.iter().flat_map(|p| encode8(&t, *p)).collect();
    // JPEG 有损（测试编码器的量化步长是 2）
    assert!(max_diff8(&back, &data) <= 4, "{}", max_diff8(&back, &data));
}

#[test]
fn 灰度_jpeg_是中性灰() {
    let data: Vec<u8> = (0..64 * 8).map(|i| (i % 64 * 4) as u8).collect();
    let img = decode(&jpeg::encode(64, 8, 1, &data, &[]), "jpg");
    let (_, px) = pixels(&img);
    for p in &px {
        assert!((p[0] - p[1]).abs() < 1e-3 && (p[1] - p[2]).abs() < 1e-3);
    }
}

#[test]
fn cmyk_明确报不支持() {
    let cmyk = vec![50u8; 16 * 16 * 4];
    let mut d = decoder();
    for (file, hint) in [(jpeg::encode(16, 16, 4, &cmyk, &[]), "jpg"), (common::tiff_cmyk8(16, 16), "tif")] {
        match d.decode_bytes(&file, hint, Want::Image, &CancelToken::new()) {
            Err(Failure::Rejected { code, .. }) => assert_eq!(code, -300001, "{hint}"),
            other => panic!("{hint}：{:?}", other.map(|i| i.width)),
        }
    }
}

#[test]
fn 坏的配置文件按_srgb_并提示() {
    let data = pattern_rgb8(16, 16);
    let mut icc = OutputSpace::DisplayP3.icc().unwrap();
    icc.truncate(60);
    let img = decode(&png(PngSpec { icc: Some(icc), ..PngSpec::rgb8(16, 16, &data) }), "png");
    assert_eq!(img.meta.profile_source, "assumed_srgb");
    assert_eq!(img.meta.warnings.len(), 1);
}

#[test]
fn 扩展名与内容不符时以内容为准() {
    let data = pattern_rgb8(16, 16);
    let img = decode(&png(PngSpec::rgb8(16, 16, &data)), "jpg");
    assert_eq!(img.meta.format, shimmer_decode::proto::Format::Png);
    let img = decode(&jpeg::encode(16, 16, 3, &data, &[]), "nef");
    assert_eq!(img.meta.format, shimmer_decode::proto::Format::Jpeg);
}

#[test]
fn 非_raw_不能取内嵌预览() {
    let data = pattern_rgb8(16, 16);
    let mut d = decoder();
    let r = d.decode_bytes(&png(PngSpec::rgb8(16, 16, &data)), "png", Want::JpegPreview, &CancelToken::new());
    assert!(matches!(r, Err(Failure::Rejected { .. })), "{:?}", r.map(|i| i.width));
}

/// V10：从文件打开时只读，文件内容和修改时间都不变；只读文件也能打开
#[test]
fn 打开照片不改动原文件() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shimmer-decode-readonly");
    std::fs::create_dir_all(&dir).unwrap();
    let data = pattern_rgb8(40, 30);
    let mut d = decoder();
    for (name, file) in [
        ("a.png", png(PngSpec::rgb8(40, 30, &data))),
        ("b.jpg", jpeg::encode(40, 30, 3, &data, &[])),
        ("c.tif", tiff_rgb16(40, 30, &vec![1000; 3600], None, None)),
    ] {
        let path = dir.join(name);
        if path.exists() {
            let mut p = std::fs::metadata(&path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            std::fs::set_permissions(&path, p).unwrap();
        }
        std::fs::write(&path, &file).unwrap();
        let mut p = std::fs::metadata(&path).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&path, p).unwrap();
        let before =
            (common::sha256_hex(&std::fs::read(&path).unwrap()), std::fs::metadata(&path).unwrap().modified().unwrap());
        let img = d.decode_file(&path, Want::Image, &CancelToken::new()).unwrap();
        assert_eq!((img.width, img.height), (40, 30));
        let after =
            (common::sha256_hex(&std::fs::read(&path).unwrap()), std::fs::metadata(&path).unwrap().modified().unwrap());
        assert_eq!(before, after, "{name}");
    }
    let missing = d.decode_file(&dir.join("不存在.png"), Want::Image, &CancelToken::new());
    assert!(matches!(missing, Err(Failure::Io(_))));
}

/// 缩略图（给图库缓存）：从字节和从流出图结果相同；扩展名说是 RAW 但内容是 JPEG 时，取不到预览就整图解码
#[test]
fn 从字节出缩略图() {
    let (w, h) = (64u32, 48u32);
    let data: Vec<u8> = (0..w * h).flat_map(|_| [200u8, 100, 50]).collect();
    let file = png(PngSpec::rgb8(w, h, &data));
    let mut d = decoder();
    let t = d.thumbnail_bytes(&file, "png", 32, &CancelToken::new()).unwrap();
    assert_eq!((t.width, t.height, t.from_preview), (32, 24, false));
    assert_eq!(t.format, shimmer_decode::proto::Format::Png);
    assert!(t.rgba.as_chunks::<4>().0.iter().all(|p| max_diff8(p, &[200, 100, 50, 255]) <= 1), "{:?}", &t.rgba[..4]);
    let mut reader = std::io::Cursor::new(file.clone());
    let r = d.thumbnail_reader(&mut reader, "png", 32, 1 << 20, &CancelToken::new()).unwrap();
    assert_eq!(r, t);
    // 不放大
    let big = d.thumbnail_bytes(&file, "png", 4096, &CancelToken::new()).unwrap();
    assert_eq!((big.width, big.height), (w, h));
    // 超过上限
    let mut reader = std::io::Cursor::new(file);
    assert!(matches!(d.thumbnail_reader(&mut reader, "png", 32, 10, &CancelToken::new()), Err(Failure::Io(_))));
    let j = d.thumbnail_bytes(&jpeg::encode(w, h, 3, &data, &[]), "nef", 16, &CancelToken::new()).unwrap();
    assert_eq!((j.width, j.height, j.from_preview), (16, 12, false));
    assert_eq!(j.format, shimmer_decode::proto::Format::Jpeg);
}

/// 截断的 JPEG：照样打开（缺的部分是灰色，和以前一样），但要有一条"数据不完整"的提示；完整的 JPEG 没有提示
#[test]
fn 截断的_jpeg_照样打开但有提示() {
    let (w, h) = (256u32, 192u32);
    let data = pattern_rgb8(w, h);
    let full = jpeg::encode(w, h, 3, &data, &[]);
    let complete = decode(&full, "jpg");
    assert!(complete.meta.warnings.is_empty(), "{:?}", complete.meta.warnings);
    let (_, whole) = pixels(&complete);

    for keep in [full.len() * 6 / 10, full.len() / 3] {
        let img = decode(&full[..keep], "jpg");
        assert_eq!((img.width, img.height), (w, h));
        assert!(img.meta.warnings.iter().any(|w| w.contains("不完整")), "截到 {keep} 字节：{:?}", img.meta.warnings);
        // 前面的行和完整的图相同（解码结果与以前的宽松模式一致）
        let (_, px) = pixels(&img);
        assert_eq!(px[..w as usize * 8], whole[..w as usize * 8]);
    }
}
