//! JPEG、PNG、TIFF：解码 → 按照片的色彩配置文件转到工作空间（线性 Rec.2020，32 位浮点 RGBA）→ 按 EXIF 方向转正。
//!
//! 没有配置文件时：8、16 位按 sRGB，浮点按线性 sRGB。照片里的配置文件可能是坏的，只在本进程里解析。

use std::io::Cursor;
use std::time::Instant;

use lcms2::{
    ColorSpaceSignature, InfoType, Intent, Locale, PixelFormat, Profile, Tag, TagSignature, ToneCurve, Transform,
};
use shimmer_core::color;
use shimmer_decode::proto::{Format, Layout, Meta};

use crate::{Failed, Job, code, ms, orient};

/// 解出来、还没转色彩空间的像素
enum Samples {
    U8(Vec<u8>),
    U16(Vec<u16>),
    F32(Vec<f32>),
}

struct Decoded {
    width: u32,
    height: u32,
    /// 1 灰、2 灰+透明、3 RGB、4 RGBA
    channels: usize,
    samples: Samples,
    /// 浮点数据（没有配置文件时按线性处理）
    float: bool,
    icc: Option<Vec<u8>>,
    /// PNG 没有 ICC 时的 sRGB 块、gAMA、cHRM
    png_color: Option<PngColor>,
    orientation: u16,
    source_format: String,
    /// 解码时的提示（如 JPEG 数据不完整）
    warning: Option<&'static str>,
}

/// JPEG 数据不完整时给用户的提示（照片照样打开，缺的部分是灰色）
const JPEG_INCOMPLETE: &str = "照片数据不完整（文件可能被截断或已损坏），缺失的部分显示为灰色";

#[derive(Clone, Copy)]
struct PngColor {
    srgb: bool,
    gamma: Option<f32>,
    /// 白点、红、绿、蓝的 xy
    chromaticities: Option<[[f64; 2]; 4]>,
}

fn corrupt(stage: &'static str) -> impl Fn(String) -> Failed {
    move |m| (stage, code::CORRUPT, m)
}

pub fn decode(job: &Job, data: &[u8], format: Format) -> Result<(), Failed> {
    let started = Instant::now();
    job.progress("open");
    let image = match format {
        Format::Jpeg => jpeg(job, data)?,
        Format::Png => png(job, data)?,
        Format::Tiff => tiff(job, data)?,
        Format::Raw => unreachable!("RAW 走 raw.rs"),
    };
    let mut meta =
        Meta { format, orientation: image.orientation, source_format: image.source_format.clone(), ..Meta::default() };
    meta.warnings.extend(image.warning.map(String::from));
    meta.timings.open_ms = ms(started);

    let started = Instant::now();
    job.progress("convert");
    let (profile, source, description, warning) = input_profile(&image);
    meta.profile_source = source.into();
    meta.profile_description = description;
    meta.warnings.extend(warning);
    let working = shimmer_core::output::working_profile().map_err(|e| ("color", code::COLOR, e.to_string()))?;
    let transform: Transform<[f32; 3], [f32; 3]> =
        Transform::new(&profile, PixelFormat::RGB_FLT, &working, PixelFormat::RGB_FLT, Intent::Perceptual)
            .map_err(|e| ("color", code::COLOR, e.to_string()))?;

    let (w, h) = (image.width, image.height);
    let (ow, oh) = orient::size(image.orientation, w, h);
    let mut out = job.request_output(u64::from(w) * u64::from(h) * 16)?;
    let dst = out.floats_mut();
    let mut rgb = vec![[0.0f32; 3]; w as usize];
    let mut alpha = vec![1.0f32; w as usize];
    let mut lin = vec![[0.0f32; 3]; w as usize];
    for y in 0..h {
        if y % 512 == 0 && y > 0 {
            job.progress("convert");
        }
        read_row(&image, y as usize, &mut rgb, &mut alpha);
        transform.transform_pixels(&rgb, &mut lin);
        for x in 0..w {
            let (nx, ny) = orient::map(image.orientation, x, y, w, h);
            let i = (ny as usize * ow as usize + nx as usize) * 4;
            let c = lin[x as usize];
            let clean = |v: f32| if v.is_finite() { v } else { 0.0 };
            dst[i..i + 4].copy_from_slice(&[clean(c[0]), clean(c[1]), clean(c[2]), alpha[x as usize]]);
        }
    }
    meta.timings.convert_ms = ms(started);
    drop(out);
    job.done(ow, oh, Layout::RgbaF32, meta);
    Ok(())
}

