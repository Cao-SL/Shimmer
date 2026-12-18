//! 输出段：中性显示曲线（只对 RAW）→ 转到显示器或输出文件的色彩空间。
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

use std::sync::{Arc, OnceLock};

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

// ---------- RAW 的中性显示曲线 ----------
//
// 只对 RAW，在输出段（CORE-20261217-01，定义见 `CORE-图像内核.md` 第 3 节"RAW 的显示曲线"）：
// 1. 亮度 Y（工作空间的亮度系数）乘整体亮度的增益 g，套一条只管亮度的 S 形曲线 f，
//    三个通道按同一比例 f(gY) / Y 缩放：通道比例不变，色相和饱和度都不变。
// 2. 换到输出色彩空间的线性 RGB 后，若有通道接近或超过 1，保持亮度不变、向同亮度的灰平滑靠拢
//    （只降饱和度，色相不变），直到回到显示范围内。
// 改这里的任何数值都要提高渲染版本号并按受控流程更新 RAW 金样；GPU 版在 `pipeline.wgsl` 的 `neutral_look`。

/// 整体亮度（档）：曲线前乘 2^此值。按 V9 定：12 张样张上与相机内嵌预览的中间调亮度差的中位数接近 0
/// （只对齐亮度，相机测光的意图；不对齐反差和饱和度）。
pub const LOOK_EXPOSURE_EV: f32 = 1.2;
/// 中间调对比度：曲线在中灰处（输入 0.18 → 输出 0.18）的对数斜率 d ln f / d ln x。
/// 1.0 是不加反差；负责人看对比图后在 1.0～1.2 内定（计划目标第 5 条）。
pub const LOOK_CONTRAST: f32 = 1.1;
/// 暗部和高光的过渡：越大，高光越晚开始压缩、肩部越硬，暗部的对数斜率越接近中间调对比度。
pub const LOOK_TRANSITION: f32 = 1.5;
/// 中灰：曲线把这一点映射到它自己，对比度在这里量
pub const LOOK_MID_GREY: f32 = 0.18;
/// 向灰靠拢从多远开始：通道超出亮度的部分占到"亮度到 1 的余量"的这个比例时开始平滑压缩
pub const LOOK_GAMUT_KNEE: f32 = 0.8;

/// 中性显示曲线的参数（预先算好，CPU 和 GPU 用同一组 f32）。CPU 版按同一公式预先算成表
/// （[`NeutralLook::tone_table`]，逐像素算幂太慢），GPU 版直接算公式；两者的差由 V5 的测试量。
///
/// f(x) = x^a · (x^(a·d) + k)^(−1/d)（x ≤ 1），= (1 + k · x^(−a·d))^(−1/d)（x > 1，同一个式子换种写法，避免溢出）。
/// 对数斜率 d ln f / d ln x = a · (1 − f^d)：暗部趋于 a（> 1，暗部压向 0），高光趋于 0（平滑逼近 1）。
/// 由 f(m) = m（m 为中灰）和中灰处的斜率 = 对比度 c 解出 a = c / (1 − m^d)，k = m^(a·d) · (m^(−d) − 1)。
#[derive(Clone, Debug, PartialEq)]
pub struct NeutralLook {
    pub gain: f32,
    pub a: f32,
    pub ad: f32,
    pub k: f32,
    /// −1 / d
    pub neg_inv_d: f32,
    pub knee: f32,
    /// CPU 用的表：x 在 [TABLE_LO, TABLE_HI) 内按 f32 的位模式（近似 log2）等分，每档 2^TABLE_BITS 格
    table: Arc<[f32]>,
}

/// 表的范围：2^-24 到 2^12（之外的值直接算公式；这么暗和这么亮的像素很少）
const TABLE_LO: f32 = 1.0 / 16_777_216.0;
const TABLE_HI: f32 = 4096.0;
/// 每档（亮度翻一倍）的格数 = 2^TABLE_BITS；格内按 x 线性插值
const TABLE_BITS: u32 = 7;
const TABLE_SHIFT: u32 = 23 - TABLE_BITS;

/// x^y（x > 0），与 GPU 版一样用 exp2(y · log2 x)
fn pow_(x: f32, y: f32) -> f32 {
    (y * x.log2()).exp2()
}

