//! 九种混合模式和"蒙版 × 不透明度"的合成。与 `pipeline.wgsl` 的 `blend` 逐项对应。
//!
//! - 正常、变暗、变亮、颜色、明度：在工作空间（线性 Rec.2020）里算；颜色和明度用 W3C 的
//!   SetLum，亮度系数取工作空间的，只把负值拉回（高光不截断）。
//! - 正片叠底、滤色、叠加、柔光：先把两边用 sRGB 的传递函数编码再算，结果解码回线性。
//!   滤色、叠加、柔光的公式只在 0～1 内有定义，编码值先截到 0～1；正片叠底不截。
//! - 合成：结果 = 下方 + (混合结果 − 下方) × 不透明度 × 蒙版。透明度通道保持下方的。

use crate::color::{LUMA, srgb_decode, srgb_encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    SoftLight,
    Darken,
    Lighten,
    Color,
    Luminosity,
}

impl BlendMode {
    pub const ALL: [BlendMode; 9] = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::SoftLight,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];

    /// 在着色器里的编号
    pub fn code(self) -> u32 {
        Self::ALL.iter().position(|&m| m == self).expect("ALL 含全部") as u32
    }

    pub fn from_code(code: u32) -> Self {
        Self::ALL.get(code as usize).copied().unwrap_or_default()
    }

    /// 稳定的英文名，金样和日志用
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Overlay => "overlay",
            Self::SoftLight => "soft_light",
            Self::Darken => "darken",
            Self::Lighten => "lighten",
            Self::Color => "color",
            Self::Luminosity => "luminosity",
        }
    }
}

fn lum(c: [f32; 3]) -> f32 {
    LUMA[0] * c[0] + LUMA[1] * c[1] + LUMA[2] * c[2]
}

/// W3C SetLum，只做下限的 ClipColor（工作空间允许超过 1）
fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    if n < 0.0 && l - n > 1e-9 {
        let k = l / (l - n);
        c.map(|v| l + (v - l) * k)
    } else {
        c
    }
}

fn enc(v: f32) -> f32 {
    srgb_encode(v.max(0.0))
}

fn soft_light(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        b - (1.0 - 2.0 * s) * b * (1.0 - b)
    } else {
        let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
        b + (2.0 * s - 1.0) * (d - b)
    }
}

/// 混合函数：b 是下方，s 是本层（都是工作空间的线性值）。
pub fn blend(mode: BlendMode, b: [f32; 3], s: [f32; 3]) -> [f32; 3] {
    let encoded = |f: &dyn Fn(f32, f32) -> f32, clamp: bool| {
        std::array::from_fn(|i| {
            let (mut eb, mut es) = (enc(b[i]), enc(s[i]));
            if clamp {
                eb = eb.min(1.0);
                es = es.min(1.0);
            }
            srgb_decode(f(eb, es))
        })
    };
    match mode {
        BlendMode::Normal => s,
        BlendMode::Multiply => encoded(&|b, s| b * s, false),
        BlendMode::Screen => encoded(&|b, s| b + s - b * s, true),
        BlendMode::Overlay => {
            encoded(&|b, s| if b <= 0.5 { 2.0 * b * s } else { 1.0 - 2.0 * (1.0 - b) * (1.0 - s) }, true)
        }
        BlendMode::SoftLight => encoded(&soft_light, true),
        BlendMode::Darken => [b[0].min(s[0]), b[1].min(s[1]), b[2].min(s[2])],
        BlendMode::Lighten => [b[0].max(s[0]), b[1].max(s[1]), b[2].max(s[2])],
        BlendMode::Color => set_lum(s, lum(b)),
        BlendMode::Luminosity => set_lum(b, lum(s)),
    }
}

/// 合成：按 "不透明度 × 蒙版"（0～1）在下方和混合结果之间插值。
pub fn composite(mode: BlendMode, below: [f32; 3], layer: [f32; 3], amount: f32) -> [f32; 3] {
    if amount <= 0.0 {
        return below;
    }
    let r = blend(mode, below, layer);
    let t = amount.min(1.0);
    std::array::from_fn(|i| below[i] + (r[i] - below[i]) * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn 编号往返() {
        for m in BlendMode::ALL {
            assert_eq!(BlendMode::from_code(m.code()), m);
        }
    }

    #[test]
    fn 中性输入的已知结果() {
        let b = [0.2, 0.5, 0.8];
        // 正片叠底白、滤色黑、叠加和柔光的中灰（编码 0.5）都不变
        assert!(close(blend(BlendMode::Multiply, b, [1.0; 3]), b));
        assert!(close(blend(BlendMode::Screen, b, [0.0; 3]), b));
        let mid = srgb_decode(0.5);
        assert!(close(blend(BlendMode::SoftLight, b, [mid; 3]), b));
        // 叠加以下方为条件，下方是中灰时结果等于本层
        let s = [0.1, 0.4, 0.7];
        assert!(close(blend(BlendMode::Overlay, [mid; 3], s), s));
        assert!(close(blend(BlendMode::Darken, b, [0.5; 3]), [0.2, 0.5, 0.5]));
        assert!(close(blend(BlendMode::Lighten, b, [0.5; 3]), [0.5, 0.5, 0.8]));
    }

    #[test]
    fn 颜色和明度互补() {
        let b = [0.6, 0.3, 0.1];
        let s = [0.1, 0.2, 0.9];
        let c = blend(BlendMode::Color, b, s);
        assert!((lum(c) - lum(b)).abs() < 1e-5);
        let l = blend(BlendMode::Luminosity, b, s);
        assert!((lum(l) - lum(s)).abs() < 1e-5);
        // 灰色本层的"颜色"模式得到同亮度的灰
        let g = blend(BlendMode::Color, b, [0.3; 3]);
        assert!((g[0] - g[2]).abs() < 1e-6);
        assert!(c.iter().chain(&l).all(|v| *v >= -1e-6));
    }

    #[test]
    fn 合成量为零不变为一等于混合() {
        let b = [0.3, 0.2, 0.1];
        let s = [0.9, 0.9, 0.1];
        for m in BlendMode::ALL {
            assert_eq!(composite(m, b, s, 0.0), b);
            assert!(close(composite(m, b, s, 1.0), blend(m, b, s)));
        }
    }
}
