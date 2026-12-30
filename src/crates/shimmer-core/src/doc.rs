//! 契约的编辑文档（`shimmer_contract::EditDocument`）→ 内核能直接执行的系数。
//!
//! 内核不另定义文档结构：渲染的输入就是契约的编辑文档，这里只负责"读懂"它，
//! 把能做的部分编译成 [`LayerUniform`]，做不了的部分跳过并记进 [`Skipped`]（界面和 AI 据此提示）。
//!
//! 本版能做的：
//! - 冲洗设置：RAW 的白平衡（拍摄时的 / 自定义色温和色调）。其余冲洗设置（自动白平衡、高光重建、
//!   相机配置选择、镜头校正）跳过并报告。
//! - 图层：调整图层里 [`IMPLEMENTED`] 列出的操作（白平衡是相对的）；像素图层（PNG 资产，按 `center`、`scale`、`rotation` 摆放）；九种混合模式、不透明度。
//! - 蒙版：位图（PNG 灰度资产）的加、减、反相、羽化。其他形状（画笔、渐变、亮度范围、颜色范围）
//!   在 N11 做，遇到时整层跳过并报告（只画一部分蒙版会把调整用到不该用的地方）。
//! - 输出几何（裁剪、旋转、翻转）和扩展画布：还没有，跳过并报告。
//!
//! 修复图层、不认识的图层种类、操作类型、混合模式、蒙版形状：跳过并报告。

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail, ensure};
use shimmer_contract::document::{
    AssetRef, BlendMode as DocBlend, LayerContent, Mask as DocMask, MaskMode, MaskShape as DocShape, ParamValue,
    PixelContent, WhiteBalanceMode,
};
use shimmer_contract::open::Open;
use shimmer_contract::{EditDocument, Layer as DocLayer, Operation};

use crate::adjust::{self, Adjustments, ColorAdjust, LayerUniform, Tone, WbMode, WhiteBalance};
use crate::blend::BlendMode;
use crate::color;
use crate::mask::{Bitmap, Mask, MaskOp, MaskPart, MaskRaster, MaskShape};
use crate::source::{Plane, SourceColor};
use crate::tools::{BlackWhite, Calibration, Curves, Grading, Grain, Hsl, Points, Tools};

/// 内核有算法的操作类型，按处理的先后排。接入引擎时用它调用 `Registry::set_implemented`。
pub const IMPLEMENTED: [&str; 9] = [
    "adjust.whiteBalance",
    "adjust.calibration",
    "adjust.tone",
    "adjust.curve",
    "adjust.color",
    "adjust.hsl",
    "adjust.blackWhite",
    "adjust.colorGrading",
    "adjust.grain",
];

/// 冲洗设置在编译结果里占的"图层"编号（不与文档编号冲突：文档编号不能含空格）
pub const DEVELOP_LAYER: &str = "develop white balance";

/// 编辑文档里被跳过的一项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// 所在图层；冲洗设置、输出几何为 `None`
    pub layer_id: Option<String>,
    /// 所在操作
    pub op_id: Option<String>,
    /// 稳定的英文代号：`notImplemented`、`unknown`、`missingAsset`、`badAsset`、`rawOnly`
    pub code: &'static str,
    /// 跳过的是什么（操作类型、字段名、形状种类）
    pub what: String,
}

// ---------------------------------------------------------------- 资产

/// 一份资产解出来的内容
#[derive(Clone, Debug)]
pub enum AssetImage {
    /// 灰度（0～1），给位图蒙版
    Gray(Arc<Bitmap>),
    /// 工作空间的 RGBA，给像素图层
    Color(Arc<Plane>),
}

/// 资产表：资产引用的 `hash` → 解出来的图像。内核不读磁盘，由调用方（工程文件、测试）放进来。
/// 还缓存算好的蒙版：拖动滑块时同一个蒙版不重复羽化。
#[derive(Default)]
pub struct Assets {
    items: HashMap<String, AssetImage>,
    rasters: Mutex<HashMap<u64, Arc<MaskRaster>>>,
}

/// 算好的蒙版最多缓存多少个
const RASTER_CACHE: usize = 32;