fn read_row(image: &Decoded, y: usize, rgb: &mut [[f32; 3]], alpha: &mut [f32]) {
    let n = image.channels;
    let w = image.width as usize;
    let start = y * w * n;
    let get = |i: usize| -> f32 {
        match &image.samples {
            Samples::U8(v) => f32::from(v[i]) / 255.0,
            Samples::U16(v) => f32::from(v[i]) / 65535.0,
            Samples::F32(v) => v[i],
        }
    };
    for x in 0..w {
        let p = start + x * n;
        let (c, a) = match n {
            1 => ([get(p); 3], 1.0),
            2 => ([get(p); 3], get(p + 1)),
            3 => ([get(p), get(p + 1), get(p + 2)], 1.0),
            _ => ([get(p), get(p + 1), get(p + 2)], get(p + 3)),
        };
        rgb[x] = c.map(|v| if v.is_finite() { v } else { 0.0 });
        alpha[x] = if a.is_finite() { a.clamp(0.0, 1.0) } else { 1.0 };
    }
}

/// 输入配置文件、来源、描述、给用户的提示
fn input_profile(image: &Decoded) -> (Profile, &'static str, String, Option<String>) {
    let float = image.float;
    let assumed = || {
        if float {
            (linear_srgb(), "assumed_linear_srgb", String::new(), None)
        } else {
            (Profile::new_srgb(), "assumed_srgb", String::new(), None)
        }
    };
    if let Some(icc) = &image.icc {
        let parsed = Profile::new_icc(icc).ok().and_then(|p| {
            let description =
                p.info(InfoType::Description, Locale::none()).unwrap_or_default().chars().take(100).collect::<String>();
            match p.color_space() {
                ColorSpaceSignature::RgbData => Some((p, description)),
                // 灰度配置文件：用它的曲线和 sRGB 基色组一个 RGB 配置文件，灰色仍是灰色
                ColorSpaceSignature::GrayData if image.channels <= 2 => match p.read_tag(TagSignature::GrayTRCTag) {
                    Tag::ToneCurve(c) => {
                        let c = c.to_owned();
                        rgb_profile(color::SRGB, [&c, &c, &c]).map(|p| (p, description))
                    }
                    _ => None,
                },
                _ => None,
            }
        });
        return match parsed {
            Some((p, d)) => (p, "icc", d, None),
            None => {
                let (p, s, d, _) = assumed();
                (p, s, d, Some("照片里的色彩配置文件无法使用，已按 sRGB 处理".into()))
            }
        };
    }
    if let Some(png) = image.png_color {
        if png.srgb {
            return (Profile::new_srgb(), "srgb_chunk", String::new(), None);
        }
        if png.gamma.is_some() || png.chromaticities.is_some() {
            let primaries = match png.chromaticities {
                Some([white, red, green, blue]) => color::Primaries { white, red, green, blue },
                None => color::SRGB,
            };
            let curve = match png.gamma {
                Some(g) => ToneCurve::new(1.0 / f64::from(g)),
                None => srgb_curve(),
            };
            if let Some(p) = rgb_profile(primaries, [&curve, &curve, &curve]) {
                return (p, "gama_chrm", String::new(), None);
            }
            let (p, s, d, _) = assumed();
            return (p, s, d, Some("照片的 gAMA、cHRM 信息不合理，已按 sRGB 处理".into()));
        }
    }
    assumed()
}

