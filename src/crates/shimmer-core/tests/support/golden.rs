//! 金样：`testdata/golden/<场景>/<用例>/` 下放 `case.json`（说明、容差、渲染版本）、`reference.png`（参考图）
//! 和 `document.json`（渲染所用的编辑文档，契约格式；输入图和资产由测试代码生成，见各测试）。
//!
//! - 比较：最大绝对差（8 位）、平均和最大 ΔE2000、亮度 SSIM，按 `case.json` 的容差判定。
//! - 缺参考图时测试失败。`SHIMMER_GOLDEN_UPDATE=missing` 只补缺的；`=场景/用例,场景/用例` 重写列出的。
//!   没有"全部重写"：更新参考图必须写进计划、附新旧对比由负责人目视确认（AGENTS.md）。
//! - `SHIMMER_GOLDEN_REPORT=<目录>`：写对比页（参考图、本次结果、差异图、数值）。
//!
//! shimmer-core 和 shimmer-decode 的测试共用本文件（`#[path]` 引入）。
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shimmer_core::compare::{self, Diff};

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../testdata/golden")
}

#[derive(Clone, Copy, Debug)]
pub struct Tolerance {
    pub max_abs_8bit: f32,
    pub mean_de: f64,
    pub min_ssim: f64,
}

impl Tolerance {
    /// 程序生成的图：只允许不同平台浮点运算的细小差异
    pub const SYNTHETIC: Self = Self { max_abs_8bit: 2.0, mean_de: 0.2, min_ssim: 0.995 };
    /// 真实样张：解码库（含多线程去马赛克）在不同平台上可能有细小差异
    pub const SAMPLE: Self = Self { max_abs_8bit: 4.0, mean_de: 0.3, min_ssim: 0.99 };
}

/// 参考图的位深
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    Eight,
    Sixteen,
}

pub struct Outcome {
    pub id: String,
    pub passed: bool,
    pub message: String,
}

fn update_mode(id: &str) -> (bool, bool) {
    let v = std::env::var("SHIMMER_GOLDEN_UPDATE").unwrap_or_default();
    let missing = v.split(',').any(|s| s.trim() == "missing");
    let this = v.split(',').any(|s| s.trim() == id);
    (missing, this)
}

/// 比较一个用例。`encoded` 是 0～1 的编码值（RGBA），`width`×`height`。
#[allow(clippy::too_many_arguments)]
pub fn check(
    scene: &str,
    case: &str,
    description: &str,
    width: u32,
    height: u32,
    encoded: &[[f32; 4]],
    tolerance: Tolerance,
    depth: Depth,
) -> Outcome {
    let id = format!("{scene}/{case}");
    let dir = root().join(scene).join(case);
    let reference_path = dir.join("reference.png");
    let case_path = dir.join("case.json");
    let (fill_missing, rewrite) = update_mode(&id);
    let exists = reference_path.exists() && case_path.exists();
    if rewrite || (!exists && fill_missing) {
        std::fs::create_dir_all(&dir).unwrap();
        write_png(&reference_path, width, height, encoded, depth);
        let meta = json!({
            "id": id,
            "description": description,
            "render_version": shimmer_core::RENDER_VERSION,
            "size": [width, height],
            "depth": if depth == Depth::Sixteen { 16 } else { 8 },
            "tolerance": { "max_abs_8bit": tolerance.max_abs_8bit, "mean_de": tolerance.mean_de, "min_ssim": tolerance.min_ssim },
        });
        std::fs::write(&case_path, serde_json::to_string_pretty(&meta).unwrap() + "\n").unwrap();
    } else if !exists {
        return Outcome {
            id, passed: false, message: "缺少参考图（首次生成：SHIMMER_GOLDEN_UPDATE=missing）".into()
        };
    }
    let meta: Value = serde_json::from_slice(&std::fs::read(&case_path).unwrap()).unwrap();
    if let Err(message) = check_render_version(&meta) {
        return Outcome { id, passed: false, message };
    }
    let t = &meta["tolerance"];
    let tolerance = Tolerance {
        max_abs_8bit: t["max_abs_8bit"].as_f64().unwrap() as f32,
        mean_de: t["mean_de"].as_f64().unwrap(),
        min_ssim: t["min_ssim"].as_f64().unwrap(),
    };
    let (rw, rh, reference) = read_png(&reference_path);
    if (rw, rh) != (width, height) {
        return Outcome {
            id, passed: false, message: format!("尺寸不同：参考 {rw}x{rh}，本次 {width}x{height}")
        };
    }
    let d = compare::diff(width, height, &reference, encoded);
    let passed =
        d.max_abs_8bit <= tolerance.max_abs_8bit && d.mean_de <= tolerance.mean_de && d.ssim >= tolerance.min_ssim;
    let message = format!(
        "最大差 {:.2}/255（≤{}），平均 ΔE {:.4}（≤{}），最大 ΔE {:.3}，SSIM {:.5}（≥{}）",
        d.max_abs_8bit, tolerance.max_abs_8bit, d.mean_de, tolerance.mean_de, d.max_de, d.ssim, tolerance.min_ssim
    );
    if let Some(report) = report_dir() {
        write_report(&report, &id, description, width, height, &reference, encoded, &d, passed, &message, depth);
    }
    Outcome { id, passed, message }
}

