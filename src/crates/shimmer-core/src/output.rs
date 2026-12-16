//! 输出段：基础观感曲线（只对 RAW）→ 转到显示器或输出文件的色彩空间。
//!
//! 输出转换只有两种形式，CPU 和 GPU 用同一张表：
//! - 矩阵 + 一维表：目标是"矩阵 + 曲线"型（sRGB、Display P3、Adobe RGB、ProPhoto、Rec.2020 和
//!   大多数显示器配置文件）。矩阵把工作空间换到目标的线性 RGB，一维表做编码；表按 √x 取下标，
//!   暗部更密。
//! - 矩阵 + 三维表：其他配置文件（查找表型）。先用一个近似矩阵把工作空间换到目标的近似线性 RGB 并截到 0～1，
//!   再查 33³ 的表（坐标按 √x 分布，三线性插值）；表的值由 Little CMS 2 算出。表只覆盖目标色域，
//!   格子的顶点都在色域内，插值不会跨过截断的边界。
//!
//! 超出目标色域或 0～1 的值先截断再编码（相对色度）。

use std::sync::OnceLock;

use anyhow::{Context, Result, bail, ensure};
use lcms2::{
    CIExyY, CIExyYTRIPLE, ColorSpaceSignature, Intent, PixelFormat, Profile, Tag, TagSignature, ToneCurve, Transform,
};

use crate::color::{self, Mat3, Primaries};

/// 一维表的长度
pub const CURVE_SIZE: usize = 4096;
/// 三维表每边的点数
pub const CUBE_SIZE: usize = 33;

/// 内置的输出色彩空间。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutputSpace {
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProPhoto,
    /// 线性 Rec.2020（工作空间本身，给 16 位中间文件和测试用）
    LinearRec2020,
}

impl OutputSpace {
    pub const ALL: [OutputSpace; 5] = [
        OutputSpace::Srgb,
        OutputSpace::DisplayP3,
        OutputSpace::AdobeRgb,
        OutputSpace::ProPhoto,
        OutputSpace::LinearRec2020,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::DisplayP3 => "Display P3",
            Self::AdobeRgb => "Adobe RGB (1998)",
            Self::ProPhoto => "ProPhoto RGB",
            Self::LinearRec2020 => "Linear Rec.2020",
        }
    }

    pub fn primaries(self) -> Primaries {
        match self {
            Self::Srgb => color::SRGB,
            Self::DisplayP3 => color::DISPLAY_P3,
            Self::AdobeRgb => color::ADOBE_RGB,
            Self::ProPhoto => color::PROPHOTO,
            Self::LinearRec2020 => color::REC2020,
        }
    }

    fn curve(self) -> ToneCurve {
        let srgb = || {
            ToneCurve::new_parametric(4, &[2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045]).expect("sRGB 曲线")
        };
        match self {
            Self::Srgb | Self::DisplayP3 => srgb(),
            Self::AdobeRgb => ToneCurve::new(563.0 / 256.0),
            Self::ProPhoto => ToneCurve::new(1.8),
            Self::LinearRec2020 => ToneCurve::new(1.0),
        }
    }

    /// 由 Little CMS 2 生成的 ICC 配置文件（导出时嵌进文件，测试时当作输入）。
    pub fn icc(self) -> Result<Vec<u8>> {
        let p = self.primaries();
        let xyy = |xy: [f64; 2]| CIExyY { x: xy[0], y: xy[1], Y: 1.0 };
        let triple = CIExyYTRIPLE { Red: xyy(p.red), Green: xyy(p.green), Blue: xyy(p.blue) };
        let c = self.curve();
        let mut profile = Profile::new_rgb(&xyy(p.white), &triple, &[&c, &c, &c]).context("建不出配置文件")?;
        profile.set_default_profile_id();
        let mut icc = profile.icc().context("配置文件写不出")?;
        // 描述写进 desc 标签；lcms 默认的描述不含名称，这里不改，靠调用方的文件名区分
        icc.shrink_to_fit();
        Ok(icc)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    MatrixShaper {
        matrix: Mat3,
        curves: [Vec<f32>; 3],
    },
    /// `matrix`：工作空间 → 目标的近似线性 RGB（白点归一）
    Cube {
        matrix: Mat3,
        data: Vec<[f32; 4]>,
    },
}

