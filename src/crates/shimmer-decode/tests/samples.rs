//! 真实样张（V1、V2 的样张部分、V5、V6、V7 的 RAW 部分）。样张不入库，要先设 `SHIMMER_SAMPLES_DIR`；
//! 都标了 ignore，用 `cargo test -p shimmer-decode --release --test samples -- --ignored --test-threads 1` 运行。
//! `SHIMMER_TEST_OUT=<目录>` 时写出渲染结果、相机内嵌预览、数据表和 V12 目视对比页。

mod common;
#[path = "../../shimmer-core/tests/support/golden.rs"]
mod golden;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Base, Sample, bad_file, samples, sha256_hex};
use serde_json::json;
use shimmer_contract::EditDocument;
use shimmer_core::doc::Assets;
use shimmer_core::doc::build::{adjustment_layer, operation};
use shimmer_core::output::{OutputSpace, OutputTransform};
use shimmer_core::pipeline::{CpuPipeline, View, prepare, render_tiles};
use shimmer_core::source::Pyramid;
use shimmer_decode::{CancelToken, Config, Decoder, Failure, Want};

/// 金样用的六张：不同厂商、拜耳和 X-Trans、DNG
const GOLDEN: [&str; 6] =
    ["sony-a7m5", "canon-r6m3-raw", "nikon-zfc-lossless", "fuji-xt5-compressed", "panasonic-s5m2", "leica-m240-dng"];

fn listed() -> Vec<Sample> {
    let Some(list) = samples() else {
        panic!("没有设置 SHIMMER_SAMPLES_DIR");
    };
    for s in &list {
        assert!(s.path.exists(), "缺样张 {}", s.file);
    }
    list
}

fn decoder() -> Decoder {
    let mut c = Config::new(std::path::PathBuf::from(env!("CARGO_BIN_EXE_shimmer-decode-worker")));
    c.test_hooks = false;
    Decoder::new(c)
}

/// 编码值（sRGB）→ 线性亮度的平均
fn mean_linear(encoded: &[[f32; 4]]) -> f64 {
    let lin = |e: f32| shimmer_core::color::srgb_decode(e.clamp(0.0, 1.0)) as f64;
    encoded.iter().map(|p| 0.2126 * lin(p[0]) + 0.7152 * lin(p[1]) + 0.0722 * lin(p[2])).sum::<f64>()
        / encoded.len().max(1) as f64
}

/// 相机内嵌预览（按 sRGB）的平均线性亮度
fn jpeg_mean_linear(jpeg: &[u8]) -> Option<f64> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
    let rgb = dec.decode().ok()?;
    let px: Vec<[f32; 4]> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0])
        .collect();
    (!px.is_empty()).then(|| mean_linear(&px))
}

fn mb(b: u64) -> f64 {
    b as f64 / (1u64 << 20) as f64
}

