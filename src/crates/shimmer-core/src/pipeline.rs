//! 三段管线的 CPU 版：冲洗（解码子进程已完成，像素在工作空间里）→ 图层 → 输出。
//!
//! CPU 版是正确性的标准答案，GPU 版（`gpu_pipeline.rs`）与它逐项对应。所有步骤都是逐像素的，
//! 所以预览、局部放大和分块出图的结果一致（只差取样位置）。

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;

use anyhow::{Result, ensure};

use shimmer_contract::EditDocument;

use crate::adjust::{FLAG_PIXELS, FLAG_WB, LayerUniform, NO_MASK, adjust_pixel};
use crate::blend::{BlendMode, composite};
use crate::doc::{Assets, Skipped};
use crate::image::{Rgba8Image, parallel_rows};
use crate::mask::MaskRaster;
use crate::output::{NeutralLook, OutputTransform};
use crate::source::{Plane, Pyramid, Region, SourceImage};
use crate::tools::{FLAG_GRAIN, FLAG_TOOLS, GrainView, Tools};

/// 渲染算法的版本。任何会改变输出的改动（算法、系数、表的尺寸）都要加一；
/// 导出记录（契约的 `ExportRecord.render_version`，N09 写入）记下渲染时的版本，金样的 `case.json` 也记它，
/// 图层结果缓存的指纹以它开头。
///
/// - 1：首版（`be1b2f8`）。
/// - 2：基础观感 `BASE_LOOK_EV` 0.5 → 1.1（RAW 默认更亮）；像素图层改按契约的 center/scale/rotation 摆放（`08d9dc3`）。
/// - 3：RAW 的显示曲线换成中性曲线（CORE-20261217-01）：对亮度套 S 形曲线、三通道同比例缩放，
///   高光在输出空间里向同亮度的灰靠拢；原来是整体提亮 1.1 档、逐通道压高光，暗部发灰、高光的鲜艳颜色会变色相。
/// - 4：新增原色校准、曲线、HSL、黑白、颜色分级、颗粒（CORE-20261225-02）。没用到它们的文档输出不变。
pub const RENDER_VERSION: u32 = 4;

/// 编译好的图层：系数、蒙版、像素，按从下到上的顺序（RAW 的自定义白平衡在最前）。关闭的图层不在里面。
#[derive(Clone)]
pub struct Prepared {
    pub layers: Vec<LayerUniform>,
    pub masks: Vec<Arc<MaskRaster>>,
    pub pixels: Vec<Arc<Plane>>,
    /// 第二批调色工具的系数，按 `LayerUniform::tools` 取
    pub tools: Vec<Arc<Tools>>,
    /// 原图的宽高（像素），颗粒按它算位置
    pub size: [f32; 2],
    /// 输出时加 RAW 的中性显示曲线
    pub raw_look: bool,
    /// 每一层（含）以下的指纹，`prefix[i]` 对应 `layers[..=i]`
    pub prefix: Vec<u64>,
    /// 文档里跳过的项（没有算法、不认识、缺资产）
    pub skipped: Vec<Skipped>,
}

/// 把契约的编辑文档编译成系数（见 [`crate::doc`]）。`source` 给出照片的色彩来源和尺寸；
/// `up_to_layer` 给出时只做到这一层（含）。
pub fn prepare(
    doc: &EditDocument,
    source: &SourceImage,
    assets: &Assets,
    up_to_layer: Option<&str>,
) -> Result<Prepared> {
    let compiled = crate::doc::compile(doc, &source.color, (source.width, source.height), assets, up_to_layer)?;
    let mut out = Prepared {
        layers: Vec::new(),
        masks: Vec::new(),
        pixels: Vec::new(),
        tools: Vec::new(),
        size: [source.width as f32, source.height as f32],
        raw_look: source.is_raw(),
        prefix: Vec::new(),
        skipped: compiled.skipped,
    };
    let mut h = DefaultHasher::new();
    h.write_u32(RENDER_VERSION);
    for c in compiled.layers {
        h.write_u64(c.hash);
        let mut u = c.uniform;
        if let Some(m) = c.mask {
            u.mask = out.masks.len() as u32;
            out.masks.push(m);
        }
        if let Some(p) = c.pixels {
            u.pixels = out.pixels.len() as u32;
            out.pixels.push(p);
        }
        if let Some(t) = c.tools {
            u.tools = out.tools.len() as u32;
            out.tools.push(Arc::new(t));
        }
        out.layers.push(u);
        out.prefix.push(h.finish());
    }
    Ok(out)
}

