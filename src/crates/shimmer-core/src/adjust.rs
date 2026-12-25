//! 调整图层：影调、白平衡、色彩，以及第二批工具（算法在 [`crate::tools`]）的编译和先后顺序。
//! 参数 → 编译好的系数（[`LayerUniform`]、[`Tools`]）→ 逐像素纯函数。
//!
//! 参数的名称、单位、范围按 `CORE-20261216-02` 3.1 的表；契约（N05）的类型到位后，
//! 这里的参数结构换成契约类型，算法不变。每个函数在 `pipeline.wgsl` 里有逐项对应的版本，
//! 改了一边必须改另一边，并提高 [`crate::RENDER_VERSION`]。
//!
//! 一个调整图层内部的固定顺序（与登记表的 `order` 一致，测试 `顺序与登记表一致`、`相邻两步的先后`）：
//! 白平衡 → 原色校准 → 影调 → 曲线 → 色彩 → HSL → 黑白 → 颜色分级 → 颗粒。

use bytemuck::{Pod, Zeroable};

use crate::color::{self, LUMA, Mat3, Mat3d};
use crate::source::{RawColor, SourceColor};
use crate::tools::{
    self, BlackWhite, Calibration, Curves, FLAG_CURVE, FLAG_TINT, Grading, Grain, Hsl, ToolParams, Tools,
};

/// 影调。曝光单位是档（EV），其余 −100～+100，0 为不变。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tone {
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
}

/// 白平衡。`temperature` 的含义取决于所在位置（见 [`WbMode`]）；`tint` −150～+150，正值偏品红。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WhiteBalance {
    pub temperature: f32,
    pub tint: f32,
}

/// 色彩。−100～+100，0 为不变；−100 的饱和度为黑白。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ColorAdjust {
    pub saturation: f32,
    pub vibrance: f32,
}

/// 一个调整图层里的调整。没有的项不处理。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adjustments {
    pub tone: Option<Tone>,
    pub white_balance: Option<WhiteBalance>,
    pub color: Option<ColorAdjust>,
    pub calibration: Option<Calibration>,
    pub curves: Option<Curves>,
    pub hsl: Option<Hsl>,
    pub black_white: Option<BlackWhite>,
    pub grading: Option<Grading>,
    pub grain: Option<Grain>,
}

/// 参数范围（含两端），超出范围的值先截到范围内再用。
pub mod range {
    /// 契约的硬范围（建议范围是 −5～+5）
    pub const EXPOSURE: (f32, f32) = (-10.0, 10.0);
    pub const SLIDER: (f32, f32) = (-100.0, 100.0);
    pub const KELVIN: (f32, f32) = (2000.0, 50000.0);
    pub const TINT: (f32, f32) = (-150.0, 150.0);
}

/// 白平衡的色温怎么理解。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WbMode {
    /// RAW 的基础调整：绝对色温（K）和色调，按相机矩阵换算
    Absolute,
    /// 已成像的图，或 RAW 上的其他图层：−100～+100 的相对值，0 为不变
    Relative,
}

/// 相对色温每一单位移动多少 mired（从 D65 的 153.75 mired 出发；正值更暖）。
pub const MIRED_PER_UNIT: f64 = 1.0;

fn clampf(v: f32, (lo, hi): (f32, f32)) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { 0.0 }
}

/// 色温（K）+ 色调 → 能把这种光源的白变成中性的相机白平衡系数（R、G、B，G=1）。
pub fn raw_multipliers(xyz_to_cam: &Mat3d, kelvin: f64, tint: f64) -> Option<[f64; 3]> {
    let xyz = color::xy_to_xyz(color::illuminant_xy(kelvin, tint));
    let cam = color::mulv(xyz_to_cam, xyz);
    if cam.iter().any(|&c| !c.is_finite() || c <= 1e-9) {
        return None;
    }
    Some([cam[1] / cam[0], 1.0, cam[1] / cam[2]])
}

/// 估计 RAW 的拍摄白平衡对应的色温和色调：在色温、色调网格上找系数最接近的点，再细化。
/// 没有相机矩阵时返回 D65（6504 K，0）。
pub fn as_shot_kelvin(raw: &RawColor) -> (f32, f32) {
    let Some(m) = raw.xyz_to_cam.filter(|_| !raw.monochrome) else {
        return (color::REFERENCE_KELVIN as f32, 0.0);
    };
    let m = color::to_f64(&m);
    let a = raw.as_shot_mul.map(f64::from);
    let target = [(a[0] / a[1]).ln(), (a[2] / a[1]).ln()];
    let err = |mired: f64, tint: f64| {
        raw_multipliers(&m, 1e6 / mired, tint).map_or(f64::INFINITY, |k| {
            let d = [k[0].ln() - target[0], k[2].ln() - target[1]];
            d[0] * d[0] + d[1] * d[1]
        })
    };
    let (mut best, mut best_err) = ((153.75, 0.0), f64::INFINITY);
    let mut mired = 20.0;
    while mired <= 500.0 {
        let mut tint = -150.0;
        while tint <= 150.0 {
            let e = err(mired, tint);
            if e < best_err {
                (best, best_err) = ((mired, tint), e);
            }
            tint += 5.0;
        }
        mired += 4.0;
    }
    let (mut step_m, mut step_t) = (2.0, 2.5);
    for _ in 0..30 {
        let mut improved = false;
        for (dm, dt) in [(step_m, 0.0), (-step_m, 0.0), (0.0, step_t), (0.0, -step_t)] {
            let c = ((best.0 + dm).clamp(20.0, 500.0), (best.1 + dt).clamp(-150.0, 150.0));
            let e = err(c.0, c.1);
            if e < best_err {
                (best, best_err, improved) = (c, e, true);
            }
        }
        if !improved {
            step_m /= 2.0;
            step_t /= 2.0;
        }
    }
    let kelvin = (1e6 / best.0).clamp(range::KELVIN.0 as f64, range::KELVIN.1 as f64);
    (kelvin as f32, best.1 as f32)
}