/// V1：每张样张解码、默认渲染；记录时间和内存。V2：其中六张的默认观感与金样比较。
#[test]
#[ignore = "要样张"]
fn 样张解码与默认渲染() {
    let list = listed();
    let out = common::out_dir();
    let mut d = decoder();
    let srgb = OutputTransform::builtin(OutputSpace::Srgb);
    let mut rows = Vec::new();
    let mut outcomes = Vec::new();
    let mut page = String::from(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>V12 默认观感目视对比</title>\
         <style>body{font-family:sans-serif;margin:16px}img{width:48%;margin:2px}</style></head><body>\
         <h1>默认观感：左为浮光默认渲染，右为相机内嵌预览</h1>",
    );
    for s in &list {
        let file = std::fs::read(&s.path).unwrap();
        assert_eq!(sha256_hex(&file), s.sha256, "{} 校验和不符", s.file);
        drop(file);
        let t = Instant::now();
        let img = match d.decode_file(&s.path, Want::Image, &CancelToken::new()) {
            Ok(i) => i,
            Err(e) => panic!("{} 解码失败：{e}", s.id),
        };
        let decode_ms = t.elapsed().as_secs_f64() * 1000.0;
        let source = Arc::new(img.to_source().unwrap());
        let t = Instant::now();
        let pyramid = Pyramid::build(Arc::clone(&source)).unwrap();
        let pyramid_ms = t.elapsed().as_secs_f64() * 1000.0;
        let prep = prepare(&EditDocument::new(), &source, &Assets::new(), None).unwrap();
        let mut pipe = CpuPipeline::default();
        let view = View::fit(source.width, source.height, 1280);
        let t = Instant::now();
        let encoded = pipe.render(&pyramid, &prep, view, &srgb).unwrap();
        let render_ms = t.elapsed().as_secs_f64() * 1000.0;
        let m = &img.meta;
        // 与相机内嵌预览的平均亮度之差（档），校准基础观感用
        let preview = d.decode_file(&s.path, Want::JpegPreview, &CancelToken::new()).ok();
        let camera_ev = preview
            .as_ref()
            .and_then(|p| jpeg_mean_linear(p.data.bytes()))
            .map(|cam| (cam / mean_linear(&encoded)).log2());
        let row = json!({
            "id": s.id, "make": m.make, "model": m.model, "size": [img.width, img.height],
            "decode_ms": decode_ms, "timings": m.timings, "pyramid_ms": pyramid_ms, "render_1280_ms": render_ms,
            "worker_peak_mb": img.worker_peak_memory.map(mb), "preview_similarity": m.preview_similarity, "camera_minus_ours_ev": camera_ev,
            "warnings": m.warnings, "data_errors": m.data_errors, "as_shot_mul": m.raw.as_ref().map(|r| r.as_shot_mul),
        });
        eprintln!("{row}");
        rows.push(row);
        if let Some(dir) = &out {
            golden::write_png(
                &dir.join(format!("{}_ours.png", s.id)),
                view.width,
                view.height,
                &encoded,
                golden::Depth::Eight,
            );
            if let Some(p) = &preview {
                std::fs::write(dir.join(format!("{}_camera.jpg", s.id)), p.data.bytes()).unwrap();
            }
            page += &format!(
                "<h2>{}（{} {}）相似度 {:?}</h2><img src=\"{0}_ours.png\"><img src=\"{0}_camera.jpg\">",
                s.id, m.make, m.model, m.preview_similarity
            );
        }
        if GOLDEN.contains(&s.id.as_str()) {
            let gv = View::fit(source.width, source.height, 1024);
            let g = pipe.render(&pyramid, &prep, gv, &srgb).unwrap();
            let description = format!("{} {}，默认观感（无调整，拍摄白平衡），长边 1024", m.make, m.model);
            outcomes.push(golden::check(
                "samples",
                &s.id,
                &description,
                gv.width,
                gv.height,
                &g,
                golden::Tolerance::SAMPLE,
                golden::Depth::Eight,
            ));
        }
    }
    if let Some(dir) = &out {
        page += "</body></html>\n";
        std::fs::write(dir.join("v12.html"), page).unwrap();
        std::fs::write(dir.join("v1.json"), serde_json::to_string_pretty(&rows).unwrap()).unwrap();
        eprintln!("V12 对比页：{}", dir.join("v12.html").display());
    }
    eprintln!("{:?}", d.stats);
    golden::assert_all(&outcomes);
}