impl Assets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, asset: &AssetRef, image: AssetImage) {
        self.items.insert(asset.hash.clone(), image);
        self.rasters.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn get(&self, asset: &AssetRef) -> Option<&AssetImage> {
        self.items.get(&asset.hash)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 读一份 PNG 资产。灰度（可带透明，透明通道不用）→ 蒙版用的灰度图；彩色 → 按 sRGB 解码到工作空间。
    /// 8 位和 16 位都可以；带的色彩配置文件不用（资产由本程序生成，一律是 sRGB）。
    pub fn insert_png(&mut self, asset: &AssetRef, bytes: &[u8]) -> Result<()> {
        ensure!(asset.media_type == "image/png", "资产不是 PNG：{}", asset.media_type);
        let image = decode_png(bytes)?;
        self.insert(asset, image);
        Ok(())
    }

    fn raster(&self, key: u64, make: impl FnOnce() -> Result<MaskRaster>) -> Result<Arc<MaskRaster>> {
        if let Some(r) = self.rasters.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Ok(Arc::clone(r));
        }
        let r = Arc::new(make()?);
        let mut cache = self.rasters.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= RASTER_CACHE {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&r));
        Ok(r)
    }
}

/// 资产不可信（工程文件可能来自别人）：尺寸设上限，解码出错只让这一份资产不可用。
const MAX_ASSET_PIXELS: u64 = 200_000_000;

fn decode_png(bytes: &[u8]) -> Result<AssetImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().context("PNG 头读不出")?;
    let (w, h) = (reader.info().width, reader.info().height);
    ensure!(w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_ASSET_PIXELS, "PNG 尺寸不合理：{w}×{h}");
    let mut buf = vec![0; reader.output_buffer_size().context("PNG 太大")?];
    let info = reader.next_frame(&mut buf).context("PNG 数据读不出")?;
    let buf = &buf[..info.buffer_size()];
    let channels = info.color_type.samples();
    let values: Vec<f32> = match info.bit_depth {
        png::BitDepth::Sixteen => {
            buf.as_chunks::<2>().0.iter().map(|&b| f32::from(u16::from_be_bytes(b)) / 65535.0).collect()
        }
        png::BitDepth::Eight => buf.iter().map(|&b| f32::from(b) / 255.0).collect(),
        other => bail!("PNG 位深 {other:?} 没有展开"),
    };
    let n = w as usize * h as usize;
    ensure!(values.len() == n * channels, "PNG 数据长度不符");
    match info.color_type {
        png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha => {
            let gray = values.iter().step_by(channels).copied().collect();
            Ok(AssetImage::Gray(Arc::new(Bitmap::new(w, h, gray)?)))
        }
        png::ColorType::Rgb | png::ColorType::Rgba => {
            let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
            let data = values
                .chunks_exact(channels)
                .map(|p| {
                    let c = color::apply(&m, [p[0], p[1], p[2]].map(color::srgb_decode));
                    [c[0], c[1], c[2], if channels == 4 { p[3] } else { 1.0 }]
                })
                .collect();
            Ok(AssetImage::Color(Arc::new(Plane { width: w, height: h, data })))
        }
        other => bail!("PNG 颜色类型 {other:?} 没有展开"),
    }
}

fn gray_to_plane(b: &Bitmap) -> Plane {
    let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
    let data = b
        .data
        .iter()
        .map(|&g| {
            let c = color::apply(&m, [color::srgb_decode(g); 3]);
            [c[0], c[1], c[2], 1.0]
        })
        .collect();
    Plane { width: b.width, height: b.height, data }
}

// ---------------------------------------------------------------- 编译

/// 一层编译好的结果
pub(crate) struct Compiled {
    pub uniform: LayerUniform,
    pub tools: Option<Tools>,
    pub mask: Option<Arc<MaskRaster>>,
    pub pixels: Option<Arc<Plane>>,
    /// 这一层内容的指纹（不含在表里的位置），图层结果缓存用
    pub hash: u64,
}

/// 编译结果：从下到上的图层（冲洗设置在最前），加上跳过的项。
pub(crate) struct CompiledDoc {
    pub layers: Vec<Compiled>,
    pub skipped: Vec<Skipped>,
}

fn skip(out: &mut Vec<Skipped>, layer: Option<&str>, op: Option<&str>, code: &'static str, what: impl Into<String>) {
    out.push(Skipped { layer_id: layer.map(str::to_owned), op_id: op.map(str::to_owned), code, what: what.into() });
}

fn number(op: &Operation, name: &str) -> f32 {
    number_or(op, name, 0.0)
}

/// 没有给的参数用登记的默认值 `default`
fn number_or(op: &Operation, name: &str, default: f32) -> f32 {
    op.params.get(name).and_then(ParamValue::as_f64).map_or(default, |v| v as f32)
}

