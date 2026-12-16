use serde::{Deserialize, Serialize};

/// 本需求唯一的调整：曝光。全为 0 时只做色彩编码。
///
/// 这是内核内部的参数，不是契约；编辑操作的正式定义和登记表在 N05 的 `shimmer-contract` 里。
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Params {
    /// 曝光，单位 EV。超出 [-`MAX_EV`, `MAX_EV`] 的收到范围内，NaN 当作 0。
    pub exposure: f32,
}

impl Params {
    pub const MAX_EV: f32 = 16.0;
}

/// 由 `Params` 换算出的着色常量，CPU 和 GPU 共用同一份，保证两边输入相同。
/// 布局与 shader.wgsl 的 `Shade` 相同。
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Shade {
    pub gain: f32,
    _pad: [f32; 3],
}

impl Shade {
    pub fn new(p: &Params) -> Self {
        let ev = if p.exposure.is_nan() { 0.0 } else { p.exposure.clamp(-Params::MAX_EV, Params::MAX_EV) };
        Self { gain: ev.exp2(), _pad: [0.0; 3] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 坏参数收到范围内() {
        for (ev, gain) in
            [(0.0, 1.0), (1.0, 2.0), (-1.0, 0.5), (f32::NAN, 1.0), (1e30, 65536.0), (f32::NEG_INFINITY, 1.0 / 65536.0)]
        {
            assert_eq!(Shade::new(&Params { exposure: ev }).gain, gain, "{ev}");
        }
    }
}