impl Default for NeutralLook {
    fn default() -> Self {
        static DEFAULT: OnceLock<NeutralLook> = OnceLock::new();
        DEFAULT.get_or_init(|| NeutralLook::new(LOOK_EXPOSURE_EV, LOOK_CONTRAST, LOOK_TRANSITION)).clone()
    }
}

impl NeutralLook {
    /// 按整体亮度（档）、中间调对比度、过渡算参数；产品里只用 [`NeutralLook::default`]，其他取值给测试和对比图
    pub fn new(exposure_ev: f32, contrast: f32, transition: f32) -> Self {
        let (c, d, m) = (f64::from(contrast), f64::from(transition), f64::from(LOOK_MID_GREY));
        let a = c / (1.0 - m.powf(d));
        let k = m.powf(a * d) * (m.powf(-d) - 1.0);
        let mut look = Self {
            gain: exposure_ev.exp2(),
            a: a as f32,
            ad: (a * d) as f32,
            k: k as f32,
            neg_inv_d: (-1.0 / d) as f32,
            knee: LOOK_GAMUT_KNEE,
            table: Arc::from([]),
        };
        let n = ((TABLE_HI.to_bits() - TABLE_LO.to_bits()) >> TABLE_SHIFT) as usize;
        look.table = (0..=n)
            .map(|i| {
                let x = f32::from_bits(TABLE_LO.to_bits() + ((i as u32) << TABLE_SHIFT));
                look.tone_f64(f64::from(x)) as f32
            })
            .collect();
        look
    }

    /// 同一公式按 f64 算（参数是同一组 f32），只用来建表和表外的值
    fn tone_f64(&self, x: f64) -> f64 {
        let (a, ad, k, nd) = (f64::from(self.a), f64::from(self.ad), f64::from(self.k), f64::from(self.neg_inv_d));
        if x <= 1.0 { x.powf(a) * (x.powf(ad) + k).powf(nd) } else { (1.0 + k * x.powf(-ad)).powf(nd) }
    }

    /// 亮度曲线 f 的 CPU 版：范围内查表、格内线性插值，范围外按 f64 算公式（与建表同一精度，接缝两侧单调）。
    /// 逐像素算幂太慢（计划 V10），表按单调的公式算、格内线性插值，所以仍单调
    #[inline(always)]
    pub fn tone_table(&self, x: f32) -> f32 {
        if !(TABLE_LO..TABLE_HI).contains(&x) {
            return self.tone_outside(x);
        }
        let u = x.to_bits() - TABLE_LO.to_bits();
        let i = (u >> TABLE_SHIFT) as usize;
        let frac = (u & ((1 << TABLE_SHIFT) - 1)) as f32 / (1u32 << TABLE_SHIFT) as f32;
        let (lo, hi) = (self.table[i], self.table[i + 1]);
        lo + (hi - lo) * frac
    }

    /// 表外（很暗、很亮、0、负值、非数）：少见，单独成函数，不拖慢逐像素的主循环
    #[cold]
    #[inline(never)]
    fn tone_outside(&self, x: f32) -> f32 {
        if x.is_nan() || x <= 0.0 { 0.0 } else { self.tone_f64(f64::from(x)) as f32 }
    }

    /// 亮度曲线 f 的公式（不含整体亮度的增益），与 GPU 版逐句对应：0 → 0，单调增，小于 1
    pub fn tone(&self, x: f32) -> f32 {
        if x.is_nan() || x <= 0.0 {
            return 0.0;
        }
        if x <= 1.0 {
            pow_(x, self.a) * pow_(pow_(x, self.ad) + self.k, self.neg_inv_d)
        } else {
            pow_(1.0 + self.k * pow_(x, -self.ad), self.neg_inv_d)
        }
    }

    /// 向灰靠拢的压缩：e 是通道超出亮度的部分 / 余量，返回压缩后的值（< 1，不超出显示范围）。
    /// knee 以下不变；以上为 knee + (1 − knee) · u / (1 + u)，u = (e − knee) / (1 − knee)：单调、逼近 1，
    /// 在 knee 处一阶导数连续（两侧都是 1）。用有理式不用指数，是因为逐像素算指数太慢（计划 V10）。
    pub fn soften(&self, e: f32) -> f32 {
        let t = self.knee;
        if e <= t { e } else { t + (1.0 - t) * (1.0 - 1.0 / (1.0 + (e - t) / (1.0 - t))) }
    }

