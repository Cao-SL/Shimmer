//! RAW：LibRaw 去马赛克，输出线性 Rec.2020、拍摄白平衡、16 位；附上改白平衡要用的相机矩阵。

use std::sync::Arc;
use std::time::Instant;

use shimmer_core::color;
use shimmer_decode::proto::{Format, Layout, Meta, RawColor};
use shimmer_raw_sys::{Raw, WARN_BAD_CAMERA_WB};

use crate::{Failed, Job, code, ms, orient, similar};

fn at(stage: &'static str) -> impl Fn(shimmer_raw_sys::Error) -> Failed {
    move |e| (stage, e.code, e.message)
}

/// LibRaw 的进度回调：阶段变了或隔 0.2 秒才发一次心跳，免得刷屏
fn heartbeat<'a>(job: &'a Job) -> shimmer_raw_sys::Progress<'a> {
    let mut last: Option<(String, Instant)> = None;
    Box::new(move |stage: &str, _: i32, _: i32| {
        let due = last.as_ref().is_none_or(|(s, t)| s != stage || t.elapsed().as_millis() >= 200);
        if due {
            job.progress(stage);
            last = Some((stage.to_string(), Instant::now()));
        }
        true
    })
}

/// 只取内嵌 JPEG 预览，原样交给主进程
pub fn preview(job: &Job, data: &[u8]) -> Result<(), Failed> {
    let mut raw = Raw::open(data, job.options.max_raw_memory_mb, heartbeat(job)).map_err(at("open"))?;
    let info = raw.info();
    let (jpeg, width, height) = raw.jpeg_preview().map_err(at("preview"))?;
    let mut out = job.request_output(jpeg.len() as u64)?;
    out.bytes_mut().copy_from_slice(jpeg);
    drop(out);
    let meta = Meta {
        format: Format::Raw,
        make: info.make,
        model: info.model,
        decoder: info.decoder,
        orientation: orient::from_libraw_flip(info.flip),
        ..Meta::default()
    };
    job.done(width, height, Layout::Jpeg, meta);
    Ok(())
}

pub fn decode(job: &Job, data: &[u8]) -> Result<(), Failed> {
    let started = Instant::now();
    let mut raw = Raw::open(data, job.options.max_raw_memory_mb, heartbeat(job)).map_err(at("open"))?;
    let mut meta = Meta { format: Format::Raw, ..Meta::default() };
    meta.timings.open_ms = ms(started);
    let info = raw.info();
    job.check_pixels(info.width, info.height)?;

    // 内嵌预览要在解包之前取，并复制出来：之后的调用会让 LibRaw 的缓冲失效
    let preview: Option<Vec<u8>> =
        if job.options.check_preview { raw.jpeg_preview().ok().map(|(jpeg, _, _)| jpeg.to_vec()) } else { None };

    let started = Instant::now();
    raw.unpack().map_err(at("unpack"))?;
    meta.timings.unpack_ms = ms(started);

    // 处理要花几百毫秒到几秒，趁这段时间把放结果的内存页备好。等解包成功才要，免得乱写尺寸的坏文件白占内存。
    let expected = u64::from(info.width) * u64::from(info.height) * 6;
    let early = Arc::new(job.request_output(expected)?);
    let touched = Arc::clone(&early);
    let touching = std::thread::spawn(move || touched.touch());

    let started = Instant::now();
    raw.process(job.options.quality).map_err(at("process"))?;
    meta.timings.process_ms = ms(started);
    let info = raw.info();
    let (width, height) = raw.image_size().map_err(at("size"))?;
    job.check_pixels(width, height)?;
    let bytes = u64::from(width) * u64::from(height) * 6;
    let _ = touching.join();
    let mut out = match Arc::into_inner(early) {
        Some(shm) if shm.len() as u64 == bytes => shm,
        _ => job.request_output(bytes)?, // 例如非方形像素的相机，处理后尺寸会变
    };
    let started = Instant::now();
    raw.copy_rgb16(out.words_mut()).map_err(at("copy"))?;
    meta.timings.write_ms = ms(started);

    meta.make = info.make.clone();
    meta.model = info.model.clone();
    meta.decoder = info.decoder.clone();
    meta.orientation = orient::from_libraw_flip(info.flip);
    meta.data_errors = info.data_errors;
    meta.source_format = format!("RAW {}x{}", info.raw_width, info.raw_height);
    if info.process_warnings & WARN_BAD_CAMERA_WB != 0 {
        meta.warnings.push("拍摄白平衡不可用，已改用自动白平衡".into());
    }
    if info.data_errors > 0 {
        meta.warnings.push(format!("解包时遇到 {} 处数据错误，文件可能已损坏", info.data_errors));
    }
    meta.raw = Some(raw_color(&info).ok_or(("color", code::COLOR, "camera color data is unusable".to_string()))?);

    if let Some(jpeg) = preview {
        job.progress("verify");
        let started = Instant::now();
        meta.preview_similarity = similar::raw_vs_preview(out.words(), width, height, &jpeg, info.flip);
        meta.timings.convert_ms = ms(started);
        if meta.preview_similarity.is_some_and(|s| s < shimmer_decode::proto::SUSPICIOUS_SIMILARITY) {
            meta.warnings.push("解码结果与相机内嵌的预览图差别很大，文件可能已损坏".into());
        }
    }
    drop(out); // 先解除映射再报完成，之后子进程碰不到这块内存
    job.done(width, height, Layout::Rgb16, meta);
    Ok(())
}

/// LibRaw 的色彩信息 → 协议里的 RawColor（见 `proto::RawColor` 的说明）
fn raw_color(info: &shimmer_raw_sys::Info) -> Option<RawColor> {
    let monochrome = info.colors == 1;
    let pre = info.pre_mul;
    let g = if pre[1] > 0.0 { pre[1] } else { 1.0 };
    let as_shot_mul =
        if monochrome || pre[0] <= 0.0 || pre[2] <= 0.0 { [1.0; 3] } else { [pre[0] / g, 1.0, pre[2] / g] };
    // LibRaw 的 rgb_cam：白平衡后的相机 RGB → 线性 sRGB（D65）；输出 Rec.2020 时它在此基础上再乘 sRGB → Rec.2020
    let srgb_to_working = color::rgb_to_rgb(&color::SRGB, &color::WORKING);
    let rgb_cam: color::Mat3d = [0, 1, 2].map(|i| [0, 1, 2].map(|j| f64::from(info.rgb_cam[i][j])));
    let m = color::mul(&srgb_to_working, &rgb_cam);
    let cam_to_working = if monochrome { color::to_f32(&color::IDENTITY) } else { color::to_f32(&m) };
    if color::inverse(&color::to_f64(&cam_to_working)).is_none()
        || cam_to_working.iter().flatten().any(|v| !v.is_finite())
    {
        return None;
    }
    let cx = info.cam_xyz;
    let has_matrix = info.colors == 3
        && cx[..3].iter().flatten().any(|&v| v != 0.0)
        && cx[..3].iter().flatten().all(|v| v.is_finite());
    let xyz_to_cam = has_matrix.then(|| [cx[0], cx[1], cx[2]]);
    Some(RawColor { as_shot_mul, cam_to_working, xyz_to_cam, monochrome })
}
