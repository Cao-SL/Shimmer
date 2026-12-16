use crate::image::{LinearImage, fit_size, parallel_rows, sanitize, zeros};
use anyhow::Result;
use std::ops::Range;

/// 预览用缩小图的长边：松手后的清晰图、拖动中的快速图。
pub const PREVIEW_LEVELS: [u32; 2] = [2560, 1280];

/// 预览源：由全尺寸图一次生成的几级缩小图。之后的预览都从缩小图算，不再碰全尺寸图。
///
/// 全尺寸图的分块处理在 N06；这里只验证"全尺寸 → 缩小图 → 预览"这条通路是通的。
pub struct PreviewSource {
    /// 全尺寸图的宽高
    pub full_size: (u32, u32),
    /// 从大到小，尺寸互不相同
    levels: Vec<LinearImage>,
}

impl PreviewSource {
    pub fn from_full(full: &LinearImage) -> Result<Self> {
        full.check()?;
        let mut levels: Vec<LinearImage> = Vec::new();
        for edge in PREVIEW_LEVELS {
            let (w, h) = fit_size(full.width, full.height, edge);
            if levels.iter().any(|l| (l.width, l.height) == (w, h)) {
                continue;
            }
            levels.push(resize(full, w, h)?);
        }
        Ok(Self { full_size: (full.width, full.height), levels })
    }

    /// 不小于请求长边的最小一级；都比请求小时取最大一级。
    pub fn level_for(&self, long_edge: u32) -> &LinearImage {
        self.levels.iter().rev().find(|l| l.long_edge() >= long_edge).unwrap_or(&self.levels[0])
    }

    pub fn levels(&self) -> &[LinearImage] {
        &self.levels
    }
}

/// 目标像素 `d` 覆盖的源像素和各自的权重。坐标都乘了 `dst`，用整数算，没有舍入。
fn span(d: usize, src: usize, dst: usize) -> (Range<usize>, impl Fn(usize) -> f32) {
    let (begin, end) = (d * src, (d + 1) * src);
    let weight = move |i: usize| (((i + 1) * dst).min(end) - (i * dst).max(begin)) as f32 / src as f32;
    (begin / dst..end.div_ceil(dst), weight)
}

/// 盒式滤波缩小：每个目标像素是它覆盖的源像素按面积的加权平均。先横后竖。
/// 尺寸相同时只做清洗（去掉 NaN、负值）后复制。
fn resize(src: &LinearImage, w: u32, h: u32) -> Result<LinearImage> {
    let (sw, sh, w, h) = (src.width as usize, src.height as usize, w as usize, h as usize);
    let columns: Vec<(usize, Vec<f32>)> = (0..w)
        .map(|x| {
            let (range, weight) = span(x, sw, w);
            (range.start, range.map(weight).collect())
        })
        .collect();
    let shrink_row = |y: usize, out: &mut [f32]| {
        let row = &src.data[y * sw * 4..(y + 1) * sw * 4];
        for (out, (first, weights)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let mut sum = [0.0f32; 3];
            for (px, k) in row[first * 4..].as_chunks::<4>().0.iter().zip(weights) {
                for (s, v) in sum.iter_mut().zip(px) {
                    *s += sanitize(*v) * k;
                }
            }
            out[..3].copy_from_slice(&sum);
        }
    };
    let mut data = zeros(w * h * 4)?;
    parallel_rows(&mut data, w * 4, |first, part| {
        // 相邻两个输出行可能共用一个源行，记住上次算过的那行
        let (mut row, mut cached) = (vec![0.0f32; w * 4], usize::MAX);
        for (y, out) in part.chunks_exact_mut(w * 4).enumerate() {
            let (range, weight) = span(first + y, sh, h);
            for i in range {
                if cached != i {
                    shrink_row(i, &mut row);
                    cached = i;
                }
                let k = weight(i);
                for (o, v) in out.iter_mut().zip(&row) {
                    *o += v * k;
                }
            }
            for px in out.as_chunks_mut::<4>().0 {
                px[3] = 1.0;
            }
        }
    });
    Ok(LinearImage { width: w as u32, height: h as u32, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_image;

    #[test]
    fn 权重和为一() {
        for (src, dst) in [(7056, 2560), (7, 3), (3, 2), (9504, 1280), (5, 1), (4, 4)] {
            for d in 0..dst {
                let (range, weight) = span(d, src, dst);
                let sum: f64 = range.map(|i| weight(i) as f64).sum();
                assert!((sum - 1.0).abs() < 1e-5, "{src}->{dst} 第 {d} 个权重和 {sum}");
            }
        }
    }

    #[test]
    fn 缩小保持平均亮度() {
        let src = test_image(601, 403, 3).unwrap();
        let small = resize(&src, 100, 67).unwrap();
        let mean = |i: &LinearImage| {
            i.data.as_chunks::<4>().0.iter().map(|p| p[1] as f64).sum::<f64>() / (i.data.len() / 4) as f64
        };
        assert!((mean(&src) - mean(&small)).abs() < 1e-4);
    }

    /// 黑白棋盘格缩小一半应得到均匀灰；最近邻抽点会得到全黑或全白。
    #[test]
    fn 缩小不是抽点() {
        let data = (0..64 * 64).flat_map(|i| [((i % 64 + i / 64) % 2) as f32; 4]).collect();
        let small = resize(&LinearImage { width: 64, height: 64, data }, 32, 32).unwrap();
        assert!(small.data.as_chunks::<4>().0.iter().all(|p| p[..3] == [0.5; 3] && p[3] == 1.0));
    }

    #[test]
    fn 按请求选级() {
        let src = PreviewSource::from_full(&test_image(3000, 2000, 1).unwrap()).unwrap();
        assert_eq!(src.levels().len(), 2);
        assert_eq!(src.level_for(800).long_edge(), 1280);
        assert_eq!(src.level_for(1280).long_edge(), 1280);
        assert_eq!(src.level_for(1281).long_edge(), 2560);
        assert_eq!(src.level_for(9999).long_edge(), 2560);
        assert_eq!(src.full_size, (3000, 2000));
    }

    #[test]
    fn 小图只有一级且等于原尺寸() {
        let src = PreviewSource::from_full(&test_image(1, 1, 1).unwrap()).unwrap();
        assert_eq!(src.levels().len(), 1);
        assert_eq!((src.level_for(1280).width, src.level_for(1280).height), (1, 1));
    }

    #[test]
    fn 坏像素被清洗() {
        let data = vec![f32::NAN, f32::INFINITY, -1.0, 1.0, f32::MAX, 0.5, f32::NEG_INFINITY, 1.0];
        let src = PreviewSource::from_full(&LinearImage { width: 2, height: 1, data }).unwrap();
        let l = &src.levels()[0];
        assert!(l.data.iter().all(|v| v.is_finite() && *v >= 0.0), "{:?}", l.data);
    }
}
