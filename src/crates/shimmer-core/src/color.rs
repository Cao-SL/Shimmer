//! 色彩空间的基本数学：基色、白点、矩阵、传递函数、色温。
//!
//! 工作空间：线性 Rec.2020，白点 D65，32 位浮点，高光不截断（`CORE-20261216-02` 3.1）。
//! 解码子进程输出的也是这个空间（见 `shimmer-decode` 的协议），两边的常量由测试核对。
//! 矩阵在 f64 里算好再转成 f32；色度适应用 Bradford，与 Little CMS 2 生成配置文件时一致。
//! 唯一的例外是 RAW 的白平衡：从拍摄光源适应到 D65 用 [`sharp`]（理由见 `adjust::raw_neutral_matrix`）。

/// 3×3 矩阵，按行存放：`out[i] = Σ m[i][j] · in[j]`。
pub type Mat3 = [[f32; 3]; 3];
pub type Mat3d = [[f64; 3]; 3];

/// 一个 RGB 色彩空间的基色和白点（CIE 1931 xy）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Primaries {
    pub red: [f64; 2],
    pub green: [f64; 2],
    pub blue: [f64; 2],
    pub white: [f64; 2],
}

pub const D65: [f64; 2] = [0.3127, 0.3290];
pub const D50: [f64; 2] = [0.3457, 0.3585];
/// Little CMS 2 的 PCS 白点（ICC 规定的 D50），用于读 ICC 配置文件里的基色
pub const D50_XYZ: [f64; 3] = [0.9642, 1.0, 0.8249];

pub const REC2020: Primaries =
    Primaries { red: [0.708, 0.292], green: [0.170, 0.797], blue: [0.131, 0.046], white: D65 };
pub const SRGB: Primaries = Primaries { red: [0.64, 0.33], green: [0.30, 0.60], blue: [0.15, 0.06], white: D65 };
pub const DISPLAY_P3: Primaries =
    Primaries { red: [0.680, 0.320], green: [0.265, 0.690], blue: [0.150, 0.060], white: D65 };
pub const ADOBE_RGB: Primaries = Primaries { red: [0.64, 0.33], green: [0.21, 0.71], blue: [0.15, 0.06], white: D65 };
pub const PROPHOTO: Primaries =
    Primaries { red: [0.7347, 0.2653], green: [0.1596, 0.8404], blue: [0.0366, 0.0001], white: D50 };

/// 内核的工作空间：线性 Rec.2020（D65）。
pub const WORKING: Primaries = REC2020;

/// 工作空间的亮度系数（Rec.2020 → XYZ 的 Y 行）。与 [`luma_d`] 由测试核对。
pub const LUMA: [f32; 3] = [0.262_700_2, 0.677_998_1, 0.059_301_7];

pub fn xy_to_xyz(xy: [f64; 2]) -> [f64; 3] {
    let [x, y] = xy;
    [x / y, 1.0, (1.0 - x - y) / y]
}

pub fn mul(a: &Mat3d, b: &Mat3d) -> Mat3d {
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    m
}

pub fn mulv(m: &Mat3d, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// 3×3 逆矩阵；奇异时返回 None。
pub fn inverse(m: &Mat3d) -> Option<Mat3d> {
    let c = |r: usize, k: usize| {
        let (r1, r2, k1, k2) = ((r + 1) % 3, (r + 2) % 3, (k + 1) % 3, (k + 2) % 3);
        m[r1][k1] * m[r2][k2] - m[r1][k2] * m[r2][k1]
    };
    let det = m[0][0] * c(0, 0) + m[0][1] * c(0, 1) + m[0][2] * c(0, 2);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let mut inv = [[0.0; 3]; 3];
    for (i, row) in inv.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = c(j, i) / det;
        }
    }
    Some(inv)
}

pub fn to_f32(m: &Mat3d) -> Mat3 {
    m.map(|r| r.map(|v| v as f32))
}

pub fn to_f64(m: &Mat3) -> Mat3d {
    m.map(|r| r.map(f64::from))
}

pub const IDENTITY: Mat3d = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// 线性 RGB → XYZ（白点不变，Y=1 为白）。
pub fn rgb_to_xyz(p: &Primaries) -> Mat3d {
    let cols = [p.red, p.green, p.blue].map(xy_to_xyz);
    let m: Mat3d = [0, 1, 2].map(|i| [cols[0][i], cols[1][i], cols[2][i]]);
    let s = mulv(&inverse(&m).expect("基色不共线"), xy_to_xyz(p.white));
    [0, 1, 2].map(|i| [m[i][0] * s[0], m[i][1] * s[1], m[i][2] * s[2]])
}

const BRADFORD: Mat3d = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];

