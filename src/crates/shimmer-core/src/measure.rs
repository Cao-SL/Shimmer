//! "量出来的数"：直方图、区域均值、过曝和欠曝比例。给界面的直方图和 AI 的"看图"命令用。
//!
//! 输入是渲染结果：编码值（输出色彩空间，0～1）和做完图层的工作空间线性值。
//! 过曝按观感和截断之前的值判断，欠曝按编码值判断。

use crate::color;
use crate::source::Plane;

pub const BINS: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    /// R、G、B、亮度（编码值的 Rec.709 系数加权，与常见修图软件一致）
    pub channels: [Vec<u32>; 4],
    pub total: u32,
}

/// 编码值（0～1）的直方图。第 i 格是量化到 8 位后等于 i 的像素数。
pub fn histogram(encoded: &[[f32; 4]]) -> Histogram {
    histogram_bins(encoded, BINS)
}

/// 任意格数（≥ 1）：第 i 格是 round(v × (格数 − 1)) == i 的像素数。256 格时与 8 位量化相同。
pub fn histogram_bins(encoded: &[[f32; 4]], bins: usize) -> Histogram {
    let bins = bins.max(1);
    let mut channels: [Vec<u32>; 4] = std::array::from_fn(|_| vec![0; bins]);
    let top = (bins - 1) as f32;
    let bin = |v: f32| (v.clamp(0.0, 1.0) * top + 0.5) as usize;
    for p in encoded {
        for c in 0..3 {
            channels[c][bin(p[c])] += 1;
        }
        channels[3][bin(0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2])] += 1;
    }
    Histogram { channels, total: encoded.len() as u32 }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    /// 工作空间线性值的均值（R、G、B）和亮度均值
    pub mean_linear: [f32; 3],
    pub mean_luminance: f32,
    /// 编码值的均值（R、G、B）
    pub mean_encoded: [f32; 3],
    /// 任一通道 ≥ 1（观感和截断之前）的像素比例
    pub over: f32,
    /// 三个通道的编码值都 ≤ 0.5/255 的像素比例
    pub under: f32,
    pub pixels: u32,
}

/// 区域统计。`linear` 和 `encoded` 是同一块像素（尺寸相同），区域用像素坐标 [x0,x1)×[y0,y1)。
pub fn stats(linear: &Plane, encoded: &[[f32; 4]], x0: u32, y0: u32, x1: u32, y1: u32) -> Stats {
    let (x1, y1) = (x1.min(linear.width), y1.min(linear.height));
    let mut sum_l = [0.0f64; 3];
    let mut sum_e = [0.0f64; 3];
    let (mut over, mut under, mut n) = (0u32, 0u32, 0u32);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * linear.width + x) as usize;
            let (l, e) = (linear.data[i], encoded[i]);
            for c in 0..3 {
                sum_l[c] += l[c] as f64;
                sum_e[c] += e[c] as f64;
            }
            if l[0] >= 1.0 || l[1] >= 1.0 || l[2] >= 1.0 {
                over += 1;
            }
            if e[0] <= 0.5 / 255.0 && e[1] <= 0.5 / 255.0 && e[2] <= 0.5 / 255.0 {
                under += 1;
            }
            n += 1;
        }
    }
    let k = 1.0 / n.max(1) as f64;
    let mean_linear = sum_l.map(|v| (v * k) as f32);
    Stats {
        mean_linear,
        mean_luminance: color::luminance(mean_linear),
        mean_encoded: sum_e.map(|v| (v * k) as f32),
        over: over as f32 * k as f32,
        under: under as f32 * k as f32,
        pixels: n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 直方图计数() {
        let px = [[0.0, 0.5, 1.0, 1.0], [1.0, 1.0, 1.0, 1.0]];
        let h = histogram(&px);
        assert_eq!(h.total, 2);
        assert_eq!(h.channels[0][0], 1);
        assert_eq!(h.channels[1][128], 1);
        assert_eq!(h.channels[2][255], 2);
        assert_eq!(h.channels[3][255], 1);
        assert!(h.channels.iter().all(|c| c.iter().sum::<u32>() == 2));
        let h = histogram_bins(&px, 3);
        assert_eq!(h.channels[0], vec![1, 0, 1]);
        assert_eq!(h.channels[1], vec![0, 1, 1]);
        assert_eq!(histogram_bins(&px, 1).channels[2], vec![2]);
    }

    #[test]
    fn 区域统计() {
        let linear = Plane { width: 2, height: 1, data: vec![[2.0, 0.0, 0.0, 1.0], [0.0; 4]] };
        let enc = [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0]];
        let s = stats(&linear, &enc, 0, 0, 2, 1);
        assert_eq!(s.mean_linear, [1.0, 0.0, 0.0]);
        assert_eq!(s.over, 0.5);
        assert_eq!(s.under, 0.5);
        let s = stats(&linear, &enc, 1, 0, 2, 1);
        assert_eq!((s.pixels, s.over), (1, 0.0));
    }
}