/// 每组工具的颗粒在这块画面上的系数，顺序与 `Prepared::tools` 相同。画面 `w`×`h`，在整张图上占 `region`。
pub fn grain_views(prep: &Prepared, region: Region, w: u32, h: u32) -> Vec<GrainView> {
    // 分块出图时每块都应当正好是 1，但 `region` 是 f32，行数除不尽时会差一个末位
    let one = |p: f64| if (p - 1.0).abs() < 1e-4 { 1.0 } else { p };
    let pitch = [
        one(f64::from(region.w) * f64::from(prep.size[0]) / f64::from(w.max(1))),
        one(f64::from(region.h) * f64::from(prep.size[1]) / f64::from(h.max(1))),
    ];
    prep.tools.iter().map(|t| t.grain_view(pitch)).collect()
}

/// 对一块像素做 `layers[from..]`。`region` 是这块在整张图上的归一化位置，蒙版和像素图层按它取样。
pub fn apply_layers(prep: &Prepared, from: usize, plane: &mut Plane, region: Region) {
    apply_range(prep, from.min(prep.layers.len())..prep.layers.len(), plane, region);
}

/// 对一块像素做 `layers[range]`，一遍做完。
fn apply_range(prep: &Prepared, range: std::ops::Range<usize>, plane: &mut Plane, region: Region) {
    let (w, h) = (plane.width as usize, plane.height);
    let layers = &prep.layers[range];
    if layers.is_empty() {
        return;
    }
    let grain = grain_views(prep, region, plane.width, h);
    parallel_rows(&mut plane.data, w, |row0, part| {
        for (i, row) in part.chunks_mut(w).enumerate() {
            layers_row(prep, layers, &grain, row, row0 + i, h, region);
        }
    });
}

/// 一行像素（整块高 `h` 行中的第 `y` 行）依次做 `layers`。逐像素独立，在哪一遍里做结果都一样。
/// `grain` 见 [`grain_views`]。
fn layers_row(
    prep: &Prepared,
    layers: &[LayerUniform],
    grain: &[GrainView],
    row: &mut [[f32; 4]],
    y: usize,
    h: u32,
    region: Region,
) {
    if layers.is_empty() {
        return;
    }
    if layers.iter().all(matrix_only) {
        // 只有矩阵的层（RAW 的冲洗白平衡就是这种）：不用坐标、蒙版和混合，按 `layer_pixel` 同样的式子
        // 和运算顺序直接算，结果逐位相同（测试 `只有矩阵的层走快路与逐层通用路径逐位相同`）
        for px in row.iter_mut() {
            let mut c = [px[0], px[1], px[2]];
            for l in layers {
                if l.opacity <= 0.0 {
                    continue;
                }
                let m = &l.wb;
                let r: [f32; 3] = [0, 1, 2].map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2]);
                let t = l.opacity.min(1.0);
                c = [0, 1, 2].map(|i| c[i] + (r[i] - c[i]) * t);
            }
            *px = [c[0], c[1], c[2], px[3]];
        }
        return;
    }
    let w = row.len();
    let v = region.y + y as f32 / h as f32 * region.h + 0.5 / h as f32 * region.h;
    for (x, px) in row.iter_mut().enumerate() {
        let u = region.x + (x as f32 + 0.5) / w as f32 * region.w;
        let mut c = [px[0], px[1], px[2]];
        for l in layers {
            c = layer_pixel(prep, l, grain, c, u, v);
        }
        *px = [c[0], c[1], c[2], px[3]];
    }
}

/// 只做白平衡矩阵、没有蒙版、正常混合的一层
fn matrix_only(l: &LayerUniform) -> bool {
    l.flags == FLAG_WB && l.mask == NO_MASK && BlendMode::from_code(l.blend) == BlendMode::Normal
}

