//! 第二批调色工具（`CORE-20261225-02`）：原色校准、曲线、HSL、黑白、颜色分级、颗粒。
//!
//! 参数 → [`Tools`]（查找表和系数，CPU 和 GPU 共用）→ 逐像素纯函数。GPU 版在 `pipeline.wgsl`，逐项对应，
//! 改了一边必须改另一边，并提高 [`crate::RENDER_VERSION`]。算法的来由和取值见 `docs/02-设计/CORE-图像内核.md`。
//!
//! 三种数值刻度：
//! - 曲线：每个通道的编码值 e = c^(1/2.2)（与影调的 g 同一刻度）。查找表按 √c 取下标、存 √结果，
//!   逐像素只要开方，不要乘方；
//! - HSL、黑白、颜色分级：感知均匀的 Lab（OKLab 的公开常数，从工作空间出发，灰的 a、b 为 0）。
//!   换过去只有矩阵和立方根，对负值也可逆，所以调整量趋于 0 时结果连续地趋于原值；
//! - 颗粒：亮度的编码值 g = Y^(1/2.2)。

use std::f64::consts::PI;
use std::hash::Hasher;

use crate::color::{self, Mat3, Mat3d};

/// HSL、黑白的八种颜色，顺序与登记表一致：红、橙、黄、绿、青、蓝、紫、洋红
pub const BANDS: usize = 8;

/// 曲线的控制点（x、y 都在 0～1）
pub type Points = Vec<[f64; 2]>;

/// 原色校准。−100～+100，0 为不变。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Calibration {
    /// 阴影色调：负值偏绿，正值偏品红
    pub shadow_tint: f32,
    /// 红、绿、蓝三原色的色相
    pub hue: [f32; 3],
    /// 红、绿、蓝三原色的饱和度
    pub saturation: [f32; 3],
}

/// 曲线。没有给的（空的）按直线。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curves {
    pub rgb: Points,
    /// 红、绿、蓝三个通道
    pub channels: [Points; 3],
}

/// HSL：八种颜色各自的色相、饱和度、明亮度，−100～+100，0 为不变。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hsl {
    pub hue: [f32; BANDS],
    pub saturation: [f32; BANDS],
    pub luminance: [f32; BANDS],
}

/// 黑白。强度 0～100，0 为不变；混合器 −100～+100。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlackWhite {
    pub amount: f32,
    pub mix: [f32; BANDS],
}

/// 颜色分级。四段依次是阴影、中间调、高光、全局。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grading {
    /// 染的颜色，色相环上的角度（0 红、120 绿、240 蓝）
    pub hue: [f32; 4],
    /// 浓度 0～100
    pub saturation: [f32; 4],
    /// 明亮度 −100～+100
    pub luminance: [f32; 4],
    /// 三段之间过渡的宽窄 0～100
    pub blending: f32,
    /// −100～+100：正值让高光占得更多
    pub balance: f32,
}

impl Default for Grading {
    fn default() -> Self {
        Self { hue: [0.0; 4], saturation: [0.0; 4], luminance: [0.0; 4], blending: 50.0, balance: 0.0 }
    }
}

/// 颗粒。数量 0～100，0 为不变；大小、粗糙度 0～100。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grain {
    pub amount: f32,
    pub size: f32,
    pub roughness: f32,
}

impl Default for Grain {
    fn default() -> Self {
        Self { amount: 0.0, size: 25.0, roughness: 50.0 }
    }
}

/// −100～100（或 0～100）→ −1～1，非数当 0
fn unit(v: f32, lo: f64) -> f64 {
    let v = f64::from(v);
    if v.is_finite() { (v / 100.0).clamp(lo, 1.0) } else { 0.0 }
}

fn signed(v: f32) -> f64 {
    unit(v, -1.0)
}

fn positive(v: f32) -> f64 {
    unit(v, 0.0)
}

// ---------- 原色校准 ----------

/// 色相拉到头时，原色里掺进多少相邻的原色
const CAL_HUE: f64 = 0.3;
/// 饱和度 −100：三个原色一起拉到头时颜色剩 1 / (1 + 3 × 0.5) = 40%
const CAL_DESATURATE: f64 = 0.5;
/// 饱和度 +100：三个原色一起拉到头时颜色变成 1 / (1 − 3 × 0.125) = 160%
const CAL_SATURATE: f64 = 0.125;

