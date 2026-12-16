//! 两张编码图（sRGB，0～1）的差异：最大绝对差、平均 ΔE2000、SSIM。金样对比和 GPU/CPU 一致性检查用。

/// sRGB 编码值 → CIE Lab（D65 参考白）
pub fn srgb_to_lab(rgb: [f32; 3]) -> [f64; 3] {
    let lin = rgb.map(|v| crate::color::srgb_decode(v.clamp(0.0, 1.0)) as f64);
    let m = crate::color::rgb_to_xyz(&crate::color::SRGB);
    let xyz = crate::color::mulv(&m, lin);
    let white = crate::color::xy_to_xyz(crate::color::D65);
    let f =
        |t: f64| if t > (6.0f64 / 29.0).powi(3) { t.cbrt() } else { t / (3.0 * (6.0f64 / 29.0).powi(2)) + 4.0 / 29.0 };
    let (fx, fy, fz) = (f(xyz[0] / white[0]), f(xyz[1] / white[1]), f(xyz[2] / white[2]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIEDE2000 色差
pub fn delta_e2000(a: [f64; 3], b: [f64; 3]) -> f64 {
    use std::f64::consts::PI;
    let (l1, a1, b1) = (a[0], a[1], a[2]);
    let (l2, a2, b2) = (b[0], b[1], b[2]);
    let c1 = (a1 * a1 + b1 * b1).sqrt();
    let c2 = (a2 * a2 + b2 * b2).sqrt();
    let cm = (c1 + c2) / 2.0;
    let g = 0.5 * (1.0 - (cm.powi(7) / (cm.powi(7) + 25f64.powi(7))).sqrt());
    let (a1p, a2p) = (a1 * (1.0 + g), a2 * (1.0 + g));
    let (c1p, c2p) = ((a1p * a1p + b1 * b1).sqrt(), (a2p * a2p + b2 * b2).sqrt());
    let hue = |b: f64, a: f64| {
        if a == 0.0 && b == 0.0 {
            0.0
        } else {
            let h = b.atan2(a);
            if h < 0.0 { h + 2.0 * PI } else { h }
        }
    };
    let (h1p, h2p) = (hue(b1, a1p), hue(b2, a2p));
    let dl = l2 - l1;
    let dc = c2p - c1p;
    let mut dh = h2p - h1p;
    if c1p * c2p != 0.0 {
        if dh > PI {
            dh -= 2.0 * PI;
        } else if dh < -PI {
            dh += 2.0 * PI;
        }
    } else {
        dh = 0.0;
    }
    let dhh = 2.0 * (c1p * c2p).sqrt() * (dh / 2.0).sin();
    let lm = (l1 + l2) / 2.0;
    let cmp = (c1p + c2p) / 2.0;
    let hm = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= PI {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 2.0 * PI {
        (h1p + h2p + 2.0 * PI) / 2.0
    } else {
        (h1p + h2p - 2.0 * PI) / 2.0
    };
    let t = 1.0 - 0.17 * (hm - PI / 6.0).cos() + 0.24 * (2.0 * hm).cos() + 0.32 * (3.0 * hm + PI / 30.0).cos()
        - 0.20 * (4.0 * hm - 63.0 * PI / 180.0).cos();
    let dtheta = PI / 6.0 * (-((hm * 180.0 / PI - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cmp.powi(7) / (cmp.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (lm - 50.0).powi(2) / (20.0 + (lm - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cmp;
    let sh = 1.0 + 0.015 * cmp * t;
    let rt = -(2.0 * dtheta).sin() * rc;
    let (x, y, z) = (dl / sl, dc / sc, dhh / sh);
    (x * x + y * y + z * z + rt * y * z).sqrt()
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Diff {
    /// 最大绝对差，按 8 位计（0～255）
    pub max_abs_8bit: f32,
    /// 平均 ΔE2000
    pub mean_de: f64,
    /// 最大 ΔE2000
    pub max_de: f64,
    /// 亮度的 SSIM（8×8 窗口，不重叠）
    pub ssim: f64,
}

/// 两张同尺寸的编码图（RGBA，0～1）的差异
pub fn diff(width: u32, height: u32, a: &[[f32; 4]], b: &[[f32; 4]]) -> Diff {
    assert_eq!(a.len(), b.len());
    assert_eq!(a.len(), (width * height) as usize);
    let mut d = Diff::default();
    let mut sum_de = 0.0;
    for (p, q) in a.iter().zip(b) {
        for c in 0..3 {
            d.max_abs_8bit = d.max_abs_8bit.max((p[c] - q[c]).abs() * 255.0);
        }
        let de = delta_e2000(srgb_to_lab([p[0], p[1], p[2]]), srgb_to_lab([q[0], q[1], q[2]]));
        sum_de += de;
        d.max_de = d.max_de.max(de);
    }
    d.mean_de = sum_de / a.len().max(1) as f64;
    d.ssim = ssim(width, height, a, b);
    d
}

fn ssim(width: u32, height: u32, a: &[[f32; 4]], b: &[[f32; 4]]) -> f64 {
    let luma = |p: &[f32; 4]| (0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]) as f64;
    let (c1, c2) = ((0.01f64).powi(2), (0.03f64).powi(2));
    let win = 8u32;
    let (mut total, mut count) = (0.0, 0u32);
    let mut wy = 0;
    while wy < height {
        let mut wx = 0;
        while wx < width {
            let (x1, y1) = ((wx + win).min(width), (wy + win).min(height));
            let (mut sa, mut sb, mut saa, mut sbb, mut sab, mut n) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            for y in wy..y1 {
                for x in wx..x1 {
                    let i = (y * width + x) as usize;
                    let (u, v) = (luma(&a[i]), luma(&b[i]));
                    sa += u;
                    sb += v;
                    saa += u * u;
                    sbb += v * v;
                    sab += u * v;
                    n += 1.0;
                }
            }
            let (ma, mb) = (sa / n, sb / n);
            let (va, vb, cov) = (saa / n - ma * ma, sbb / n - mb * mb, sab / n - ma * mb);
            total += ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            count += 1;
            wx += win;
        }
        wy += win;
    }
    total / count.max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 色差的参考数据() {
        // Sharma 2005 的测试数据第 1、7、17 对
        let cases = [
            ([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485], 2.0425),
            ([50.0, 0.0, 0.0], [50.0, -1.0, 2.0], 2.3669),
            ([50.0, 2.5, 0.0], [73.0, 25.0, -18.0], 27.1492),
        ];
        for (a, b, want) in cases {
            let got = delta_e2000(a, b);
            assert!((got - want).abs() < 1e-3, "{got} {want}");
        }
    }

    #[test]
    fn 相同的图() {
        let a = vec![[0.3, 0.5, 0.7, 1.0]; 100];
        let d = diff(10, 10, &a, &a);
        assert_eq!(d.max_abs_8bit, 0.0);
        assert_eq!(d.mean_de, 0.0);
        assert!((d.ssim - 1.0).abs() < 1e-9);
    }
}
