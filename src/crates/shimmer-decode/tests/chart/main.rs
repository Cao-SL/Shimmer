//! 色卡色差（CORE-20261217-01 的 V1、V2、V3、V14）。测量方法见 `measure.rs`，本机清单格式见 `manifest.rs`。
//!
//! - V2 `合成色卡自检` 等：不要任何照片，每次构建都跑。
//! - V1 `色卡色差`：要本机色卡目录，标了 ignore。`SHIMMER_CHART_DIR` 指向放 `manifest.json` 的目录，
//!   没设置时跳过（不算失败）。`SHIMMER_TEST_OUT=<目录>` 时写出 `chart.json`（全部数字）、
//!   `chart_summary.txt`（人读的汇总）和每张照片的检查图（色块框画在图上）。
//!   `SHIMMER_CHART_ONLY=<照片名,…>` 只跑其中几张（调试用）。
//!   `cargo test -p shimmer-decode --test chart -- --ignored --test-threads 1`
//!
//! 两种白平衡的数字都走产品路径：解码结果乘内核的 RAW 白平衡矩阵（`adjust::white_balance_matrix` 的"按拍摄设置"，
//! 或 `adjust::raw_neutral_matrix` 取灰块定出的相机中性点）后再量，测量这边不另做白平衡。
//!
//! 色卡照片、坐标、标准色值和由它们生成的图都只在本机，不进仓库。

#[path = "../common/mod.rs"]
mod common;
mod manifest;
mod measure;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use measure::{GRAYS, PATCHES, PatchMean, Quad, Reference, Wb};
use serde_json::{Value, json};
use shimmer_contract::EditDocument;
use shimmer_core::adjust::{self, WbMode, WhiteBalance};
use shimmer_core::color::{self, Mat3d};
use shimmer_core::doc::Assets;
use shimmer_core::output::{OutputSpace, OutputTransform};
use shimmer_core::pipeline::{CpuPipeline, View, prepare};
use shimmer_core::source::{Pyramid, RawColor, Region, SourceColor};
use shimmer_decode::{CancelToken, Config, Decoder, Want};

/// 色块四边各向内收的比例
const SHRINK: f64 = 0.3;
/// 白平衡后的相机 RGB 有通道到这个值，就算过曝（LibRaw 的"剪切"模式下过曝的通道正好是 1）
const CAMERA_CLIP: f64 = 0.98;
/// 灰块白平衡后，没过曝的灰块彩度 C* 不超过这个值，才认为坐标换算对了
const GRAY_MAX_CHROMA: f64 = 6.0;

// ---------------------------------------------------------------- 合成色卡（V2）

/// 测试自己定的 24 个颜色（Lab，D50）：18 个彩色块绕色相一圈、明度和彩度各三档，6 个灰块。
/// 与任何真实色卡的数据无关。
fn synthetic_reference() -> Reference {
    let mut lab = [[0.0; 3]; PATCHES];
    let mut names = Vec::new();
    for (k, item) in lab.iter_mut().enumerate().take(18) {
        let h = (10.0 + 20.0 * k as f64).to_radians();
        let l = [40.0, 55.0, 70.0][k % 3];
        let c = [20.0, 35.0, 50.0][(k / 3) % 3];
        *item = [l, c * h.cos(), c * h.sin()];
        names.push(format!("彩色 {}", k + 1));
    }
    for (g, l) in [96.0, 81.0, 66.0, 51.0, 36.0, 21.0].into_iter().enumerate() {
        lab[GRAYS[g]] = [l, 0.0, 0.0];
        names.push(format!("灰 {}", g + 1));
    }
    Reference { names, lab, white: color::D50_XYZ }
}

/// 测试用的相机矩阵：白平衡后的相机 RGB → 线性 sRGB（每行和为 1，像真相机一样带负的交叉项），再到工作空间
fn synthetic_camera() -> Mat3d {
    let rgb_cam = [[1.75, -0.62, -0.13], [-0.22, 1.58, -0.36], [0.04, -0.58, 1.54]];
    color::mul(&color::rgb_to_rgb(&color::SRGB, &color::WORKING), &rgb_cam)
}

/// 一张合成的"解码结果"：先按真矩阵把标准色换回相机 RGB，乘上白平衡误差和曝光，
/// 再用 `decode_matrix` 过矩阵（模拟解码器），量化成 16 位、截在 0～1（与解码器的输出格式一样）。
struct Synthetic {
    width: u32,
    height: u32,
    words: Vec<u16>,
    quads: [Quad; PATCHES],
}