/// 三原色的色相、饱和度对应的矩阵（工作空间）。做法：把每个原色在色度上挪一挪，再按"白仍是白"定出三个
/// 原色的份量，所以灰阶不变，没动的原色色相也不变。全为 0 时返回 `None`。
pub fn calibration_matrix(c: &Calibration) -> Option<Mat3d> {
    let (hue, sat) = (c.hue.map(signed), c.saturation.map(signed));
    if hue == [0.0; 3] && sat == [0.0; 3] {
        return None;
    }
    // m[行][列]，第 j 列是第 j 个原色的新位置
    let mut m = [[0.0f64; 3]; 3];
    for j in 0..3 {
        let mut p = [0.0; 3];
        p[j] = 1.0;
        // 正值往色相增大的方向：红→黄（掺绿）、绿→青（掺蓝）、蓝→洋红（掺红）
        let toward = if hue[j] > 0.0 { (j + 1) % 3 } else { (j + 2) % 3 };
        p[toward] += CAL_HUE * hue[j].abs();
        // 掺白变淡，减白变浓
        let white = if sat[j] < 0.0 { -sat[j] * CAL_DESATURATE } else { -sat[j] * CAL_SATURATE };
        for i in 0..3 {
            m[i][j] = p[i] + white;
        }
    }
    let share = color::mulv(&color::inverse(&m)?, [1.0; 3]);
    let out = [0, 1, 2].map(|i| [0, 1, 2].map(|j| m[i][j] * share[j]));
    out.iter().flatten().all(|v| v.is_finite()).then_some(out)
}

/// 阴影色调拉到头时绿通道的变化；红、蓝反向变化，按亮度系数算出，使灰的亮度不变
const TINT_GREEN: f32 = 0.12;
const TINT_RED_BLUE: f32 = 0.252_668_6;
/// 阴影色调只作用在编码值小于它的地方，平滑减到 0
const TINT_RANGE: f32 = 0.5;
/// 亮度到这里就一定不起作用（比 0.5^2.2 稍大一点），不用求幂
const TINT_END: f32 = 0.2177;

// ---------- 曲线 ----------

/// 保单调的三次插值（分段 Hermite，控制点处的斜率取相邻两段斜率的加权调和平均，两段方向相反时取 0）。
/// 单调的点得到单调的曲线，任何两点之间都不会超出这两点的高度。端点之外是平的。
#[derive(Clone, Debug, PartialEq)]
pub struct MonotoneCurve {
    x: Vec<f64>,
    y: Vec<f64>,
    m: Vec<f64>,
}

impl MonotoneCurve {
    /// 点按 x 递增给出。不合法的点（非数、x 不递增）丢掉，超出 0～1 的截断；剩不到两个点时是直线。
    pub fn new(points: &[[f64; 2]]) -> Self {
        let (mut x, mut y): (Vec<f64>, Vec<f64>) = (Vec::new(), Vec::new());
        for p in points.iter().filter(|p| p.iter().all(|v| v.is_finite())) {
            let px = p[0].clamp(0.0, 1.0);
            if x.last().is_none_or(|&last| px > last) {
                x.push(px);
                y.push(p[1].clamp(0.0, 1.0));
            }
        }
        if x.len() < 2 {
            (x, y) = (vec![0.0, 1.0], vec![0.0, 1.0]);
        }
        let n = x.len();
        let h: Vec<f64> = x.windows(2).map(|w| w[1] - w[0]).collect();
        let d: Vec<f64> = (0..n - 1).map(|i| (y[i + 1] - y[i]) / h[i]).collect();
        let mut m = vec![d[0]; n];
        if n > 2 {
            for i in 1..n - 1 {
                m[i] = if d[i - 1] * d[i] <= 0.0 {
                    0.0
                } else {
                    let (a, b) = (2.0 * h[i] + h[i - 1], h[i] + 2.0 * h[i - 1]);
                    (a + b) / (a / d[i - 1] + b / d[i])
                };
            }
            m[0] = end_slope(h[0], h[1], d[0], d[1]);
            m[n - 1] = end_slope(h[n - 2], h[n - 3], d[n - 2], d[n - 3]);
        }
        Self { x, y, m }
    }

    /// 是不是"什么都不改"的直线
    pub fn is_identity(&self) -> bool {
        self.x[0] == 0.0 && *self.x.last().expect("至少两个点") == 1.0 && self.x == self.y
    }

    /// x 所在的那一段，以及段内的位置 0～1
    fn segment(&self, x: f64) -> (usize, f64) {
        let i = self.x.partition_point(|&k| k <= x).clamp(1, self.x.len() - 1) - 1;
        (i, (x - self.x[i]) / (self.x[i + 1] - self.x[i]))
    }

    pub fn eval(&self, x: f64) -> f64 {
        let n = self.x.len();
        if x <= self.x[0] {
            return self.y[0];
        }
        if x >= self.x[n - 1] {
            return self.y[n - 1];
        }
        let (i, t) = self.segment(x);
        let h = self.x[i + 1] - self.x[i];
        let (t2, t3) = (t * t, t * t * t);
        let v = (2.0 * t3 - 3.0 * t2 + 1.0) * self.y[i]
            + (t3 - 2.0 * t2 + t) * h * self.m[i]
            + (3.0 * t2 - 2.0 * t3) * self.y[i + 1]
            + (t3 - t2) * h * self.m[i + 1];
        v.clamp(0.0, 1.0)
    }

    /// 斜率；端点之外（平的部分）为 0
    fn slope(&self, x: f64) -> f64 {
        let n = self.x.len();
        if x < self.x[0] || x > self.x[n - 1] {
            return 0.0;
        }
        if x == self.x[n - 1] {
            return self.m[n - 1];
        }
        let (i, t) = self.segment(x);
        let h = self.x[i + 1] - self.x[i];
        (6.0 * t * t - 6.0 * t) * (self.y[i] - self.y[i + 1]) / h
            + (3.0 * t * t - 4.0 * t + 1.0) * self.m[i]
            + (3.0 * t * t - 2.0 * t) * self.m[i + 1]
    }
}

