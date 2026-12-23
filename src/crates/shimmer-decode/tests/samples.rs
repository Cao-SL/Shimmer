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
use shimmer_core::output::{
    LOOK_CONTRAST, LOOK_EXPOSURE_EV, LOOK_TRANSITION, NeutralLook, OutputSpace, OutputTransform,
};
use shimmer_core::pipeline::{CpuPipeline, View, prepare, render_tiles};
use shimmer_core::source::{Pyramid, SourceColor};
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
        // 与相机内嵌预览的平均亮度之差（档），只记录（整体亮度按 `默认观感的数字` 的中间调亮度定）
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
            // 真实样张先量化成 8 位再和 8 位参考图比（T7）；合成金样不变
            let g = golden::quantize8(gv.width, gv.height, &g);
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

/// 8 位 sRGB 图（RGB）
struct Rgb8 {
    width: u32,
    height: u32,
    data: Vec<[u8; 3]>,
}

impl Rgb8 {
    fn from_encoded(width: u32, height: u32, encoded: &[[f32; 4]]) -> Self {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        Self { width, height, data: encoded.iter().map(|p| [q(p[0]), q(p[1]), q(p[2])]).collect() }
    }

    fn from_jpeg(jpeg: &[u8]) -> Option<Self> {
        use zune_core::bytestream::ZCursor;
        use zune_core::colorspace::ColorSpace;
        use zune_core::options::DecoderOptions;
        use zune_jpeg::JpegDecoder;
        let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut dec = JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
        let rgb = dec.decode().ok()?;
        let (w, h) = dec.dimensions()?;
        let data: Vec<[u8; 3]> = rgb.as_chunks::<3>().0.to_vec();
        (data.len() == w * h && !data.is_empty()).then_some(Self { width: w as u32, height: h as u32, data })
    }

    fn from_png(path: &std::path::Path) -> Self {
        let (width, height, px) = golden::read_png(path);
        Self::from_encoded(width, height, &px)
    }

    /// 中间调亮度：全部像素线性亮度（sRGB 解码后按 Rec.709 系数）的中位数
    fn median_linear(&self) -> f64 {
        let lin = |e: u8| f64::from(shimmer_core::color::srgb_decode(f32::from(e) / 255.0));
        let mut y: Vec<f64> =
            self.data.iter().map(|p| 0.2126 * lin(p[0]) + 0.7152 * lin(p[1]) + 0.0722 * lin(p[2])).collect();
        y.sort_by(f64::total_cmp);
        y[y.len() / 2]
    }

    /// 最暗 5%（讨论稿第 2 节第 3 条的量法）：缩到 96×64（每格取落在格内的像素的 8 位编码值平均），
    /// 每格亮度 = 0.2126 R′ + 0.7152 G′ + 0.0722 B′（0～255，编码值上算），取第 5 百分位。
    fn darkest_5(&self) -> f64 {
        let (gw, gh) = (96usize, 64usize);
        let (w, h) = (self.width as usize, self.height as usize);
        let mut cells = Vec::with_capacity(gw * gh);
        for j in 0..gh {
            let (y0, y1) = (j * h / gh, ((j + 1) * h / gh).max(j * h / gh + 1));
            for i in 0..gw {
                let (x0, x1) = (i * w / gw, ((i + 1) * w / gw).max(i * w / gw + 1));
                let mut s = [0.0f64; 3];
                for y in y0..y1.min(h) {
                    for x in x0..x1.min(w) {
                        let p = self.data[y * w + x];
                        for c in 0..3 {
                            s[c] += f64::from(p[c]);
                        }
                    }
                }
                let n = ((y1.min(h) - y0) * (x1.min(w) - x0)) as f64;
                cells.push((0.2126 * s[0] + 0.7152 * s[1] + 0.0722 * s[2]) / n);
            }
        }
        cells.sort_by(f64::total_cmp);
        cells[((cells.len() - 1) as f64 * 0.05).round() as usize]
    }
}