fn synthesize(
    reference: &Reference,
    true_matrix: &Mat3d,
    decode_matrix: &Mat3d,
    wb_error: [f64; 3],
    exposure: f64,
) -> Synthetic {
    const CELL: f64 = 60.0;
    const SIDE: f64 = 46.0;
    let (width, height) = (6 * CELL as u32, 4 * CELL as u32);
    let to_working = color::inverse(&measure::working_to_xyz(reference.white)).unwrap();
    let to_cam = color::inverse(true_matrix).unwrap();
    let mut colors = [[0.0; 3]; PATCHES];
    let mut quads = [[[0.0; 2]; 4]; PATCHES];
    // 标准排列：4 行 6 列，第 4 行是灰块；每块转 4 度，检验四边形取样
    let (s, c) = 4f64.to_radians().sin_cos();
    for i in 0..PATCHES {
        let working = color::mulv(&to_working, measure::lab_to_xyz(reference.lab[i], reference.white));
        let cam = color::mulv(&to_cam, working);
        assert!(cam.iter().all(|v| *v > 0.0), "测试颜色 {i} 在相机 RGB 里出现负数：{cam:?}");
        let cam = [0, 1, 2].map(|k| cam[k] * wb_error[k] * exposure);
        colors[i] = color::mulv(decode_matrix, cam);
        let (cx, cy) = (((i % 6) as f64 + 0.5) * CELL, ((i / 6) as f64 + 0.5) * CELL);
        quads[i] = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]]
            .map(|[u, v]| [cx + SIDE / 2.0 * (u * c - v * s), cy + SIDE / 2.0 * (u * s + v * c)]);
    }
    let q = |v: f64| (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
    let mut words = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let p = [x as f64 + 0.5, y as f64 + 0.5];
            let hit = (0..PATCHES).find(|&i| inside_quad(&quads[i], p));
            let v = hit.map_or([0.02; 3], |i| colors[i]);
            words.extend(v.map(q));
        }
    }
    Synthetic { width, height, words, quads }
}

fn inside_quad(q: &Quad, p: [f64; 2]) -> bool {
    (0..4).all(|k| {
        let (a, b) = (q[k], q[(k + 1) % 4]);
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]) >= 0.0
    })
}

/// 16 位线性 Rec.2020 的取像素函数：返回 (线性值, 是否过曝)
fn rgb16_pixel<'a>(words: &'a [u16], width: u32, cam_to_working: &Mat3d) -> impl Fn(u32, u32) -> ([f64; 3], bool) + 'a {
    let inv = color::inverse(cam_to_working).expect("颜色矩阵可逆");
    move |x, y| {
        let i = (y as usize * width as usize + x as usize) * 3;
        let w = [words[i], words[i + 1], words[i + 2]];
        let v = w.map(|c| f64::from(c) / 65535.0);
        let cam = color::mulv(&inv, v);
        (v, w.contains(&65535) || cam.iter().any(|c| *c >= CAMERA_CLIP))
    }
}

/// 取 24 个色块的中间部分；有色块落到图外时返回出错
fn patch_means(
    quads: &[Quad; PATCHES],
    width: u32,
    height: u32,
    pixel: &dyn Fn(u32, u32) -> ([f64; 3], bool),
) -> Result<[PatchMean; PATCHES], String> {
    let mut out = [PatchMean::default(); PATCHES];
    for i in 0..PATCHES {
        out[i] = measure::patch_mean(&measure::inner(&quads[i], SHRINK), width, height, pixel)
            .ok_or_else(|| format!("第 {} 块落到画面外", i + 1))?;
    }
    Ok(out)
}

fn measure_synthetic(s: &Synthetic, reference: &Reference, decode_matrix: &Mat3d, wb: Wb) -> measure::Scored {
    let pixel = rgb16_pixel(&s.words, s.width, decode_matrix);
    let means = patch_means(&s.quads, s.width, s.height, &pixel).unwrap();
    let clipped = means.map(|m| m.clipped());
    measure::score(&means.map(|m| m.mean), &clipped, decode_matrix, reference, wb).unwrap()
}