/// 工作空间 → 目标空间的编码值（0～1）。
#[derive(Clone, Debug, PartialEq)]
pub struct OutputTransform {
    pub name: String,
    kind: Kind,
}

/// 线性插值查一维表，下标按 √x
fn lookup(curve: &[f32], x: f32) -> f32 {
    let u = x.clamp(0.0, 1.0).sqrt() * (curve.len() - 1) as f32;
    let i = (u as usize).min(curve.len() - 2);
    let t = u - i as f32;
    curve[i] + (curve[i + 1] - curve[i]) * t
}

impl OutputTransform {
    /// 内置空间。矩阵和曲线取自导出时嵌入文件的配置文件（[`OutputSpace::icc`]）：ICC 里的基色按
    /// s15Fixed16 存，与按基色直接算的矩阵差约 1e-5，在纯幂函数曲线（Adobe RGB、ProPhoto）的暗部
    /// 会放大成 2/255。用同一份配置文件，"按这个配置文件读入 → 按同一空间写出"才没有多余的误差（V8）。
    /// 建不出配置文件时（不应发生）退回按公式算。结果按空间缓存。
    pub fn builtin(space: OutputSpace) -> Self {
        static CACHE: OnceLock<Vec<OutputTransform>> = OnceLock::new();
        let all = CACHE.get_or_init(|| OutputSpace::ALL.iter().map(|&s| Self::make_builtin(s)).collect());
        let i = OutputSpace::ALL.iter().position(|&s| s == space).expect("ALL 含全部空间");
        all[i].clone()
    }

    fn make_builtin(space: OutputSpace) -> Self {
        if let Ok(icc) = space.icc()
            && let Ok(profile) = Profile::new_icc(&icc)
            && let Some(t) = Self::matrix_shaper(&profile, space.name())
        {
            return t;
        }
        Self::formula(space)
    }

    /// 矩阵按基色算，曲线按公式算
    fn formula(space: OutputSpace) -> Self {
        let matrix = color::to_f32(&color::rgb_to_rgb(&color::WORKING, &space.primaries()));
        let c = space.curve().reversed();
        let curve: Vec<f32> = (0..CURVE_SIZE)
            .map(|i| {
                let u = i as f32 / (CURVE_SIZE - 1) as f32;
                c.eval(u * u).clamp(0.0, 1.0)
            })
            .collect();
        Self {
            name: space.name().into(),
            kind: Kind::MatrixShaper { matrix, curves: [curve.clone(), curve.clone(), curve] },
        }
    }

    /// 由 ICC 配置文件生成。只接受 RGB 配置文件。
    pub fn from_icc(icc: &[u8], name: &str) -> Result<Self> {
        let profile = Profile::new_icc(icc).context("ICC 配置文件读不出")?;
        ensure!(profile.color_space() == ColorSpaceSignature::RgbData, "只支持 RGB 配置文件");
        if profile.is_matrix_shaper()
            && let Some(t) = Self::matrix_shaper(&profile, name)
        {
            return Ok(t);
        }
        Self::cube(&profile, name)
    }