/// RAW 白平衡矩阵的元素上限。正常相机在 2000～50000 K 内远小于它；超过说明相机矩阵近奇异，按"没有相机矩阵"处理。
const RAW_WB_MAX_ELEMENT: f64 = 64.0;

/// RAW 白平衡：把相机中性点 `neutral`（某个光源下白色物体的相机原始读数，只看比例）变成白的矩阵，
/// 作用在解码结果（工作空间）上。
///
/// 解码结果 p = M · diag(a) · c（c 是相机原始 RGB，a 是拍摄白平衡系数，M 是 `cam_to_working`），
/// 先退回 c，再用相机矩阵的逆换到这个光源下的 XYZ，在 Sharp 空间里把光源的白完全适应成 D65 的白，
/// 最后换到工作空间：W = XYZ→工作空间 · Sharp(ŵ → D65) · C⁻¹ / ŵ_Y · diag(1/a) · M⁻¹，
/// 其中 C 是 `xyz_to_cam`，ŵ = C⁻¹ · neutral（G 归一后）。neutral 本身（G=1）映射成 (1,1,1)，
/// 所以中性灰的亮度与旧做法一致。
///
/// 适应方法是 `CORE-20261217-01` T13 在 55 张色卡照片上比较十种无参数的公开方法后按事先定的规则选的
/// （见 `docs/02-设计/CORE-图像内核.md` 的白平衡一节）。相机矩阵不可用、白点不合理、结果含非有限数
/// 或元素过大时返回 `None`。
pub fn raw_neutral_matrix(raw: &RawColor, neutral: [f64; 3]) -> Option<Mat3d> {
    let c = color::to_f64(&raw.xyz_to_cam?);
    let c_inv = color::inverse(&c)?;
    let m_inv = color::inverse(&color::to_f64(&raw.cam_to_working))?;
    if neutral.iter().any(|v| !v.is_finite()) || neutral[1] <= 0.0 {
        return None;
    }
    let n = neutral.map(|v| v / neutral[1]);
    let w = color::mulv(&c_inv, n);
    if !(w[1].is_finite() && w[1] > 1e-6) {
        return None;
    }
    let adapt = color::sharp(w.map(|v| v / w[1]), color::xy_to_xyz(color::D65))?;
    let to_working = color::inverse(&color::rgb_to_xyz(&color::WORKING)).expect("工作空间可逆");
    // 拍摄系数按 G=1 归一（与旧做法一致），这样拍摄时的中性灰进出不变
    let a = raw.as_shot_mul.map(|v| f64::from(v) / f64::from(raw.as_shot_mul[1]));
    let undo = [[1.0 / (a[0] * w[1]), 0.0, 0.0], [0.0, 1.0 / (a[1] * w[1]), 0.0], [0.0, 0.0, 1.0 / (a[2] * w[1])]];
    let m = color::mul(&to_working, &color::mul(&adapt, &color::mul(&c_inv, &color::mul(&undo, &m_inv))));
    m.iter().flatten().all(|v| v.is_finite() && v.abs() <= RAW_WB_MAX_ELEMENT).then_some(m)
}

/// RAW 的拍摄白平衡对应的矩阵（中性点 = 1 / 拍摄系数）。单色相机、没有可用的相机矩阵时为 `None`，
/// 这时拍摄白平衡就是解码结果本身。
pub fn raw_as_shot_matrix(raw: &RawColor) -> Option<Mat3d> {
    if raw.monochrome {
        return None;
    }
    raw_neutral_matrix(raw, raw.as_shot_mul.map(|v| 1.0 / f64::from(v)))
}