/// Bradford 色度适应：把白点为 `src` 的 XYZ 换成白点为 `dst` 的 XYZ。
pub fn bradford(src: [f64; 3], dst: [f64; 3]) -> Mat3d {
    let (s, d) = (mulv(&BRADFORD, src), mulv(&BRADFORD, dst));
    let scale = [[d[0] / s[0], 0.0, 0.0], [0.0, d[1] / s[1], 0.0], [0.0, 0.0, d[2] / s[2]]];
    mul(&inverse(&BRADFORD).expect("Bradford 可逆"), &mul(&scale, &BRADFORD))
}

/// "Sharp" 适应空间（Finlayson、Süsstrunk 2000 年由谱锐化得到的 XYZ → RGB 矩阵，公开发表的常数）。
pub const SHARP: Mat3d = [[1.2694, -0.0988, -0.1706], [-0.8364, 1.8006, 0.0357], [0.0297, -0.0315, 1.0018]];

/// 在 Sharp 空间里按通道缩放（von Kries 型，完全适应）：把白点为 `src` 的 XYZ 换成白点为 `dst` 的 XYZ。
/// 白点在这个空间里有不是正数（或不是有限数）的分量时返回 `None`：这时的"白"不是一个合理的光源。
pub fn sharp(src: [f64; 3], dst: [f64; 3]) -> Option<Mat3d> {
    let (s, d) = (mulv(&SHARP, src), mulv(&SHARP, dst));
    if s.iter().chain(d.iter()).any(|v| !v.is_finite() || *v <= 1e-6) {
        return None;
    }
    let scale = [[d[0] / s[0], 0.0, 0.0], [0.0, d[1] / s[1], 0.0], [0.0, 0.0, d[2] / s[2]]];
    Some(mul(&inverse(&SHARP).expect("Sharp 矩阵可逆"), &mul(&scale, &SHARP)))
}

/// 线性 RGB（`src` 空间）→ 线性 RGB（`dst` 空间），白点不同时做 Bradford 适应（相对色度）。
pub fn rgb_to_rgb(src: &Primaries, dst: &Primaries) -> Mat3d {
    let adapt = bradford(xy_to_xyz(src.white), xy_to_xyz(dst.white));
    let to_dst = inverse(&rgb_to_xyz(dst)).expect("基色不共线");
    mul(&to_dst, &mul(&adapt, &rgb_to_xyz(src)))
}

/// 工作空间的亮度系数（f64），用来核对 [`LUMA`]。
pub fn luma_d() -> [f64; 3] {
    rgb_to_xyz(&WORKING)[1]
}

pub fn luminance(rgb: [f32; 3]) -> f32 {
    LUMA[0] * rgb[0] + LUMA[1] * rgb[1] + LUMA[2] * rgb[2]
}

