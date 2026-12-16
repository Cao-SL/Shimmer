use crate::Params;

/// 由 `Params` 换算出的着色常量，CPU 和 GPU 共用同一份，保证两边输入相同。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Shade {
    pub gain: f32,
    pub slope: f32,
    pub sat: f32,
    _pad: f32,
}

impl Shade {
    /// 超出范围的参数收到范围内，NaN 当作不调整。
    pub fn new(p: &Params) -> Self {
        let limit = |v: f32, max: f32| if v.is_nan() { 0.0 } else { v.clamp(-max, max) };
        Self {
            gain: limit(p.exposure, 16.0).exp2(),
            slope: 1.0 + limit(p.contrast, 1.0),
            sat: 1.0 + limit(p.saturation, 1.0),
            _pad: 0.0,
        }
    }
}
