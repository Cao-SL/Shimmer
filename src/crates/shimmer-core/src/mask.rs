//! 蒙版：若干部分加减组合，每部分可羽化、可反相。本需求只有位图部分。
//!
//! 蒙版先在自己的分辨率上算成一张 0～1 的灰度图（[`MaskRaster`]），渲染时按原图的归一化坐标
//! 双线性取样；CPU 和 GPU 取样公式相同。羽化在蒙版分辨率上做（三次盒式模糊，近似高斯），
//! 半径按蒙版短边的比例给出，所以与预览尺寸无关。

use std::sync::Arc;

use anyhow::{Result, ensure};

/// 一张灰度位图（0～1），按行存放。
#[derive(Clone, Debug, PartialEq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl Bitmap {
    pub fn new(width: u32, height: u32, data: Vec<f32>) -> Result<Self> {
        ensure!(width > 0 && height > 0, "蒙版的宽或高为 0");
        ensure!(data.len() == width as usize * height as usize, "蒙版数据长度不符");
        Ok(Self {
            width,
            height,
            data: data.into_iter().map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }).collect(),
        })
    }

    /// 与 `Plane::sample` 相同的双线性取样
    pub fn sample(&self, u: f32, v: f32) -> f32 {
        let (w, h) = (self.width as i32, self.height as i32);
        let x = u * w as f32 - 0.5;
        let y = v * h as f32 - 0.5;
        let (fx, fy) = (x.floor(), y.floor());
        let (tx, ty) = (x - fx, y - fy);
        let (x0, y0) = (fx as i32, fy as i32);
        let at = |xi: i32, yi: i32| self.data[(yi.clamp(0, h - 1) * w + xi.clamp(0, w - 1)) as usize];
        let top = at(x0, y0) + (at(x0 + 1, y0) - at(x0, y0)) * tx;
        let bottom = at(x0, y0 + 1) + (at(x0 + 1, y0 + 1) - at(x0, y0 + 1)) * tx;
        top + (bottom - top) * ty
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MaskOp {
    /// 并上：取两者较大的
    #[default]
    Add,
    /// 减去：已有的 × (1 − 本部分)
    Subtract,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MaskShape {
    Bitmap(Arc<Bitmap>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaskPart {
    pub shape: MaskShape,
    pub op: MaskOp,
    pub invert: bool,
    /// 羽化半径，占蒙版短边的比例（0～0.5）
    pub feather: f32,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Mask {
    pub parts: Vec<MaskPart>,
    /// 整个蒙版反相
    pub invert: bool,
}

/// 算好的蒙版。尺寸取各部分中最大的位图；没有部分时是 1×1 的 0（反相后为 1）。
pub type MaskRaster = Bitmap;

impl Mask {
    pub fn rasterize(&self) -> Result<MaskRaster> {
        let (mut w, mut h) = (1u32, 1u32);
        for p in &self.parts {
            let MaskShape::Bitmap(b) = &p.shape;
            if b.width as u64 * b.height as u64 > w as u64 * h as u64 {
                (w, h) = (b.width, b.height);
            }
        }
        let mut acc = vec![0.0f32; w as usize * h as usize];
        for p in &self.parts {
            let MaskShape::Bitmap(b) = &p.shape;
            let mut part = if (b.width, b.height) == (w, h) {
                b.data.clone()
            } else {
                let mut v = Vec::with_capacity(acc.len());
                for y in 0..h {
                    for x in 0..w {
                        v.push(b.sample((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32));
                    }
                }
                v
            };
            let radius = (p.feather.clamp(0.0, 0.5) * w.min(h) as f32).round() as usize;
            if radius > 0 {
                feather(&mut part, w as usize, h as usize, radius);
            }
            for (a, &m) in acc.iter_mut().zip(&part) {
                let m = if p.invert { 1.0 - m } else { m };
                *a = match p.op {
                    MaskOp::Add => a.max(m),
                    MaskOp::Subtract => *a * (1.0 - m),
                };
            }
        }
        if self.invert {
            acc.iter_mut().for_each(|a| *a = 1.0 - *a);
        }
        Bitmap::new(w, h, acc)
    }
}

/// 三次盒式模糊（每次半径 r/3 左右），边缘按最近值延伸
fn feather(data: &mut [f32], w: usize, h: usize, radius: usize) {
    let r = radius.div_ceil(3).max(1);
    let mut tmp = vec![0.0f32; data.len()];
    for _ in 0..3 {
        box_pass(data, &mut tmp, w, h, r, true);
        box_pass(&tmp, data, w, h, r, false);
    }
}

fn box_pass(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (n, lines) = if horizontal { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if horizontal { line * w + i } else { i * w + line };
    let norm = 1.0 / (2 * r + 1) as f32;
    for line in 0..lines {
        let at = |i: isize| src[idx(line, i.clamp(0, n as isize - 1) as usize)];
        let mut sum: f32 = (-(r as isize)..=r as isize).map(at).sum();
        for i in 0..n {
            dst[idx(line, i)] = sum * norm;
            sum += at(i as isize + r as isize + 1) - at(i as isize - r as isize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half(w: u32, h: u32) -> Arc<Bitmap> {
        let data = (0..w * h).map(|i| if i % w < w / 2 { 1.0 } else { 0.0 }).collect();
        Arc::new(Bitmap::new(w, h, data).unwrap())
    }

    #[test]
    fn 加减反相() {
        let part = |op, invert| MaskPart { shape: MaskShape::Bitmap(half(8, 2)), op, invert, feather: 0.0 };
        let m = Mask { parts: vec![part(MaskOp::Add, false)], invert: false }.rasterize().unwrap();
        assert_eq!(m.data[0], 1.0);
        assert_eq!(m.data[7], 0.0);
        let m =
            Mask { parts: vec![part(MaskOp::Add, false), part(MaskOp::Add, true)], invert: false }.rasterize().unwrap();
        assert!(m.data.iter().all(|&v| v == 1.0));
        let m = Mask { parts: vec![part(MaskOp::Add, true), part(MaskOp::Subtract, true)], invert: true }
            .rasterize()
            .unwrap();
        assert!(m.data.iter().all(|&v| v == 1.0));
        let empty = Mask::default().rasterize().unwrap();
        assert_eq!(empty.data, vec![0.0]);
    }

    #[test]
    fn 羽化平滑且保持总量() {
        let p = MaskPart { shape: MaskShape::Bitmap(half(64, 4)), op: MaskOp::Add, invert: false, feather: 0.5 };
        let m = Mask { parts: vec![p], invert: false }.rasterize().unwrap();
        let row = &m.data[..64];
        assert!(row.windows(2).all(|w| w[1] <= w[0] + 1e-6), "单调过渡");
        assert!(row[31] < 1.0 && row[32] > 0.0);
        let sum: f32 = row.iter().sum();
        assert!((sum - 32.0).abs() < 0.5, "{sum}");
    }
}