/// 没有给的曲线返回空的点列（按直线处理）
fn points(op: &Operation, name: &str) -> Points {
    match op.params.get(name) {
        Some(ParamValue::Points(p)) => p.clone(),
        _ => Points::new(),
    }
}

/// HSL、黑白的参数名里八种颜色的写法，顺序与登记表一致
const BAND_NAMES: [&str; 8] = ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];

fn hash_f(h: &mut impl Hasher, v: f32) {
    v.to_bits().hash(h);
}

/// 契约的混合模式对应的内核模式；不认识的返回 None
pub fn blend_mode(m: &DocBlend) -> Option<BlendMode> {
    Some(match m {
        DocBlend::Normal => BlendMode::Normal,
        DocBlend::Multiply => BlendMode::Multiply,
        DocBlend::Screen => BlendMode::Screen,
        DocBlend::Overlay => BlendMode::Overlay,
        DocBlend::SoftLight => BlendMode::SoftLight,
        DocBlend::Darken => BlendMode::Darken,
        DocBlend::Lighten => BlendMode::Lighten,
        DocBlend::Color => BlendMode::Color,
        DocBlend::Luminosity => BlendMode::Luminosity,
        DocBlend::Unknown(_) => return None,
    })
}

/// 把编辑文档编译成系数。`size` 是原图（摆正后）的宽高，像素图层的摆放和羽化半径要用。
/// `up_to_layer` 给出时只做到这一层（含）为止；编号不存在时报错。
pub(crate) fn compile(
    doc: &EditDocument,
    source: &SourceColor,
    size: (u32, u32),
    assets: &Assets,
    up_to_layer: Option<&str>,
) -> Result<CompiledDoc> {
    ensure!(size.0 > 0 && size.1 > 0, "原图尺寸为 0");
    if let Some(id) = up_to_layer {
        ensure!(doc.layer(id).is_some(), "没有编号为 {id} 的图层");
    }
    let mut skipped = Vec::new();
    let mut layers = Vec::new();
    develop(doc, source, &mut layers, &mut skipped);
    for layer in &doc.layers {
        if layer.enabled
            && let Some(c) = compile_layer(layer, source, size, assets, &mut skipped)
        {
            layers.push(c);
        }
        if up_to_layer == Some(layer.id.as_str()) {
            break;
        }
    }
    let g = &doc.geometry;
    if g.crop.is_some() || g.quarter_turns != 0 || g.flip_horizontal || g.flip_vertical {
        skip(&mut skipped, None, None, "notImplemented", "geometry");
    }
    let c = &doc.canvas;
    if (c.x, c.y, c.width, c.height) != (0.0, 0.0, 1.0, 1.0) {
        skip(&mut skipped, None, None, "notImplemented", "canvas");
    }
    Ok(CompiledDoc { layers, skipped })
}

/// 冲洗设置。RAW 的白平衡编译成最前面的一层（绝对色温）。
///
/// 解码结果是相机自带的换算（LibRaw 在相机 RGB 里按通道乘拍摄系数）；内核的 RAW 白平衡换成先回到 XYZ
/// 再做色度适应（见 [`adjust::raw_neutral_matrix`]），所以"按拍摄设置"也要补一层。单色相机、没有可用的
/// 相机矩阵时这一层是单位阵，不加（输出与解码结果一致）。自动白平衡和不认识的方式还没实现，按拍摄设置出图。
fn develop(doc: &EditDocument, source: &SourceColor, layers: &mut Vec<Compiled>, skipped: &mut Vec<Skipped>) {
    let d = &doc.develop;
    let wb = &d.color.white_balance;
    let raw = match source {
        SourceColor::Raw(r) => Some(r),
        SourceColor::Rendered => None,
    };
    let as_shot = raw.is_some_and(|r| adjust::raw_as_shot_matrix(r).is_some());
    // 要编译的（色温, 色调）；色温 0 表示按拍摄设置，与 `white_balance_matrix` 的约定一致
    let target = match &wb.mode {
        WhiteBalanceMode::AsShot => as_shot.then_some((0.0, 0.0)),
        // 没给色温时按拍摄时的（色调也不生效）
        WhiteBalanceMode::Custom if raw.is_some() => {
            Some((wb.temperature.unwrap_or(0.0) as f32, wb.tint.unwrap_or(0.0) as f32))
        }
        WhiteBalanceMode::Custom => {
            skip(skipped, None, None, "rawOnly", "develop.color.whiteBalance");
            None
        }
        WhiteBalanceMode::Auto => {
            skip(skipped, None, None, "notImplemented", "develop.color.whiteBalance.auto");
            as_shot.then_some((0.0, 0.0))
        }
        WhiteBalanceMode::Unknown(m) => {
            skip(skipped, None, None, "unknown", format!("develop.color.whiteBalance.{m}"));
            as_shot.then_some((0.0, 0.0))
        }
    };
    if let Some((temperature, tint)) = target {
        let adj = Adjustments { white_balance: Some(WhiteBalance { temperature, tint }), ..Default::default() };
        let mut u = LayerUniform::identity();
        let tools = u.set_adjustments(&adj, WbMode::Absolute, source);
        let mut h = DefaultHasher::new();
        DEVELOP_LAYER.hash(&mut h);
        bytemuck::bytes_of(&u).hash(&mut h);
        layers.push(Compiled { uniform: u, tools, mask: None, pixels: None, hash: h.finish() });
    }
    if d.decode.highlights.as_str() != "clip" {
        skip(skipped, None, None, "notImplemented", format!("develop.decode.highlights.{}", d.decode.highlights));
    }
    if d.color.profile != "auto" {
        skip(skipped, None, None, "notImplemented", "develop.color.profile");
    }
    if d.lens.enabled {
        skip(skipped, None, None, "notImplemented", "develop.lens");
    }
}