#[test]
fn 合成色卡自检() {
    let reference = synthetic_reference();
    let m = synthetic_camera();
    // 矩阵对、白平衡对：两种白平衡都应几乎为 0
    let s = synthesize(&reference, &m, &m, [1.0; 3], 0.5);
    for wb in [Wb::Camera, Wb::Gray] {
        let r = measure_synthetic(&s, &reference, &m, wb);
        eprintln!("矩阵对、白平衡对，{}：平均 {:.4}，最大 {:.4}", wb.name(), r.mean, r.max);
        assert!(r.max < 0.1, "{}：最大色差 {:.4}", wb.name(), r.max);
        assert!((r.exposure - 2.0).abs() < 1e-3, "曝光系数 {}", r.exposure);
    }
    // 相机白平衡偏了：灰块白平衡能纠回来，相机白平衡的数字反映出偏差
    let s = synthesize(&reference, &m, &m, [1.2, 1.0, 0.8], 0.5);
    let gray = measure_synthetic(&s, &reference, &m, Wb::Gray);
    let camera = measure_synthetic(&s, &reference, &m, Wb::Camera);
    eprintln!("白平衡偏了：灰块 {:.4}/{:.4}，相机 {:.4}/{:.4}", gray.mean, gray.max, camera.mean, camera.max);
    assert!(gray.max < 0.1, "灰块白平衡最大色差 {:.4}", gray.max);
    assert!(
        (gray.gray_mul[0] - 1.0 / 1.2).abs() < 1e-3 && (gray.gray_mul[2] - 1.0 / 0.8).abs() < 1e-3,
        "{:?}",
        gray.gray_mul
    );
    assert!(camera.mean > 3.0, "相机白平衡偏了却量不出来：{:.4}", camera.mean);
    // 颜色矩阵改错：把矩阵的红、蓝两行对调（V2 的门槛：平均色差 > 5）
    let swapped = [m[2], m[1], m[0]];
    let s = synthesize(&reference, &m, &swapped, [1.0; 3], 0.5);
    let r = measure_synthetic(&s, &reference, &swapped, Wb::Gray);
    eprintln!("矩阵改错（红蓝两行对调），灰块白平衡：平均 {:.4}，最大 {:.4}", r.mean, r.max);
    assert!(r.mean > 5.0, "矩阵改错（红蓝两行对调）平均色差只有 {:.4}", r.mean);
    // 解码时不过矩阵（单位矩阵）：偏差小一些（这台测试相机约 4），这里只要求明显量得出来，数字记录在 Review
    let s = synthesize(&reference, &m, &color::IDENTITY, [1.0; 3], 0.5);
    let r = measure_synthetic(&s, &reference, &color::IDENTITY, Wb::Gray);
    eprintln!("矩阵改错（不过矩阵），灰块白平衡：平均 {:.4}，最大 {:.4}", r.mean, r.max);
    assert!(r.mean > 2.0 && r.max > 5.0, "不过矩阵却量不出来：平均 {:.4}，最大 {:.4}", r.mean, r.max);
}

#[test]
fn 合成色卡_过曝的色块剔除() {
    let reference = synthetic_reference();
    let m = synthetic_camera();
    // 曝光 1.2：白块 Y ≈ 1.09，过曝
    let s = synthesize(&reference, &m, &m, [1.0; 3], 1.2);
    let pixel = rgb16_pixel(&s.words, s.width, &m);
    let means = patch_means(&s.quads, s.width, s.height, &pixel).unwrap();
    let clipped = means.map(|p| p.clipped());
    let listed: Vec<usize> = (0..PATCHES).filter(|&i| clipped[i]).collect();
    assert!(listed.contains(&GRAYS[0]), "白块应判为过曝：{listed:?}");
    let r = measure::score(&means.map(|p| p.mean), &clipped, &m, &reference, Wb::Gray).unwrap();
    assert!(r.de[GRAYS[0]].is_none());
    assert!(r.max < 0.1, "剩下的色块最大色差 {:.4}", r.max);
    measure::grays_look_right(&means.map(|p| p.mean), &r, &clipped, GRAY_MAX_CHROMA).unwrap();
}

#[test]
fn 测量的边界() {
    let reference = synthetic_reference();
    let m = synthetic_camera();
    let s = synthesize(&reference, &m, &m, [1.0; 3], 0.5);
    let pixel = rgb16_pixel(&s.words, s.width, &m);
    // 色块落到画面外
    let mut quads = s.quads;
    quads[5] = quads[5].map(|[x, y]| [x + 1000.0, y]);
    assert!(patch_means(&quads, s.width, s.height, &pixel).is_err());
    // 坐标错位（灰块取到了彩色块上）：判定坐标换算有误
    let mut quads = s.quads;
    for (g, &i) in GRAYS.iter().enumerate() {
        quads.swap(i, g);
    }
    let means = patch_means(&quads, s.width, s.height, &pixel).unwrap();
    let clipped = [false; PATCHES];
    let r = measure::score(&means.map(|p| p.mean), &clipped, &m, &reference, Wb::Gray).unwrap();
    assert!(measure::grays_look_right(&means.map(|p| p.mean), &r, &clipped, GRAY_MAX_CHROMA).is_err());
    // 清单的校验值与文件不符：报错
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("chart-manifest-test");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"abc").unwrap();
    let good = common::sha256_hex(b"abc");
    assert!(manifest::read_checked(&dir, "a.txt", &good).is_ok());
    let err = manifest::read_checked(&dir, "a.txt", &"0".repeat(64)).unwrap_err();
    assert!(err.contains("校验值不符"), "{err}");
    // 色卡目录不存在：清单读不到，报错
    assert!(manifest::load(&dir.join("没有这个目录")).is_err());
    // nus_mask 的行数不对
    assert!(manifest::parse_nus_mask("1,2,3,4\n").is_err());
}