/// 一层作用在一个像素上。(u, v) 是像素中心的归一化坐标。与 `pipeline.wgsl` 的 `layer_pixel` 对应。
fn layer_pixel(prep: &Prepared, l: &LayerUniform, grain: &[GrainView], below: [f32; 3], u: f32, v: f32) -> [f32; 3] {
    let mut amount = l.opacity;
    if l.mask != NO_MASK {
        amount *= prep.masks[l.mask as usize].sample(u, v);
    }
    if amount <= 0.0 {
        return below;
    }
    let top = if l.flags & FLAG_PIXELS != 0 {
        let [a, b] = l.place;
        let (lu, lv) = (a[0] * u + a[1] * v + a[2], b[0] * u + b[1] * v + b[2]);
        if !(0.0..=1.0).contains(&lu) || !(0.0..=1.0).contains(&lv) {
            return below;
        }
        let p = prep.pixels[l.pixels as usize].sample(lu, lv);
        amount *= p[3].clamp(0.0, 1.0);
        [p[0], p[1], p[2]]
    } else {
        let tools = (l.flags & FLAG_TOOLS != 0).then(|| &*prep.tools[l.tools as usize]);
        let c = adjust_pixel(l, tools, below);
        if l.flags & FLAG_GRAIN != 0 { grain[l.tools as usize].apply(c, u, v, prep.size) } else { c }
    };
    composite(BlendMode::from_code(l.blend), below, top, amount)
}

/// 输出段的显示曲线：RAW 用中性显示曲线，其余不加（截断在编码时做）
pub fn look(prep: &Prepared) -> Option<NeutralLook> {
    prep.raw_look.then(NeutralLook::default)
}

/// 输出段：观感 + 色彩空间转换，得到 0～1 的编码值（RGB，透明度另给）。
pub fn finish(prep: &Prepared, plane: &Plane, transform: &OutputTransform) -> Vec<[f32; 4]> {
    let mut out = vec![[0.0f32; 4]; plane.data.len()];
    let w = plane.width as usize;
    let look = look(prep);
    parallel_rows(&mut out, w, |row0, part| {
        let start = row0 * w;
        transform.encode_row(&plane.data[start..start + part.len()], part, look.as_ref());
    });
    out
}

/// 编码值量化成 8 位（四舍五入）
pub fn to_rgba8(width: u32, height: u32, encoded: &[[f32; 4]]) -> Rgba8Image {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let data = encoded.iter().flat_map(|p| [q(p[0]), q(p[1]), q(p[2]), q(p[3])]).collect();
    Rgba8Image { width, height, data }
}

/// 编码值量化成 16 位（四舍五入），RGBA 按行
pub fn to_rgba16(encoded: &[[f32; 4]]) -> Vec<u16> {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
    encoded.iter().flat_map(|p| [q(p[0]), q(p[1]), q(p[2]), q(p[3])]).collect()
}

/// 图层结果的缓存：键是（照片、取的区域和尺寸、图层前缀的指纹），值是做完这些图层后的像素。
/// 只改最上面一层时，下面的直接取缓存。有总字节上限，超过时丢最久没用的。
pub struct LayerCache {
    limit: usize,
    used: usize,
    tick: u64,
    entries: HashMap<(u64, u64), (Arc<Plane>, u64)>,
}

impl LayerCache {
    pub fn new(limit_bytes: usize) -> Self {
        Self { limit: limit_bytes, used: 0, tick: 0, entries: HashMap::new() }
    }