/// 端点的斜率：三点公式，限制在不破坏单调的范围内
fn end_slope(h0: f64, h1: f64, d0: f64, d1: f64) -> f64 {
    let m = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
    if m * d0 <= 0.0 {
        0.0
    } else if d0 * d1 <= 0.0 && m.abs() > 3.0 * d0.abs() {
        3.0 * d0
    } else {
        m
    }
}

/// 曲线查找表的格数
pub const CURVE_STEPS: usize = 1024;
const CURVE_GAMMA: f64 = 2.2;

/// 一个通道的查找表：整体曲线之后接这个通道的曲线。
#[derive(Clone, Debug, PartialEq)]
pub struct CurveTable {
    /// 第 k 项是输入 c = (k / N)² 时的 √输出
    v: Vec<f32>,
    /// c = 1 处的输出和（线性值对线性值的）斜率：比 1 亮的部分按直线接下去，高光不截断
    end: f32,
    slope: f32,
}

impl CurveTable {
    fn new(rgb: &MonotoneCurve, channel: &MonotoneCurve) -> Self {
        let v = (0..=CURVE_STEPS)
            .map(|k| {
                let e = (k as f64 / CURVE_STEPS as f64).powf(2.0 / CURVE_GAMMA);
                channel.eval(rgb.eval(e)).powf(CURVE_GAMMA / 2.0) as f32
            })
            .collect();
        let y = channel.eval(rgb.eval(1.0));
        let slope = rgb.slope(1.0) * channel.slope(rgb.eval(1.0)) * y.powf(CURVE_GAMMA - 1.0);
        Self { v, end: y.powf(CURVE_GAMMA) as f32, slope: slope as f32 }
    }

    pub fn apply(&self, c: f32) -> f32 {
        if c <= 0.0 {
            // 负值（色域外的颜色）只跟着黑点平移
            return self.v[0] * self.v[0] + c;
        }
        if c >= 1.0 {
            return (self.end + (c - 1.0) * self.slope).max(0.0);
        }
        let u = c.sqrt() * CURVE_STEPS as f32;
        let i = (u as usize).min(CURVE_STEPS - 1);
        let r = self.v[i] + (self.v[i + 1] - self.v[i]) * (u - i as f32);
        r * r
    }
}

fn curve_tables(c: &Curves) -> [Option<CurveTable>; 3] {
    let rgb = MonotoneCurve::new(&c.rgb);
    [0, 1, 2].map(|i| {
        let channel = MonotoneCurve::new(&c.channels[i]);
        (!(rgb.is_identity() && channel.is_identity())).then(|| CurveTable::new(&rgb, &channel))
    })
}

// ---------- 感知刻度（OKLab） ----------

/// 工作空间 → 锥体响应。由 OKLab 公布的 XYZ 矩阵乘 Rec.2020 的矩阵得到，每行归一（和为 1），灰的三个响应相等。
const TO_LMS: Mat3 = [
    [0.616_755_8, 0.360_198_4, 0.023_045_81],
    [0.265_133_06, 0.635_839_4, 0.099_027_57],
    [0.100_102_63, 0.203_906_52, 0.695_990_85],
];
const FROM_LMS: Mat3 = [
    [2.139_906_7, -1.246_389_5, 0.106_482_78],
    [-0.884_735_8, 2.163_231, -0.278_495_1],
    [-0.048_573_75, -0.454_503_14, 1.503_076_9],
];
/// 锥体响应的立方根 → L、a、b
const TO_LAB: Mat3 = [
    [0.210_454_26, 0.793_617_8, -0.004_072_047],
    [1.977_998_5, -2.428_592_2, 0.450_593_7],
    [0.025_904_025, 0.782_771_75, -0.808_675_8],
];
/// L、a、b → 立方根；第一列都是 1，只存后两列
const FROM_LAB: [[f32; 2]; 3] =
    [[0.396_337_8, 0.215_803_76], [-0.105_561_34, -0.063_854_17], [-0.089_484_185, -1.291_485_5]];

/// 立方根，负数保持符号。先用位运算估一个，再做两次三阶迭代；只有加减乘除，各平台逐位相同。
fn cbrt(x: f32) -> f32 {
    let a = x.abs();
    if a.is_nan() || a <= 1e-30 {
        return 0.0;
    }
    let mut y = f32::from_bits(a.to_bits() / 3 + 0x2a51_37a0);
    for _ in 0..2 {
        let y3 = y * y * y;
        y *= (y3 + 2.0 * a) / (2.0 * y3 + a);
    }
    y.copysign(x)
}

/// 工作空间（线性）→ 感知刻度的（明度、a、b）。灰的 a、b 为 0，灰的明度是亮度的立方根。
pub fn to_lab(c: [f32; 3]) -> [f32; 3] {
    color::apply(&TO_LAB, color::apply(&TO_LMS, c).map(cbrt))
}