/// `case.json` 的渲染版本：必须有，且不能比本内核的 `RENDER_VERSION` 新（参考图来自更新的算法时，
/// 说明代码回退了或版本号没升，比对结果没有意义）。
pub fn check_render_version(meta: &Value) -> Result<u64, String> {
    let current = u64::from(shimmer_core::RENDER_VERSION);
    match meta["render_version"].as_u64() {
        None => Err("case.json 缺 render_version".into()),
        Some(v) if v > current => Err(format!("参考图的渲染版本 {v} 比内核的 {current} 新")),
        Some(v) => Ok(v),
    }
}

/// `testdata/golden/` 下全部 `case.json`（含真实样张的用例），返回（用例编号，内容）
pub fn all_cases() -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let Ok(scenes) = std::fs::read_dir(root()) else { return out };
    for scene in scenes.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()) {
        let Ok(cases) = std::fs::read_dir(scene.path()) else { continue };
        for case in cases.filter_map(|e| e.ok()) {
            let path = case.path().join("case.json");
            if let Ok(bytes) = std::fs::read(&path) {
                let id = format!("{}/{}", scene.file_name().to_string_lossy(), case.file_name().to_string_lossy());
                out.push((id, serde_json::from_slice(&bytes).unwrap_or(Value::Null)));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 用例的编辑文档：与 `document.json` 逐字节比较。文件缺失时按 `SHIMMER_GOLDEN_UPDATE` 的规则补写。
/// 编辑文档变了说明用例本身变了，参考图也要按受控流程重新确认，所以这里不自动改写。
pub fn check_document(scene: &str, case: &str, json: &str) -> Option<Outcome> {
    let id = format!("{scene}/{case}");
    let path = root().join(scene).join(case).join("document.json");
    let (fill_missing, rewrite) = update_mode(&id);
    if rewrite || (!path.exists() && fill_missing) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, json).unwrap();
        return None;
    }
    let fail = |message: String| Some(Outcome { id: format!("{id}（编辑文档）"), passed: false, message });
    match std::fs::read_to_string(&path) {
        // 仓库里的文本文件可能被换成 CRLF
        Ok(old) if old.replace("\r\n", "\n") == json => None,
        Ok(old) => {
            // 指出第一处不同，自动构建的日志里才看得出是哪里对不上
            let old = old.replace("\r\n", "\n");
            let at = old.lines().zip(json.lines()).position(|(a, b)| a != b);
            let detail = match at {
                Some(i) => format!(
                    "第 {} 行：文件里是 {}，现在是 {}",
                    i + 1,
                    old.lines().nth(i).unwrap_or_default().trim(),
                    json.lines().nth(i).unwrap_or_default().trim()
                ),
                None => format!("行数不同：文件 {} 行，现在 {} 行", old.lines().count(), json.lines().count()),
            };
            fail(format!("编辑文档与 document.json 不同（{detail}）"))
        }
        Err(e) => fail(format!("读不到 document.json：{e}")),
    }
}
/// 汇总：打印每个用例，有失败就 panic
pub fn assert_all(outcomes: &[Outcome]) {
    let mut failed = 0;
    for o in outcomes {
        eprintln!("{} {}：{}", if o.passed { "通过" } else { "失败" }, o.id, o.message);
        failed += usize::from(!o.passed);
    }
    if let Some(report) = report_dir() {
        write_index(&report);
        eprintln!("对比页：{}", report.join("index.html").display());
    }
    assert_eq!(failed, 0, "{failed} 个金样不通过");
}

pub fn report_dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var_os("SHIMMER_GOLDEN_REPORT")?);
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// 编码值先按写 8 位参考图的同一规则量化成 8 位，再还原成 0～1：真实样张的比对用（CORE-20261217-01 T7）。
/// 参考图本身是 8 位，量化前的小数部分只会让本次结果和参考图差出最多半级，量化后两边按同一把尺子比。
pub fn quantize8(width: u32, height: u32, encoded: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let q = shimmer_core::pipeline::to_rgba8(width, height, encoded).data;
    q.as_chunks::<4>().0.iter().map(|p| p.map(|v| f32::from(v) / 255.0)).collect()
}