fn srgb_curve() -> ToneCurve {
    ToneCurve::new_parametric(4, &[2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045]).expect("sRGB 曲线")
}

fn linear_srgb() -> Profile {
    let c = ToneCurve::new(1.0);
    rgb_profile(color::SRGB, [&c, &c, &c]).expect("线性 sRGB")
}

fn rgb_profile(p: color::Primaries, curves: [&ToneCurve; 3]) -> Option<Profile> {
    let ok =
        |xy: [f64; 2]| xy.iter().all(|v| v.is_finite()) && xy[1] > 1e-6 && xy[0] >= 0.0 && xy[0] + xy[1] <= 1.0 + 1e-6;
    if ![p.white, p.red, p.green, p.blue].into_iter().all(ok) {
        return None;
    }
    let xyy = |xy: [f64; 2]| lcms2::CIExyY { x: xy[0], y: xy[1], Y: 1.0 };
    let triple = lcms2::CIExyYTRIPLE { Red: xyy(p.red), Green: xyy(p.green), Blue: xyy(p.blue) };
    Profile::new_rgb(&xyy(p.white), &triple, &curves).ok()
}

fn bit_label(samples: &Samples) -> &'static str {
    match samples {
        Samples::U8(_) => "8 位",
        Samples::U16(_) => "16 位",
        Samples::F32(_) => "32 位",
    }
}

fn channel_label(channels: usize) -> &'static str {
    match channels {
        1 => "灰度",
        2 => "灰度+透明",
        3 => "RGB",
        _ => "RGBA",
    }
}

fn finish(mut d: Decoded, job: &Job) -> Result<Decoded, Failed> {
    let expect = d.width as usize * d.height as usize * d.channels;
    let len = match &d.samples {
        Samples::U8(v) => v.len(),
        Samples::U16(v) => v.len(),
        Samples::F32(v) => v.len(),
    };
    if len < expect {
        return Err(("decode", code::CORRUPT, "decoded data is shorter than the image".into()));
    }
    job.check_pixels(d.width, d.height)?;
    d.source_format = format!("{} {}", bit_label(&d.samples), channel_label(d.channels));
    Ok(d)
}

/// 一遍 JPEG 解码的结果：宽、高、ICC、EXIF 方向、RGB 像素
type JpegPass = (u32, u32, Option<Vec<u8>>, u16, Vec<u8>);

/// 一遍 JPEG 解码没成功
enum JpegError {
    /// 文件头解析失败
    Header(zune_jpeg::errors::DecodeErrors),
    /// 像素解码失败
    Decode(zune_jpeg::errors::DecodeErrors),
    /// 不支持、太大：换一种模式也一样，直接报
    Final(Failed),
}

fn jpeg_pass(job: &Job, data: &[u8], strict: bool) -> Result<JpegPass, JpegError> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;

    let options = DecoderOptions::default()
        .set_max_width(65535)
        .set_max_height(65535)
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_strict_mode(strict);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().map_err(JpegError::Header)?;
    let info = decoder.info().ok_or(JpegError::Final(("open", code::CORRUPT, "missing JPEG header".to_string())))?;
    if matches!(decoder.input_colorspace(), Some(ColorSpace::CMYK | ColorSpace::YCCK)) {
        return Err(JpegError::Final(("open", code::UNSUPPORTED, "CMYK JPEG is not supported".into())));
    }
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    job.check_pixels(width, height).map_err(JpegError::Final)?;
    let icc = decoder.icc_profile().filter(|p| !p.is_empty());
    let orientation = decoder.exif().map_or(1, |e| orient::from_exif(e));
    job.progress("decode");
    let pixels = decoder.decode().map_err(JpegError::Decode)?;
    Ok((width, height, icc, orientation, pixels))
}