/// 白平衡在工作空间里的 3×3 矩阵。
///
/// - 绝对（RAW）：按 [`raw_neutral_matrix`]，中性点取目标光源（色温、色调）的白在相机里的读数；
///   色温不是正数时按拍摄白平衡（[`raw_as_shot_matrix`]）。单色相机不变。
///   没有可用的相机矩阵时，拍摄白平衡不变，自定义色温把拍摄白平衡当作 D65，用 Bradford 从目标光源适应到 D65。
/// - 相对：把"相对值对应的光源"的白用 Bradford 适应到 D65 的白。
pub fn white_balance_matrix(wb: &WhiteBalance, mode: WbMode, source: &SourceColor) -> Mat3 {
    let tint = clampf(wb.tint, range::TINT) as f64;
    match (mode, source) {
        (WbMode::Absolute, SourceColor::Raw(raw)) => {
            if raw.monochrome {
                return color::to_f32(&color::IDENTITY);
            }
            let as_shot = raw_as_shot_matrix(raw);
            // 色温不是正数（含 0、非数）时按拍摄白平衡，色调也不生效：契约的默认值若是 0，
            // 在 RAW 上不能理解成某个色温（见 Review 的"对 N05 的要求"）
            if !(wb.temperature.is_finite() && wb.temperature > 0.0) {
                return color::to_f32(&as_shot.unwrap_or(color::IDENTITY));
            }
            let kelvin = clampf(wb.temperature, range::KELVIN) as f64;
            if as_shot.is_some()
                && let Some(xyz_to_cam) = raw.xyz_to_cam
                && let Some(new) = raw_multipliers(&color::to_f64(&xyz_to_cam), kelvin, tint)
                && let Some(m) = raw_neutral_matrix(raw, new.map(|v| 1.0 / v))
            {
                return color::to_f32(&m);
            }
            bradford_to_d65(kelvin, tint)
        }
        _ => {
            let s = clampf(wb.temperature, range::SLIDER) as f64;
            let mired = (1e6 / color::REFERENCE_KELVIN - s * MIRED_PER_UNIT).max(20.0);
            if s == 0.0 && tint == 0.0 {
                return color::to_f32(&color::IDENTITY);
            }
            bradford_to_d65(1e6 / mired, tint)
        }
    }
}

/// 把光源 (kelvin, tint) 的白适应成 D65 的白。参照点（6504 K、色调 0）本身相对 D65 也有偏差，
/// 这里先扣掉参照点自己的适应，保证"参照点 = 不变"。
fn bradford_to_d65(kelvin: f64, tint: f64) -> Mat3 {
    let to_xyz = color::rgb_to_xyz(&color::WORKING);
    let from_xyz = color::inverse(&to_xyz).expect("工作空间可逆");
    let reference = color::xy_to_xyz(color::illuminant_xy(color::REFERENCE_KELVIN, 0.0));
    let src = color::xy_to_xyz(color::illuminant_xy(kelvin, tint));
    let adapt = color::bradford(src, reference);
    color::to_f32(&color::mul(&from_xyz, &color::mul(&adapt, &to_xyz)))
}

// ---------- 编译好的系数 ----------

/// 一个图层编译后的全部系数，CPU 和 GPU 共用（与 `pipeline.wgsl` 的 `Layer` 逐字段对应）。
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct LayerUniform {
    /// 白平衡矩阵（有原色校准时是两者的乘积），按行，每行补一个 0
    pub wb: [[f32; 4]; 3],
    /// 2^曝光
    pub gain: f32,
    /// 对比度曲线系数 a
    pub contrast: f32,
    /// 高光、阴影的档数（已按方向乘好系数）
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    /// 饱和度 k（结果为 1+k 倍）
    pub saturation: f32,
    /// 自然饱和度 k
    pub vibrance: f32,
    /// 肤色在对立色平面上的方向（单位向量）
    pub skin: [f32; 2],
    /// 位：1 白平衡，2 影调，4 色彩，8 像素图层，16 起是第二批工具（`tools.rs` 的 `FLAG_*`）
    pub flags: u32,
    /// [`crate::BlendMode`] 的编号
    pub blend: u32,
    pub opacity: f32,
    /// 蒙版在蒙版表里的编号；`NO_MASK` 表示没有
    pub mask: u32,
    /// 像素图层在像素表里的编号
    pub pixels: u32,
    /// 第二批工具的系数在哪：CPU 是在 `Prepared::tools` 里的编号，GPU 是在 `table` 里的起点；没用到时不读
    pub tools: u32,
    /// 像素图层的摆放：原图归一化坐标 (u, v) → 图层图像的归一化坐标，
    /// lu = place[0]·(u, v, 1)，lv = place[1]·(u, v, 1)；第四个分量不用。落在 0～1 之外的地方透明。
    pub place: [[f32; 4]; 2],
}

pub const FLAG_WB: u32 = 1;
pub const FLAG_TONE: u32 = 2;
pub const FLAG_COLOR: u32 = 4;
pub const FLAG_PIXELS: u32 = 8;
pub const NO_MASK: u32 = u32::MAX;

/// 对比度在 p0 = 0.18^(1/2.2)（中灰）处不动
pub const PIVOT: f32 = 0.458_659_68;
const GAMMA: f32 = 2.2;

/// 肤色方向：sRGB (0.85, 0.65, 0.53) 换到工作空间后在对立色平面上的单位向量
pub fn skin_direction() -> [f32; 2] {
    let lin = [0.85f32, 0.65, 0.53].map(color::srgb_decode);
    let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
    let w = color::apply(&m, lin);
    let mx = w[0].max(w[1]).max(w[2]);
    let o = opponent(w.map(|v| v / mx));
    let len = (o[0] * o[0] + o[1] * o[1]).sqrt();
    [o[0] / len, o[1] / len]
}