    /// 一个像素。`rgb` 是工作空间的线性值，`target` 是它在输出空间的线性 RGB（白为 1,1,1）；
    /// 返回加了曲线的输出空间线性 RGB（负值，即目标色域外的颜色，留给编码时截断）。
    #[inline(always)]
    pub fn apply(&self, rgb: [f32; 3], target: [f32; 3]) -> [f32; 3] {
        let y = color::luminance(rgb);
        if y.is_nan() || y <= 0.0 {
            return [0.0; 3];
        }
        let f = self.tone_table(y * self.gain);
        let s = f / y;
        let mut t = target.map(|v| v * s);
        let m = t[0].max(t[1]).max(t[2]);
        // e = (m − f) / 余量 > knee 时才压；先用乘法判断，绝大多数像素不用做除法
        let room = (1.0 - f).max(1e-6);
        let d = m - f;
        if d > self.knee * room {
            let r = self.toward_grey_ratio(d, room);
            t = t.map(|v| f + (v - f) * r);
        }
        t
    }

    /// 向灰靠拢时通道偏离亮度部分的缩放比 soften(e) / e，其中 e = d / room（d = 最高通道 − 亮度，room = 1 − 亮度）。
    /// 把 soften 的有理式代进去化简，只做一次除法（GPU 版同式）：
    /// r = room · (d − K² · room) / (d · ((1 − 2K) · room + d))，K = knee；只在 e > knee 时用
    #[inline(always)]
    pub fn toward_grey_ratio(&self, d: f32, room: f32) -> f32 {
        let k = self.knee;
        room * (d - k * k * room) / (d * ((1.0 - 2.0 * k) * room + d))
    }
}

/// 进曲线之前：非数当 0，绝对值限制在 1e30 以内（GPU 版同样截断）
#[inline(always)]
fn sanitize(rgb: [f32; 3]) -> [f32; 3] {
    // 常见情况一次比较就够（非数比较为假，会走下面）；用 & 不用 &&，免得多出分支
    if (rgb[0].abs() <= 1e30) & (rgb[1].abs() <= 1e30) & (rgb[2].abs() <= 1e30) {
        return rgb;
    }
    rgb.map(|v| if v.is_nan() { 0.0 } else { v.clamp(-1e30, 1e30) })
}

impl OutputTransform {
    /// 一个像素：工作空间的线性值 → 目标空间的编码值（0～1）；`look` 给出时（RAW）加中性显示曲线
    pub fn encode_look(&self, rgb: [f32; 3], look: Option<&NeutralLook>) -> [f32; 3] {
        let Some(look) = look else { return self.encode(rgb) };
        let rgb = sanitize(rgb);
        match &self.kind {
            Kind::MatrixShaper { matrix, curves } => {
                let l = look.apply(rgb, color::apply(matrix, rgb));
                [lookup(&curves[0], l[0]), lookup(&curves[1], l[1]), lookup(&curves[2], l[2])]
            }
            Kind::Cube { matrix, data } => cube_lookup(data, look.apply(rgb, color::apply(matrix, rgb))),
        }
    }

    /// 一段像素（RGBA，透明度截到 0～1 后带过去），结果与逐个调 [`Self::encode_look`] 相同；
    /// 加不加曲线、输出是哪种形式在循环外判断一次（逐像素判断拖慢出图，计划 V10）
    pub fn encode_row(&self, src: &[[f32; 4]], dst: &mut [[f32; 4]], look: Option<&NeutralLook>) {
        match (&self.kind, look) {
            (Kind::MatrixShaper { matrix, curves }, Some(look)) => {
                for (o, p) in dst.iter_mut().zip(src) {
                    let rgb = sanitize([p[0], p[1], p[2]]);
                    let l = look.apply(rgb, color::apply(matrix, rgb));
                    *o = [
                        lookup(&curves[0], l[0]),
                        lookup(&curves[1], l[1]),
                        lookup(&curves[2], l[2]),
                        p[3].clamp(0.0, 1.0),
                    ];
                }
            }
            _ => {
                for (o, p) in dst.iter_mut().zip(src) {
                    let e = self.encode_look([p[0], p[1], p[2]], look);
                    *o = [e[0], e[1], e[2], p[3].clamp(0.0, 1.0)];
                }
            }
        }
    }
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

