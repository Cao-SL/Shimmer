use crate::{LinearImage, Params, Rgba8Image, synthetic_image};

/// 两张 8 位图逐通道比较的结果。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Diff {
    /// 单个通道的最大差值
    pub max: u8,
    /// 有任何通道不同的像素数
    pub differing: u64,
    /// 有任何通道相差超过 1 级的像素数
    pub over_one: u64,
    pub pixels: u64,
}

impl Diff {
    pub fn merge(&mut self, other: Diff) {
        self.max = self.max.max(other.max);
        self.differing += other.differing;
        self.over_one += other.over_one;
        self.pixels += other.pixels;
    }
}

/// 尺寸不同时返回 None。
pub fn compare(a: &Rgba8Image, b: &Rgba8Image) -> Option<Diff> {
    if (a.width, a.height, a.data.len()) != (b.width, b.height, b.data.len()) {
        return None;
    }
    let mut d = Diff {
        pixels: a.data.len() as u64 / 4,
        ..Default::default()
    };
    for (p, q) in a
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data.as_chunks::<4>().0)
    {
        let m = p
            .iter()
            .zip(q)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        d.max = d.max.max(m);
        d.differing += (m > 0) as u64;
        d.over_one += (m > 1) as u64;
    }
    Some(d)
}

/// 一致性检查用的参数：全 0、常用值、每项的两端，以及三项极端值的全部组合。
pub fn check_params() -> Vec<Params> {
    let p = |exposure, contrast, saturation| Params {
        exposure,
        contrast,
        saturation,
    };
    let mut list = vec![
        p(0.0, 0.0, 0.0),
        p(0.7, 0.25, 0.2),
        p(-1.3, -0.4, -0.5),
        p(0.33, 0.9, 0.95),
        p(2.0, -0.95, 0.6),
        p(5.0, 0.0, 0.0),
        p(-5.0, 0.0, 0.0),
        p(0.0, 1.0, 0.0),
        p(0.0, -1.0, 0.0),
        p(0.0, 0.0, 1.0),
        p(0.0, 0.0, -1.0),
    ];
    for e in [-5.0, 5.0] {
        for c in [-1.0, 1.0] {
            for s in [-1.0, 1.0] {
                list.push(p(e, c, s));
            }
        }
    }
    list
}

/// 一致性检查用的极端图：亮度从 1e-9 到 1e4 按对数随机分布，夹杂 0、负值、无穷大、NaN 和最大浮点数；
/// 最上面几行是 8 位取整分界点上的灰阶，最容易出现差 1 级。
pub fn extreme_image(width: u32, height: u32) -> LinearImage {
    let mut image = synthetic_image(width, height, 99);
    let mut state = 1u32;
    let mut next = || {
        // xorshift32
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for (i, px) in image.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        for v in &mut px[..3] {
            let r = next();
            *v = match r % 64 {
                0 => 0.0,
                1 => -0.1,
                2 => f32::INFINITY,
                3 => f32::NAN,
                4 => f32::MAX,
                5 => 1.0,
                _ => 10f32.powf(-9.0 + 13.0 * (r >> 8) as f32 / (1 << 24) as f32),
            };
        }
        if i < width as usize * 4 {
            let s = (i % 255) as f32 / 255.0 + 0.5 / 255.0;
            px[..3].fill(if s <= 0.040_45 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            });
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 能发现差异() {
        let a = Rgba8Image {
            width: 2,
            height: 1,
            data: vec![10, 20, 30, 255, 0, 0, 0, 255],
        };
        let mut b = a.clone();
        assert_eq!(
            compare(&a, &b).unwrap(),
            Diff {
                max: 0,
                differing: 0,
                over_one: 0,
                pixels: 2
            }
        );
        b.data[1] = 21;
        assert_eq!(
            compare(&a, &b).unwrap(),
            Diff {
                max: 1,
                differing: 1,
                over_one: 0,
                pixels: 2
            }
        );
        b.data[6] = 2;
        assert_eq!(
            compare(&a, &b).unwrap(),
            Diff {
                max: 2,
                differing: 2,
                over_one: 1,
                pixels: 2
            }
        );
        b.width = 1;
        assert_eq!(compare(&a, &b), None);
    }
}
