//! 色卡色差的测量方法（CORE-20261217-01 计划 3.1"色差怎么量"）。只在测试里用，不进产品。
//!
//! 输入是每个色块中间部分的平均值（工作空间：线性 Rec.2020，D65），以及解码器给出的
//! "白平衡后的相机 RGB → 工作空间"矩阵 M。步骤：
//! 1. 白平衡：相机白平衡不动；灰块白平衡先用 M⁻¹ 回到相机 RGB，按 6 个灰块的总和求每个通道的系数，
//!    乘上后再过 M（与产品改白平衡的做法一致：W = M · diag(k) · M⁻¹）。
//! 2. 工作空间 → XYZ（D65）→ Bradford 适应到标准色值的白点（ICC D50）。
//! 3. 曝光归一：整体乘一个系数，让灰块的 Y 与标准值的 Y 按最小二乘对齐。
//! 4. → Lab（标准色值的白点），与标准色值算 CIEDE2000。
//!
//! 色块编号一律按色卡的标准顺序（0 = dark skin … 18 = white 9.5 … 23 = black 2）。

use shimmer_core::color::{self, Mat3d};
use shimmer_core::compare::delta_e2000;

/// 色块数
pub const PATCHES: usize = 24;
/// 灰块（白到黑）在标准顺序里的位置
pub const GRAYS: [usize; 6] = [18, 19, 20, 21, 22, 23];

/// 一个色块：图上的四个角（像素坐标，x 向右、y 向下；像素 (i, j) 的中心在 (i + 0.5, j + 0.5)）
pub type Quad = [[f64; 2]; 4];

/// 色块中间部分的统计
#[derive(Clone, Copy, Debug, Default)]
pub struct PatchMean {
    /// 平均值（与图同一色彩空间，线性）
    pub mean: [f64; 3],
    /// 取了多少个像素
    pub pixels: usize,
    /// 过曝的像素占多少
    pub clipped_fraction: f64,
}

/// 过曝的像素占比超过这个值，整个色块不参与计算
pub const CLIPPED_LIMIT: f64 = 0.01;

impl PatchMean {
    pub fn clipped(&self) -> bool {
        self.clipped_fraction > CLIPPED_LIMIT
    }
}

/// 四边形里按 (u, v) ∈ [0, 1]² 双线性插值的点；角的顺序是绕一圈（0→1→2→3）
fn bilinear(q: &Quad, u: f64, v: f64) -> [f64; 2] {
    let p = |k: usize, c: usize| q[k][c];
    [0, 1]
        .map(|c| (1.0 - u) * (1.0 - v) * p(0, c) + u * (1.0 - v) * p(1, c) + u * v * p(2, c) + (1.0 - u) * v * p(3, c))
}

/// 四边各向内收 `shrink`（按边长的比例）后的四边形
pub fn inner(q: &Quad, shrink: f64) -> Quad {
    let (a, b) = (shrink, 1.0 - shrink);
    [bilinear(q, a, a), bilinear(q, b, a), bilinear(q, b, b), bilinear(q, a, b)]
}