pub fn apply(m: &Mat3, v: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// sRGB 的编码曲线（线性 → 编码）。负数按直线段延伸。
pub fn srgb_encode(v: f32) -> f32 {
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// sRGB 的解码曲线（编码 → 线性）。
pub fn srgb_decode(e: f32) -> f32 {
    if e <= 0.040_45 { e / 12.92 } else { ((e + 0.055) / 1.055).powf(2.4) }
}

// ---------- 色温 ----------

/// 色调滑块每一单位在 CIE 1960 uv 上移动的距离的倒数（沿用 DNG SDK 的 3000）。
pub const TINT_SCALE: f64 = 3000.0;
/// D65 在本内核的色温坐标里的位置：6504 K、色调 0。已成像的图的"相对白平衡"以它为原点。
pub const REFERENCE_KELVIN: f64 = 6504.0;

/// 普朗克轨迹上的 CIE 1960 uv（Krystek 1985 的有理式近似；1000～15000 K 误差很小，更高时略偏）。
pub fn planck_uv(kelvin: f64) -> [f64; 2] {
    let t = kelvin;
    let u = (0.860_117_757 + 1.541_182_54e-4 * t + 1.286_412_12e-7 * t * t)
        / (1.0 + 8.424_202_35e-4 * t + 7.081_451_63e-7 * t * t);
    let v = (0.317_398_726 + 4.228_062_45e-5 * t + 4.204_816_91e-8 * t * t)
        / (1.0 - 2.897_418_16e-5 * t + 1.614_560_53e-7 * t * t);
    [u, v]
}

/// 色温 + 色调 → 光源的 xy。色调为正时光源偏绿（于是校正后的画面偏品红）。
pub fn illuminant_xy(kelvin: f64, tint: f64) -> [f64; 2] {
    let k = kelvin.clamp(1000.0, 100_000.0);
    let [u, v] = planck_uv(k);
    // 轨迹的法线方向，取指向 v 增大（偏绿）的一侧
    let [u2, v2] = planck_uv(k * 1.001);
    let (du, dv) = (u2 - u, v2 - v);
    let len = (du * du + dv * dv).sqrt().max(1e-12);
    let (mut nu, mut nv) = (-dv / len, du / len);
    if nv < 0.0 {
        (nu, nv) = (-nu, -nv);
    }
    let (u, v) = (u + nu * tint / TINT_SCALE, v + nv * tint / TINT_SCALE);
    let d = 2.0 * u - 8.0 * v + 4.0;
    [3.0 * u / d, 2.0 * v / d]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &Mat3d, b: &Mat3d, tol: f64) -> bool {
        a.iter().flatten().zip(b.iter().flatten()).all(|(x, y)| (x - y).abs() < tol)
    }

    #[test]
    fn 亮度系数与基色一致() {
        let d = luma_d();
        for i in 0..3 {
            assert!((d[i] - LUMA[i] as f64).abs() < 1e-6, "{d:?}");
        }
        assert!((d.iter().sum::<f64>() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn srgb_矩阵与标准值一致() {
        let m = rgb_to_xyz(&SRGB);
        // IEC 61966-2-1 的四位小数
        let want = [[0.4124, 0.3576, 0.1805], [0.2126, 0.7152, 0.0722], [0.0193, 0.1192, 0.9505]];
        assert!(close(&m, &want, 2e-4), "{m:?}");
    }

    #[test]
    fn 往返和白点() {
        let m = rgb_to_rgb(&SRGB, &REC2020);
        let back = rgb_to_rgb(&REC2020, &SRGB);
        assert!(close(&mul(&m, &back), &IDENTITY, 1e-9));
        // 白进白出
        let w = mulv(&m, [1.0, 1.0, 1.0]);
        assert!(w.iter().all(|v| (v - 1.0).abs() < 1e-9), "{w:?}");
        // D50 的 ProPhoto 白也映射成 D65 的白（相对色度）
        let w = mulv(&rgb_to_rgb(&PROPHOTO, &REC2020), [1.0, 1.0, 1.0]);
        assert!(w.iter().all(|v| (v - 1.0).abs() < 1e-9), "{w:?}");
    }

    #[test]
    fn 编码曲线往返() {
        for i in 0..=1000 {
            let v = i as f32 / 1000.0;
            assert!((srgb_decode(srgb_encode(v)) - v).abs() < 2e-6);
        }
        assert!((srgb_encode(1.0) - 1.0).abs() < 1e-6);
        // 1.055 × 0.18^(1/2.4) − 0.055 = 0.461381 → 117.652
        assert!((srgb_encode(0.18) * 255.0 - 117.652).abs() < 0.01);
    }

    #[test]
    fn 色温轨迹() {
        // 6504 K 在轨迹上的 xy 应接近 D65（D65 略偏离轨迹，Δuv 约 0.003）
        let [x, y] = illuminant_xy(6504.0, 0.0);
        assert!((x - 0.3135).abs() < 0.002 && (y - 0.3237).abs() < 0.002, "{x} {y}");
        // 2856 K（A 光源）
        let [x, y] = illuminant_xy(2856.0, 0.0);
        assert!((x - 0.4476).abs() < 0.001 && (y - 0.4074).abs() < 0.001, "{x} {y}");
        // 色调为正：v 增大（偏绿）
        let [u0, v0] = planck_uv(5000.0);
        let [x, y] = illuminant_xy(5000.0, 30.0);
        let d = -2.0 * x + 12.0 * y + 3.0;
        let (u, v) = (4.0 * x / d, 6.0 * y / d);
        assert!(v > v0, "{u0} {v0} -> {u} {v}");
    }

    #[test]
    fn sharp_适应把源白点换成目标白点() {
        let d65 = xy_to_xyz(D65);
        // 轨迹两端、加色调的光源都能适应过去，白进白出
        for (k, tint) in [(2000.0, 0.0), (2856.0, 0.0), (5000.0, 150.0), (50000.0, -150.0), (6504.0, 0.0)] {
            let src = xy_to_xyz(illuminant_xy(k, tint));
            let m = sharp(src, d65).unwrap_or_else(|| panic!("{k} K、色调 {tint}"));
            let w = mulv(&m, src);
            assert!(w.iter().zip(d65).all(|(a, b)| (a - b).abs() < 1e-9), "{k} {tint}：{w:?}");
        }
        assert!(close(&sharp(d65, d65).unwrap(), &IDENTITY, 1e-12));
        // 不合理的"白"：负值、零、非数
        assert!(sharp([-1.0, 1.0, 1.0], d65).is_none());
        assert!(sharp([0.0, 0.0, 0.0], d65).is_none());
        assert!(sharp([f64::NAN, 1.0, 1.0], d65).is_none());
        assert!(sharp(d65, [1.0, f64::INFINITY, 1.0]).is_none());
    }
}