/// V7 的 RAW 部分：四张样张各自做坏文件，共 240 个
#[test]
#[ignore = "要样张"]
fn raw_坏文件() {
    let list = listed();
    let pick = ["nikon-z6iii-8bit", "canon-r6m3-craw", "om-om1m2", "leica-m240-dng"];
    let bases: Vec<Base> = pick
        .iter()
        .map(|id| {
            let s = list.iter().find(|s| s.id == *id).unwrap();
            let data = std::fs::read(&s.path).unwrap();
            // 坏文件生成器要原始尺寸来找宽高字段；先正常解一次取尺寸
            let mut d = decoder();
            let img = d.decode_bytes(&data, "raw", Want::Image, &CancelToken::new()).unwrap();
            Base { id: s.id.clone(), data, size: (img.width, img.height) }
        })
        .collect();
    let mut c = Config::new(std::path::PathBuf::from(env!("CARGO_BIN_EXE_shimmer-decode-worker")));
    c.total_timeout = Duration::from_secs(30);
    c.stall_timeout = Duration::from_secs(15);
    let mut d = Decoder::new(c);
    let mut outcomes = std::collections::BTreeMap::<String, u32>::new();
    let mut slowest = (Duration::ZERO, String::new());
    let mut suspicious = Vec::new();
    let started = Instant::now();
    for i in 0..240 {
        let bad = bad_file(0x5eed_00a7, i, &bases);
        let t = Instant::now();
        let r = d.decode_bytes(&bad.data, "raw", Want::Image, &CancelToken::new());
        let elapsed = t.elapsed();
        if elapsed > slowest.0 {
            slowest = (elapsed, format!("#{i} {} {} {}", bad.kind, bad.base, bad.change));
        }
        let outcome = match &r {
            Ok(img) => {
                img.to_source().unwrap();
                if let Some(s) = img.meta.preview_similarity
                    && s < shimmer_decode::proto::SUSPICIOUS_SIMILARITY
                {
                    suspicious.push(format!("#{i} {} {}：{s:.3}", bad.base, bad.change));
                }
                if img.meta.warnings.is_empty() { "ok".to_string() } else { "ok_with_warning".to_string() }
            }
            Err(Failure::Rejected { stage, .. }) => format!("rejected:{stage}"),
            Err(e) => format!("{e:?}").split(['(', ' ', '{']).next().unwrap().to_string(),
        };
        assert!(
            !matches!(r, Err(Failure::Unavailable(_) | Failure::Resource(_))),
            "#{i} {}：{:?}",
            bad.change,
            r.err()
        );
        *outcomes.entry(format!("{}/{}", bad.kind, outcome)).or_default() += 1;
    }
    eprintln!("240 个 RAW 坏文件用了 {:?}，最慢 {:?}（{}）", started.elapsed(), slowest.0, slowest.1);
    eprintln!("{outcomes:#?}");
    eprintln!("解出来但与内嵌预览不像（已提示用户）：{suspicious:#?}");
    eprintln!("{:?}", d.stats);
    if let Some(dir) = common::out_dir() {
        let summary = json!({ "outcomes": outcomes, "slowest": slowest.1, "slowest_ms": slowest.0.as_millis() as u64, "suspicious": suspicious, "stats": format!("{:?}", d.stats) });
        std::fs::write(dir.join("v7_raw.json"), serde_json::to_string_pretty(&summary).unwrap()).unwrap();
    }
}