fn compile_layer(
    layer: &DocLayer,
    source: &SourceColor,
    size: (u32, u32),
    assets: &Assets,
    skipped: &mut Vec<Skipped>,
) -> Option<Compiled> {
    let id = Some(layer.id.as_str());
    let Some(content) = layer.content.known() else {
        skip(skipped, id, None, "unknown", format!("layer.{}", layer.content.tag()));
        return None;
    };
    let Some(blend) = blend_mode(&layer.blend_mode) else {
        skip(skipped, id, None, "unknown", format!("blendMode.{}", layer.blend_mode));
        return None;
    };
    let mut h = DefaultHasher::new();
    let mut u = LayerUniform::identity();
    u.blend = blend.code();
    u.opacity = if layer.opacity.is_finite() { layer.opacity.clamp(0.0, 1.0) as f32 } else { 1.0 };
    let mut pixels = None;
    let mut tools = None;
    match content {
        LayerContent::Adjustment(list) => {
            let adj = adjustments(layer, &list.operations, skipped);
            tools = u.set_adjustments(&adj, WbMode::Relative, source);
            if u.flags == 0 {
                // 所有调整都是"不变"：整层跳过，不花时间
                return None;
            }
        }
        LayerContent::Retouch(list) => {
            for op in list.operations.iter().filter(|o| o.enabled) {
                skip(skipped, id, Some(&op.id), "notImplemented", op.op_type.clone());
            }
            return None;
        }
        LayerContent::Pixel(p) => {
            let image = match assets.get(&p.asset) {
                Some(AssetImage::Color(c)) => Arc::clone(c),
                Some(AssetImage::Gray(g)) => Arc::new(gray_to_plane(g)),
                None => {
                    skip(skipped, id, None, "missingAsset", p.asset.hash.clone());
                    return None;
                }
            };
            u.flags |= crate::adjust::FLAG_PIXELS;
            u.place = placement(p, size, (image.width, image.height));
            p.asset.hash.hash(&mut h);
            pixels = Some(image);
        }
    }
    let mut mask = None;
    if let Some(m) = &layer.mask {
        match mask_raster(layer, m, size, assets, skipped) {
            MaskResult::Ok(r, key) => {
                key.hash(&mut h);
                mask = Some(r);
            }
            MaskResult::Empty => return None,
            MaskResult::Skip => return None,
        }
    }
    layer.id.hash(&mut h);
    bytemuck::bytes_of(&u).hash(&mut h);
    if let Some(t) = &tools {
        t.hash_into(&mut h);
    }
    Some(Compiled { uniform: u, tools, mask, pixels, hash: h.finish() })
}