    fn matrix_shaper(profile: &Profile, name: &str) -> Option<Self> {
        let xyz = |sig| match profile.read_tag(sig) {
            Tag::CIEXYZ(v) => Some([v.X, v.Y, v.Z]),
            _ => None,
        };
        let cols = [
            xyz(TagSignature::RedColorantTag)?,
            xyz(TagSignature::GreenColorantTag)?,
            xyz(TagSignature::BlueColorantTag)?,
        ];
        // 列是 D50 下的 XYZ（ICC 规定已经做过色度适应）
        let to_xyz50: color::Mat3d = [0, 1, 2].map(|i| [cols[0][i], cols[1][i], cols[2][i]]);
        let from_xyz50 = color::inverse(&to_xyz50)?;
        let d65 = color::xy_to_xyz(color::D65);
        let adapt = color::bradford(d65, color::D50_XYZ);
        let m = color::mul(&from_xyz50, &color::mul(&adapt, &color::rgb_to_xyz(&color::WORKING)));
        if m.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
        let curve = |sig| -> Option<Vec<f32>> {
            let Tag::ToneCurve(c) = profile.read_tag(sig) else { return None };
            let inv = c.reversed();
            Some(
                (0..CURVE_SIZE)
                    .map(|i| {
                        let u = i as f32 / (CURVE_SIZE - 1) as f32;
                        let v = inv.eval(u * u);
                        if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
                    })
                    .collect(),
            )
        };
        let curves =
            [curve(TagSignature::RedTRCTag)?, curve(TagSignature::GreenTRCTag)?, curve(TagSignature::BlueTRCTag)?];
        Some(Self { name: name.into(), kind: Kind::MatrixShaper { matrix: color::to_f32(&m), curves } })
    }

    /// 目标配置文件的近似线性 RGB：把它的三个基色经 Little CMS 2 转成 XYZ（D50）当作矩阵的列，
    /// 再把工作空间的白归一到 (1, 1, 1)。算不出时用单位矩阵（表按工作空间取下标）。
    fn approximate_matrix(profile: &Profile) -> Mat3 {
        let fallback = color::to_f32(&color::IDENTITY);
        let xyz = Profile::new_xyz();
        let Ok(t) = Transform::<[f32; 3], [f32; 3]>::new(
            profile,
            PixelFormat::RGB_FLT,
            &xyz,
            PixelFormat::XYZ_FLT,
            Intent::RelativeColorimetric,
        ) else {
            return fallback;
        };
        let src = [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut dst = [[0.0f32; 3]; 3];
        t.transform_pixels(&src, &mut dst);
        let to_xyz50: color::Mat3d = [0, 1, 2].map(|i| [0, 1, 2].map(|j| f64::from(dst[j][i])));
        let Some(from_xyz50) = color::inverse(&to_xyz50) else { return fallback };
        let adapt = color::bradford(color::xy_to_xyz(color::D65), color::D50_XYZ);
        let mut m = color::mul(&from_xyz50, &color::mul(&adapt, &color::rgb_to_xyz(&color::WORKING)));
        for row in &mut m {
            let white: f64 = row.iter().sum();
            if !(white.is_finite() && white > 1e-6) {
                return fallback;
            }
            *row = row.map(|v| v / white);
        }
        if m.iter().flatten().any(|v| !v.is_finite()) || color::inverse(&m).is_none() {
            return fallback;
        }
        color::to_f32(&m)
    }

    fn cube(profile: &Profile, name: &str) -> Result<Self> {
        let working = working_profile()?;
        let t: Transform<[f32; 3], [f32; 3]> =
            Transform::new(&working, PixelFormat::RGB_FLT, profile, PixelFormat::RGB_FLT, Intent::Perceptual)
                .context("建不出色彩转换")?;
        let matrix = Self::approximate_matrix(profile);
        let back = color::to_f32(&color::inverse(&color::to_f64(&matrix)).context("近似矩阵不可逆")?);
        let n = CUBE_SIZE;
        let at = |i: usize| {
            let u = i as f32 / (n - 1) as f32;
            u * u
        };
        let mut src = Vec::with_capacity(n * n * n);
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    src.push(color::apply(&back, [at(r), at(g), at(b)]));
                }
            }
        }
        let mut dst = vec![[0.0f32; 3]; src.len()];
        t.transform_pixels(&src, &mut dst);
        let data = dst.iter().map(|c| {
            let f = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
            [f(c[0]), f(c[1]), f(c[2]), 0.0]
        });
        Ok(Self { name: name.into(), kind: Kind::Cube { matrix, data: data.collect() } })
    }

    /// 一个像素：工作空间的线性值 → 目标空间的编码值（0～1）
    pub fn encode(&self, rgb: [f32; 3]) -> [f32; 3] {
        match &self.kind {
            Kind::MatrixShaper { matrix, curves } => {
                let l = color::apply(matrix, rgb);
                [lookup(&curves[0], l[0]), lookup(&curves[1], l[1]), lookup(&curves[2], l[2])]
            }
            Kind::Cube { matrix, data } => cube_lookup(data, color::apply(matrix, rgb)),
        }
    }

    /// 给 GPU 的表：(形式 0 矩阵+曲线/1 矩阵+立方, 矩阵按行补零, 数据)。数据是矩阵形式时三条曲线首尾相接，
    /// 立方形式时是 RGBA 的点（r 最快）。
    pub fn tables(&self) -> (u32, [[f32; 4]; 3], Vec<f32>) {
        match &self.kind {
            Kind::MatrixShaper { matrix, curves } => {
                let m = matrix.map(|r| [r[0], r[1], r[2], 0.0]);
                (0, m, curves.concat())
            }
            Kind::Cube { matrix, data } => {
                (1, matrix.map(|r| [r[0], r[1], r[2], 0.0]), data.iter().flatten().copied().collect())
            }
        }
    }
}