/// V5、V6：3300 万像素 RAW 打开 → 拖动曝光（默认 60 秒，`SHIMMER_DRAG_SECS` 可改）→ 全尺寸分块出图。
/// 记录拖动时每帧耗时（长边 1280）和主进程、子进程的内存峰值。只测 CPU 版（本机没有 GPU）。
#[test]
#[ignore = "要样张"]
fn 拖动与全尺寸出图() {
    let list = listed();
    let s = list.iter().find(|s| s.id == "sony-a7m5").unwrap();
    let mut d = decoder();
    let img = d.decode_file(&s.path, Want::Image, &CancelToken::new()).unwrap();
    let worker_peak = img.worker_peak_memory.unwrap_or(0);
    let source = Arc::new(img.to_source().unwrap());
    let pyramid = Pyramid::build(Arc::clone(&source)).unwrap();
    let srgb = OutputTransform::builtin(OutputSpace::Srgb);
    let mut pipe = CpuPipeline::default();
    let secs: u64 = std::env::var("SHIMMER_DRAG_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
    let assets = Assets::new();
    let mut base = EditDocument::new();
    base.layers[0] = adjustment_layer("base", vec![operation("bt", "adjust.tone", &[("contrast", 20.0)])]);
    // 拖最上面一层的曝光滑块：−2 档到 +2 档来回。先按长边 1280 拖满时长，再按半分辨率（640）拖 10 秒
    let mut drag = |edge: u32, secs: u64| {
        let view = View::fit(source.width, source.height, edge);
        let mut frames = Vec::new();
        let until = Instant::now() + Duration::from_secs(secs);
        let mut i = 0u32;
        while Instant::now() < until {
            let ev = ((i as f64 * 0.05).sin()) * 2.0;
            let mut doc = base.clone();
            doc.layers.push(adjustment_layer("top", vec![operation("tt", "adjust.tone", &[("exposure", ev)])]));
            let t = Instant::now();
            let prep = prepare(&doc, &source, &assets, None).unwrap();
            let px = pipe.render(&pyramid, &prep, view, &srgb).unwrap();
            frames.push(t.elapsed());
            std::hint::black_box(px);
            i += 1;
        }
        frames.sort();
        frames
    };
    let frames = drag(1280, secs);
    let half = drag(640, 10);
    let pct = |f: &[Duration], p: f64| f[((f.len() as f64 - 1.0) * p).round() as usize].as_secs_f64() * 1000.0;
    let prep = prepare(&base, &source, &assets, None).unwrap();
    let t = Instant::now();
    let mut checksum = 0u64;
    render_tiles(&pyramid, &prep, &srgb, 256, 0, |_, _, px| {
        let q = shimmer_core::pipeline::to_rgba16(px);
        checksum = q.iter().fold(checksum, |a, &v| a.wrapping_mul(31).wrapping_add(u64::from(v)));
        Ok(())
    })
    .unwrap();
    let export = t.elapsed();
    let (main_ws, main_private) = shimmer_decode::own_peak_memory().unwrap_or((0, 0));
    let summary = json!({
        "sample": s.id, "size": [source.width, source.height], "drag_secs": secs, "frames": frames.len(),
        "frame_p50_ms": pct(&frames, 0.5), "frame_p95_ms": pct(&frames, 0.95),
        "frame_max_ms": pct(&frames, 1.0),
        "half_frames": half.len(), "half_p50_ms": pct(&half, 0.5), "half_p95_ms": pct(&half, 0.95), "half_max_ms": pct(&half, 1.0),
        "export_16bit_ms": export.as_secs_f64() * 1000.0, "export_checksum": checksum,
        "main_peak_working_set_mb": mb(main_ws), "main_peak_private_mb": mb(main_private), "worker_peak_private_mb": mb(worker_peak),
        "layer_cache_mb": mb(pipe.cache.bytes() as u64),
    });
    eprintln!("{}", serde_json::to_string_pretty(&summary).unwrap());
    if let Some(dir) = common::out_dir() {
        std::fs::write(dir.join("v5_v6.json"), serde_json::to_string_pretty(&summary).unwrap()).unwrap();
    }
    // V5 的门槛：主进程和子进程合计不超过 3 GB（子进程在解码完成后已复用或结束，取两者峰值之和，偏保守）
    assert!(main_ws.max(main_private) + worker_peak <= 3 << 30, "内存峰值超过 3 GB");
}

/// 缩略图（给图库缓存）：RAW 取相机内嵌预览，方向与整图解码一致；记录耗时
#[test]
#[ignore = "要样张"]
fn 缩略图() {
    let mut d = decoder();
    let mut rows = Vec::new();
    for s in listed() {
        let bytes = std::fs::read(&s.path).unwrap();
        let hint = s.path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        let t = Instant::now();
        let thumb = d.thumbnail_bytes(&bytes, &hint, 512, &CancelToken::new()).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let full = d.decode_bytes(&bytes, &hint, Want::Image, &CancelToken::new()).unwrap();
        assert!(thumb.from_preview, "{} 没有用内嵌预览", s.id);
        assert!(thumb.width.max(thumb.height) <= 512);
        assert_eq!(thumb.width > thumb.height, full.width > full.height, "{} 缩略图方向与整图不同", s.id);
        rows.push(json!({ "sample": s.id, "size": [thumb.width, thumb.height], "ms": ms }));
    }
    eprintln!("{}", serde_json::to_string_pretty(&rows).unwrap());
}