pub fn from_lab([l, a, b]: [f32; 3]) -> [f32; 3] {
    if a == 0.0 && b == 0.0 {
        // 灰：三个通道严格相等
        return [l * l * l; 3];
    }
    let lms = FROM_LAB.map(|m| {
        let v = l + m[0] * a + m[1] * b;
        v * v * v
    });
    color::apply(&FROM_LMS, lms)
}

// ---------- 按色相的查找表（HSL、黑白共用） ----------

/// 色相一圈分多少格
pub const HUE_STEPS: usize = 1024;

/// 八种颜色在 sRGB 编码值里的代表色，它们在感知刻度上的色相就是各段的中心
const BAND_COLORS: [[f32; 3]; BANDS] = [
    [1.0, 0.0, 0.0],
    [1.0, 0.5, 0.0],
    [1.0, 1.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, 1.0, 1.0],
    [0.0, 0.0, 1.0],
    [0.5, 0.0, 1.0],
    [1.0, 0.0, 1.0],
];

/// 色相拉到头时朝相邻颜色挪多远（占两者间隔的几份）。过渡最陡处的斜率是 1.5，所以两种颜色的转角之差
/// 不超过间隔的 1 / 1.5 时，输出的色相才不会倒退；相邻两种颜色对着拉时，两边的转角合起来也按这个数限制
const HUE_REACH: f64 = 0.6;
/// 明亮度拉到头时明度乘 2^±0.4，相当于亮度 ±1.2 档
const HSL_LUMINANCE: f64 = 0.4;
/// 黑白混合器拉到头时明度乘 2^±0.5，相当于亮度 ±1.5 档
const BW_LUMINANCE: f64 = 0.5;
/// 鲜艳程度（色度 / 明度）到这个值时，按颜色调亮度完全起作用；灰色不起作用，中间平滑过渡
const VIVID: f32 = 0.1;

/// 工作空间的一种颜色在感知刻度上的色相（弧度，−π～π）和色度
fn lab_hue(srgb: [f32; 3]) -> (f64, f64) {
    let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
    let [_, a, b] = to_lab(color::apply(&m, srgb.map(color::srgb_decode)));
    (f64::from(b).atan2(f64::from(a)), f64::from(a).hypot(f64::from(b)))
}

/// 八段的中心（弧度，从红开始递增，一圈之内）
pub fn band_centers() -> [f64; BANDS] {
    let red = lab_hue(BAND_COLORS[0]).0;
    BAND_COLORS.map(|c| red + (lab_hue(c).0 - red).rem_euclid(2.0 * PI))
}

/// 色相 `h` 处八种颜色的权重：落在两个中心之间，只有这两种颜色的权重不为 0，平滑过渡，和为 1
pub fn band_weights(centers: &[f64; BANDS], h: f64) -> [f64; BANDS] {
    let h = (h - centers[0]).rem_euclid(2.0 * PI) + centers[0];
    let i = centers.iter().rposition(|&c| c <= h).unwrap_or(0);
    let next = if i + 1 < BANDS { centers[i + 1] } else { centers[0] + 2.0 * PI };
    let t = ((h - centers[i]) / (next - centers[i])).clamp(0.0, 1.0);
    let s = t * t * (3.0 - 2.0 * t);
    let mut w = [0.0; BANDS];
    w[i] = 1.0 - s;
    w[(i + 1) % BANDS] = s;
    w
}

/// 平面上的方向 → 0～4 的位置。随角度单调，只用一次除法，不用反三角函数
fn diamond(a: f32, b: f32) -> f32 {
    let s = a.abs() + b.abs();
    if s.is_nan() || s <= 1e-12 {
        return 0.0;
    }
    let r = b / s;
    if a < 0.0 {
        2.0 - r
    } else if b >= 0.0 {
        r
    } else {
        4.0 + r
    }
}

/// `diamond` 的反函数：位置 → 角度（弧度）
fn diamond_angle(p: f64) -> f64 {
    let (a, b) = match p {
        p if p <= 1.0 => (1.0 - p, p),
        p if p <= 3.0 => (1.0 - p + 2.0 * (p - 2.0).max(0.0), 2.0 - p),
        p => (p - 3.0, p - 4.0),
    };
    b.atan2(a)
}