// ---------------------------------------------------------------- 本机色卡照片（V1）

fn decoder() -> Decoder {
    let mut c = Config::new(PathBuf::from(env!("CARGO_BIN_EXE_shimmer-decode-worker")));
    c.test_hooks = false;
    Decoder::new(c)
}

fn stats(v: &[f64]) -> Value {
    if v.is_empty() {
        return json!(null);
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    let median = if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 };
    json!({ "n": n, "median": median, "min": s[0], "max": s[n - 1], "mean": s.iter().sum::<f64>() / n as f64 })
}

fn kelvin_group(k: f64) -> &'static str {
    match k {
        k if k < 3500.0 => "<3500K",
        k if k < 4500.0 => "3500-4500K",
        k if k < 5500.0 => "4500-5500K",
        k if k < 6500.0 => "5500-6500K",
        _ => ">=6500K",
    }
}

/// 产品路径的色差：解码结果（工作空间）乘内核给的 RAW 白平衡矩阵 `wb` 后直接量，测量这边不再做白平衡
fn score_product(
    means: &[[f64; 3]; PATCHES],
    clipped: &[bool; PATCHES],
    wb: &color::Mat3,
    reference: &Reference,
) -> Result<measure::Scored, String> {
    let w = color::to_f64(wb);
    let out = means.map(|m| color::mulv(&w, m));
    measure::score(&out, clipped, &color::IDENTITY, reference, Wb::Camera)
}

/// 色温估计：把"让这个光源变中性的相机系数"套进内核的色温换算
fn kelvin_of(raw: &RawColor, mul: [f64; 3]) -> (f64, f64) {
    let r = RawColor { as_shot_mul: mul.map(|v| (v / mul[1]) as f32), ..raw.clone() };
    let (k, t) = shimmer_core::adjust::as_shot_kelvin(&r);
    (f64::from(k), f64::from(t))
}

/// 检查图：色卡附近的一块（工作空间数据，按白块定亮度），外框红色、取样的内框绿色、灰块外框黄色
fn write_check_image(path: &Path, words: &[u16], width: u32, crop: [u32; 4], quads: &[Quad; PATCHES], white_g: f64) {
    let [x0, y0, w, h] = crop;
    let gain = 0.85 / white_g.max(1e-6);
    let mut rgb = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = (((y0 + y) * width + x0 + x) * 3) as usize;
            let o = ((y * w + x) * 3) as usize;
            for c in 0..3 {
                let v = (f64::from(words[i + c]) / 65535.0 * gain).clamp(0.0, 1.0) as f32;
                rgb[o + c] = (color::srgb_encode(v) * 255.0).round() as u8;
            }
        }
    }
    let mut put = |x: f64, y: f64, c: [u8; 3]| {
        let (x, y) = (x.floor() as i64 - i64::from(x0), y.floor() as i64 - i64::from(y0));
        if x >= 0 && y >= 0 && x < i64::from(w) && y < i64::from(h) {
            let o = ((y as u32 * w + x as u32) * 3) as usize;
            rgb[o..o + 3].copy_from_slice(&c);
        }
    };
    for (i, q) in quads.iter().enumerate() {
        let outer = if GRAYS.contains(&i) { [255, 255, 0] } else { [255, 0, 0] };
        for (quad, c) in [(*q, outer), (measure::inner(q, SHRINK), [0, 255, 0])] {
            for k in 0..4 {
                let (a, b) = (quad[k], quad[(k + 1) % 4]);
                for t in 0..=400 {
                    let t = f64::from(t) / 400.0;
                    put(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, c);
                }
            }
        }
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut e = png::Encoder::new(file, w, h);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(&rgb).unwrap();
}

/// 色卡周围留出一圈后的矩形（像素），截在图内
fn chart_crop(chart: [f64; 4], width: u32, height: u32) -> [u32; 4] {
    let m = 0.08 * chart[2].max(chart[3]);
    let x0 = (chart[0] - m).floor().max(0.0) as u32;
    let y0 = (chart[1] - m).floor().max(0.0) as u32;
    let x1 = ((chart[0] + chart[2] + m).ceil() as u32).min(width);
    let y1 = ((chart[1] + chart[3] + m).ceil() as u32).min(height);
    [x0, y0, x1.saturating_sub(x0).max(1), y1.saturating_sub(y0).max(1)]
}