/// 调整图层里的操作 → 一组调整。同一种调整只有一份（契约规则 2），顺序由内核固定（见 [`adjust`]，
/// 与登记表的 `order` 一致），与操作在文档里的先后无关。
fn adjustments(layer: &DocLayer, ops: &[Operation], skipped: &mut Vec<Skipped>) -> Adjustments {
    let id = Some(layer.id.as_str());
    let mut adj = Adjustments::default();
    for op in ops.iter().filter(|o| o.enabled) {
        let known = IMPLEMENTED.contains(&op.op_type.as_str());
        if !known || op.op_version != 1 {
            let code = if known { "unknown" } else { "notImplemented" };
            skip(skipped, id, Some(&op.id), code, format!("{}@{}", op.op_type, op.op_version));
            continue;
        }
        let n = |name: &str| number(op, name);
        match op.op_type.as_str() {
            "adjust.whiteBalance" => {
                let wb = WhiteBalance { temperature: n("temperature"), tint: n("tint") };
                if wb != (WhiteBalance { temperature: 0.0, tint: 0.0 }) {
                    adj.white_balance = Some(wb);
                }
            }
            "adjust.tone" => {
                let t = Tone {
                    exposure: n("exposure"),
                    contrast: n("contrast"),
                    highlights: n("highlights"),
                    shadows: n("shadows"),
                    whites: n("whites"),
                    blacks: n("blacks"),
                };
                if t != Tone::default() {
                    adj.tone = Some(t);
                }
            }
            "adjust.color" => {
                let c = ColorAdjust { saturation: n("saturation"), vibrance: n("vibrance") };
                if c != ColorAdjust::default() {
                    adj.color = Some(c);
                }
            }
            "adjust.calibration" => {
                let each = |suffix: &str| ["red", "green", "blue"].map(|c| n(&format!("{c}{suffix}")));
                adj.calibration = Some(Calibration {
                    shadow_tint: n("shadowTint"),
                    hue: each("Hue"),
                    saturation: each("Saturation"),
                });
            }
            "adjust.curve" => {
                adj.curves =
                    Some(Curves { rgb: points(op, "rgb"), channels: ["red", "green", "blue"].map(|c| points(op, c)) });
            }
            "adjust.hsl" => {
                let each = |prefix: &str| BAND_NAMES.map(|c| n(&format!("{prefix}{c}")));
                adj.hsl = Some(Hsl { hue: each("hue"), saturation: each("saturation"), luminance: each("luminance") });
            }
            "adjust.blackWhite" => {
                adj.black_white =
                    Some(BlackWhite { amount: n("amount"), mix: BAND_NAMES.map(|c| n(&c.to_lowercase())) });
            }
            "adjust.colorGrading" => {
                let each =
                    |suffix: &str| ["shadows", "midtones", "highlights", "global"].map(|r| n(&format!("{r}{suffix}")));
                adj.grading = Some(Grading {
                    hue: each("Hue"),
                    saturation: each("Saturation"),
                    luminance: each("Luminance"),
                    blending: number_or(op, "blending", Grading::default().blending),
                    balance: n("balance"),
                });
            }
            "adjust.grain" => {
                let d = Grain::default();
                adj.grain = Some(Grain {
                    amount: n("amount"),
                    size: number_or(op, "size", d.size),
                    roughness: number_or(op, "roughness", d.roughness),
                });
            }
            _ => unreachable!("IMPLEMENTED 里的类型都在上面"),
        }
    }
    adj
}

/// 像素图层的摆放：原图坐标 → 图层图像坐标的仿射变换（见 [`LayerUniform::place`]）。
/// `scale` 为 1 时图像长边等于原图长边；`rotation` 顺时针为正（度）。
fn placement(p: &PixelContent, (w, h): (u32, u32), (iw, ih): (u32, u32)) -> [[f32; 4]; 2] {
    let (w, h, iw, ih) = (f64::from(w), f64::from(h), f64::from(iw), f64::from(ih));
    let [cx, cy] = p.center;
    let scale = if p.scale.is_finite() && p.scale > 0.0 { p.scale } else { 1.0 };
    let rot = if p.rotation.is_finite() { p.rotation } else { 0.0 };
    // 常见情形（居中、原大、不转、宽高比相同）给出精确的恒等变换，免得取样位置差最后一位
    if [cx, cy] == [0.5, 0.5] && scale == 1.0 && rot == 0.0 && iw * h == ih * w {
        return LayerUniform::identity().place;
    }
    let (l, il) = (w.max(h), iw.max(ih));
    let (sw, sh) = (scale * iw / il, scale * ih / il);
    let (sin, cos) = rot.to_radians().sin_cos();
    let (kx, ky) = (w / l, h / l);
    let a = [cos * kx / sw, sin * ky / sw, 0.5 - (cos * kx * cx + sin * ky * cy) / sw];
    let b = [-sin * kx / sh, cos * ky / sh, 0.5 - (-sin * kx * cx + cos * ky * cy) / sh];
    [[a[0] as f32, a[1] as f32, a[2] as f32, 0.0], [b[0] as f32, b[1] as f32, b[2] as f32, 0.0]]
}