/// 严格模式下这些错误表示数据没到结尾就断了（宽松模式会把缺的部分填成灰色、照样返回）。
/// zune-jpeg 0.5 没有单独的"数据不完整"错误，只能认文字：读到文件末尾后位缓冲不再补充，
/// 才会出现 "Code length … more than bits left …"（遇到标记时会补零，不会出现）。
/// 升级 zune-jpeg 后这些文字可能变，`tests\raster.rs` 的截断测试会发现。
fn jpeg_truncated(e: &zune_jpeg::errors::DecodeErrors) -> bool {
    use zune_jpeg::errors::DecodeErrors;
    match e {
        DecodeErrors::ExhaustedData | DecodeErrors::IoErrors(_) => true,
        DecodeErrors::FormatStatic(m) => m.contains("Premature end"),
        DecodeErrors::Format(m) => m.contains("No more bytes") || m.contains("more than bits left"),
        _ => false,
    }
}

/// 先按严格模式解：完整的 JPEG 一遍就成（结果和宽松模式相同）。严格模式报错时再按宽松模式（和以前一样）解一遍；
/// 严格模式报的是"数据没到结尾就断了"时，照片照样打开，加一条提示。
fn jpeg(job: &Job, data: &[u8]) -> Result<Decoded, Failed> {
    let mut warning = None;
    let (width, height, icc, orientation, pixels) = match jpeg_pass(job, data, true) {
        Ok(pass) => pass,
        Err(JpegError::Final(f)) => return Err(f),
        Err(strict) => match jpeg_pass(job, data, false) {
            Ok(pass) => {
                if matches!(&strict, JpegError::Decode(e) if jpeg_truncated(e)) {
                    warning = Some(JPEG_INCOMPLETE);
                }
                pass
            }
            Err(JpegError::Final(f)) => return Err(f),
            Err(JpegError::Header(e)) => return Err(corrupt("open")(e.to_string())),
            Err(JpegError::Decode(e)) => return Err(corrupt("decode")(e.to_string())),
        },
    };
    let gray_icc = icc
        .as_deref()
        .and_then(|p| Profile::new_icc(p).ok())
        .is_some_and(|p| p.color_space() == ColorSpaceSignature::GrayData);
    let d = Decoded {
        width,
        height,
        channels: 3,
        samples: Samples::U8(pixels),
        float: false,
        // 灰度 JPEG 已被展开成 RGB；它的灰度配置文件按 RGB 处理会被拒绝，这里按通道数 1 的规则处理
        icc: icc.filter(|_| !gray_icc),
        png_color: None,
        orientation,
        source_format: String::new(),
        warning,
    };
    let mut d = finish(d, job)?;
    if gray_icc {
        d.source_format.push_str("（灰度配置文件按 sRGB 处理）");
    }
    Ok(d)
}

fn png(job: &Job, data: &[u8]) -> Result<Decoded, Failed> {
    let limits = png::Limits { bytes: usize::try_from(job.options.max_output_bytes).unwrap_or(usize::MAX) };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(data), limits);
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|e| e.to_string()).map_err(corrupt("open"))?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    job.check_pixels(width, height)?;
    let icc = info.icc_profile.as_ref().map(|p| p.to_vec());
    let orientation = info.exif_metadata.as_ref().map_or(1, |e| orient::from_exif(e));
    let chromaticities = info.chrm_chunk.map(|c| {
        let xy = |p: (png::ScaledFloat, png::ScaledFloat)| [f64::from(p.0.into_value()), f64::from(p.1.into_value())];
        [xy(c.white), xy(c.red), xy(c.green), xy(c.blue)]
    });
    let gamma = info.gama_chunk.map(|g| g.into_value()).filter(|g| g.is_finite() && (0.01..=10.0).contains(g));
    let png_color = PngColor { srgb: info.srgb.is_some(), gamma, chromaticities };
    let size = reader.output_buffer_size().ok_or(("open", code::TOO_LARGE, "image is too large".to_string()))?;
    let mut buf = vec![0u8; size];
    job.progress("decode");
    let frame = reader.next_frame(&mut buf).map_err(|e| e.to_string()).map_err(corrupt("decode"))?;
    let channels = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err(("decode", code::UNSUPPORTED, "indexed PNG was not expanded".into())),
    };
    let row = width as usize * channels;
    let samples = match frame.bit_depth {
        png::BitDepth::Eight => {
            // 每行可能有填充，按行复制
            let mut v = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                v.extend_from_slice(&buf[y * frame.line_size..y * frame.line_size + row]);
            }
            Samples::U8(v)
        }
        png::BitDepth::Sixteen => {
            let mut v = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                let line = &buf[y * frame.line_size..y * frame.line_size + row * 2];
                v.extend(line.as_chunks::<2>().0.iter().map(|&b| u16::from_be_bytes(b)));
            }
            Samples::U16(v)
        }
        _ => return Err(("decode", code::UNSUPPORTED, "unexpected PNG bit depth".into())),
    };
    drop(buf);
    finish(
        Decoded {
            width,
            height,
            channels,
            samples,
            float: false,
            icc,
            png_color: Some(png_color),
            orientation,
            source_format: String::new(),
            warning: None,
        },
        job,
    )
}