/// "显示之后"的参考数字：默认渲染（空编辑文档、相机白平衡、sRGB）按 1:1 出色卡那一块，
/// 色块平均（先解码成线性 sRGB 再平均）→ Lab，不做曝光归一
fn display_scores(
    source: Arc<shimmer_core::source::SourceImage>,
    crop: [u32; 4],
    quads: &[Quad; PATCHES],
    clipped: &[bool; PATCHES],
    reference: &Reference,
) -> Result<Value, String> {
    let (w, h) = (source.width as f32, source.height as f32);
    let [x0, y0, cw, ch] = crop;
    let pyramid = Pyramid::build(Arc::clone(&source)).map_err(|e| e.to_string())?;
    let prep = prepare(&EditDocument::new(), &source, &Assets::new(), None).map_err(|e| e.to_string())?;
    let region = Region { x: x0 as f32 / w, y: y0 as f32 / h, w: cw as f32 / w, h: ch as f32 / h };
    let view = View { region, width: cw, height: ch };
    let encoded = CpuPipeline::default()
        .render(&pyramid, &prep, view, &OutputTransform::builtin(OutputSpace::Srgb))
        .map_err(|e| e.to_string())?;
    let pixel = |x: u32, y: u32| {
        let p = encoded[(y * cw + x) as usize];
        let lin = [0, 1, 2].map(|c| f64::from(color::srgb_decode(p[c].clamp(0.0, 1.0))));
        (lin, p[..3].iter().any(|v| *v >= 0.999))
    };
    let local: [Quad; PATCHES] = quads.map(|q| q.map(|[x, y]| [x - f64::from(x0), y - f64::from(y0)]));
    let means = patch_means(&local, cw, ch, &pixel)?;
    let to_xyz = measure::srgb_to_xyz(reference.white);
    let xyz = means.map(|m| color::mulv(&to_xyz, m.mean));
    let display_clipped: Vec<&str> =
        (0..PATCHES).filter(|&i| means[i].clipped()).map(|i| reference.names[i].as_str()).collect();
    // 曝光对齐的一份：在显示之后的线性 sRGB 上整体乘一个系数，让没截断的灰块 Y 与标准值按最小二乘对齐
    let (mut num, mut den) = (0.0, 0.0);
    for &i in GRAYS.iter().filter(|&&i| !clipped[i] && !means[i].clipped()) {
        num += xyz[i][1] * measure::lab_to_xyz(reference.lab[i], reference.white)[1];
        den += xyz[i][1] * xyz[i][1];
    }
    let aligned = if den > 0.0 { num / den } else { f64::NAN };
    let score = |gain: f64| {
        let de: Vec<Option<f64>> = (0..PATCHES)
            .map(|i| {
                (!clipped[i]).then(|| {
                    let lab = measure::xyz_to_lab(xyz[i].map(|v| v * gain), reference.white);
                    shimmer_core::compare::delta_e2000(lab, reference.lab[i])
                })
            })
            .collect();
        let list: Vec<f64> = de.iter().flatten().copied().collect();
        let mean = list.iter().sum::<f64>() / list.len().max(1) as f64;
        let max = list.iter().copied().fold(0.0, f64::max);
        json!({ "de": de, "mean": mean, "max": max })
    };
    let mut out = score(1.0);
    out["clipped_on_display"] = json!(display_clipped);
    out["exposure_aligned"] = score(aligned);
    out["exposure_aligned"]["exposure"] = json!(aligned);
    Ok(out)
}

/// 数据集自己量的相机 RGB 与本次取到的（去掉白平衡后的相机 RGB）比通道比例：|ln(R/G)| 与 |ln(B/G)| 之差的中位数和最大值
fn dataset_agreement(
    cam_wb: &[[f64; 3]; PATCHES],
    as_shot_mul: [f32; 3],
    dataset: &[[f64; 3]; PATCHES],
    clipped: &[bool; PATCHES],
) -> Value {
    let mut diffs = Vec::new();
    for i in 0..PATCHES {
        let ours = [0, 1, 2].map(|c| cam_wb[i][c] / f64::from(as_shot_mul[c]));
        let theirs = dataset[i];
        if clipped[i] || ours.iter().chain(theirs.iter()).any(|v| v.is_nan() || *v <= 0.0) {
            continue;
        }
        for c in [0, 2] {
            diffs.push(((ours[c] / ours[1]).ln() - (theirs[c] / theirs[1]).ln()).abs());
        }
    }
    stats(&diffs)
}