    /// V4 的测试颜色：12 种色相（HSV 饱和度 0.8，线性 sRGB，色度在 sRGB 色域内），
    /// 亮度从中灰（0.18）暗 8 档到亮 4 档，每档一个。返回（线性 sRGB，档）。
    fn vivid_colors() -> Vec<([f64; 3], i32)> {
        let mut out = Vec::new();
        for h in 0..12 {
            let h6 = h as f64 * 30.0 / 60.0;
            let (s, x) = (0.8, 1.0 - (h6 % 2.0 - 1.0).abs());
            let c = match h6 as u32 {
                0 => [1.0, x, 0.0],
                1 => [x, 1.0, 0.0],
                2 => [0.0, 1.0, x],
                3 => [0.0, x, 1.0],
                4 => [x, 0.0, 1.0],
                _ => [1.0, 0.0, x],
            };
            let c = c.map(|v| 1.0 - s + s * v);
            let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            for ev in -8..=4 {
                let k = 0.18 * 2f64.powi(ev) / y;
                out.push((c.map(|v| v * k), ev));
            }
        }
        out
    }

    /// 线性 sRGB 的色相角（u′v′ 色度图上绕 D65 白点的角度，度）和饱和度（(最大 − 最小) / 最大）
    fn hue_sat(lin: [f64; 3]) -> (f64, f64) {
        let m = color::rgb_to_xyz(&color::SRGB);
        let uv = |c: [f64; 3]| {
            let [x, y, z] = color::mulv(&m, c);
            let d = x + 15.0 * y + 3.0 * z;
            [4.0 * x / d, 9.0 * y / d]
        };
        let (p, w) = (uv(lin), uv([1.0, 1.0, 1.0]));
        let hue = (p[1] - w[1]).atan2(p[0] - w[0]).to_degrees();
        let max = lin.iter().copied().fold(f64::MIN, f64::max);
        let min = lin.iter().copied().fold(f64::MAX, f64::min);
        (hue, if max > 0.0 { (max - min) / max } else { 0.0 })
    }

    fn hue_diff(a: f64, b: f64) -> f64 {
        let d = (a - b).rem_euclid(360.0);
        if d > 180.0 { 360.0 - d } else { d }
    }

    /// 渲染版本 2 的显示曲线（整体提亮 1.1 档、逐通道压高光），只用来和新曲线对比色相偏移（计划 2.2 第 2 条）
    fn version2_look(rgb: [f32; 3]) -> [f32; 3] {
        let shoulder = |x: f32| if x <= 0.8 { x } else { 1.0 - 0.2 * (-(x - 0.8) / 0.2).exp() };
        rgb.map(|v| shoulder(v.max(0.0) * 1.1f32.exp2()))
    }

    /// 测试颜色经过曲线、输出到 sRGB 后的（色相变化, 输出饱和度 − 输入饱和度, 输出饱和度, 档）
    fn through_srgb(encode: impl Fn([f32; 3]) -> [f32; 3]) -> Vec<(f64, f64, f64, i32)> {
        let to_w = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
        vivid_colors()
            .into_iter()
            .map(|(c, ev)| {
                let o = encode(color::apply(&to_w, c.map(|v| v as f32))).map(|e| f64::from(color::srgb_decode(e)));
                let ((h0, s0), (h1, s1)) = (hue_sat(c), hue_sat(o));
                (hue_diff(h0, h1), s1 - s0, s1, ev)
            })
            .collect()
    }

    fn pick(v: &[f64], p: f64) -> f64 {
        v[((v.len() - 1) as f64 * p).round() as usize]
    }