fn cube_lookup(data: &[[f32; 4]], rgb: [f32; 3]) -> [f32; 3] {
    let n = CUBE_SIZE;
    let pos = rgb.map(|v| v.clamp(0.0, 1.0).sqrt() * (n - 1) as f32);
    let i = pos.map(|p| (p as usize).min(n - 2));
    let t = [pos[0] - i[0] as f32, pos[1] - i[1] as f32, pos[2] - i[2] as f32];
    let at = |dr: usize, dg: usize, db: usize| data[((i[2] + db) * n + i[1] + dg) * n + i[0] + dr];
    std::array::from_fn(|c| {
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let c00 = lerp(at(0, 0, 0)[c], at(1, 0, 0)[c], t[0]);
        let c10 = lerp(at(0, 1, 0)[c], at(1, 1, 0)[c], t[0]);
        let c01 = lerp(at(0, 0, 1)[c], at(1, 0, 1)[c], t[0]);
        let c11 = lerp(at(0, 1, 1)[c], at(1, 1, 1)[c], t[0]);
        lerp(lerp(c00, c10, t[1]), lerp(c01, c11, t[1]), t[2])
    })
}

/// 工作空间的 ICC 配置文件（线性 Rec.2020）
pub fn working_profile() -> Result<Profile> {
    let p = color::WORKING;
    let xyy = |xy: [f64; 2]| CIExyY { x: xy[0], y: xy[1], Y: 1.0 };
    let triple = CIExyYTRIPLE { Red: xyy(p.red), Green: xyy(p.green), Blue: xyy(p.blue) };
    let c = ToneCurve::new(1.0);
    match Profile::new_rgb(&xyy(p.white), &triple, &[&c, &c, &c]) {
        Ok(p) => Ok(p),
        Err(e) => bail!("建不出工作空间配置文件：{e}"),
    }
}

// ---------- 基础观感曲线 ----------

/// RAW 的基础观感：先整体提亮这么多档，再用肩部曲线把高光平滑地压到 1 以内。
/// 数值是初值，待用样张的相机内嵌预览校准（见 `CORE-图像内核.md`）；改动要提高渲染版本号并更新 RAW 金样。
pub const BASE_LOOK_EV: f32 = 0.5;
/// 肩部从这里开始（线性值）。之下是直线，之上按指数逼近 1，在这一点一阶导数连续。
pub const SHOULDER_START: f32 = 0.8;

pub fn shoulder(x: f32) -> f32 {
    let t = SHOULDER_START;
    if x <= t { x } else { 1.0 - (1.0 - t) * (-(x - t) / (1.0 - t)).exp() }
}