    pub fn bytes(&self) -> usize {
        self.used
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn get(&mut self, view: u64, prefix: u64) -> Option<Arc<Plane>> {
        self.tick += 1;
        let tick = self.tick;
        self.entries.get_mut(&(view, prefix)).map(|(p, t)| {
            *t = tick;
            Arc::clone(p)
        })
    }

    fn put(&mut self, view: u64, prefix: u64, plane: Arc<Plane>) {
        let size = plane.bytes();
        if size > self.limit {
            return;
        }
        self.tick += 1;
        if let Some((old, _)) = self.entries.insert((view, prefix), (plane, self.tick)) {
            self.used -= old.bytes();
        }
        self.used += size;
        while self.used > self.limit {
            let Some((&key, _)) = self.entries.iter().min_by_key(|(_, (_, t))| *t) else { break };
            if let Some((old, _)) = self.entries.remove(&key) {
                self.used -= old.bytes();
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.used = 0;
    }
}

/// 一次预览请求：照片上的区域（归一化）和输出尺寸
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub region: Region,
    pub width: u32,
    pub height: u32,
}

impl View {
    /// 整张图按长边缩放
    pub fn fit(source_w: u32, source_h: u32, long_edge: u32) -> Self {
        let (width, height) = crate::fit_size(source_w, source_h, long_edge);
        Self { region: Region::FULL, width, height }
    }

    fn key(&self, source: &Pyramid) -> u64 {
        let mut h = DefaultHasher::new();
        h.write_usize(Arc::as_ptr(&source.source) as *const u8 as usize);
        for v in [self.region.x, self.region.y, self.region.w, self.region.h] {
            h.write_u32(v.to_bits());
        }
        h.write_u32(self.width);
        h.write_u32(self.height);
        h.finish()
    }
}

/// CPU 版的渲染器：取像素 → 图层（带缓存）→ 输出。
pub struct CpuPipeline {
    pub cache: LayerCache,
}

impl Default for CpuPipeline {
    fn default() -> Self {
        Self { cache: LayerCache::new(512 << 20) }
    }
}

impl CpuPipeline {
    /// 做完全部图层后的工作空间像素（未加观感、未转换）。
    pub fn layers(&mut self, source: &Pyramid, prep: &Prepared, view: View) -> Result<Arc<Plane>> {
        ensure!(view.width > 0 && view.height > 0, "输出尺寸为 0");
        let key = view.key(source);
        let n = prep.layers.len();
        // 找最长的已缓存前缀
        let mut start = 0;
        let mut base: Option<Arc<Plane>> = None;
        for i in (0..n).rev() {
            if let Some(p) = self.cache.get(key, prep.prefix[i]) {
                (start, base) = (i + 1, Some(p));
                break;
            }
        }
        if start == n
            && let Some(p) = base
        {
            return Ok(p);
        }
        // 先做到倒数第二层并缓存，最上面一层单独做：拖最上面一层的滑块时下面不重算
        let split = if n >= 2 { n - 1 } else { n };
        let mut plane = match base {
            Some(p) => (*p).clone(),
            None => {
                // 没有可用的缓存：取样和 split 之前的图层在同一遍里做，少走一遍整图
                // （RAW 总有一层冲洗白平衡，单独一遍在长边 1280 上要多花约一半的时间）
                let (layers, h, region) = (&prep.layers[..split], view.height, view.region);
                let grain = grain_views(prep, region, view.width, h);
                let then = |y: usize, row: &mut [[f32; 4]]| layers_row(prep, layers, &grain, row, y, h, region);
                let plane = source.view_then(view.region, view.width, view.height, &then)?.0;
                start = split;
                if n >= 2 {
                    self.cache.put(key, prep.prefix[n - 2], Arc::new(plane.clone()));
                }
                plane
            }
        };
        if n >= 2 && start < n - 1 {
            apply_range(prep, start..n - 1, &mut plane, view.region);
            self.cache.put(key, prep.prefix[n - 2], Arc::new(plane.clone()));
            start = n - 1;
        }
        apply_range(prep, start..n, &mut plane, view.region);
        let plane = Arc::new(plane);
        if n > 0 {
            self.cache.put(key, prep.prefix[n - 1], Arc::clone(&plane));
        }
        Ok(plane)
    }

    /// 渲染成 0～1 的编码值
    pub fn render(
        &mut self,
        source: &Pyramid,
        prep: &Prepared,
        view: View,
        transform: &OutputTransform,
    ) -> Result<Vec<[f32; 4]>> {
        let plane = self.layers(source, prep, view)?;
        Ok(finish(prep, &plane, transform))
    }

    pub fn render_rgba8(
        &mut self,
        source: &Pyramid,
        prep: &Prepared,
        view: View,
        transform: &OutputTransform,
    ) -> Result<Rgba8Image> {
        let encoded = self.render(source, prep, view, transform)?;
        Ok(to_rgba8(view.width, view.height, &encoded))
    }
}

/// 全尺寸出图：按横条分块，每块渲染完交给 `sink`（起始行、块的高度、编码值）。
/// 整张图不同时在内存里；`margin` 是块之间的重叠行数（逐像素的步骤不需要，留给以后有空间范围的滤镜）。
pub fn render_tiles(
    source: &Pyramid,
    prep: &Prepared,
    transform: &OutputTransform,
    rows_per_tile: u32,
    margin: u32,
    mut sink: impl FnMut(u32, u32, &[[f32; 4]]) -> Result<()>,
) -> Result<()> {
    let s = &source.source;
    let rows = rows_per_tile.max(1);
    let mut y = 0;
    while y < s.height {
        let y1 = (y + rows).min(s.height);
        let (a, b) = (y.saturating_sub(margin), (y1 + margin).min(s.height));
        let region = Region { x: 0.0, y: a as f32 / s.height as f32, w: 1.0, h: (b - a) as f32 / s.height as f32 };
        let mut plane = s.read_rect(0, a, s.width, b)?;
        apply_layers(prep, 0, &mut plane, region);
        let encoded = finish(prep, &plane, transform);
        let w = s.width as usize;
        let skip = (y - a) as usize * w;
        sink(y, y1 - y, &encoded[skip..skip + (y1 - y) as usize * w])?;
        y = y1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::build::{adjustment_layer, operation};
    use crate::output::OutputSpace;

    fn pyramid() -> Pyramid {
        let (w, h) = (300u32, 200u32);
        let mut v = Vec::new();
        for y in 0..h {
            for x in 0..w {
                v.extend([x as f32 / w as f32, y as f32 / h as f32, 0.3, 1.0]);
            }
        }
        Pyramid::build(Arc::new(SourceImage::from_rgba_f32(w, h, v).unwrap())).unwrap()
    }

    fn doc(ev: f64, top: f64) -> EditDocument {
        let tone =
            |id: &str, e| adjustment_layer(id, vec![operation(&format!("{id}t"), "adjust.tone", &[("exposure", e)])]);
        let mut d = EditDocument::new();
        d.layers[0] = tone("base", ev);
        d.layers.push(tone("L1", 0.5));
        d.layers.push(tone("L2", top));
        d
    }

    fn prep(p: &Pyramid, d: &EditDocument) -> Prepared {
        prepare(d, &p.source, &Assets::new(), None).unwrap()
    }

    /// V4 的边界：单色 RAW（三通道相同、不做白平衡换算）经中性显示曲线后每个像素仍是灰的，亮度单调，0 还是 0
    #[test]
    fn 单色_raw_出来是灰的() {
        use crate::color;
        use crate::source::{RawColor, SourceColor, SourceLayout};
        let (w, h) = (256u32, 4u32);
        let mut v = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                // 0 和 2^-12 到 2^4 的对数灰阶
                let g = if x == 0 { 0.0 } else { (x as f32 / 255.0 * 16.0 - 12.0).exp2() };
                v.extend([g, g, g, 1.0]);
            }
        }
        let raw = RawColor {
            as_shot_mul: [1.0; 3],
            cam_to_working: color::to_f32(&color::IDENTITY),
            xyz_to_cam: None,
            monochrome: true,
        };
        let src = SourceImage::new(w, h, SourceLayout::RgbaF32, SourceColor::Raw(raw), Arc::new(v)).unwrap();
        let p = Pyramid::build(Arc::new(src)).unwrap();
        let prep = prep(&p, &EditDocument::new());
        assert!(prep.raw_look);
        for space in OutputSpace::ALL {
            let out =
                CpuPipeline::default().render(&p, &prep, View::fit(w, h, w), &OutputTransform::builtin(space)).unwrap();
            assert_eq!(out[0][..3], [0.0; 3], "{space:?}");
            let mut last = -1.0f32;
            for px in &out[..w as usize] {
                assert!((px[0] - px[1]).abs() < 1e-4 && (px[1] - px[2]).abs() < 1e-4, "{space:?} {px:?}");
                assert!(px[1] >= last && px[1] <= 1.0, "{space:?}");
                last = px[1];
            }
        }
    }
    #[test]
    fn 缓存命中与不用缓存结果相同() {
        let p = pyramid();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let view = View::fit(300, 200, 150);
        let mut cached = CpuPipeline::default();
        let mut fresh = CpuPipeline { cache: LayerCache::new(0) };
        for top in [0.0, 0.3, -0.7] {
            let prep = prep(&p, &doc(0.2, top));
            let a = cached.render(&p, &prep, view, &t).unwrap();
            let b = fresh.render(&p, &prep, view, &t).unwrap();
            assert_eq!(a, b);
        }
        // 只改了最上面一层：下面两层的结果一直在缓存里
        assert!(cached.cache.len() >= 2);
        assert_eq!(fresh.cache.len(), 0);
    }

    #[test]
    fn 只有矩阵的层走快路与逐层通用路径逐位相同() {
        let layer = |m: [[f32; 3]; 3], opacity: f32| {
            let mut l = LayerUniform::identity();
            l.wb = m.map(|r| [r[0], r[1], r[2], 0.0]);
            l.flags = FLAG_WB;
            l.opacity = opacity;
            l
        };
        let m1 = [[1.31, -0.22, -0.09], [-0.04, 0.97, 0.07], [0.02, -0.11, 1.83]];
        let m2 = [[0.8, 0.1, 0.1], [0.05, 1.1, -0.15], [-0.3, 0.2, 1.1]];
        let prep = Prepared {
            layers: Vec::new(),
            masks: Vec::new(),
            pixels: Vec::new(),
            tools: Vec::new(),
            size: [300.0, 10.0],
            raw_look: true,
            prefix: Vec::new(),
            skipped: Vec::new(),
        };
        let mut row: Vec<[f32; 4]> = (0..300)
            .map(|i| {
                let f = i as f32;
                [(f * 0.37).sin() * 2.0, (f * 0.11).cos() * 7.0, f * 1e-3 - 0.05, 0.5]
            })
            .collect();
        row.extend([[f32::NAN, 0.0, 1.0, 1.0], [f32::INFINITY, -1.0, 0.0, 1.0], [0.0; 4], [1e-30, 1e30, 0.18, 1.0]]);
        for layers in [
            vec![layer(m1, 1.0)],
            vec![layer(m1, 0.4), layer(m2, 1.0)],
            vec![layer(m2, 0.0), layer(m1, 2.0), layer(m2, f32::NAN)],
        ] {
            assert!(layers.iter().all(matrix_only));
            let mut fast = row.clone();
            layers_row(&prep, &layers, &[], &mut fast, 3, 10, Region::FULL);
            for (got, px) in fast.iter().zip(&row) {
                let mut c = [px[0], px[1], px[2]];
                for l in &layers {
                    c = layer_pixel(&prep, l, &[], c, 0.5, 0.5);
                }
                let want = [c[0], c[1], c[2], px[3]];
                assert!(got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "{got:?} {want:?}");
            }
        }
        // 有蒙版、别的混合方式或别的调整时不走快路
        let mut l = layer(m1, 1.0);
        l.mask = 0;
        assert!(!matrix_only(&l));
        let mut l = layer(m1, 1.0);
        l.blend = 1;
        assert!(!matrix_only(&l));
        let mut l = layer(m1, 1.0);
        l.flags |= crate::adjust::FLAG_TONE;
        assert!(!matrix_only(&l));
    }

    #[test]
    fn 取样时顺带做图层与分开做结果相同() {
        // 没有缓存时，取样和下面几层在同一遍里做（`Pyramid::view_then`）；与"先取样、再一层一层做"逐值相同
        let p = pyramid();
        for (layers, region) in
            [(1usize, Region::FULL), (2, Region::FULL), (3, Region { x: 0.2, y: 0.1, w: 0.5, h: 0.6 })]
        {
            let mut d = doc(0.2, -0.4);
            d.layers.truncate(layers);
            let prep = prep(&p, &d);
            let view = View { region, width: 140, height: 90 };
            let got = CpuPipeline { cache: LayerCache::new(0) }.layers(&p, &prep, view).unwrap();
            let (mut want, _) = p.view(region, 140, 90).unwrap();
            for i in 0..prep.layers.len() {
                apply_range(&prep, i..i + 1, &mut want, region);
            }
            assert_eq!(got.data, want.data, "{layers} 层");
        }
    }

    #[test]
    fn 缓存不超过上限() {
        let p = pyramid();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let mut pipe = CpuPipeline { cache: LayerCache::new(150 * 100 * 16 * 3) };
        for i in 0..20 {
            let prep = prep(&p, &doc(i as f64 / 10.0, 0.0));
            pipe.render(&p, &prep, View::fit(300, 200, 150), &t).unwrap();
            assert!(pipe.cache.bytes() <= 150 * 100 * 16 * 3);
        }
    }

    #[test]
    fn 分块出图与整张一致() {
        let p = pyramid();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let prep = prep(&p, &doc(0.3, -0.2));
        let whole = CpuPipeline { cache: LayerCache::new(0) }.render(&p, &prep, View::fit(300, 200, 300), &t).unwrap();
        for (rows, margin) in [(7, 0), (64, 3), (1000, 0)] {
            let mut tiled = Vec::new();
            render_tiles(&p, &prep, &t, rows, margin, |_, _, px| {
                tiled.extend_from_slice(px);
                Ok(())
            })
            .unwrap();
            assert_eq!(tiled, whole, "{rows} {margin}");
        }
    }

    #[test]
    fn 关闭的图层不起作用() {
        let p = pyramid();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let mut d = doc(0.0, 1.0);
        let on = prep(&p, &d);
        d.layers[2].enabled = false;
        let off = prep(&p, &d);
        d.layers.pop();
        let gone = prep(&p, &d);
        let mut pipe = CpuPipeline { cache: LayerCache::new(0) };
        let v = View::fit(300, 200, 100);
        assert_ne!(pipe.render(&p, &on, v, &t).unwrap(), pipe.render(&p, &off, v, &t).unwrap());
        assert_eq!(pipe.render(&p, &off, v, &t).unwrap(), pipe.render(&p, &gone, v, &t).unwrap());
    }
}
