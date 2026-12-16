//! 三段管线的 CPU 版：冲洗（解码子进程已完成，像素在工作空间里）→ 图层 → 输出。
//!
//! CPU 版是正确性的标准答案，GPU 版（`gpu_pipeline.rs`）与它逐项对应。所有步骤都是逐像素的，
//! 所以预览、局部放大和分块出图的结果一致（只差取样位置）。

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;

use anyhow::{Result, ensure};

use crate::adjust::{FLAG_PIXELS, LayerUniform, NO_MASK, WbMode, adjust_pixel};
use crate::blend::{BlendMode, composite};
use crate::doc::{EditDoc, LayerContent, hash_layer};
use crate::image::{Rgba8Image, parallel_rows};
use crate::mask::MaskRaster;
use crate::output::{OutputTransform, base_look};
use crate::source::{Plane, Pyramid, Region, SourceColor};

/// 渲染算法的版本。任何会改变输出的改动（算法、系数、表的尺寸）都要加一；
/// 编辑文档记下渲染时的版本，金样也按它区分。
pub const RENDER_VERSION: u32 = 1;

/// 编译好的图层：系数、蒙版、像素，按从下到上的顺序。关闭的图层不在里面。
#[derive(Clone)]
pub struct Prepared {
    pub layers: Vec<LayerUniform>,
    pub masks: Vec<Arc<MaskRaster>>,
    pub pixels: Vec<Arc<Plane>>,
    /// 输出时加 RAW 的基础观感曲线
    pub raw_look: bool,
    /// 每一层（含）以下的指纹，`prefix[i]` 对应 `layers[..=i]`
    pub prefix: Vec<u64>,
}

/// 把编辑文档编译成系数。蒙版在这里算好（羽化在蒙版分辨率上做）。
pub fn prepare(doc: &EditDoc, source: &SourceColor) -> Result<Prepared> {
    let raw = matches!(source, SourceColor::Raw(_));
    let mut out =
        Prepared { layers: Vec::new(), masks: Vec::new(), pixels: Vec::new(), raw_look: raw, prefix: Vec::new() };
    let mut h = DefaultHasher::new();
    h.write_u32(RENDER_VERSION);
    for (i, layer) in doc.layers.iter().enumerate() {
        if !layer.enabled {
            continue;
        }
        hash_layer(layer, &mut h);
        let mut u = LayerUniform::identity();
        u.blend = layer.blend.code();
        u.opacity = if layer.opacity.is_finite() { layer.opacity.clamp(0.0, 1.0) } else { 1.0 };
        if let Some(mask) = &layer.mask {
            u.mask = out.masks.len() as u32;
            out.masks.push(Arc::new(mask.rasterize()?));
        }
        match &layer.content {
            LayerContent::Adjust(a) => {
                let mode = if i == 0 && raw { WbMode::Absolute } else { WbMode::Relative };
                u.set_adjustments(a, mode, source);
            }
            LayerContent::Pixels(p) => {
                u.flags |= FLAG_PIXELS;
                u.pixels = out.pixels.len() as u32;
                out.pixels.push(Arc::clone(p));
            }
        }
        out.layers.push(u);
        out.prefix.push(h.finish());
    }
    Ok(out)
}

/// 对一块像素做 `layers[from..]`。`region` 是这块在整张图上的归一化位置，蒙版和像素图层按它取样。
pub fn apply_layers(prep: &Prepared, from: usize, plane: &mut Plane, region: Region) {
    let (w, h) = (plane.width as usize, plane.height);
    let layers = &prep.layers[from.min(prep.layers.len())..];
    if layers.is_empty() {
        return;
    }
    parallel_rows(&mut plane.data, w, |row0, part| {
        for (i, row) in part.chunks_mut(w).enumerate() {
            let v = region.y + (row0 + i) as f32 / h as f32 * region.h + 0.5 / h as f32 * region.h;
            for (x, px) in row.iter_mut().enumerate() {
                let u = region.x + (x as f32 + 0.5) / w as f32 * region.w;
                let mut c = [px[0], px[1], px[2]];
                for l in layers {
                    c = layer_pixel(prep, l, c, u, v);
                }
                *px = [c[0], c[1], c[2], px[3]];
            }
        }
    });
}

/// 一层作用在一个像素上。(u, v) 是像素中心的归一化坐标。与 `pipeline.wgsl` 的 `layer_pixel` 对应。
pub fn layer_pixel(prep: &Prepared, l: &LayerUniform, below: [f32; 3], u: f32, v: f32) -> [f32; 3] {
    let mut amount = l.opacity;
    if l.mask != NO_MASK {
        amount *= prep.masks[l.mask as usize].sample(u, v);
    }
    if amount <= 0.0 {
        return below;
    }
    let top = if l.flags & FLAG_PIXELS != 0 {
        let p = prep.pixels[l.pixels as usize].sample(u, v);
        amount *= p[3].clamp(0.0, 1.0);
        [p[0], p[1], p[2]]
    } else {
        adjust_pixel(l, below)
    };
    composite(BlendMode::from_code(l.blend), below, top, amount)
}