/// 基础观感，逐通道；与 `pipeline.wgsl` 的 `base_look` 对应
pub fn base_look(rgb: [f32; 3]) -> [f32; 3] {
    let gain = BASE_LOOK_EV.exp2();
    rgb.map(|v| shoulder(v.max(0.0) * gain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 内置_srgb_与公式一致() {
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let to_w = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
        let mut worst = 0.0f32;
        for i in 0..=255 {
            let e = i as f32 / 255.0;
            let lin = color::srgb_decode(e);
            let w = color::apply(&to_w, [lin, lin * 0.5, lin * 0.25]);
            let o = t.encode(w);
            let want = [e, color::srgb_encode(lin * 0.5), color::srgb_encode(lin * 0.25)];
            for c in 0..3 {
                worst = worst.max((o[c] - want[c]).abs());
            }
        }
        assert!(worst * 255.0 < 0.1, "最大误差 {} / 255", worst * 255.0);
    }

    #[test]
    fn 从_icc_读出的与内置一致() {
        for space in OutputSpace::ALL {
            let icc = space.icc().unwrap();
            let a = OutputTransform::from_icc(&icc, "x").unwrap();
            let b = OutputTransform::builtin(space);
            assert!(matches!(a.kind, Kind::MatrixShaper { .. }), "{space:?}");
            for p in [[0.0, 0.0, 0.0], [0.18, 0.18, 0.18], [0.5, 0.2, 0.05], [1.0, 1.0, 1.0], [0.02, 0.3, 0.6]] {
                let (x, y) = (a.encode(p), b.encode(p));
                for c in 0..3 {
                    assert!((x[c] - y[c]).abs() * 255.0 < 0.3, "{space:?} {p:?}: {x:?} {y:?}");
                }
            }
        }
    }

    #[test]
    fn 三维表与矩阵形式接近() {
        let icc = OutputSpace::Srgb.icc().unwrap();
        let profile = Profile::new_icc(&icc).unwrap();
        let cube = OutputTransform::cube(&profile, "cube").unwrap();
        let ms = OutputTransform::builtin(OutputSpace::Srgb);
        // 取 sRGB 色域内的点（色域外的点两种形式都先截断，截断方式不同，不在这里比）。
        // 表按工作空间取下标时，色域边上的点所在格子跨过截断边界，误差曾达 25/255；
        // 改为先换到目标的近似线性 RGB 再查表后，分内部和全部两档核对。
        let to_w = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
        let (mut inner_worst, mut inner_sum, mut inner_n) = (0.0f32, 0.0f32, 0);
        let (mut all_worst, mut all_sum, mut all_n) = (0.0f32, 0.0f32, 0);
        for i in 0..16 {
            for j in 0..16 {
                for k in 0..16 {
                    let e = [i, j, k].map(|v| v as f32 / 15.0);
                    let inner = [i, j, k].iter().all(|&v| (2..=15).contains(&v));
                    let p = color::apply(&to_w, e.map(color::srgb_decode));
                    let (a, b) = (cube.encode(p), ms.encode(p));
                    for c in 0..3 {
                        let d = (a[c] - b[c]).abs() * 255.0;
                        all_worst = all_worst.max(d);
                        all_sum += d;
                        all_n += 1;
                        if inner {
                            inner_worst = inner_worst.max(d);
                            inner_sum += d;
                            inner_n += 1;
                        }
                    }
                }
            }
        }
        let (inner_mean, all_mean) = (inner_sum / inner_n as f32, all_sum / all_n as f32);
        let msg = format!(
            "内部：最大 {inner_worst}/255、平均 {inner_mean}/255；全部：最大 {all_worst}/255、平均 {all_mean}/255"
        );
        eprintln!("{msg}");
        assert!(inner_worst < 0.5 && inner_mean < 0.1, "{msg}");
        assert!(all_worst < 1.0 && all_mean < 0.1, "{msg}");
    }

    #[test]
    fn 肩部曲线连续单调且不超过一() {
        let mut last = 0.0;
        for i in 0..=4000 {
            let x = i as f32 / 1000.0;
            let y = shoulder(x);
            assert!(y >= last && y < 1.0 + 1e-6);
            last = y;
        }
        let e = 1e-3;
        let t = SHOULDER_START;
        let slope = (shoulder(t + e) - shoulder(t)) / e;
        assert!((slope - 1.0).abs() < 0.01, "{slope}");
    }
}