fn opponent(n: [f32; 3]) -> [f32; 2] {
    [n[0] - n[1], 0.5 * (n[0] + n[1]) - n[2]]
}

impl LayerUniform {
    /// 不做任何事的图层（正常混合、不透明度 1、没有蒙版）
    pub fn identity() -> Self {
        let id = color::to_f32(&color::IDENTITY);
        Self {
            wb: id.map(|r| [r[0], r[1], r[2], 0.0]),
            gain: 1.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            saturation: 0.0,
            vibrance: 0.0,
            skin: skin_direction(),
            flags: 0,
            blend: 0,
            opacity: 1.0,
            mask: NO_MASK,
            pixels: 0,
            tools: 0,
            place: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]],
        }
    }

    /// 把一组调整编译成系数。第二批工具的系数单独返回，由调用方放进 `Prepared::tools`；没用到时为 `None`。
    pub fn set_adjustments(&mut self, adj: &Adjustments, mode: WbMode, source: &SourceColor) -> Option<Tools> {
        if let Some(wb) = &adj.white_balance {
            let m = white_balance_matrix(wb, mode, source);
            self.wb = m.map(|r| [r[0], r[1], r[2], 0.0]);
            self.flags |= FLAG_WB;
        }
        if let Some(cal) = adj.calibration.as_ref().and_then(tools::calibration_matrix) {
            // 紧接在白平衡后面，都是矩阵，乘在一起一步做完
            let wb = self.wb.map(|r| [r[0], r[1], r[2]].map(f64::from));
            self.wb = color::to_f32(&color::mul(&cal, &wb)).map(|r| [r[0], r[1], r[2], 0.0]);
            self.flags |= FLAG_WB;
        }
        if let Some(t) = &adj.tone {
            let u = |v: f32| clampf(v, range::SLIDER) / 100.0;
            self.gain = clampf(t.exposure, range::EXPOSURE).exp2();
            let c = u(t.contrast);
            self.contrast = if c >= 0.0 { 1.6 * c } else { 2.0 * c };
            let h = u(t.highlights);
            self.highlights = if h < 0.0 { 1.3 * h } else { h };
            self.shadows = 2.0 * u(t.shadows);
            self.whites = u(t.whites);
            self.blacks = u(t.blacks);
            self.flags |= FLAG_TONE;
        }
        if let Some(c) = &adj.color {
            self.saturation = clampf(c.saturation, range::SLIDER) / 100.0;
            self.vibrance = clampf(c.vibrance, range::SLIDER) / 100.0;
            self.flags |= FLAG_COLOR;
        }
        let (tools, flags) = Tools::compile(ToolParams {
            calibration: adj.calibration.as_ref(),
            curves: adj.curves.as_ref(),
            hsl: adj.hsl.as_ref(),
            black_white: adj.black_white.as_ref(),
            grading: adj.grading.as_ref(),
            grain: adj.grain.as_ref(),
        })?;
        self.flags |= flags;
        Some(tools)
    }
}

// ---------- 逐像素 ----------

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 影调曲线作用在亮度的编码值 g = Y^(1/2.2) 上（曝光之后）。单调不减；g≥0 时结果≥0 由调用方截。
pub fn tone_curve(u: &LayerUniform, g: f32) -> f32 {
    // 对比度：三次 S 曲线，0、p0、1 不动；[0,1] 外按端点斜率直线延伸
    let a = u.contrast;
    let mut g = if g <= 0.0 {
        g * (1.0 - a * PIVOT)
    } else if g >= 1.0 {
        1.0 + (g - 1.0) * (1.0 - a * (1.0 - PIVOT))
    } else {
        g + a * (g - PIVOT) * g * (1.0 - g)
    };
    // 高光、阴影：按亮度区间平滑加权的局部曝光
    let e = u.highlights * smoothstep(0.45, 1.0, g) + u.shadows * (1.0 - smoothstep(0.0, 0.55, g));
    g *= (e / GAMMA).exp2();
    // 白色：抬或压亮部，1 以上按斜率延伸
    let w = u.whites;
    g = if g <= 1.0 { g + w * 0.25 * g * g } else { 1.0 + 0.25 * w + (g - 1.0) * (1.0 + 0.5 * w) };
    // 黑色：抬或压暗部，1 以上不变
    let b = u.blacks;
    if g < 1.0 {
        let d = 1.0 - g;
        g += b * 0.15 * d * d;
    }
    g
}