    /// 计划 2.2 第 2 条：改动前（渲染版本 2）逐通道压高光对鲜艳颜色的色相改变。只量，不设门槛。
    /// 压成了白（饱和度 < 0.01）的颜色色相没有意义，单独计数。
    #[test]
    fn 版本2_逐通道压高光的色相偏移() {
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let rows = through_srgb(|w| t.encode(version2_look(w)));
        let white = rows.iter().filter(|r| r.2 < 0.01).count();
        let mut all: Vec<f64> = rows.iter().filter(|r| r.2 >= 0.01).map(|r| r.0).collect();
        all.sort_by(f64::total_cmp);
        eprintln!(
            "版本 2 色相偏移（度，{} 个颜色，另有 {white} 个压成了白）：最大 {:.2}，中位数 {:.2}，90% 分位 {:.2}",
            all.len(),
            pick(&all, 1.0),
            pick(&all, 0.5),
            pick(&all, 0.9)
        );
        for ev in -8..=4 {
            let mut v: Vec<f64> = rows.iter().filter(|r| r.3 == ev && r.2 >= 0.01).map(|r| r.0).collect();
            if v.is_empty() {
                continue;
            }
            v.sort_by(f64::total_cmp);
            eprintln!("  {ev:+} 档：最大 {:.2}，中位数 {:.2}（{} 个）", pick(&v, 1.0), pick(&v, 0.5), v.len());
        }
    }

    /// V4：色相不变——12 种色相、暗 8 档到亮 4 档，经过曲线、输出到 sRGB 后色相角变化不超过 1 度
    #[test]
    fn 中性曲线_色相不变() {
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let look = NeutralLook::default();
        let rows = through_srgb(|w| t.encode_look(w, Some(&look)));
        let worst = rows.iter().map(|r| r.0).fold(0.0, f64::max);
        let mut all: Vec<f64> = rows.iter().map(|r| r.0).collect();
        all.sort_by(f64::total_cmp);
        let near_white = rows.iter().filter(|r| r.2 < 0.01).count();
        eprintln!(
            "新曲线色相变化（度，{} 个颜色，其中输出饱和度 < 0.01 的 {near_white} 个）：最大 {worst:.4}，中位数 {:.4}",
            rows.len(),
            pick(&all, 0.5)
        );
        assert!(worst <= 1.0, "色相变化最大 {worst} 度");
    }

    /// V4：不加饱和度——同一组颜色，输出的饱和度不高于输入（允许 0.01）
    #[test]
    fn 中性曲线_不加饱和度() {
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let look = NeutralLook::default();
        let rows = through_srgb(|w| t.encode_look(w, Some(&look)));
        let up = rows.iter().map(|r| r.1).fold(f64::MIN, f64::max);
        let down = rows.iter().map(|r| r.1).fold(f64::MAX, f64::min);
        eprintln!("新曲线饱和度变化：最多增加 {up:.5}，最多减少 {:.4}", -down);
        assert!(up <= 0.01, "饱和度增加了 {up}");
    }

    /// 曲线在 x 处的对数斜率（中心差分）
    fn log_slope(look: &NeutralLook, x: f64) -> f64 {
        let h: f64 = 1e-3;
        let f = |v: f64| f64::from(look.tone(v as f32)).ln();
        (f(x * h.exp()) - f(x * (-h).exp())) / (2.0 * h)
    }

    /// V4：中间调对比度在 1.0～1.2；中灰映射到中灰
    #[test]
    fn 中性曲线_中间调对比度() {
        for c in [LOOK_CONTRAST, 1.0, 1.2] {
            let look = NeutralLook::new(0.0, c, LOOK_TRANSITION);
            let m = f64::from(LOOK_MID_GREY);
            let s = log_slope(&look, m);
            let at = f64::from(look.tone(LOOK_MID_GREY));
            eprintln!("对比度 {c}：中灰处对数斜率 {s:.4}，f(0.18) = {at:.5}，暗部斜率 a = {}", look.a);
            assert!((s - f64::from(c)).abs() < 0.005, "{c}: {s}");
            assert!((at - m).abs() < 1e-4, "{at}");
        }
        assert!((1.0..=1.2).contains(&LOOK_CONTRAST));
    }