fn tiff(job: &Job, data: &[u8]) -> Result<Decoded, Failed> {
    use tiff::decoder::{Decoder, DecodingResult, Limits};
    use tiff::tags::Tag as TiffTag;
    use tiff::{ColorType, TiffError};

    let open = |e: TiffError| ("open", code::CORRUPT, e.to_string());
    let mut limits = Limits::default();
    limits.decoding_buffer_size = usize::try_from(job.options.max_output_bytes).unwrap_or(usize::MAX);
    limits.intermediate_buffer_size = 512 << 20;
    limits.ifd_value_size = 32 << 20; // ICC 配置文件可能有几 MB
    let mut decoder = Decoder::new(Cursor::new(data)).map_err(open)?.with_limits(limits);
    let (width, height) = decoder.dimensions().map_err(open)?;
    job.check_pixels(width, height)?;
    let (channels, bits) = match decoder.colortype().map_err(open)? {
        ColorType::Gray(b) => (1, b),
        ColorType::GrayA(b) => (2, b),
        ColorType::RGB(b) => (3, b),
        ColorType::RGBA(b) => (4, b),
        other => return Err(("open", code::UNSUPPORTED, format!("TIFF color type {other:?} is not supported"))),
    };
    if !matches!(bits, 8 | 16 | 32 | 64) {
        return Err(("open", code::UNSUPPORTED, format!("TIFF with {bits} bits per sample is not supported")));
    }
    let icc = decoder.get_tag_u8_vec(TiffTag::IccProfile).ok().filter(|p| !p.is_empty());
    let orientation = decoder
        .find_tag_unsigned::<u16>(TiffTag::Orientation)
        .ok()
        .flatten()
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1);
    job.progress("decode");
    let result = decoder.read_image().map_err(|e| ("decode", code::CORRUPT, e.to_string()))?;
    let float = matches!(result, DecodingResult::F16(_) | DecodingResult::F32(_) | DecodingResult::F64(_));
    let samples = match result {
        DecodingResult::U8(v) => Samples::U8(v),
        DecodingResult::U16(v) => Samples::U16(v),
        DecodingResult::U32(v) => {
            Samples::F32(v.into_iter().map(|x| (f64::from(x) / f64::from(u32::MAX)) as f32).collect())
        }
        DecodingResult::F16(v) => Samples::F32(v.into_iter().map(|x| x.to_f32()).collect()),
        DecodingResult::F32(v) => Samples::F32(v),
        DecodingResult::F64(v) => Samples::F32(v.into_iter().map(|x| x as f32).collect()),
        _ => return Err(("decode", code::UNSUPPORTED, "signed or 64-bit integer TIFF is not supported".into())),
    };
    finish(
        Decoded {
            width,
            height,
            channels,
            samples,
            float,
            icc,
            png_color: None,
            orientation,
            source_format: String::new(),
            warning: None,
        },
        job,
    )
}