/// 每格四个数：（a、b）要乘的旋转加缩放（复数的实部、虚部）、明度增量、黑白的明度增量
fn hue_table(hsl: &Hsl, bw: &BlackWhite) -> Vec<[f32; 4]> {
    let centers = band_centers();
    let gap = |i: usize| (centers[(i + 1) % BANDS] - centers[i]).rem_euclid(2.0 * PI);
    // 每种颜色的色相最多挪多少弧度
    let mut turn: [f64; BANDS] = std::array::from_fn(|i| {
        let h = signed(hsl.hue[i]);
        h * HUE_REACH * if h > 0.0 { gap(i) } else { gap((i + BANDS - 1) % BANDS) }
    });
    // 相邻两种颜色对着拉（前一种往后、后一种往前），合起来超过上限时按比例缩小，否则中间一段会翻折。
    // 一种颜色往后挪只和后一种冲突、往前挪只和前一种冲突，所以每一对各缩各的，互不影响
    for i in 0..BANDS {
        let j = (i + 1) % BANDS;
        let (limit, both) = (HUE_REACH * gap(i), turn[i] - turn[j]);
        if turn[i] > 0.0 && turn[j] < 0.0 && both > limit {
            turn[i] *= limit / both;
            turn[j] *= limit / both;
        }
    }
    let mut out: Vec<[f32; 4]> = (0..HUE_STEPS)
        .map(|k| {
            let w = band_weights(&centers, diamond_angle(k as f64 * 4.0 / HUE_STEPS as f64));
            let sum = |f: &dyn Fn(usize) -> f64| -> f64 { (0..BANDS).map(|i| w[i] * f(i)).sum() };
            let angle = sum(&|i| turn[i]);
            let scale = 1.0 + sum(&|i| signed(hsl.saturation[i]));
            let lum = (HSL_LUMINANCE * sum(&|i| signed(hsl.luminance[i]))).exp2() - 1.0;
            let gray = (BW_LUMINANCE * sum(&|i| signed(bw.mix[i]))).exp2() - 1.0;
            [(scale * angle.cos()) as f32, (scale * angle.sin()) as f32, lum as f32, gray as f32]
        })
        .collect();
    out.push(out[0]);
    out
}

// ---------- 颜色分级 ----------

/// 浓度拉到头时加上的色度
const GRADE_CHROMA: f64 = 0.12;
/// 明亮度拉到头时明度乘 2^±0.23，相当于亮度 ±0.7 档。上限由 [`GRADE_MIN_WIDTH`] 决定：再大的话，
/// 中间调拉到最亮、高光压到最暗时过渡段里会亮的反而比暗的暗
const GRADE_LUMINANCE: f64 = 0.23;
/// 平衡为 0 时，阴影和中间调、中间调和高光的分界（明度；中灰是 0.565）
const GRADE_SPLIT: [f64; 2] = [0.395, 0.735];
/// 平衡拉到头时两个分界一起挪多少
const GRADE_BALANCE: f64 = 0.2;
/// 过渡的半宽：混合 0 时 0.25，100 时 0.4
const GRADE_WIDTH: (f64, f64) = (0.25, 0.15);
/// 过渡段最窄这么宽（明度）。分界被平衡推到两头时也不能更窄，否则灰阶会反转
const GRADE_MIN_WIDTH: f64 = 0.5;
/// 明度低于它时染色平滑减到 0，纯黑不染色
const GRADE_BLACK: f32 = 0.25;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct GradeTable {
    /// 阴影、中间调、高光、全局：（a、b、明亮度的档数）
    range: [[f32; 3]; 4],
    /// 两个分界：（过渡的起点，1 / 过渡的宽度）
    split: [[f32; 2]; 2],
}

fn hue_color(degrees: f64) -> [f32; 3] {
    let h = (degrees / 60.0).rem_euclid(6.0);
    [0.0, 4.0, 2.0].map(|k: f64| {
        let x = (h + k).rem_euclid(6.0);
        ((x - 3.0).abs() - 1.0).clamp(0.0, 1.0) as f32
    })
}

fn grade_table(g: &Grading) -> GradeTable {
    let mut out = GradeTable::default();
    for i in 0..4 {
        let deg = if g.hue[i].is_finite() { f64::from(g.hue[i]) } else { 0.0 };
        let (angle, _) = lab_hue(hue_color(deg));
        let c = positive(g.saturation[i]) * GRADE_CHROMA;
        out.range[i] =
            [(c * angle.cos()) as f32, (c * angle.sin()) as f32, (GRADE_LUMINANCE * signed(g.luminance[i])) as f32];
    }
    let half = GRADE_WIDTH.0 + GRADE_WIDTH.1 * positive(g.blending);
    for (i, center) in GRADE_SPLIT.iter().enumerate() {
        let c = center - GRADE_BALANCE * signed(g.balance);
        // 过渡段收在 0～1 之内，所以纯白完全不受阴影一段影响，纯黑完全不受高光一段影响
        let a = (c - half).clamp(0.0, 1.0 - GRADE_MIN_WIDTH);
        let b = (c + half).clamp(GRADE_MIN_WIDTH, 1.0);
        out.split[i] = [a as f32, (1.0 / (b - a)) as f32];
    }
    out
}