/// 点是否在凸四边形里（不管绕向）
fn inside(q: &Quad, p: [f64; 2]) -> bool {
    let mut sign = 0.0f64;
    for k in 0..4 {
        let (a, b) = (q[k], q[(k + 1) % 4]);
        let cross = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    true
}

/// 取四边形里（中心落在里面的）所有像素的平均。`pixel(x, y)` 返回 (线性值, 是否过曝)。
/// 四边形有任何部分落在图外时返回 None。
pub fn patch_mean(
    q: &Quad,
    width: u32,
    height: u32,
    pixel: &dyn Fn(u32, u32) -> ([f64; 3], bool),
) -> Option<PatchMean> {
    let xs = q.map(|p| p[0]);
    let ys = q.map(|p| p[1]);
    let (x0, x1) =
        (xs.iter().cloned().fold(f64::INFINITY, f64::min), xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    let (y0, y1) =
        (ys.iter().cloned().fold(f64::INFINITY, f64::min), ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    if !(x0 >= 0.0 && y0 >= 0.0 && x1 <= width as f64 && y1 <= height as f64) {
        return None;
    }
    let mut sum = [0.0; 3];
    let (mut n, mut clipped) = (0usize, 0usize);
    for y in y0.floor() as u32..(y1.ceil() as u32).min(height) {
        for x in x0.floor() as u32..(x1.ceil() as u32).min(width) {
            if !inside(q, [x as f64 + 0.5, y as f64 + 0.5]) {
                continue;
            }
            let (v, c) = pixel(x, y);
            for i in 0..3 {
                sum[i] += v[i];
            }
            n += 1;
            clipped += usize::from(c);
        }
    }
    (n > 0).then(|| PatchMean {
        mean: sum.map(|s| s / n as f64),
        pixels: n,
        clipped_fraction: clipped as f64 / n as f64,
    })
}

/// 标准色值：24 块的 Lab，及其白点（XYZ，Y = 1）
#[derive(Clone, Debug)]
pub struct Reference {
    pub names: Vec<String>,
    pub lab: [[f64; 3]; PATCHES],
    pub white: [f64; 3],
}

impl Reference {
    /// 读"色块名, L, a, b"格式（24 行，标准顺序）
    pub fn parse(text: &str, white: [f64; 3]) -> Result<Self, String> {
        let mut names = Vec::new();
        let mut lab = [[0.0; 3]; PATCHES];
        let rows: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if rows.len() != PATCHES {
            return Err(format!("标准色值应有 {PATCHES} 行，实际 {} 行", rows.len()));
        }
        for (i, row) in rows.iter().enumerate() {
            let f: Vec<&str> = row.split(',').map(str::trim).collect();
            if f.len() != 4 {
                return Err(format!("标准色值第 {} 行格式不对", i + 1));
            }
            names.push(f[0].to_string());
            for c in 0..3 {
                lab[i][c] = f[c + 1].parse().map_err(|_| format!("标准色值第 {} 行不是数字", i + 1))?;
            }
        }
        Ok(Self { names, lab, white })
    }
}

pub fn xyz_to_lab(xyz: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    let e = (6.0f64 / 29.0).powi(3);
    let f = |t: f64| if t > e { t.cbrt() } else { t / (3.0 * (6.0f64 / 29.0).powi(2)) + 4.0 / 29.0 };
    let (fx, fy, fz) = (f(xyz[0] / white[0]), f(xyz[1] / white[1]), f(xyz[2] / white[2]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

pub fn lab_to_xyz(lab: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let (fx, fz) = (fy + lab[1] / 500.0, fy - lab[2] / 200.0);
    let d = 6.0f64 / 29.0;
    let g = |t: f64| if t > d { t.powi(3) } else { 3.0 * d * d * (t - 4.0 / 29.0) };
    [g(fx) * white[0], g(fy) * white[1], g(fz) * white[2]]
}

/// 工作空间（线性 Rec.2020，D65）→ 标准色值白点下的 XYZ
pub fn working_to_xyz(white: [f64; 3]) -> Mat3d {
    let adapt = color::bradford(color::xy_to_xyz(color::WORKING.white), white);
    color::mul(&adapt, &color::rgb_to_xyz(&color::WORKING))
}

/// 线性 sRGB（D65）→ 标准色值白点下的 XYZ（"显示之后"的参考数字用）
pub fn srgb_to_xyz(white: [f64; 3]) -> Mat3d {
    let adapt = color::bradford(color::xy_to_xyz(color::SRGB.white), white);
    color::mul(&adapt, &color::rgb_to_xyz(&color::SRGB))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wb {
    /// 相机白平衡（解码结果原样）
    Camera,
    /// 按色卡 6 个灰块校正
    Gray,
}

impl Wb {
    pub fn name(self) -> &'static str {
        match self {
            Wb::Camera => "camera_wb",
            Wb::Gray => "gray_wb",
        }
    }
}

/// 一种白平衡下的结果
#[derive(Clone, Debug)]
pub struct Scored {
    /// 每块的色差；过曝的为 None
    pub de: [Option<f64>; PATCHES],
    pub lab: [[f64; 3]; PATCHES],
    pub mean: f64,
    pub max: f64,
    /// 最大色差的色块
    pub worst: usize,
    /// 曝光归一乘的系数
    pub exposure: f64,
    /// 灰块白平衡在相机 RGB 上乘的系数（G = 1）；相机白平衡时为 1
    pub gray_mul: [f64; 3],
    /// 灰块（白到黑）的彩度 C*
    pub gray_chroma: [f64; 6],
}

/// 一张照片的色块平均值（工作空间）→ 某种白平衡下的色差。
/// `cam_to_working` 是白平衡后的相机 RGB → 工作空间；`clipped[i]` 为真的色块不参与任何计算。
pub fn score(
    means: &[[f64; 3]; PATCHES],
    clipped: &[bool; PATCHES],
    cam_to_working: &Mat3d,
    reference: &Reference,
    wb: Wb,
) -> Result<Scored, String> {
    let usable_grays: Vec<usize> = GRAYS.iter().copied().filter(|&i| !clipped[i]).collect();
    if usable_grays.len() < 3 {
        return Err(format!("没过曝的灰块只有 {} 块", usable_grays.len()));
    }
    let inv = color::inverse(cam_to_working).ok_or("颜色矩阵不可逆")?;
    let cam: Vec<[f64; 3]> = means.iter().map(|m| color::mulv(&inv, *m)).collect();
    let gray_mul = match wb {
        Wb::Camera => [1.0; 3],
        Wb::Gray => {
            let mut s = [0.0; 3];
            for &i in &usable_grays {
                for c in 0..3 {
                    s[c] += cam[i][c];
                }
            }
            if s.iter().any(|v| v.is_nan() || *v <= 0.0) {
                return Err("灰块的相机 RGB 不是正数".into());
            }
            [s[1] / s[0], 1.0, s[1] / s[2]]
        }
    };
    let to_xyz = working_to_xyz(reference.white);
    let xyz: Vec<[f64; 3]> = cam
        .iter()
        .map(|c| {
            let balanced = [c[0] * gray_mul[0], c[1] * gray_mul[1], c[2] * gray_mul[2]];
            color::mulv(&to_xyz, color::mulv(cam_to_working, balanced))
        })
        .collect();
    // 曝光：min Σ (s·Y − Y_ref)²
    let (mut num, mut den) = (0.0, 0.0);
    for &i in &usable_grays {
        let y_ref = lab_to_xyz(reference.lab[i], reference.white)[1];
        num += xyz[i][1] * y_ref;
        den += xyz[i][1] * xyz[i][1];
    }
    if den.is_nan() || den <= 0.0 {
        return Err("灰块全黑".into());
    }
    let exposure = num / den;
    let mut de = [None; PATCHES];
    let mut lab = [[0.0; 3]; PATCHES];
    for i in 0..PATCHES {
        lab[i] = xyz_to_lab(xyz[i].map(|v| v * exposure), reference.white);
        if !clipped[i] {
            de[i] = Some(delta_e2000(lab[i], reference.lab[i]));
        }
    }
    let measured: Vec<(usize, f64)> = de.iter().enumerate().filter_map(|(i, d)| d.map(|d| (i, d))).collect();
    let mean = measured.iter().map(|m| m.1).sum::<f64>() / measured.len() as f64;
    let (worst, max) = measured.iter().cloned().fold((0, f64::NEG_INFINITY), |a, b| if b.1 > a.1 { b } else { a });
    let gray_chroma = GRAYS.map(|i| (lab[i][1].powi(2) + lab[i][2].powi(2)).sqrt());
    Ok(Scored { de, lab, mean, max, worst, exposure, gray_mul, gray_chroma })
}

/// 坐标换算是否可信：
/// - 没过曝的灰块亮度从白到黑严格递减（过曝的灰块值被截断，不参与比较；它们本来也不出色差数字）；
/// - 灰块白平衡后，没过曝的灰块彩度都不超过 `max_chroma`。
pub fn grays_look_right(
    means: &[[f64; 3]; PATCHES],
    gray: &Scored,
    clipped: &[bool; PATCHES],
    max_chroma: f64,
) -> Result<(), String> {
    let y: Vec<f64> = GRAYS.iter().map(|&i| color::luma_d().iter().zip(means[i]).map(|(a, b)| a * b).sum()).collect();
    let usable: Vec<f64> = GRAYS.iter().zip(&y).filter(|(i, _)| !clipped[**i]).map(|(_, v)| *v).collect();
    if usable.windows(2).any(|w| w[1].is_nan() || w[1] >= w[0]) {
        return Err(format!("灰块亮度不是从白到黑递减：{y:.4?}"));
    }
    for (k, &i) in GRAYS.iter().enumerate() {
        if !clipped[i] && gray.gray_chroma[k] > max_chroma {
            return Err(format!("灰块 {} 不中性：C* = {:.2}", k + 1, gray.gray_chroma[k]));
        }
    }
    Ok(())
}