fn photo_row(
    d: &mut Decoder,
    photo: &manifest::Photo,
    reference: &Reference,
    out: Option<&Path>,
) -> Result<Value, (String, Value)> {
    let fail =
        |stage: &str, msg: String| (stage.to_string(), json!({ "id": photo.id, "status": stage, "reason": msg }));
    let data = std::fs::read(&photo.path).map_err(|e| fail("read_failed", e.to_string()))?;
    let got = common::sha256_hex(&data);
    assert!(got.eq_ignore_ascii_case(&photo.sha256), "{} 的校验值不符：清单 {}，实际 {got}", photo.id, photo.sha256);
    let hint = photo.path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let img = d
        .decode_bytes(&data, &hint, Want::Image, &CancelToken::new())
        .map_err(|e| fail("decode_failed", format!("{e:?}")))?;
    drop(data);
    let meta = &img.meta;
    // 清单的坐标按转正后的图给出（数据集如此，见 manifest.rs），解码结果也已转正，直接用
    let (quads, chart) = (photo.quads, photo.chart);
    let raw = meta.raw.clone().ok_or_else(|| fail("excluded", "不是 RAW".into()))?;
    let core_raw = RawColor {
        as_shot_mul: raw.as_shot_mul,
        cam_to_working: raw.cam_to_working,
        xyz_to_cam: raw.xyz_to_cam,
        monochrome: raw.monochrome,
    };
    let m = color::to_f64(&raw.cam_to_working);
    let inv = color::inverse(&m).ok_or_else(|| fail("excluded", "颜色矩阵不可逆".into()))?;
    let words = img.data.words();
    let pixel = rgb16_pixel(words, img.width, &m);
    let means = patch_means(&quads, img.width, img.height, &pixel).map_err(|e| fail("excluded", e))?;
    let clipped = means.map(|p| p.clipped());
    let mean_rgb = means.map(|p| p.mean);
    let crop = chart_crop(chart, img.width, img.height);
    if let Some(dir) = out {
        write_check_image(
            &dir.join(format!("{}_check.png", photo.id)),
            words,
            img.width,
            crop,
            &quads,
            means[GRAYS[0]].mean[1],
        );
    }
    // 灰块在相机 RGB 里的比例 = 拍摄现场光源的相机中性点（只用来定中性点和核对坐标，不是出数字的白平衡）
    let neutral = measure::score(&mean_rgb, &clipped, &m, reference, Wb::Gray).map_err(|e| fail("excluded", e))?;
    let cam_wb = mean_rgb.map(|v| color::mulv(&inv, v));
    let agreement = dataset_agreement(&cam_wb, raw.as_shot_mul, &photo.camera_rgb, &clipped);
    let as_shot = raw.as_shot_mul.map(f64::from);
    let scene_mul = [0, 1, 2].map(|c| as_shot[c] * neutral.gray_mul[c]);
    let (scene_k, scene_tint) = kelvin_of(&core_raw, scene_mul);
    let (shot_k, shot_tint) = kelvin_of(&core_raw, as_shot);
    // 出数字走产品路径：解码结果乘内核的 RAW 白平衡矩阵（f32，与渲染用的同一个）
    let src_color = SourceColor::Raw(core_raw.clone());
    let wb_at = |temperature: f32, tint: f32| {
        adjust::white_balance_matrix(&WhiteBalance { temperature, tint }, WbMode::Absolute, &src_color)
    };
    let shot_wb = wb_at(0.0, 0.0);
    let gray_wb = adjust::raw_neutral_matrix(&core_raw, scene_mul.map(|v| 1.0 / v))
        .map(|w| color::to_f32(&w))
        .ok_or_else(|| fail("excluded", "灰块中性点算不出白平衡矩阵".into()))?;
    let camera = score_product(&mean_rgb, &clipped, &shot_wb, reference).map_err(|e| fail("excluded", e))?;
    let mut gray = score_product(&mean_rgb, &clipped, &gray_wb, reference).map_err(|e| fail("excluded", e))?;
    gray.gray_mul = neutral.gray_mul;
    // V14b：自定义色温、色调取反算出的拍摄值时，与"按拍摄设置"的矩阵差多少
    let as_shot_kelvin_diff = {
        let (k, t) = adjust::as_shot_kelvin(&core_raw);
        let w = wb_at(k, t);
        w.iter().flatten().zip(shot_wb.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max)
    };
    let clipped_names: Vec<&str> = (0..PATCHES).filter(|&i| clipped[i]).map(|i| reference.names[i].as_str()).collect();
    let scored = |s: &measure::Scored| {
        json!({
            "de": s.de, "mean": s.mean, "max": s.max, "worst": reference.names[s.worst],
            "exposure": s.exposure, "gray_mul": s.gray_mul, "gray_chroma": s.gray_chroma,
            "lab": s.lab,
        })
    };
    let mut row = json!({
        "id": photo.id,
        "size": [img.width, img.height], "orientation": meta.orientation,
        "as_shot_mul": raw.as_shot_mul,
        "as_shot_kelvin": shot_k, "as_shot_tint": shot_tint,
        "scene_kelvin": scene_k, "scene_tint": scene_tint, "kelvin_group": kelvin_group(scene_k),
        "clipped": clipped_names,
        "patch_pixels": means.map(|p| p.pixels),
        "dataset_agreement_ln_ratio": agreement,
        "camera_wb": scored(&camera),
        "gray_wb": scored(&gray),
    });
    row["as_shot_kelvin_wb_diff"] = json!(as_shot_kelvin_diff);
    if let Err(e) = measure::grays_look_right(&mean_rgb, &neutral, &clipped, GRAY_MAX_CHROMA) {
        row["status"] = json!("excluded");
        row["reason"] = json!(format!("坐标换算核对不通过：{e}"));
        return Err(("excluded".into(), row));
    }
    let source = Arc::new(img.to_source().map_err(|e| fail("excluded", e.to_string()))?);
    row["display_srgb"] =
        display_scores(source, crop, &quads, &clipped, reference).map_err(|e| fail("display_failed", e))?;
    row["status"] = json!("ok");
    Ok(row)
}