/// 一个调整图层对一个像素的作用，顺序见模块说明。`tools` 是这一层的第二批工具，没用到时为 `None`。
/// 颗粒要知道像素在照片上的位置，由 `pipeline::layer_pixel` 接在这之后做。
pub fn adjust_pixel(u: &LayerUniform, tools: Option<&Tools>, rgb: [f32; 3]) -> [f32; 3] {
    let mut c = rgb;
    if u.flags & FLAG_WB != 0 {
        let m = &u.wb;
        c = [0, 1, 2].map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2]);
    }
    if let Some(t) = tools
        && u.flags & FLAG_TINT != 0
    {
        c = t.shadow_tint(c);
    }
    if u.flags & FLAG_TONE != 0 {
        c = c.map(|v| v * u.gain);
        let y = color::luminance(c);
        let g = y.max(0.0).powf(1.0 / GAMMA);
        let y2 = tone_curve(u, g).max(0.0).powf(GAMMA);
        if y > 1e-6 {
            let k = y2 / y;
            c = c.map(|v| v * k);
        } else {
            c = c.map(|v| v + (y2 - y));
        }
    }
    if let Some(t) = tools
        && u.flags & FLAG_CURVE != 0
    {
        c = t.curve(c);
    }
    if u.flags & FLAG_COLOR != 0 {
        c = color_pixel(u, c);
    }
    if let Some(t) = tools
        && Tools::has_lab(u.flags)
    {
        c = t.lab(u.flags, c);
    }
    c
}

