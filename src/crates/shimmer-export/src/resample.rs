//! 重采样的权重：Catmull-Rom 三次核，缩小时按比例拉宽。
//!
//! 选它的理由（设计文档第 4.1 节）：比面积平均锐，比 Lanczos-3 的振铃小一圈——线性光里高光边上的振铃
//! 看起来是一道黑边，很显眼。权重只用加减乘除，两个平台逐位相同。

/// 一个方向的权重表。输出第 i 个像素 = Σ 权重 × 输入，输入下标从 `first` 起。
#[derive(Debug)]
pub struct Weights {
    /// (起始输入下标, 个数, 在 `w` 里的起点)
    spans: Vec<(u32, u32, u32)>,
    w: Vec<f32>,
}

/// Catmull-Rom（B=0，C=0.5），支撑半径 2
fn kernel(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

impl Weights {
    pub fn new(input: u32, output: u32) -> Self {
        let ratio = f64::from(input) / f64::from(output);
        // 缩小时核按比例拉宽，等于先滤掉放不下的细节；放大时核不变
        let stretch = ratio.max(1.0);
        let radius = 2.0 * stretch;
        let last = i64::from(input) - 1;
        let mut spans = Vec::with_capacity(output as usize);
        let mut w: Vec<f32> = Vec::new();
        let mut acc: Vec<f64> = Vec::new();
        for i in 0..output {
            let center = (f64::from(i) + 0.5) * ratio - 0.5;
            let (a, b) = ((center - radius).ceil() as i64, (center + radius).floor() as i64);
            let (first, end) = (a.clamp(0, last), b.clamp(0, last));
            acc.clear();
            acc.resize((end - first + 1) as usize, 0.0);
            for j in a..=b {
                // 图外的部分取边上的像素
                acc[(j.clamp(0, last) - first) as usize] += kernel((j as f64 - center) / stretch);
            }
            let total: f64 = acc.iter().sum();
            spans.push((first as u32, acc.len() as u32, w.len() as u32));
            w.extend(acc.iter().map(|v| (v / total) as f32));
        }
        Self { spans, w }
    }

    /// 第 i 个输出像素：(起始输入下标, 各项权重)
    pub fn at(&self, i: u32) -> (u32, &[f32]) {
        let (first, n, off) = self.spans[i as usize];
        (first, &self.w[off as usize..(off + n) as usize])
    }

    /// 横着缩一行
    pub fn apply_row(&self, input: &[[f32; 3]], out: &mut [[f32; 3]]) {
        for (i, o) in out.iter_mut().enumerate() {
            let (first, w) = self.at(i as u32);
            let mut sum = [0.0f32; 3];
            for (p, &k) in input[first as usize..].iter().zip(w) {
                for c in 0..3 {
                    sum[c] += p[c] * k;
                }
            }
            *o = sum;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 每个输出像素的权重和为一_下标不越界() {
        for (i, o) in [(1, 1), (1, 7), (7, 1), (7008, 2048), (301, 602), (5, 4), (30_000, 1), (2, 3)] {
            let w = Weights::new(i, o);
            for k in 0..o {
                let (first, ws) = w.at(k);
                assert!(first as usize + ws.len() <= i as usize, "{i}->{o}");
                let s: f64 = ws.iter().map(|&v| f64::from(v)).sum();
                assert!((s - 1.0).abs() < 1e-5, "{i}->{o} {s}");
            }
        }
    }

    #[test]
    fn 尺寸不变时是原样() {
        let w = Weights::new(9, 9);
        let input: Vec<[f32; 3]> = (0..9).map(|i| [i as f32 * 0.1, -0.2, 3.0]).collect();
        let mut out = vec![[0.0; 3]; 9];
        w.apply_row(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn 缩小后平缓的渐变不变形() {
        let n = 1000;
        let input: Vec<[f32; 3]> = (0..n).map(|i| [(i as f32 + 0.5) / n as f32; 3]).collect();
        let mut out = vec![[0.0; 3]; 100];
        Weights::new(n, 100).apply_row(&input, &mut out);
        // 边上两个像素的核伸到图外，不在此列
        for (i, p) in out.iter().enumerate().take(98).skip(2) {
            assert!((p[0] - (i as f32 + 0.5) / 100.0).abs() < 1e-4, "{i} {}", p[0]);
        }
    }

    #[test]
    fn 缩小时滤掉放不下的细条纹() {
        // 一亮一暗的单像素条纹缩到三分之一：应当变成均匀的灰，而不是出现粗条纹
        let input: Vec<[f32; 3]> = (0..999).map(|i| [(i % 2) as f32; 3]).collect();
        let mut out = vec![[0.0; 3]; 333];
        Weights::new(999, 333).apply_row(&input, &mut out);
        let (lo, hi) = out[3..330].iter().fold((1.0f32, 0.0f32), |(a, b), p| (a.min(p[0]), b.max(p[0])));
        assert!(hi - lo < 0.02, "{lo}～{hi}");
    }
}