fn ramp(x: f32, [start, inv]: [f32; 2]) -> f32 {
    let t = ((x - start) * inv).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---------- 颗粒 ----------

/// 数量 100 时，中间调的编码值起伏的标准差
const GRAIN_STRENGTH: f64 = 0.08;
/// 颗粒大小 0 时一粒约 1 个原图像素，100 时约 6 个
const GRAIN_SIZE_RATIO: f64 = 6.0;
/// 粗糙度带来的成团的大颗粒比基本颗粒大多少倍
const GRAIN_CLUMP: f64 = 2.5;
const GRAIN_SEEDS: [u32; 3] = [0x5a17_0b2d, 0x1c4e_93f7, 0x7d31_6ac5];
/// 两层格点各转一个角度，看不出横平竖直的纹路：（余弦、正弦）
const GRAIN_TURN: [[f32; 2]; 2] = [[0.891_006_5, 0.453_990_5], [0.707_106_77, -0.707_106_77]];

/// 颗粒的系数，还没有考虑这次画面缩小了多少
#[derive(Clone, Copy, Debug, PartialEq)]
struct GrainSpec {
    /// 基本颗粒、成团颗粒的格子大小（原图像素）
    cell: [f64; 2],
    /// 基本颗粒、单个像素的细颗粒、成团颗粒的强度（编码值的标准差）
    weight: [f64; 3],
}

/// 颗粒在这次画面上的系数。预览是缩小图：一个预览像素盖住好几个原图像素，颗粒被平均掉一部分，
/// 强度按算出来的比例减小，这样预览和"导出后缩小"的颗粒明显程度相同。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GrainView {
    inv_cell: [f32; 2],
    weight: [f32; 3],
}

fn grain_spec(g: &Grain) -> GrainSpec {
    let base = GRAIN_SIZE_RATIO.powf(positive(g.size));
    let r = positive(g.roughness);
    let mix = [1.0, 0.8 * r, 0.6 * r];
    let norm = GRAIN_STRENGTH * positive(g.amount) / mix.iter().map(|v| v * v).sum::<f64>().sqrt();
    GrainSpec { cell: [base, base * GRAIN_CLUMP], weight: mix.map(|v| v * norm) }
}

/// `pitch` 个相邻的原图像素平均以后，颗粒的方差剩多少（一个方向上）。`cell` 是格子大小，0 表示各像素互不相关
fn averaged(pitch: f64, cell: f64) -> f64 {
    if pitch.is_nan() || pitch <= 1.0 {
        return 1.0;
    }
    let mut sum = 1.0;
    let mut k = 1.0;
    while k < pitch && k < 4.0 * cell {
        sum += 2.0 * (1.0 - k / pitch) * (-(k / cell).powi(2)).exp();
        k += 1.0;
    }
    sum / pitch
}

impl GrainSpec {
    fn view(&self, pitch: [f64; 2]) -> GrainView {
        let keep = |cell: f64| (averaged(pitch[0], cell) * averaged(pitch[1], cell)).sqrt();
        let k = [keep(self.cell[0]), keep(0.0), keep(self.cell[1])];
        GrainView {
            inv_cell: self.cell.map(|c| (1.0 / c) as f32),
            weight: std::array::from_fn(|i| (self.weight[i] * k[i]) as f32),
        }
    }
}

/// 格点 (x, y) 上的固定随机数，均匀分布、均值 0、方差 1。只由坐标和种子决定，没有状态
fn grain_hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9e37_79b1).wrapping_add((y as u32).wrapping_mul(0x85eb_ca77)) ^ seed;
    h = (h ^ (h >> 16)).wrapping_mul(0x85eb_ca6b);
    h = (h ^ (h >> 13)).wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    ((h >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0) * 1.732_050_8
}

/// 平滑的颗粒场：格点上的随机数按二次 B 样条混合，再除以权重的平方和开方，处处方差为 1
fn grain_field(x: f32, y: f32, inv: f32, turn: [f32; 2], seed: u32) -> f32 {
    let (u, v) = ((x * turn[0] + y * turn[1]) * inv, (y * turn[0] - x * turn[1]) * inv);
    let (fu, fv) = (u.floor(), v.floor());
    let spline = |t: f32| [0.5 * (1.0 - t) * (1.0 - t), 0.75 - (t - 0.5) * (t - 0.5), 0.5 * t * t];
    let (wu, wv) = (spline(u - fu), spline(v - fv));
    let (iu, iv) = (fu as i32, fv as i32);
    let mut sum = 0.0;
    for (j, b) in wv.iter().enumerate() {
        for (i, a) in wu.iter().enumerate() {
            sum += a * b * grain_hash(iu + i as i32 - 1, iv + j as i32 - 1, seed);
        }
    }
    let square = |w: [f32; 3]| w[0] * w[0] + w[1] * w[1] + w[2] * w[2];
    sum / (square(wu) * square(wv)).sqrt()
}

/// 归一化坐标 → 原图像素的编号。加一点偏移：预览正好缩小整数倍时，像素中心落在两个原图像素的交界上，
/// 不偏一点的话 CPU 和 GPU 的末位误差会让它们取到不同的像素
fn source_pixel(u: f32, size: f32) -> f32 {
    (u * size + 0.01).floor()
}