    /// V4：0 → 0，不超过 1，单调，没有折角（对数斜率在全范围连续，两段公式的接缝 x = 1 和向灰靠拢的起点也连续）
    #[test]
    fn 中性曲线_端点单调无折角() {
        let look = NeutralLook::default();
        assert_eq!(look.tone(0.0), 0.0);
        // 对数坐标上 1e-8 到 1e8 每步 0.001
        let (mut last, mut jump, mut where_) = (0.0f32, 0.0f64, 0.0);
        let mut prev_slope: Option<f64> = None;
        let n = (16.0 * std::f64::consts::LN_10 / 1e-3) as i64;
        for i in 0..=n {
            let x = (1e-8f64.ln() + i as f64 * 1e-3).exp();
            let y = look.tone(x as f32);
            // 高光端每步的变化小于 f32 的精度，允许一个最小单位（约 1e-7）的舍入抖动
            assert!(y >= last - 1.2e-7, "不单调：x = {x}");
            // f32 下 x 超过约 1 万时 1 − f 小于精度，取整为 1
            assert!(y < 1.0 || x > 1e3, "x = {x} 时到了 1");
            assert!(y <= 1.0);
            last = y;
            if (1e-6..1e3).contains(&x) {
                let s = log_slope(&look, x);
                if let Some(p) = prev_slope
                    && (s - p).abs() > jump
                {
                    (jump, where_) = ((s - p).abs(), x);
                }
                prev_slope = Some(s);
            }
        }
        // 每步 0.001 的对数间隔里，斜率的变化不超过 0.002（曲线光滑时约为斜率的导数 × 0.001）
        eprintln!("相邻两步对数斜率的最大变化 {jump:.6}（x = {where_:.3e}）");
        assert!(jump < 0.002, "{jump} at {where_}");
        // 两段公式的接缝
        let (l, r) = (f64::from(look.tone(1.0 - 1e-4)), f64::from(look.tone(1.0 + 1e-4)));
        assert!((r - l) / 2e-4 > 0.0 && (r - l).abs() < 1e-4);
        // 向灰靠拢：起点两侧斜率都是 1，压缩后不超过 1
        let k = look.knee;
        let e = 1e-3;
        let slope = (look.soften(k + e) - look.soften(k)) / e;
        assert!((slope - 1.0).abs() < 0.01, "{slope}");
        assert!(look.soften(1e6) <= 1.0 && look.soften(2.0) < 1.0);
    }

    /// CPU 用的表与公式一致，且单调（表的范围内外、接缝两侧都看）
    #[test]
    fn 中性曲线_cpu_表与公式一致() {
        let look = NeutralLook::default();
        let (mut worst, mut at, mut last) = (0.0f64, 0.0f64, 0.0f32);
        let n = (20.0 * std::f64::consts::LN_10 / 1e-4) as i64;
        for i in 0..=n {
            let x = (1e-10f64.ln() + i as f64 * 1e-4).exp() as f32;
            let (t, f) = (look.tone_table(x), look.tone_f64(f64::from(x)));
            assert!(t >= last, "表不单调：x = {x}");
            last = t;
            let r = (f64::from(t) - f).abs() / f.max(1e-30);
            if r > worst {
                (worst, at) = (r, f64::from(x));
            }
        }
        eprintln!("表与公式（f64）的最大相对差 {worst:.2e}（x = {at:.3e}）；表 {} 格", look.table.len());
        assert!(worst < 1e-5, "{worst} at {at}");
        // 表的两端与公式接上
        for x in [TABLE_LO, TABLE_HI] {
            let (below, above) = (look.tone_table(x * (1.0 - 1e-6)), look.tone_table(x));
            assert!(above >= below && (above - below) <= 1e-6 * above.max(1e-30) + 1e-7, "{x}: {below} {above}");
        }
    }

    /// V4：灰色进去还是灰色
    #[test]
    fn 整行编码与逐像素一致() {
        let look = NeutralLook::default();
        let to_w = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
        let mut src: Vec<[f32; 4]> = vivid_colors()
            .iter()
            .map(|(c, _)| {
                let w = color::apply(&to_w, c.map(|v| v as f32));
                [w[0], w[1], w[2], 0.7]
            })
            .collect();
        let edge = [0.0, 1e-30, -0.5, 1e35, -1e35, f32::NAN, f32::INFINITY, 2.0];
        for (i, v) in edge.iter().enumerate() {
            src.push([*v, 0.3, edge[(i + 3) % edge.len()], 1.5]);
        }
        for space in OutputSpace::ALL {
            let t = OutputTransform::builtin(space);
            for l in [None, Some(&look)] {
                let mut row = vec![[0.0f32; 4]; src.len()];
                t.encode_row(&src, &mut row, l);
                for (p, o) in src.iter().zip(&row) {
                    let e = t.encode_look([p[0], p[1], p[2]], l);
                    let want = [e[0], e[1], e[2], p[3].clamp(0.0, 1.0)];
                    assert_eq!(o.map(f32::to_bits), want.map(f32::to_bits), "{space:?} {p:?}");
                }
            }
        }
    }