/// 输出段的线性部分：RAW 加基础观感，其余原样（截断在编码时做）
pub fn look(prep: &Prepared, rgb: [f32; 3]) -> [f32; 3] {
    if prep.raw_look { base_look(rgb) } else { rgb }
}

/// 输出段：观感 + 色彩空间转换，得到 0～1 的编码值（RGB，透明度另给）。
pub fn finish(prep: &Prepared, plane: &Plane, transform: &OutputTransform) -> Vec<[f32; 4]> {
    let mut out = vec![[0.0f32; 4]; plane.data.len()];
    let w = plane.width as usize;
    parallel_rows(&mut out, w, |row0, part| {
        for (i, o) in part.iter_mut().enumerate() {
            let p = plane.data[row0 * w + i];
            let e = transform.encode(look(prep, [p[0], p[1], p[2]]));
            *o = [e[0], e[1], e[2], p[3].clamp(0.0, 1.0)];
        }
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
        let mut plane = match base {
            Some(p) => (*p).clone(),
            None => source.view(view.region, view.width, view.height)?.0,
        };
        // 先做到倒数第二层并缓存，最上面一层单独做：拖最上面一层的滑块时下面不重算
        if n >= 2 && start < n - 1 {
            for i in start..n - 1 {
                apply_one(prep, i, &mut plane, view.region);
            }
            self.cache.put(key, prep.prefix[n - 2], Arc::new(plane.clone()));
            start = n - 1;
        }
        for i in start..n {
            apply_one(prep, i, &mut plane, view.region);
        }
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

fn apply_one(prep: &Prepared, i: usize, plane: &mut Plane, region: Region) {
    let one = Prepared { layers: vec![prep.layers[i]], ..prep.clone() };
    apply_layers(&one, 0, plane, region);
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
    use crate::adjust::{Adjustments, Tone};
    use crate::doc::Layer;
    use crate::output::OutputSpace;
    use crate::source::SourceImage;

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

    fn doc(ev: f32, top: f32) -> EditDoc {
        let tone = |e| Adjustments { tone: Some(Tone { exposure: e, ..Default::default() }), ..Default::default() };
        EditDoc { layers: vec![Layer::adjust(0, tone(ev)), Layer::adjust(1, tone(0.5)), Layer::adjust(2, tone(top))] }
    }

    #[test]
    fn 缓存命中与不用缓存结果相同() {
        let p = pyramid();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let view = View::fit(300, 200, 150);
        let mut cached = CpuPipeline::default();
        let mut fresh = CpuPipeline { cache: LayerCache::new(0) };
        for top in [0.0, 0.3, -0.7] {
            let prep = prepare(&doc(0.2, top), &SourceColor::Rendered).unwrap();
            let a = cached.render(&p, &prep, view, &t).unwrap();
            let b = fresh.render(&p, &prep, view, &t).unwrap();
            assert_eq!(a, b);
        }
        // 只改了最上面一层：下面两层的结果一直在缓存里
        assert!(cached.cache.len() >= 2);
        assert_eq!(fresh.cache.len(), 0);
    }

    #[test]
    fn 缓存不超过上限() {
        let p = pyramid();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let mut pipe = CpuPipeline { cache: LayerCache::new(150 * 100 * 16 * 3) };
        for i in 0..20 {
            let prep = prepare(&doc(i as f32 / 10.0, 0.0), &SourceColor::Rendered).unwrap();
            pipe.render(&p, &prep, View::fit(300, 200, 150), &t).unwrap();
            assert!(pipe.cache.bytes() <= 150 * 100 * 16 * 3);
        }
    }

    #[test]
    fn 分块出图与整张一致() {
        let p = pyramid();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let prep = prepare(&doc(0.3, -0.2), &SourceColor::Rendered).unwrap();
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
        let on = prepare(&d, &SourceColor::Rendered).unwrap();
        d.layers[2].enabled = false;
        let off = prepare(&d, &SourceColor::Rendered).unwrap();
        d.layers.pop();
        let gone = prepare(&d, &SourceColor::Rendered).unwrap();
        let mut pipe = CpuPipeline { cache: LayerCache::new(0) };
        let v = View::fit(300, 200, 100);
        assert_ne!(pipe.render(&p, &on, v, &t).unwrap(), pipe.render(&p, &off, v, &t).unwrap());
        assert_eq!(pipe.render(&p, &off, v, &t).unwrap(), pipe.render(&p, &gone, v, &t).unwrap());
    }
}