impl GrainView {
    /// (u, v) 是像素中心的归一化坐标，`size` 是原图宽高
    pub fn apply(&self, c: [f32; 3], u: f32, v: f32, size: [f32; 2]) -> [f32; 3] {
        let y = color::luminance(c);
        if !(y > 0.0 && y < 1.0) {
            return c;
        }
        let (px, py) = (source_pixel(u, size[0]), source_pixel(v, size[1]));
        let mut n = self.weight[0] * grain_field(px, py, self.inv_cell[0], GRAIN_TURN[0], GRAIN_SEEDS[0]);
        // 粗糙度为 0 时后两层没有份量，不用算
        if self.weight[1] != 0.0 {
            n += self.weight[1] * grain_hash(px as i32, py as i32, GRAIN_SEEDS[1]);
        }
        if self.weight[2] != 0.0 {
            n += self.weight[2] * grain_field(px, py, self.inv_cell[1], GRAIN_TURN[1], GRAIN_SEEDS[2]);
        }
        // 中间调最明显，纯黑和纯白没有颗粒
        let g = y.powf(1.0 / CURVE_GAMMA as f32);
        let k = (g + n * 4.0 * g * (1.0 - g)).max(0.0).powf(CURVE_GAMMA as f32) / y;
        c.map(|v| v * k)
    }
}

// ---------- 编译和逐像素 ----------

/// 第二批工具在图层标志里的位（接在 `adjust.rs` 的后面）
pub const FLAG_TINT: u32 = 16;
pub const FLAG_CURVE: u32 = 32;
pub const FLAG_HSL: u32 = 64;
pub const FLAG_BW: u32 = 128;
pub const FLAG_GRADING: u32 = 256;
pub const FLAG_GRAIN: u32 = 512;
/// 要用到 [`Tools`] 的全部位
pub const FLAG_TOOLS: u32 = FLAG_TINT | FLAG_CURVE | FLAG_HSL | FLAG_BW | FLAG_GRADING | FLAG_GRAIN;
const FLAG_LAB: u32 = FLAG_HSL | FLAG_BW | FLAG_GRADING;

/// 一个图层用到的第二批工具，编译好的系数和表。没用到的部分是空的。
#[derive(Clone, Debug, PartialEq)]
pub struct Tools {
    tint: f32,
    curves: [Option<CurveTable>; 3],
    hue: Vec<[f32; 4]>,
    bw: f32,
    grade: GradeTable,
    grain: Option<GrainSpec>,
}

/// 一层里第二批工具的参数；没有的项不处理
#[derive(Clone, Copy, Debug, Default)]
pub struct ToolParams<'a> {
    pub calibration: Option<&'a Calibration>,
    pub curves: Option<&'a Curves>,
    pub hsl: Option<&'a Hsl>,
    pub black_white: Option<&'a BlackWhite>,
    pub grading: Option<&'a Grading>,
    pub grain: Option<&'a Grain>,
}

impl Tools {
    /// 编译，返回系数和用到的标志位。原色校准的矩阵不在这里（并进白平衡的矩阵，见 [`calibration_matrix`]）。
    /// 全部不起作用时返回 `None`：没用到的工具不占任何时间。
    pub fn compile(p: ToolParams) -> Option<(Self, u32)> {
        let mut t = Self {
            tint: 0.0,
            curves: [None, None, None],
            hue: Vec::new(),
            bw: 0.0,
            grade: GradeTable::default(),
            grain: None,
        };
        let mut flags = 0;
        if let Some(c) = p.calibration {
            t.tint = signed(c.shadow_tint) as f32;
            flags |= if t.tint != 0.0 { FLAG_TINT } else { 0 };
        }
        if let Some(c) = p.curves {
            t.curves = curve_tables(c);
            flags |= if t.curves.iter().any(Option::is_some) { FLAG_CURVE } else { 0 };
        }
        let hsl = p.hsl.filter(|h| **h != Hsl::default());
        let bw = p.black_white.filter(|b| positive(b.amount) > 0.0);
        if hsl.is_some() || bw.is_some() {
            t.hue = hue_table(&hsl.copied().unwrap_or_default(), &bw.copied().unwrap_or_default());
            flags |= if hsl.is_some() { FLAG_HSL } else { 0 };
        }
        if let Some(b) = bw {
            t.bw = positive(b.amount) as f32;
            flags |= FLAG_BW;
        }
        if let Some(g) = p.grading {
            t.grade = grade_table(g);
            // 浓度和明亮度都是 0 时，色相、混合、平衡怎么设都不起作用
            flags |= if t.grade.range.iter().flatten().any(|v| *v != 0.0) { FLAG_GRADING } else { 0 };
        }
        if let Some(g) = p.grain.filter(|g| positive(g.amount) > 0.0) {
            t.grain = Some(grain_spec(g));
            flags |= FLAG_GRAIN;
        }
        (flags != 0).then_some((t, flags))
    }

    /// 内容的指纹，图层结果缓存用
    pub fn hash_into(&self, h: &mut impl Hasher) {
        for v in self.gpu_block(&GrainView::default()) {
            h.write_u32(v.to_bits());
        }
        if let Some(g) = &self.grain {
            for v in g.cell.iter().chain(&g.weight) {
                h.write_u64(v.to_bits());
            }
        }
    }

