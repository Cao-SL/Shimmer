//! 第一批调整：影调、白平衡、色彩。参数 → 编译好的系数（[`LayerUniform`]）→ 逐像素纯函数。
//!
//! 参数的名称、单位、范围按 `CORE-20261216-02` 3.1 的表；契约（N05）的类型到位后，
//! 这里的参数结构换成契约类型，算法不变。每个函数在 `pipeline.wgsl` 里有逐项对应的版本，
//! 改了一边必须改另一边，并提高 [`crate::RENDER_VERSION`]。
//!
//! 一个调整图层内部的固定顺序：白平衡 → 影调 → 色彩。

use bytemuck::{Pod, Zeroable};

use crate::color::{self, LUMA, Mat3, Mat3d};
use crate::source::{RawColor, SourceColor};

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
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Adjustments {
    pub tone: Option<Tone>,
    pub white_balance: Option<WhiteBalance>,
    pub color: Option<ColorAdjust>,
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

/// 白平衡在工作空间里的 3×3 矩阵。
///
/// - 绝对（RAW）：W = M · diag(新系数 / 拍摄系数) · M⁻¹，M 是相机 RGB → 工作空间。
///   没有相机矩阵时，把拍摄白平衡当作 D65，用 Bradford 从目标光源适应到 D65。单色相机不变。
/// - 相对：把"相对值对应的光源"的白用 Bradford 适应到 D65 的白。
pub fn white_balance_matrix(wb: &WhiteBalance, mode: WbMode, source: &SourceColor) -> Mat3 {
    let tint = clampf(wb.tint, range::TINT) as f64;
    match (mode, source) {
        (WbMode::Absolute, SourceColor::Raw(raw)) => {
            // 色温不是正数（含 0、非数）时按拍摄白平衡，色调也不生效：契约的默认值若是 0，
            // 在 RAW 上不能理解成某个色温（见 Review 的"对 N05 的要求"）
            if raw.monochrome || !(wb.temperature.is_finite() && wb.temperature > 0.0) {
                return color::to_f32(&color::IDENTITY);
            }
            let kelvin = clampf(wb.temperature, range::KELVIN) as f64;
            if let Some(xyz_to_cam) = raw.xyz_to_cam {
                let m = color::to_f64(&raw.cam_to_working);
                if let (Some(new), Some(inv)) =
                    (raw_multipliers(&color::to_f64(&xyz_to_cam), kelvin, tint), color::inverse(&m))
                {
                    let a = raw.as_shot_mul.map(f64::from);
                    let d = [[new[0] / a[0] * a[1], 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, new[2] / a[2] * a[1]]];
                    return color::to_f32(&color::mul(&m, &color::mul(&d, &inv)));
                }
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
    /// 白平衡矩阵，按行，每行补一个 0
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
    /// 位：1 白平衡，2 影调，4 色彩，8 像素图层
    pub flags: u32,
    /// [`crate::BlendMode`] 的编号
    pub blend: u32,
    pub opacity: f32,
    /// 蒙版在蒙版表里的编号；`NO_MASK` 表示没有
    pub mask: u32,
    /// 像素图层在像素表里的编号
    pub pixels: u32,
    pub _pad: u32,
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
            _pad: 0,
            place: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]],
        }
    }

    /// 把一组调整编译成系数。
    pub fn set_adjustments(&mut self, adj: &Adjustments, mode: WbMode, source: &SourceColor) {
        if let Some(wb) = &adj.white_balance {
            let m = white_balance_matrix(wb, mode, source);
            self.wb = m.map(|r| [r[0], r[1], r[2], 0.0]);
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

/// 一个调整图层对一个像素的作用（白平衡 → 影调 → 色彩）。
pub fn adjust_pixel(u: &LayerUniform, rgb: [f32; 3]) -> [f32; 3] {
    let mut c = rgb;
    if u.flags & FLAG_WB != 0 {
        let m = &u.wb;
        c = [0, 1, 2].map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2]);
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
    if u.flags & FLAG_COLOR != 0 {
        c = color_pixel(u, c);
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

    #[test]
    fn raw_拍摄白平衡可反算并且是不变点() {
        let raw = sample_raw();
        let (k, t) = as_shot_kelvin(&raw);
        assert!((k - 5000.0).abs() < 20.0 && t.abs() < 1.0, "{k} {t}");
        let src = SourceColor::Raw(raw);
        let m = white_balance_matrix(&WhiteBalance { temperature: k, tint: t }, WbMode::Absolute, &src);
        for i in 0..3 {
            for j in 0..3 {
                let want = if i == j { 1.0 } else { 0.0 };
                assert!((m[i][j] - want).abs() < 2e-3, "{m:?}");
            }
        }
        // 色温调高 → 画面更暖
        let warm = white_balance_matrix(&WhiteBalance { temperature: 8000.0, tint: t }, WbMode::Absolute, &src);
        let o = color::apply(&warm, [0.5, 0.5, 0.5]);
        assert!(o[0] > o[2], "{o:?}");
    }
}