pub fn write_png(path: &Path, width: u32, height: u32, encoded: &[[f32; 4]], depth: Depth) {
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut e = png::Encoder::new(file, width, height);
    e.set_color(png::ColorType::Rgba);
    e.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let data: Vec<u8> = match depth {
        Depth::Sixteen => {
            e.set_depth(png::BitDepth::Sixteen);
            shimmer_core::pipeline::to_rgba16(encoded).iter().flat_map(|v| v.to_be_bytes()).collect()
        }
        Depth::Eight => {
            e.set_depth(png::BitDepth::Eight);
            shimmer_core::pipeline::to_rgba8(width, height, encoded).data
        }
    };
    let mut w = e.write_header().unwrap();
    w.write_image_data(&data).unwrap();
    w.finish().unwrap();
}

pub fn read_png(path: &Path) -> (u32, u32, Vec<[f32; 4]>) {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba, "参考图应为 RGBA");
    let px = match info.bit_depth {
        png::BitDepth::Sixteen => buf[..info.buffer_size()]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| std::array::from_fn(|i| f32::from(u16::from_be_bytes([c[i * 2], c[i * 2 + 1]])) / 65535.0))
            .collect(),
        _ => buf[..info.buffer_size()]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| std::array::from_fn(|i| f32::from(c[i]) / 255.0))
            .collect(),
    };
    (info.width, info.height, px)
}

#[allow(clippy::too_many_arguments)]
fn write_report(
    report: &Path,
    id: &str,
    description: &str,
    w: u32,
    h: u32,
    reference: &[[f32; 4]],
    actual: &[[f32; 4]],
    d: &Diff,
    passed: bool,
    message: &str,
    depth: Depth,
) {
    let dir = report.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    write_png(&dir.join("reference.png"), w, h, reference, Depth::Eight);
    write_png(&dir.join("actual.png"), w, h, actual, depth);
    // 差异图：每个像素的 ΔE2000，ΔE 5 及以上为全白
    let heat: Vec<[f32; 4]> = reference
        .iter()
        .zip(actual)
        .map(|(a, b)| {
            let de = compare::delta_e2000(
                compare::srgb_to_lab([a[0], a[1], a[2]]),
                compare::srgb_to_lab([b[0], b[1], b[2]]),
            );
            let v = (de / 5.0).min(1.0) as f32;
            [v, v, v, 1.0]
        })
        .collect();
    write_png(&dir.join("diff.png"), w, h, &heat, Depth::Eight);
    let entry = json!({
        "id": id, "description": description, "passed": passed, "message": message,
        "max_abs_8bit": d.max_abs_8bit, "mean_de": d.mean_de, "max_de": d.max_de, "ssim": d.ssim,
    });
    std::fs::write(report.join(format!("{}.json", id.replace('/', "__"))), entry.to_string()).unwrap();
}

/// 对比页：读报告目录里全部用例的结果
pub fn write_index(report: &Path) {
    let mut entries: Vec<Value> = std::fs::read_dir(report)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
        .collect();
    entries.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    let failed = entries.iter().filter(|e| e["passed"] != true).count();
    let mut html = String::from(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>金样对比</title><style>\
         body{font-family:sans-serif;margin:16px}table{border-collapse:collapse}td,th{border:1px solid #999;padding:4px;vertical-align:top}\
         img{max-width:320px;image-rendering:pixelated}.fail{background:#fdd}</style></head><body>",
    );
    html += &format!(
        "<h1>金样对比</h1><p>{} 个用例，{} 个不通过。三列图：参考图、本次结果、差异（ΔE2000，5 以上全白）。</p><table>",
        entries.len(),
        failed
    );
    html += "<tr><th>用例</th><th>结果</th><th>参考</th><th>本次</th><th>差异</th></tr>";
    for e in &entries {
        let id = e["id"].as_str().unwrap_or_default();
        let class = if e["passed"] == true { "" } else { " class=\"fail\"" };
        html += &format!(
            "<tr{class}><td><b>{id}</b><br>{}</td><td>{}<br>{}</td><td><img src=\"{id}/reference.png\"></td><td><img src=\"{id}/actual.png\"></td><td><img src=\"{id}/diff.png\"></td></tr>",
            escape(e["description"].as_str().unwrap_or_default()),
            if e["passed"] == true { "通过" } else { "不通过" },
            escape(e["message"].as_str().unwrap_or_default()),
        );
    }
    html += "</table></body></html>\n";
    std::fs::write(report.join("index.html"), html).unwrap();
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
