//! 输出锐化（自己设计，原理和参数的来历见设计文档第 4.2 节）。
//!
//! 只动明暗、不动颜色：在"看起来均匀"的明度上做反差增强，再把明度的变化按比例乘回线性的三个通道。
//! 三道保护：细小的起伏（多半是噪点）放大得少；结果不超出周围 3×3 的最亮最暗太多，边上不出明显的白边黑边；
//! 接近黑的地方加一个小底数，不会把暗部的颜色放大。
use crate::{
    par::parallel_rows,
    settings::{Medium, Sharpen, SharpenLevel},
};
use shimmer_core::color;

/// 小于它的明度起伏当作噪点压低（约 1.5/255）
const NOISE: f32 = 0.006;
/// 乘回颜色时的底数
const FLOOR: f32 = 1e-3;

/// 一次锐化用的参数。
#[derive(Clone, Debug, PartialEq)]
pub struct Kernel {
    amount: f32,
    /// 允许超出周围最亮最暗多少（明度，0～1）
    overshoot: f32,
    /// 高斯模糊的一半（含中心），已归一
    blur: Vec<f32>,
}

impl Kernel {
    /// 关闭时为 None。`long_edge` 是导出尺寸的长边。
    pub fn new(s: Sharpen, long_edge: u32) -> Option<Self> {
        use SharpenLevel as L;
        let (amount, overshoot) = match (s.medium, s.level) {
            (_, L::Off) => return None,
            (Medium::Screen, L::Low) => (0.35, 0.02),
            (Medium::Screen, L::Medium) => (0.7, 0.03),
            (Medium::Screen, L::High) => (1.1, 0.045),
            (Medium::Print, L::Low) => (0.5, 0.03),
            (Medium::Print, L::Medium) => (0.9, 0.05),
            (Medium::Print, L::High) => (1.4, 0.08),
        };
        let long = long_edge as f32;
        let sigma = match s.medium {
            // 屏幕：不大于 2560 时一般按原大看，补的是缩小时软掉的一像素级细节；更大的图会被看图软件再缩一次，
            // 半径跟着放大，缩完还看得出
            Medium::Screen => 0.6 * (long / 2560.0).clamp(1.0, 1.6),
            // 打印：墨点晕开的宽度在纸上是固定的，同样大小的纸上像素越多，对应的像素数越多。
            // 以长边 3600（12 英寸、每英寸 300 点）为基准
            Medium::Print => (long / 3600.0).clamp(0.7, 2.0),
        };
        let r = (sigma * 3.0).ceil() as usize;
        let g: Vec<f32> = (0..=r).map(|i| (-((i * i) as f32) / (2.0 * sigma * sigma)).exp()).collect();
        let total = g[0] + 2.0 * g[1..].iter().sum::<f32>();
        Some(Self { amount, overshoot, blur: g.iter().map(|v| v / total).collect() })
    }

    /// 算一行要用到上下各几行
    pub fn margin(&self) -> u32 {
        (self.blur.len() - 1) as u32
    }