enum MaskResult {
    Ok(Arc<MaskRaster>, u64),
    /// 没有任何部分：什么都没选中，这一层不起作用
    Empty,
    Skip,
}

fn mask_raster(
    layer: &DocLayer,
    m: &DocMask,
    (w, h): (u32, u32),
    assets: &Assets,
    skipped: &mut Vec<Skipped>,
) -> MaskResult {
    let id = Some(layer.id.as_str());
    if m.parts.is_empty() {
        return MaskResult::Empty;
    }
    let mut parts = Vec::new();
    let mut key = DefaultHasher::new();
    (w, h).hash(&mut key);
    for part in &m.parts {
        let shape = match &part.shape {
            Open::Known(DocShape::Bitmap(b)) => b,
            Open::Known(other) => {
                skip(skipped, id, None, "notImplemented", format!("mask.{}", Open::Known(other.clone()).tag()));
                return MaskResult::Skip;
            }
            Open::Unknown(_) => {
                skip(skipped, id, None, "unknown", format!("mask.{}", part.shape.tag()));
                return MaskResult::Skip;
            }
        };
        let bitmap = match assets.get(&shape.asset) {
            Some(AssetImage::Gray(g)) => Arc::clone(g),
            Some(AssetImage::Color(_)) => {
                skip(skipped, id, None, "badAsset", shape.asset.hash.clone());
                return MaskResult::Skip;
            }
            None => {
                skip(skipped, id, None, "missingAsset", shape.asset.hash.clone());
                return MaskResult::Skip;
            }
        };
        let op = match &part.mode {
            MaskMode::Add => MaskOp::Add,
            MaskMode::Subtract => MaskOp::Subtract,
            MaskMode::Unknown(mode) => {
                skip(skipped, id, None, "unknown", format!("mask.mode.{mode}"));
                return MaskResult::Skip;
            }
        };
        let feather = if part.feather.is_finite() { part.feather.clamp(0.0, 0.5) as f32 } else { 0.0 };
        shape.asset.hash.hash(&mut key);
        (op as u8, part.invert).hash(&mut key);
        hash_f(&mut key, feather);
        parts.push(MaskPart { shape: MaskShape::Bitmap(bitmap), op, invert: part.invert, feather });
    }
    let key = key.finish();
    let mask = Mask { parts };
    match assets.raster(key, || mask.rasterize((w, h))) {
        Ok(r) => MaskResult::Ok(r, key),
        Err(e) => {
            skip(skipped, id, None, "badAsset", format!("{e:#}"));
            MaskResult::Skip
        }
    }
}

/// 在代码里搭编辑文档用（测试、金样、样张检查）。正式的编辑走 `shimmer_contract::Engine` 的命令。
pub mod build {
    use shimmer_contract::document::{
        AssetRef, BitmapShape, Layer, LayerContent, Mask, MaskMode, MaskPart, MaskShape, Operation, OperationList,
        ParamValue, PixelContent, Source,
    };
    use shimmer_contract::open::Open;

    /// 一步操作，参数都是数字
    pub fn operation(id: &str, op_type: &str, params: &[(&str, f64)]) -> Operation {
        Operation {
            id: id.into(),
            op_type: op_type.into(),
            op_version: 1,
            enabled: true,
            params: params.iter().map(|&(k, v)| (k.to_owned(), ParamValue::Number(v))).collect(),
            source: Source::user(),
            user_modified: false,
            target: None,
            extra: Default::default(),
        }
    }

    /// 给一步操作加上曲线参数
    pub fn with_points(mut op: Operation, curves: &[(&str, &[[f64; 2]])]) -> Operation {
        op.params.extend(curves.iter().map(|&(k, p)| (k.to_owned(), ParamValue::Points(p.to_vec()))));
        op
    }

    /// 调整图层
    pub fn adjustment_layer(id: &str, operations: Vec<Operation>) -> Layer {
        let mut l = Layer::base();
        l.id = id.into();
        l.name = String::new();
        l.content = Open::Known(LayerContent::Adjustment(OperationList { operations, extra: Default::default() }));
        l
    }