fn color_pixel(u: &LayerUniform, c: [f32; 3]) -> [f32; 3] {
    let y = LUMA[0] * c[0] + LUMA[1] * c[1] + LUMA[2] * c[2];
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    let mut k = u.saturation;
    if u.vibrance != 0.0 && mx > 1e-6 {
        // 已经鲜艳的颜色权重小：chroma 为 0（灰）时权重 1，接近纯色时接近 0
        let chroma = 1.0 - (mn.max(0.0) / mx).powf(1.0 / GAMMA);
        let mut w = (1.0 - chroma) * (1.0 - chroma);
        let o = opponent([c[0] / mx, c[1] / mx, c[2] / mx]);
        let len = (o[0] * o[0] + o[1] * o[1]).sqrt();
        if len > 1e-4 {
            let cos = (o[0] * u.skin[0] + o[1] * u.skin[1]) / len;
            w *= 1.0 - 0.7 * smoothstep(0.85, 0.97, cos);
        }
        k = (1.0 + k) * (1.0 + u.vibrance * w) - 1.0;
    }
    let f = (1.0 + k).max(0.0);
    [y + (c[0] - y) * f, y + (c[1] - y) * f, y + (c[2] - y) * f]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这里只测第一批调整
    fn adjust_pixel(u: &LayerUniform, rgb: [f32; 3]) -> [f32; 3] {
        super::adjust_pixel(u, None, rgb)
    }

    fn tone(t: Tone) -> LayerUniform {
        let mut u = LayerUniform::identity();
        u.set_adjustments(
            &Adjustments { tone: Some(t), ..Default::default() },
            WbMode::Relative,
            &SourceColor::Rendered,
        );
        u
    }

    fn grey(v: f32) -> [f32; 3] {
        [v, v, v]
    }

    #[test]
    fn 零等于不变() {
        let u = tone(Tone::default());
        let mut c = LayerUniform::identity();
        c.set_adjustments(
            &Adjustments {
                tone: Some(Tone::default()),
                white_balance: Some(WhiteBalance { temperature: 0.0, tint: 0.0 }),
                color: Some(ColorAdjust::default()),
                ..Default::default()
            },
            WbMode::Relative,
            &SourceColor::Rendered,
        );
        for p in [[0.0, 0.0, 0.0], [0.18, 0.18, 0.18], [0.9, 0.2, 0.05], [3.0, 1.0, 0.5], [0.001, 0.002, 0.0]] {
            for uu in [&u, &c] {
                let o = adjust_pixel(uu, p);
                for i in 0..3 {
                    assert!((o[i] - p[i]).abs() <= 1e-5 * p[i].max(1.0), "{p:?} -> {o:?}");
                }
            }
        }
    }

    #[test]
    fn 每个参数单调() {
        let make = |i: usize, v: f32| {
            let mut t = Tone::default();
            match i {
                0 => t.exposure = v / 20.0,
                1 => t.contrast = v,
                2 => t.highlights = v,
                3 => t.shadows = v,
                4 => t.whites = v,
                _ => t.blacks = v,
            }
            tone(t)
        };
        for i in 0..6 {
            for v in [-100.0, -50.0, 0.0, 50.0, 100.0] {
                let u = make(i, v);
                let mut last = -1.0;
                for k in 0..=400 {
                    let y = k as f32 / 200.0; // 0..2
                    let o = adjust_pixel(&u, grey(y))[1];
                    assert!(o >= last - 1e-6, "参数 {i}={v}：{y} 处 {o} < {last}");
                    last = o;
                }
            }
        }
        // 同一输入，参数增大时输出不减（对比度在中灰以上、高光在亮部、阴影在暗部）
        let cases: [(usize, f32); 6] = [(0, 0.3), (1, 0.6), (2, 0.8), (3, 0.05), (4, 0.7), (5, 0.02)];
        for (i, y) in cases {
            let mut last = -1.0;
            for v in (-100..=100).step_by(10) {
                let o = adjust_pixel(&make(i, v as f32), grey(y))[1];
                assert!(o >= last - 1e-6, "参数 {i} 在 {y}：{v} 时 {o} < {last}");
                last = o;
            }
        }
    }

    #[test]
    fn 高光阴影只影响各自的范围() {
        let hi = tone(Tone { highlights: -100.0, ..Default::default() });
        let sh = tone(Tone { shadows: 100.0, ..Default::default() });
        // 暗部（g < 0.45 即 Y < 0.172）不受高光影响
        assert!((adjust_pixel(&hi, grey(0.05))[0] - 0.05).abs() < 1e-6);
        // 亮部（g > 0.55 即 Y > 0.268）不受阴影影响
        let v = adjust_pixel(&sh, grey(0.5))[0];
        assert!((v - 0.5).abs() < 1e-6, "{v}");
        assert!(adjust_pixel(&hi, grey(0.8))[0] < 0.8);
        assert!(adjust_pixel(&sh, grey(0.02))[0] > 0.02);
    }

    #[test]
    fn 饱和度负一百为黑白且保持亮度() {
        let mut u = LayerUniform::identity();
        u.set_adjustments(
            &Adjustments { color: Some(ColorAdjust { saturation: -100.0, vibrance: 0.0 }), ..Default::default() },
            WbMode::Relative,
            &SourceColor::Rendered,
        );
        let p = [0.8, 0.3, 0.1];
        let o = adjust_pixel(&u, p);
        let y = color::luminance(p);
        assert!(o.iter().all(|v| (v - y).abs() < 1e-6), "{o:?}");
    }

    #[test]
    fn 自然饱和度对鲜艳色和肤色影响小() {
        let mut u = LayerUniform::identity();
        u.set_adjustments(
            &Adjustments { color: Some(ColorAdjust { saturation: 0.0, vibrance: 100.0 }), ..Default::default() },
            WbMode::Relative,
            &SourceColor::Rendered,
        );
        let spread = |c: [f32; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
        let gain = |p: [f32; 3]| spread(adjust_pixel(&u, p)) / spread(p);
        let dull = [0.30, 0.25, 0.28];
        let vivid = [0.9, 0.05, 0.02];
        let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
        let skin = color::apply(&m, [0.85f32, 0.65, 0.53].map(color::srgb_decode));
        let dull_skin_like = color::apply(&m, [0.55f32, 0.52, 0.56].map(color::srgb_decode));
        assert!(gain(dull) > 1.5, "{}", gain(dull));
        assert!(gain(vivid) < 1.1, "{}", gain(vivid));
        assert!(gain(skin) < gain(dull_skin_like), "{} {}", gain(skin), gain(dull_skin_like));
    }

    #[test]
    fn 相对白平衡方向() {
        let warm = white_balance_matrix(
            &WhiteBalance { temperature: 50.0, tint: 0.0 },
            WbMode::Relative,
            &SourceColor::Rendered,
        );
        let o = color::apply(&warm, [0.5, 0.5, 0.5]);
        assert!(o[0] > o[2], "暖：{o:?}");
        let magenta = white_balance_matrix(
            &WhiteBalance { temperature: 0.0, tint: 50.0 },
            WbMode::Relative,
            &SourceColor::Rendered,
        );
        let o = color::apply(&magenta, [0.5, 0.5, 0.5]);
        assert!(o[1] < o[0] && o[1] < o[2], "品红：{o:?}");
    }

    fn sample_raw() -> RawColor {
        // 一台典型相机的 XYZ → 相机矩阵（数量级与 LibRaw 的 adobe_coeff 相同），拍摄白平衡取 5000 K
        let xyz_to_cam: Mat3 = [[0.7, 0.25, -0.1], [-0.3, 1.1, 0.2], [0.05, 0.15, 0.6]];
        let mul = raw_multipliers(&color::to_f64(&xyz_to_cam), 5000.0, 0.0).unwrap();
        // 相机 → 工作空间：取 xyz_to_cam 的逆再乘 XYZ → Rec.2020，并按白平衡归一
        let cam_to_xyz = color::inverse(&color::to_f64(&xyz_to_cam)).unwrap();
        let to_w = color::mul(&color::inverse(&color::rgb_to_xyz(&color::WORKING)).unwrap(), &cam_to_xyz);
        let white = color::mulv(&to_w, [1.0 / mul[0], 1.0, 1.0 / mul[2]]);
        let m = [0, 1, 2].map(|i| [0, 1, 2].map(|j| (to_w[i][j] / mul[j] / white[i]) as f32));
        RawColor {
            as_shot_mul: mul.map(|v| v as f32),
            cam_to_working: m,
            xyz_to_cam: Some(xyz_to_cam),
            monochrome: false,
        }
    }

    /// 同一台相机在另一种拍摄光源下：拍摄系数取 (kelvin, tint) 对应的系数
    fn raw_shot_at(kelvin: f64, tint: f64) -> RawColor {
        let base = sample_raw();
        let c = color::to_f64(&base.xyz_to_cam.unwrap());
        let mul = raw_multipliers(&c, kelvin, tint).unwrap();
        // 相机 → 工作空间的矩阵与拍摄系数配套（按新系数的白归一），和 LibRaw 的做法一样
        let cam_to_xyz = color::inverse(&c).unwrap();
        let to_w = color::mul(&color::inverse(&color::rgb_to_xyz(&color::WORKING)).unwrap(), &cam_to_xyz);
        let white = color::mulv(&to_w, [1.0 / mul[0], 1.0, 1.0 / mul[2]]);
        let m = [0, 1, 2].map(|i| [0, 1, 2].map(|j| (to_w[i][j] / mul[j] / white[i]) as f32));
        RawColor { as_shot_mul: mul.map(|v| v as f32), cam_to_working: m, ..base }
    }

    fn as_shot(src: &SourceColor) -> Mat3 {
        white_balance_matrix(&WhiteBalance { temperature: 0.0, tint: 0.0 }, WbMode::Absolute, src)
    }

    fn max_diff(a: &Mat3, b: &Mat3) -> f32 {
        a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
    }

    /// 解码结果里"在 (kelvin, tint) 光源下的白色物体"：相机读数是该光源的白，再按拍摄系数和 M 换算
    fn decoded_white(raw: &RawColor, kelvin: f64, tint: f64) -> [f32; 3] {
        let c =
            color::mulv(&color::to_f64(&raw.xyz_to_cam.unwrap()), color::xy_to_xyz(color::illuminant_xy(kelvin, tint)));
        let c = c.map(|v| v / c[1]);
        let a = raw.as_shot_mul.map(f64::from);
        let p = color::mulv(&color::to_f64(&raw.cam_to_working), [0, 1, 2].map(|i| a[i] / a[1] * c[i]));
        p.map(|v| v as f32)
    }

    #[test]
    fn raw_拍摄白平衡可反算并且是不变点() {
        // V14b：自定义色温、色调取 `as_shot_kelvin` 的结果，与"按拍摄设置"的矩阵一致。
        // 容差 1e-3：反算在 mired、色调上细化到 1e-4 量级，对应系数的相对误差约 1e-5；
        // 剩下的是两条路各自转 f32 的舍入（约 1e-7），1e-3 留足余量，又远小于 8 位输出的一级（约 4e-3）。
        let raw = sample_raw();
        let (k, t) = as_shot_kelvin(&raw);
        assert!((k - 5000.0).abs() < 20.0 && t.abs() < 1.0, "{k} {t}");
        let src = SourceColor::Raw(raw);
        let m = white_balance_matrix(&WhiteBalance { temperature: k, tint: t }, WbMode::Absolute, &src);
        let shot = as_shot(&src);
        assert!(max_diff(&m, &shot) < 1e-3, "{m:?}\n{shot:?}");
        // 色温调高 → 画面更暖
        let warm = white_balance_matrix(&WhiteBalance { temperature: 8000.0, tint: t }, WbMode::Absolute, &src);
        let o = color::apply(&warm, [0.5, 0.5, 0.5]);
        assert!(o[0] > o[2], "{o:?}");
    }

    #[test]
    fn raw_各种拍摄光源下反算的色温等于按拍摄设置() {
        // V14b 在轨迹两侧、偏绿偏品红的拍摄光源上各核一次
        for (k0, t0) in
            [(2500.0, 0.0), (3200.0, 10.0), (4300.0, -20.0), (6500.0, 0.0), (9000.0, 25.0), (15000.0, -40.0)]
        {
            let src = SourceColor::Raw(raw_shot_at(k0, t0));
            let SourceColor::Raw(raw) = &src else { unreachable!() };
            let (k, t) = as_shot_kelvin(raw);
            assert!(((1e6 / k as f64) - 1e6 / k0).abs() < 0.5 && (t as f64 - t0).abs() < 0.5, "{k0} {t0} → {k} {t}");
            let m = white_balance_matrix(&WhiteBalance { temperature: k, tint: t }, WbMode::Absolute, &src);
            let shot = as_shot(&src);
            assert!(max_diff(&m, &shot) < 1e-3, "{k0} {t0}：{m:?}\n{shot:?}");
        }
    }

    #[test]
    fn raw_拍摄白平衡灰进灰出() {
        // V14a：解码结果里的中性灰（各通道相等）经"按拍摄设置"后仍是同样亮度的中性灰
        for (k0, t0) in [(2000.0, 0.0), (2856.0, 0.0), (3200.0, 10.0), (5000.0, 0.0), (6500.0, -15.0), (12000.0, 30.0)]
        {
            let src = SourceColor::Raw(raw_shot_at(k0, t0));
            let m = as_shot(&src);
            assert!(max_diff(&m, &color::to_f32(&color::IDENTITY)) > 1e-3, "{k0}：拍摄白平衡应有补偿，不是单位阵");
            for g in [0.01f32, 0.18, 1.0, 3.0] {
                let o = color::apply(&m, [g, g, g]);
                assert!(o.iter().all(|v| (v - g).abs() <= 1e-5 * g.max(1.0)), "{k0} {t0} {g}：{o:?}");
            }
        }
    }

    #[test]
    fn raw_自定义光源的白变成中性() {
        // 在 (k, tint) 光源下拍的白色物体，白平衡设成 (k, tint) 后是 (1,1,1)（G 归一，与旧做法同一亮度约定）
        let src = SourceColor::Raw(raw_shot_at(5000.0, 0.0));
        let SourceColor::Raw(raw) = &src else { unreachable!() };
        for (k, tint) in [(2000.0, 0.0), (3000.0, 0.0), (4500.0, 40.0), (7500.0, 0.0), (20000.0, -60.0), (50000.0, 0.0)]
        {
            let m = white_balance_matrix(&WhiteBalance { temperature: k, tint }, WbMode::Absolute, &src);
            let p = decoded_white(raw, k as f64, tint as f64);
            let o = color::apply(&m, p);
            assert!(o.iter().all(|v| (v - 1.0).abs() < 1e-4), "{k} {tint}：{p:?} → {o:?}");
        }
    }

    #[test]
    fn raw_极端色温和色调有限且不越界() {
        let src = SourceColor::Raw(sample_raw());
        let at =
            |k: f32, t: f32| white_balance_matrix(&WhiteBalance { temperature: k, tint: t }, WbMode::Absolute, &src);
        for k in [2000.0, 50000.0] {
            for t in [-150.0, 0.0, 150.0] {
                let m = at(k, t);
                assert!(
                    m.iter().flatten().all(|v| v.is_finite() && v.abs() <= RAW_WB_MAX_ELEMENT as f32),
                    "{k} {t}：{m:?}"
                );
            }
        }
        // 超出范围的先截到范围内
        assert_eq!(at(500.0, 0.0), at(2000.0, 0.0));
        assert_eq!(at(1e9, 0.0), at(50000.0, 0.0));
        assert_eq!(at(5000.0, 900.0), at(5000.0, 150.0));
        // 色温不是正数、非数：按拍摄设置；色调非数按 0
        let shot = as_shot(&src);
        for k in [0.0, -10.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(at(k, 40.0), shot, "{k}");
        }
        assert_eq!(at(5000.0, f32::NAN), at(5000.0, 0.0));
    }

    #[test]
    fn raw_相机矩阵不可用时按旧约定() {
        let shot_d65 = |raw: RawColor| {
            let src = SourceColor::Raw(raw);
            (
                as_shot(&src),
                white_balance_matrix(&WhiteBalance { temperature: 3200.0, tint: 0.0 }, WbMode::Absolute, &src),
            )
        };
        let id = color::to_f32(&color::IDENTITY);
        // 没有相机矩阵：拍摄设置不变，自定义色温按 Bradford 从目标光源适应到 D65（不变的旧行为）
        let (s, c) = shot_d65(RawColor { xyz_to_cam: None, ..sample_raw() });
        assert_eq!(s, id);
        assert_eq!(c, bradford_to_d65(3200.0, 0.0));
        // 奇异、近奇异（逆矩阵元素巨大）、含非数的相机矩阵：当作没有
        for bad in [
            [[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 0.0, 1.0]],
            [[1.0, 0.0, 0.0], [0.0, 1.0, 1.0], [0.0, 1.0, 1.0 + 1e-5]],
            [[f32::NAN, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        ] {
            let raw = RawColor { xyz_to_cam: Some(bad), ..sample_raw() };
            assert!(raw_as_shot_matrix(&raw).is_none(), "{bad:?}");
            let (s, c) = shot_d65(raw);
            assert_eq!(s, id, "{bad:?}");
            assert_eq!(c, bradford_to_d65(3200.0, 0.0), "{bad:?}");
        }
        // 白点不合理（中性点经矩阵逆换算后亮度不是正数）
        let raw = sample_raw();
        assert!(raw_neutral_matrix(&raw, [1.0, -1.0, 1.0]).is_none());
        assert!(raw_neutral_matrix(&raw, [f64::NAN, 1.0, 1.0]).is_none());
        assert!(raw_neutral_matrix(&raw, [-50.0, 1.0, -50.0]).is_none());
        // 单色相机：两种都不变
        let (s, c) = shot_d65(RawColor { monochrome: true, ..sample_raw() });
        assert_eq!((s, c), (id, id));
    }

    #[test]
    fn 已成像的图的白平衡不受_raw_改动影响() {
        // 相对白平衡只看相对值，与 RAW 的相机矩阵无关；绝对模式落在已成像的图上也按相对值算
        let wb = WhiteBalance { temperature: 30.0, tint: -20.0 };
        let rel = white_balance_matrix(&wb, WbMode::Relative, &SourceColor::Rendered);
        assert_eq!(rel, bradford_to_d65(1e6 / (1e6 / color::REFERENCE_KELVIN - 30.0), -20.0));
        assert_eq!(white_balance_matrix(&wb, WbMode::Absolute, &SourceColor::Rendered), rel);
        assert_eq!(white_balance_matrix(&wb, WbMode::Relative, &SourceColor::Raw(sample_raw())), rel);
    }
}