    /// 颗粒在这次画面上的系数。`pitch` 是一个画面像素横竖各盖住多少个原图像素
    pub fn grain_view(&self, pitch: [f64; 2]) -> GrainView {
        self.grain.map_or_else(GrainView::default, |g| g.view(pitch))
    }

    /// 阴影色调：只在暗部，亮度不变
    pub fn shadow_tint(&self, c: [f32; 3]) -> [f32; 3] {
        let y = color::luminance(c);
        if y >= TINT_END {
            return c;
        }
        let g = y.max(0.0).powf(1.0 / CURVE_GAMMA as f32);
        let w = 1.0 - ramp(g, [0.0, 1.0 / TINT_RANGE]);
        if w <= 0.0 {
            return c;
        }
        let k = self.tint * w;
        [c[0] * (1.0 + k * TINT_RED_BLUE), c[1] * (1.0 - k * TINT_GREEN), c[2] * (1.0 + k * TINT_RED_BLUE)]
    }

    pub fn curve(&self, c: [f32; 3]) -> [f32; 3] {
        [0, 1, 2].map(|i| self.curves[i].as_ref().map_or(c[i], |t| t.apply(c[i])))
    }

    fn hue_at(&self, a: f32, b: f32) -> [f32; 4] {
        let p = diamond(a, b) * (HUE_STEPS as f32 / 4.0);
        let i = (p as usize).min(HUE_STEPS - 1);
        let t = p - i as f32;
        let (u, v) = (&self.hue[i], &self.hue[i + 1]);
        [0, 1, 2, 3].map(|k| u[k] + (v[k] - u[k]) * t)
    }

    /// 感知刻度上的三种：HSL → 黑白 → 颜色分级，只换一次过去、一次回来。`flags` 里没有的不做。
    pub fn lab(&self, flags: u32, c: [f32; 3]) -> [f32; 3] {
        let [mut l, mut a, mut b] = to_lab(c);
        let mut touched = false;
        let vivid = |l: f32, a: f32, b: f32| ramp((a * a + b * b).sqrt() / l.max(0.2), [0.0, 1.0 / VIVID]);
        if flags & FLAG_HSL != 0 {
            let [p, q, lum, _] = self.hue_at(a, b);
            // 没调到的颜色原样返回，一位都不差
            if p != 1.0 || q != 0.0 || lum != 0.0 {
                let k = 1.0 + lum * vivid(l, a, b);
                (l, a, b) = (l * k, (a * p - b * q) * k, (a * q + b * p) * k);
                touched = true;
            }
        }
        if flags & FLAG_BW != 0 {
            let k = 1.0 + self.hue_at(a, b)[3] * vivid(l, a, b) * self.bw;
            let keep = 1.0 - self.bw;
            (l, a, b) = (l * k, a * k * keep, b * k * keep);
            touched = true;
        }
        if flags & FLAG_GRADING != 0 {
            let g = &self.grade;
            let x = l.clamp(0.0, 1.0);
            let (low, high) = (ramp(x, g.split[0]), ramp(x, g.split[1]));
            let w = [1.0 - low, low - high, high, 1.0];
            let sum = |k: usize| w[0] * g.range[0][k] + w[1] * g.range[1][k] + w[2] * g.range[2][k] + g.range[3][k];
            let lum = sum(2);
            if lum != 0.0 {
                let k = lum.exp2();
                (l, a, b) = (l * k, a * k, b * k);
            }
            let fade = ramp(l, [0.0, 1.0 / GRADE_BLACK]);
            (a, b) = (a + fade * sum(0), b + fade * sum(1));
            touched = true;
        }
        if touched { from_lab([l, a, b]) } else { c }
    }

    /// 有没有感知刻度上的三种（HSL、黑白、颜色分级）
    pub fn has_lab(flags: u32) -> bool {
        flags & FLAG_LAB != 0
    }

    /// 给 GPU 的一段连续的数，布局见 `pipeline.wgsl` 里的 `T_*` 常量
    pub fn gpu_block(&self, grain: &GrainView) -> Vec<f32> {
        let mut v = Vec::with_capacity(GPU_BLOCK);
        v.extend([self.tint, self.bw]);
        v.extend(self.grade.range.iter().flatten());
        v.extend(self.grade.split.iter().flatten());
        v.extend(grain.inv_cell);
        v.extend(grain.weight);
        v.resize(GPU_HUE, 0.0);
        v.extend(self.hue.iter().flatten());
        v.resize(GPU_CURVE, 0.0);
        for (i, c) in self.curves.iter().enumerate() {
            if let Some(t) = c {
                v.extend([1.0, t.end, t.slope]);
                v.extend(&t.v);
            }
            v.resize(GPU_CURVE + (i + 1) * GPU_CURVE_LEN, 0.0);
        }
        v
    }
}

const GPU_HUE: usize = 24;
const GPU_CURVE: usize = GPU_HUE + (HUE_STEPS + 1) * 4;
const GPU_CURVE_LEN: usize = 3 + CURVE_STEPS + 1;
const GPU_BLOCK: usize = GPU_CURVE + 3 * GPU_CURVE_LEN;

#[cfg(test)]
mod tests;