/// 汇总的几种结果：名字、在每张照片的数据里的位置、汇总里的标题
const RESULTS: [(&str, &[&str]); 4] = [
    ("gray_wb", &["gray_wb"]),
    ("camera_wb", &["camera_wb"]),
    ("display_srgb", &["display_srgb"]),
    ("display_srgb_exposure_aligned", &["display_srgb", "exposure_aligned"]),
];
const TITLES: [&str; 4] = [
    "按灰块校正白平衡（显示曲线之前，曝光已归一）",
    "相机白平衡（显示曲线之前，曝光已归一）",
    "显示之后（默认渲染到 sRGB，相机白平衡，不做曝光归一；只作参考）",
    "显示之后、曝光对齐（同上，在显示后的线性 sRGB 上按灰块整体乘一个系数；只作参考）",
];

fn summarize(rows: &[Value], reference: &Reference) -> Value {
    let ok: Vec<&Value> = rows.iter().filter(|r| r["status"] == "ok").collect();
    let num = |r: &Value, path: &[&str]| path.iter().fold(r, |v, k| &v[*k]).as_f64();
    let collect = |path: &[&str]| ok.iter().filter_map(|r| num(r, path)).collect::<Vec<f64>>();
    let mut per_wb = serde_json::Map::new();
    for (key, path) in RESULTS {
        let at = |r: &Value, last: &str| num(r, &path.iter().copied().chain([last]).collect::<Vec<_>>());
        let mut groups: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        let mut split: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for r in &ok {
            if let Some(v) = at(r, "mean") {
                groups.entry(r["kelvin_group"].as_str().unwrap_or("?").to_string()).or_default().push(v);
                let warm = r["scene_kelvin"].as_f64().is_some_and(|k| k < 5500.0);
                split.entry(if warm { "5500K 以下" } else { "5500K 以上" }.to_string()).or_default().push(v);
            }
        }
        let mut patches = Vec::new();
        for (i, name) in reference.names.iter().enumerate() {
            let v: Vec<f64> = ok.iter().filter_map(|r| path.iter().fold(*r, |v, k| &v[*k])["de"][i].as_f64()).collect();
            patches.push(json!({ "patch": name, "de": stats(&v) }));
        }
        let mut order: Vec<(f64, usize)> =
            patches.iter().enumerate().map(|(i, p)| (p["de"]["mean"].as_f64().unwrap_or(0.0), i)).collect();
        order.sort_by(|a, b| b.0.total_cmp(&a.0));
        let worst: Vec<Value> =
            order.iter().take(6).map(|(v, i)| json!({ "patch": reference.names[*i], "mean_de": v })).collect();
        per_wb.insert(
            key.into(),
            json!({
                "photo_mean": stats(&ok.iter().filter_map(|r| at(r, "mean")).collect::<Vec<_>>()),
                "photo_max": stats(&ok.iter().filter_map(|r| at(r, "max")).collect::<Vec<_>>()),
                "by_kelvin": groups.iter().map(|(k, v)| (k.clone(), stats(v))).collect::<serde_json::Map<_, _>>(),
                "by_5500k": split.iter().map(|(k, v)| (k.clone(), stats(v))).collect::<serde_json::Map<_, _>>(),
                "patches": patches,
                "worst_patches": worst,
            }),
        );
    }
    let mut status: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for r in rows {
        let s = r["status"].as_str().unwrap_or("?").to_string();
        if s != "ok" {
            status.entry(s).or_default().push(json!({ "id": r["id"], "reason": r["reason"] }));
        }
    }
    json!({
        "photos": rows.len(),
        "measured": ok.len(),
        "not_measured": status,
        "clipped_patches": rows.iter().filter(|r| r["clipped"].as_array().is_some_and(|a| !a.is_empty()))
            .map(|r| json!({ "id": r["id"], "clipped": r["clipped"] })).collect::<Vec<_>>(),
        "dataset_agreement_median": stats(&collect(&["dataset_agreement_ln_ratio", "median"])),
        "dataset_agreement_max": stats(&collect(&["dataset_agreement_ln_ratio", "max"])),
        "scene_kelvin": stats(&collect(&["scene_kelvin"])),
        "as_shot_kelvin_wb_diff": stats(&collect(&["as_shot_kelvin_wb_diff"])),
        "results": per_wb,
    })
}