/// 默认观感的数字（CORE-20261217-01 的 V8～V11）：
/// - V10 速度：12 张按长边 1280 出图，每次量 10 遍（每遍新建渲染器，不用缓存）取平均，连量 3 次取中位数；
/// - V11 可重放：同一输入连渲，8 位结果逐字节相同；
/// - V9 中间调亮度：与相机内嵌预览的亮度中位数之差（档）；
/// - V8 最暗 5%：6 张金样样张长边 1024 的结果；`SHIMMER_OLD_SAMPLES=<目录>` 时一并量旧版参考图
///   （`<目录>/<样张>/reference.png`）。相机内嵌预览的数只记录。
///
/// `SHIMMER_TEST_OUT` 时写出 `look_numbers.json` 和 6 张金样样张的本次结果 `<样张>_new.png`。
#[test]
#[ignore = "要样张"]
fn 默认观感的数字() {
    let list = listed();
    let out = common::out_dir();
    let old_dir = std::env::var_os("SHIMMER_OLD_SAMPLES").map(std::path::PathBuf::from);
    let mut d = decoder();
    let srgb = OutputTransform::builtin(OutputSpace::Srgb);
    let mut rows = Vec::new();
    for s in &list {
        let img = d.decode_file(&s.path, Want::Image, &CancelToken::new()).unwrap();
        let source = Arc::new(img.to_source().unwrap());
        let pyramid = Pyramid::build(Arc::clone(&source)).unwrap();
        let prep = prepare(&EditDocument::new(), &source, &Assets::new(), None).unwrap();
        // 渲染版本 2 的图层表：那时"按拍摄设置"不加冲洗白平衡层（变更单 1 之前），解码结果直接进输出段。
        // 用不带相机矩阵的色彩信息编译默认文档，得到的就是那张空表
        let prep_v2 = {
            let mut s = (*source).clone();
            if let SourceColor::Raw(r) = &mut s.color {
                r.xyz_to_cam = None;
            }
            prepare(&EditDocument::new(), &s, &Assets::new(), None).unwrap()
        };
        assert!(prep_v2.layers.is_empty() && prep_v2.raw_look);
        let view = View::fit(source.width, source.height, 1280);
        // V10：每轮 10 次，新版（完整渲染）和渲染版本 2（渲染版本 2 的图层表 + 测试里的输出段副本）交替量，
        // 先后顺序每次对调，两边受同样的机器负载影响；计时只包住"新建管线 + 出图"，释放内存都在计时之外。
        // 共 3 轮，各取中位数
        let (mut times, mut times_v2) = (Vec::new(), Vec::new());
        let mut first: Option<Vec<u8>> = None;
        let mut identical = true;
        let mut last = Vec::new();
        let time_new = || {
            let t = Instant::now();
            let mut pipe = CpuPipeline::default();
            let out = pipe.render(&pyramid, &prep, view, &srgb).unwrap();
            (t.elapsed().as_secs_f64() * 1000.0, out, pipe)
        };
        let time_v2 = || {
            let t = Instant::now();
            let mut pipe = CpuPipeline::default();
            let plane = pipe.layers(&pyramid, &prep_v2, view).unwrap();
            let out = finish_v2(&plane, &srgb);
            (t.elapsed().as_secs_f64() * 1000.0, out, pipe, plane)
        };
        for _ in 0..3 {
            let (mut new_ms, mut v2_ms) = (0.0, 0.0);
            for k in 0..10 {
                let (a, b) = if k % 2 == 0 {
                    let a = time_new();
                    (a, time_v2())
                } else {
                    let b = time_v2();
                    (time_new(), b)
                };
                new_ms += a.0;
                v2_ms += b.0;
                assert_eq!(a.1.len(), b.1.len());
                last = a.1;
                let bytes = shimmer_core::pipeline::to_rgba8(view.width, view.height, &last).data;
                match &first {
                    None => first = Some(bytes),
                    Some(f) => identical &= *f == bytes,
                }
            }
            times.push(new_ms / 10.0);
            times_v2.push(v2_ms / 10.0);
        }
        let mut sorted = times.clone();
        sorted.sort_by(f64::total_cmp);
        let mut sorted_v2 = times_v2.clone();
        sorted_v2.sort_by(f64::total_cmp);
        // 只量输出段（同一张图层结果），交替 30 次取中位数：看差别是否都在显示曲线
        let plane = CpuPipeline::default().layers(&pyramid, &prep, view).unwrap();
        let (mut fin, mut fin_v2) = (Vec::new(), Vec::new());
        for _ in 0..30 {
            let t = Instant::now();
            std::hint::black_box(shimmer_core::pipeline::finish(&prep, &plane, &srgb));
            fin.push(t.elapsed().as_secs_f64() * 1000.0);
            let t = Instant::now();
            std::hint::black_box(finish_v2(&plane, &srgb));
            fin_v2.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        fin.sort_by(f64::total_cmp);
        fin_v2.sort_by(f64::total_cmp);
        let ours = Rgb8::from_encoded(view.width, view.height, &last);
        let camera = d
            .decode_file(&s.path, Want::JpegPreview, &CancelToken::new())
            .ok()
            .and_then(|p| Rgb8::from_jpeg(p.data.bytes()));
        let mid_ours = ours.median_linear();
        // 整体亮度的建议值（档）：场景亮度的中位数 m 经曲线后要等于相机预览的中间调，即 2^ev · m = f⁻¹(相机)。
        // 各张的建议值取中位数，就是"与相机的中间调亮度差的中位数为 0"的整体亮度（f 单调，近似忽略色域压缩）。
        let scene = CpuPipeline::default().layers(&pyramid, &prep, view).unwrap();
        let mut lum: Vec<f32> = scene.data.iter().map(|p| shimmer_core::color::luminance([p[0], p[1], p[2]])).collect();
        lum.sort_by(f32::total_cmp);
        let scene_mid = f64::from(lum[lum.len() / 2]);
        let shape = NeutralLook::new(0.0, LOOK_CONTRAST, LOOK_TRANSITION);
        let suggested = camera.as_ref().map(|c| (inverse_tone(&shape, c.median_linear()) / scene_mid).log2());
        let mid_camera = camera.as_ref().map(Rgb8::median_linear);
        let mut row = json!({
            "id": s.id,
            "render_1280_ms": times, "render_1280_ms_median": sorted[1],
            "render_1280_ms_v2_same_run": times_v2, "render_1280_ms_v2_same_run_median": sorted_v2[1],
            "ratio_to_v2_same_run": sorted[1] / sorted_v2[1],
            "finish_ms_median": fin[15], "finish_v2_ms_median": fin_v2[15],
            "repeat_identical": identical,
            "midtone_linear": mid_ours,
            "camera_midtone_linear": mid_camera,
            "camera_minus_ours_midtone_ev": mid_camera.map(|c| (c / mid_ours).log2()),
            "camera_size": camera.as_ref().map(|c| [c.width, c.height]),
            "scene_midtone_linear": scene_mid,
            "suggested_exposure_ev": suggested,
        });
        if GOLDEN.contains(&s.id.as_str()) {
            let gv = View::fit(source.width, source.height, 1024);
            let g = CpuPipeline::default().render(&pyramid, &prep, gv, &srgb).unwrap();
            row["darkest_5"] = json!(Rgb8::from_encoded(gv.width, gv.height, &g).darkest_5());
            row["camera_darkest_5"] = json!(camera.as_ref().map(Rgb8::darkest_5));
            if let Some(dir) = &old_dir {
                let old_ref = Rgb8::from_png(&dir.join(&s.id).join("reference.png"));
                row["old_darkest_5"] = json!(old_ref.darkest_5());
                // 测试里的渲染版本 2 副本与当时的参考图逐像素比（证明 V10 交替计时用的"旧版"是对的）
                let plane = CpuPipeline::default().layers(&pyramid, &prep_v2, gv).unwrap();
                let v2 = Rgb8::from_encoded(gv.width, gv.height, &finish_v2(&plane, &srgb));
                let max =
                    v2.data.iter().zip(&old_ref.data).flat_map(|(a, b)| (0..3).map(move |c| a[c].abs_diff(b[c]))).max();
                row["v2_copy_vs_old_reference_max_diff"] = json!(max);
            }
            if let Some(dir) = &out {
                golden::write_png(
                    &dir.join(format!("{}_new.png", s.id)),
                    gv.width,
                    gv.height,
                    &g,
                    golden::Depth::Eight,
                );
                // 对比页用：中间调对比度取 1.0 和 1.2 的样子（产品常量仍是 LOOK_CONTRAST），整体亮度不变
                let plane = CpuPipeline::default().layers(&pyramid, &prep, gv).unwrap();
                for (name, c) in [("c10", 1.0f32), ("c12", 1.2)] {
                    let look = NeutralLook::new(LOOK_EXPOSURE_EV, c, LOOK_TRANSITION);
                    let px: Vec<[f32; 4]> = plane
                        .data
                        .iter()
                        .map(|p| {
                            let e = srgb.encode_look([p[0], p[1], p[2]], Some(&look));
                            [e[0], e[1], e[2], p[3].clamp(0.0, 1.0)]
                        })
                        .collect();
                    let path = dir.join(format!("{}_{name}.png", s.id));
                    golden::write_png(&path, gv.width, gv.height, &px, golden::Depth::Eight);
                }
                if let Ok(p) = d.decode_file(&s.path, Want::JpegPreview, &CancelToken::new()) {
                    std::fs::write(dir.join(format!("{}_camera.jpg", s.id)), p.data.bytes()).unwrap();
                }
            }
        }
        eprintln!("{row}");
        rows.push(row);
    }
    if let Some(dir) = &out {
        std::fs::write(dir.join("look_numbers.json"), serde_json::to_string_pretty(&rows).unwrap()).unwrap();
    }
    assert!(rows.iter().all(|r| r["repeat_identical"] == true), "同一输入连渲结果不同");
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

/// 曲线的反函数（二分）：找 x 使 f(x) = y
fn inverse_tone(look: &NeutralLook, y: f64) -> f64 {
    let (mut lo, mut hi) = (1e-8f64, 1e4f64);
    for _ in 0..200 {
        let mid = (lo * hi).sqrt();
        if f64::from(look.tone(mid as f32)) < y { lo = mid } else { hi = mid }
    }
    (lo * hi).sqrt()
}

/// 渲染版本 2 的输出段（测试里的副本，只用于 V10 与新版交替计时）：整体提亮 1.1 档、逐通道压肩（0.8 起），
/// 再按同一输出转换编码；与 `pipeline::finish` 一样按行分给全部线程
fn finish_v2(plane: &shimmer_core::source::Plane, t: &OutputTransform) -> Vec<[f32; 4]> {
    let shoulder = |x: f32| if x <= 0.8 { x } else { 1.0 - 0.2 * (-(x - 0.8) / 0.2).exp() };
    let gain = 1.1f32.exp2();
    let w = plane.width as usize;
    let mut out = vec![[0.0f32; 4]; plane.data.len()];
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let rows = (out.len() / w).div_ceil(threads);
    std::thread::scope(|s| {
        for (i, part) in out.chunks_mut(rows * w).enumerate() {
            s.spawn(move || {
                for (j, o) in part.iter_mut().enumerate() {
                    let p = plane.data[i * rows * w + j];
                    let e = t.encode([p[0], p[1], p[2]].map(|v| shoulder(v.max(0.0) * gain)));
                    *o = [e[0], e[1], e[2], p[3].clamp(0.0, 1.0)];
                }
            });
        }
    });
    out
}