    /// 锐化一段。`rows` 是上下已经各补了 `margin` 行的输入（图外的行由调用方重复边上的行）。
    pub fn apply(&self, rows: &[&[[f32; 3]]]) -> Vec<[f32; 3]> {
        let m = self.margin() as usize;
        let width = rows[0].len();
        let n = rows.len() - 2 * m;
        let mut lum = vec![0.0f32; rows.len() * width];
        parallel_rows(&mut lum, width, |row0, part| {
            for (y, line) in part.chunks_mut(width).enumerate() {
                for (o, p) in line.iter_mut().zip(rows[row0 + y]) {
                    *o = color::srgb_encode(color::luminance(*p).clamp(0.0, 1.0));
                }
            }
        });
        let mut wide = vec![0.0f32; rows.len() * width];
        parallel_rows(&mut wide, width, |row0, part| {
            for (y, line) in part.chunks_mut(width).enumerate() {
                let src = &lum[(row0 + y) * width..(row0 + y + 1) * width];
                for (x, o) in line.iter_mut().enumerate() {
                    let mut v = src[x] * self.blur[0];
                    for (k, w) in self.blur.iter().enumerate().skip(1) {
                        v += (src[x.saturating_sub(k)] + src[(x + k).min(width - 1)]) * w;
                    }
                    *o = v;
                }
            }
        });
        let mut out = vec![[0.0f32; 3]; n * width];
        parallel_rows(&mut out, width, |row0, part| {
            for (i, line) in part.chunks_mut(width).enumerate() {
                let y = row0 + i + m;
                for (x, o) in line.iter_mut().enumerate() {
                    let l = lum[y * width + x];
                    let mut soft = wide[y * width + x] * self.blur[0];
                    for (k, w) in self.blur.iter().enumerate().skip(1) {
                        soft += (wide[(y - k) * width + x] + wide[(y + k) * width + x]) * w;
                    }
                    let (mut lo, mut hi) = (l, l);
                    for yy in y - 1..=y + 1 {
                        for v in &lum[yy * width + x.saturating_sub(1)..=yy * width + (x + 1).min(width - 1)] {
                            lo = lo.min(*v);
                            hi = hi.max(*v);
                        }
                    }
                    let d = l - soft;
                    let d = self.amount * d * (d * d / (d * d + NOISE * NOISE));
                    let sharp = (l + d).clamp(lo - self.overshoot, hi + self.overshoot).clamp(0.0, 1.0);
                    let p = rows[y][x];
                    if sharp == l {
                        *o = p;
                        continue;
                    }
                    let gain = (color::srgb_decode(sharp) + FLOOR) / (color::srgb_decode(l) + FLOOR);
                    *o = p.map(|c| c * gain);
                }
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVELS: [SharpenLevel; 3] = [SharpenLevel::Low, SharpenLevel::Medium, SharpenLevel::High];

    fn run(k: &Kernel, w: usize, img: &[[f32; 3]]) -> Vec<[f32; 3]> {
        let h = img.len() / w;
        let m = k.margin() as usize;
        let rows: Vec<&[[f32; 3]]> = (0..h + 2 * m)
            .map(|y| {
                let y = y.saturating_sub(m).min(h - 1);
                &img[y * w..(y + 1) * w]
            })
            .collect();
        k.apply(&rows)
    }

    fn step(w: usize, h: usize) -> Vec<[f32; 3]> {
        (0..w * h).map(|i| if i % w < w / 2 { [0.1; 3] } else { [0.4; 3] }).collect()
    }

    #[test]
    fn 关闭时没有_平的地方不变() {
        assert!(Kernel::new(Sharpen { level: SharpenLevel::Off, medium: Medium::Print }, 100).is_none());
        for medium in [Medium::Screen, Medium::Print] {
            let k = Kernel::new(Sharpen { level: SharpenLevel::High, medium }, 9000).unwrap();
            let flat = vec![[0.3f32, 0.2, 0.1]; 64];
            for (a, b) in run(&k, 8, &flat).iter().zip(&flat) {
                assert!((0..3).all(|c| (a[c] - b[c]).abs() < 1e-6), "{a:?}");
            }
        }
    }

    #[test]
    fn 边缘反差随档位增强_超出有上限() {
        let img = step(32, 9);
        for medium in [Medium::Screen, Medium::Print] {
            let mut last = 0.4;
            for level in LEVELS {
                let k = Kernel::new(Sharpen { level, medium }, 2048).unwrap();
                let out = run(&k, 32, &img);
                let peak = out[4 * 32..5 * 32].iter().map(|p| p[0]).fold(0.0, f32::max);
                assert!(peak > last, "{medium:?} {level:?} {peak} {last}");
                let limit = color::srgb_encode(0.4) + k.overshoot + 1e-4;
                assert!(color::srgb_encode(peak) <= limit, "{medium:?} {level:?}");
                last = peak;
            }
        }
    }

    #[test]
    fn 颜色比例不变_极小的图也能处理() {
        let k = Kernel::new(Sharpen { level: SharpenLevel::High, medium: Medium::Print }, 8000).unwrap();
        let img: Vec<[f32; 3]> = step(32, 9).iter().map(|p| [p[0], p[1] * 0.5, p[2] * 0.25]).collect();
        for p in run(&k, 32, &img) {
            assert!((p[1] / p[0] - 0.5).abs() < 1e-5 && (p[2] / p[0] - 0.25).abs() < 1e-5);
        }
        assert_eq!(run(&k, 1, &[[0.5; 3]]).len(), 1);
    }

    #[test]
    fn 细小的起伏放大得少() {
        // 同样的条纹，幅度小的（像噪点）相对增强应明显低于幅度大的
        let k = Kernel::new(Sharpen { level: SharpenLevel::High, medium: Medium::Screen }, 2048).unwrap();
        let gain = |amp: f32| {
            let base = color::srgb_encode(0.2);
            let img: Vec<[f32; 3]> =
                (0..32 * 9).map(|i| [color::srgb_decode(base + if i % 4 < 2 { amp } else { -amp }); 3]).collect();
            let out = run(&k, 32, &img);
            let row: Vec<f32> = out[4 * 32 + 8..4 * 32 + 24].iter().map(|p| color::srgb_encode(p[0])).collect();
            let (lo, hi) = row.iter().fold((1.0f32, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
            (hi - lo) / (2.0 * amp) - 1.0
        };
        assert!(gain(0.004) < 0.4 * gain(0.05), "{} {}", gain(0.004), gain(0.05));
    }
}