    #[test]
    fn 向灰靠拢_合并式与定义一致() {
        // apply 里只做一次除法的合并式，要与 soften(e) / e 一致；在 knee 处与不压时衔接（比为 1）
        let look = NeutralLook::default();
        let mut worst = 0.0f32;
        for room in [1e-6f32, 0.01, 0.2, 0.5, 0.9, 1.0] {
            for i in 0..=4000 {
                let e = look.knee * (1.0 + i as f32 * 0.01).powf(1.5);
                let d = e * room;
                let want = look.soften(e) / e;
                let got = look.toward_grey_ratio(d, room);
                worst = worst.max((got - want).abs() / want);
            }
        }
        eprintln!("合并式与定义的最大相对差 {worst:.2e}");
        assert!(worst < 1e-5, "{worst}");
        let at_knee = look.toward_grey_ratio(look.knee * 0.3, 0.3);
        assert!((at_knee - 1.0).abs() < 1e-6, "{at_knee}");
    }

    #[test]
    fn 中性曲线_灰进灰出() {
        let look = NeutralLook::default();
        for space in OutputSpace::ALL {
            let t = OutputTransform::builtin(space);
            let mut last = -1.0f32;
            for v in [1e-6f32, 1e-3, 0.01, 0.05, 0.18, 0.5, 1.0, 4.0, 100.0, 1e6] {
                let o = t.encode_look([v; 3], Some(&look));
                assert!((o[0] - o[1]).abs() < 1e-4 && (o[1] - o[2]).abs() < 1e-4, "{space:?} {v}: {o:?}");
                assert!(o[1] >= last, "{space:?} {v}");
                last = o[1];
            }
        }
        // 曲线本身：三个通道相等的输入，输出逐位相等
        let o = look.apply([0.3; 3], [0.3; 3]);
        assert!(o[0] == o[1] && o[1] == o[2]);
    }

    /// V4 的边界：0、极小值、远超 1、负值、非数
    #[test]
    fn 中性曲线_边界() {
        let look = NeutralLook::default();
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let enc = |rgb: [f32; 3]| t.encode_look(rgb, Some(&look));
        assert_eq!(enc([0.0; 3]), [0.0; 3]);
        assert_eq!(enc([-1.0; 3]), [0.0; 3]);
        assert_eq!(enc([f32::NAN; 3]), [0.0; 3]);
        assert_eq!(enc([f32::NEG_INFINITY; 3]), [0.0; 3]);
        for tiny in [1e-30f32, 1e-38, 1e-45] {
            let o = enc([tiny; 3]);
            assert!(o.iter().all(|v| v.is_finite() && *v >= 0.0 && *v < 1e-3), "{tiny}: {o:?}");
        }
        for big in [1e3f32, 1e6, 1e30, f32::MAX, f32::INFINITY] {
            let o = enc([big; 3]);
            assert!(o.iter().all(|v| v.is_finite() && *v > 0.99 && *v <= 1.0), "{big}: {o:?}");
            let o = enc([big, 0.0, 0.0]);
            assert!(o.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)), "{big}: {o:?}");
        }
        // 非数混在正常值里、负的通道：结果仍是 0～1 的有限值
        for rgb in [[f32::NAN, 0.5, 0.2], [-0.2, 0.5, 0.3], [0.5, -10.0, 0.5], [f32::INFINITY, 0.1, 0.1]] {
            let o = enc(rgb);
            assert!(o.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)), "{rgb:?}: {o:?}");
        }
        // 曲线本身：非数、负值、0 都是 0
        for x in [f32::NAN, -1.0, 0.0, f32::NEG_INFINITY] {
            assert_eq!(look.tone(x), 0.0);
        }
        assert_eq!(look.tone(f32::INFINITY), 1.0);
    }

    /// 不加曲线时（非 RAW）与原来的编码逐位相同
    #[test]
    fn 不加曲线时编码不变() {
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        for p in [[0.0, 0.0, 0.0], [0.18, 0.3, 0.05], [1.5, -0.1, 0.7]] {
            assert_eq!(t.encode_look(p, None), t.encode(p));
        }
    }
}