fn summary_text(summary: &Value, render_version: u32) -> String {
    let f = |v: &Value| v.as_f64().map_or("-".to_string(), |x| format!("{x:.2}"));
    let line = |s: &Value| {
        format!(
            "中位数 {}，最好 {}，最差 {}，平均 {}（{} 张）",
            f(&s["median"]),
            f(&s["min"]),
            f(&s["max"]),
            f(&s["mean"]),
            s["n"]
        )
    };
    let mut t = format!(
        "色卡色差汇总（CIEDE2000，标准色值白点 D50；渲染版本 {render_version}）\n照片 {} 张，出数字 {} 张\n\n",
        summary["photos"], summary["measured"]
    );
    for ((key, _), title) in RESULTS.iter().zip(TITLES) {
        let r = &summary["results"][key];
        t += &format!(
            "## {title}\n每张平均色差：{}\n每张最大色差：{}\n按估算色温分组（每张平均色差）：\n",
            line(&r["photo_mean"]),
            line(&r["photo_max"])
        );
        if let Some(g) = r["by_kelvin"].as_object() {
            for (k, s) in g {
                t += &format!("  {k}：{}\n", line(s));
            }
        }
        if let Some(g) = r["by_5500k"].as_object() {
            for (k, s) in g {
                t += &format!("  {k}：{}\n", line(s));
            }
        }
        t += "最差的色块（出数字的照片上的平均）：";
        if let Some(w) = r["worst_patches"].as_array() {
            t += &w
                .iter()
                .map(|p| format!("{} {}", p["patch"].as_str().unwrap_or("?"), f(&p["mean_de"])))
                .collect::<Vec<_>>()
                .join("，");
        }
        t += "\n\n";
    }
    t += &format!("估算色温（灰块）：{}\n", line(&summary["scene_kelvin"]));
    t += &format!(
        "自定义色温取反算的拍摄值时与按拍摄设置的白平衡矩阵之差（元素最大绝对差）：{}\n",
        line(&summary["as_shot_kelvin_wb_diff"])
    );
    t += &format!(
        "坐标核对：与数据集自量相机 RGB 的通道比例差（|Δln|）每张中位数的分布 {}；每张最大值的分布 {}\n",
        line(&summary["dataset_agreement_median"]),
        line(&summary["dataset_agreement_max"])
    );
    t += &format!("没出数字的照片：{}\n", summary["not_measured"]);
    t += &format!("有过曝色块的照片：{}\n", summary["clipped_patches"]);
    t
}

#[test]
#[ignore = "要本机色卡目录"]
fn 色卡色差() {
    let Some(dir) = std::env::var_os("SHIMMER_CHART_DIR") else {
        eprintln!("没有设置 SHIMMER_CHART_DIR，跳过");
        return;
    };
    let dir = PathBuf::from(dir);
    let manifest = manifest::load(&dir).unwrap_or_else(|e| panic!("{e}"));
    let out = common::out_dir();
    // 只跑其中几张（逗号分隔的照片名），调试用；正式结果不设
    let only: Option<Vec<String>> =
        std::env::var("SHIMMER_CHART_ONLY").ok().map(|v| v.split(',').map(|s| s.trim().to_string()).collect());
    let mut d = decoder();
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    for photo in manifest.photos.iter().filter(|p| only.as_ref().is_none_or(|o| o.contains(&p.id))) {
        let row = match photo_row(&mut d, photo, &manifest.reference, out.as_deref()) {
            Ok(r) => r,
            Err((stage, r)) => {
                if stage != "excluded" {
                    failures.push(format!("{}：{}", photo.id, r["reason"]));
                }
                r
            }
        };
        eprintln!(
            "{} {} 灰块 {} 相机 {} 显示 {}",
            photo.id, row["status"], row["gray_wb"]["mean"], row["camera_wb"]["mean"], row["display_srgb"]["mean"]
        );
        rows.push(row);
    }
    let summary = summarize(&rows, &manifest.reference);
    let text = summary_text(&summary, shimmer_core::RENDER_VERSION);
    eprintln!("{text}");
    if let Some(dir) = &out {
        let all = json!({
            "render_version": shimmer_core::RENDER_VERSION,
            "reference_sha256": manifest.reference_sha256,
            "method": { "shrink": SHRINK, "camera_clip": CAMERA_CLIP, "clipped_fraction": measure::CLIPPED_LIMIT, "gray_max_chroma": GRAY_MAX_CHROMA },
            "summary": summary,
            "photos": rows,
        });
        std::fs::write(dir.join("chart.json"), serde_json::to_string_pretty(&all).unwrap()).unwrap();
        std::fs::write(dir.join("chart_summary.txt"), &text).unwrap();
    }
    assert!(failures.is_empty(), "有照片没跑通：{failures:#?}");
}