    /// 像素图层：居中、原大、不转
    pub fn pixel_layer(id: &str, asset: AssetRef) -> Layer {
        let mut l = Layer::base();
        l.id = id.into();
        l.name = String::new();
        l.content = Open::Known(LayerContent::Pixel(PixelContent {
            asset,
            center: [0.5, 0.5],
            scale: 1.0,
            rotation: 0.0,
            extra: Default::default(),
        }));
        l
    }

    /// PNG 资产的引用。`hex` 是 64 位小写十六进制（内容的 SHA-256）
    pub fn png_asset(hex: &str, width: u32, height: u32) -> AssetRef {
        AssetRef {
            hash: format!("sha256:{hex}"),
            media_type: "image/png".into(),
            width: Some(width),
            height: Some(height),
            extra: Default::default(),
        }
    }

    /// 蒙版的一个位图部分
    pub fn bitmap_part(asset: AssetRef, mode: MaskMode, invert: bool, feather: f64) -> MaskPart {
        MaskPart {
            mode,
            feather,
            invert,
            shape: Open::Known(MaskShape::Bitmap(BitmapShape { asset, extra: Default::default() })),
            extra: Default::default(),
        }
    }

    pub fn mask(parts: Vec<MaskPart>) -> Mask {
        Mask { parts, extra: Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;

    fn tone_layer(id: &str, exposure: f64) -> DocLayer {
        adjustment_layer(id, vec![operation(&format!("{id}t"), "adjust.tone", &[("exposure", exposure)])])
    }
    #[test]
    fn 默认文档没有图层也没有跳过() {
        let doc = EditDocument::new();
        let c = compile(&doc, &SourceColor::Rendered, (4, 3), &Assets::new(), None).unwrap();
        assert!(c.layers.is_empty());
        assert!(c.skipped.is_empty(), "{:?}", c.skipped);
    }

    #[test]
    fn 不认识和没有算法的都报告() {
        let mut doc = EditDocument::new();
        doc.layers.push(tone_layer("L1", 1.0));
        doc.layers[1].operations_mut().unwrap().push(operation("op9", "adjust.detail", &[]));
        let mut l = tone_layer("L2", 1.0);
        l.blend_mode = DocBlend::parse("hardMix");
        doc.layers.push(l);
        let c = compile(&doc, &SourceColor::Rendered, (4, 3), &Assets::new(), None).unwrap();
        assert_eq!(c.layers.len(), 1);
        assert_eq!(c.skipped.len(), 2, "{:?}", c.skipped);
        assert_eq!((c.skipped[0].code, c.skipped[0].op_id.as_deref()), ("notImplemented", Some("op9")));
        assert_eq!((c.skipped[1].code, c.skipped[1].what.as_str()), ("unknown", "blendMode.hardMix"));
    }

    #[test]
    fn 只做到指定图层() {
        let mut doc = EditDocument::new();
        doc.layers.push(tone_layer("L1", 1.0));
        doc.layers.push(tone_layer("L2", -1.0));
        let all = compile(&doc, &SourceColor::Rendered, (4, 3), &Assets::new(), None).unwrap();
        let some = compile(&doc, &SourceColor::Rendered, (4, 3), &Assets::new(), Some("L1")).unwrap();
        assert_eq!((all.layers.len(), some.layers.len()), (2, 1));
        assert!(compile(&doc, &SourceColor::Rendered, (4, 3), &Assets::new(), Some("L7")).is_err());
    }

    #[test]
    fn 摆放_恒等与平移缩放旋转() {
        let p = |center: [f64; 2], scale: f64, rotation: f64| PixelContent {
            asset: png_asset(&"0".repeat(64), 40, 20),
            center,
            scale,
            rotation,
            extra: Default::default(),
        };
        let at = |m: [[f32; 4]; 2], u: f32, v: f32| {
            (m[0][0] * u + m[0][1] * v + m[0][2], m[1][0] * u + m[1][1] * v + m[1][2])
        };
        assert_eq!(placement(&p([0.5, 0.5], 1.0, 0.0), (400, 200), (40, 20)), LayerUniform::identity().place);
        // 半大、放在左上四分之一的中心：原图 (0.25, 0.25) 是图层中心
        let m = placement(&p([0.25, 0.25], 0.5, 0.0), (400, 200), (40, 20));
        let (lu, lv) = at(m, 0.25, 0.25);
        assert!((lu - 0.5).abs() < 1e-6 && (lv - 0.5).abs() < 1e-6);
        let (lu, lv) = at(m, 0.0, 0.0);
        assert!(lu.abs() < 1e-6 && lv.abs() < 1e-6);
        // 正方形图层转 90 度：原图上中心右边的点落在图层中心的上边（顺时针转过之后）
        let m = placement(&p([0.5, 0.5], 0.5, 90.0), (200, 200), (10, 10));
        let (lu, lv) = at(m, 0.6, 0.5);
        assert!((lu - 0.5).abs() < 1e-5 && (lv - 0.3).abs() < 1e-5, "{lu} {lv}");
    }

    fn raw_source(xyz_to_cam: Option<color::Mat3>, monochrome: bool) -> SourceColor {
        let c = color::inverse(&color::rgb_to_xyz(&color::WORKING)).unwrap();
        let a = adjust::raw_multipliers(&c, 3200.0, 0.0).unwrap();
        SourceColor::Raw(crate::source::RawColor {
            as_shot_mul: a.map(|v| v as f32),
            cam_to_working: color::to_f32(&color::IDENTITY),
            xyz_to_cam,
            monochrome,
        })
    }

    fn with_wb(mode: WhiteBalanceMode, temperature: Option<f64>) -> EditDocument {
        let mut d = EditDocument::new();
        d.develop.color.white_balance.mode = mode;
        d.develop.color.white_balance.temperature = temperature;
        d
    }

    #[test]
    fn raw_按拍摄设置也编译成一层白平衡() {
        let m = color::to_f32(&color::inverse(&color::rgb_to_xyz(&color::WORKING)).unwrap());
        let src = raw_source(Some(m), false);
        let shot = compile(&EditDocument::new(), &src, (4, 3), &Assets::new(), None).unwrap();
        assert_eq!(shot.layers.len(), 1);
        assert!(shot.skipped.is_empty(), "{:?}", shot.skipped);
        let u = shot.layers[0].uniform;
        assert_eq!(u.flags, adjust::FLAG_WB);
        assert!((u.wb[0][0] - 1.0).abs() > 1e-3, "拍摄光源 3200 K，相机空间缩放与 XYZ 里适应不同，应有补偿：{u:?}");
        // 自定义但没给色温 = 按拍摄设置（同一矩阵、同一缓存键）
        let custom = compile(&with_wb(WhiteBalanceMode::Custom, None), &src, (4, 3), &Assets::new(), None).unwrap();
        assert_eq!(custom.layers[0].uniform, u);
        assert_eq!(custom.layers[0].hash, shot.layers[0].hash);
        // 自动白平衡还没做：报告跳过，按拍摄设置出图
        let auto = compile(&with_wb(WhiteBalanceMode::Auto, None), &src, (4, 3), &Assets::new(), None).unwrap();
        assert_eq!(auto.layers[0].uniform, u);
        assert_eq!(auto.skipped.len(), 1);
        // 自定义色温是另一层
        let warm =
            compile(&with_wb(WhiteBalanceMode::Custom, Some(5000.0)), &src, (4, 3), &Assets::new(), None).unwrap();
        assert_ne!(warm.layers[0].uniform, u);
    }

    #[test]
    fn 不需要补偿时按拍摄设置不加层() {
        // 单色相机、没有相机矩阵、已成像的图：与改动前一样，没有冲洗层
        let m = color::to_f32(&color::inverse(&color::rgb_to_xyz(&color::WORKING)).unwrap());
        for src in [raw_source(Some(m), true), raw_source(None, false), SourceColor::Rendered] {
            for mode in [WhiteBalanceMode::AsShot, WhiteBalanceMode::Auto] {
                let c = compile(&with_wb(mode, None), &src, (4, 3), &Assets::new(), None).unwrap();
                assert!(c.layers.is_empty(), "{src:?}");
            }
        }
        // 自定义在没有相机矩阵的 RAW 上照旧编译（Bradford 退路），在已成像的图上照旧跳过
        let c = compile(
            &with_wb(WhiteBalanceMode::Custom, Some(5000.0)),
            &raw_source(None, false),
            (4, 3),
            &Assets::new(),
            None,
        )
        .unwrap();
        assert_eq!(c.layers.len(), 1);
        let c = compile(
            &with_wb(WhiteBalanceMode::Custom, Some(5000.0)),
            &SourceColor::Rendered,
            (4, 3),
            &Assets::new(),
            None,
        )
        .unwrap();
        assert!(c.layers.is_empty());
        assert_eq!(c.skipped[0].code, "rawOnly");
    }
}
