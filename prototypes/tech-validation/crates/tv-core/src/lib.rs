//! 技术验证用的最小图像核心。接口固定，供 tv-cli 和 app 调用；实现可以改。
mod auto;
mod compare;
mod cpu;
mod gpu;
mod params;

pub use auto::AutoRenderer;
pub use compare::{Diff, check_params, compare, extreme_image};
pub use cpu::CpuRenderer;
pub use gpu::{AdapterChoice, AdapterInfo, Fault, FaultInjector, GpuRenderer};
use serde::{Deserialize, Serialize};

/// 线性光 sRGB 基色的 RGBA f32 图，`data.len() == width * height * 4`。
#[derive(Clone)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

/// 8 位 sRGB 编码的 RGBA 图，可直接交给网页画布。
#[derive(Clone)]
pub struct Rgba8Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// 三步调整，按曝光、曲线、饱和度的固定顺序执行。全为 0 时等于不调整。
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Params {
    /// 曝光，单位 EV
    pub exposure: f32,
    /// 曲线对比度，-1..=1
    pub contrast: f32,
    /// 饱和度，-1..=1
    pub saturation: f32,
}

pub trait Renderer: Send {
    /// 设置原图。允许较慢，可在这里预先生成缩小版本。
    fn set_source(&mut self, image: &LinearImage) -> anyhow::Result<()>;
    /// 按长边像素数渲染预览，输出不放大超过原图。
    fn render(&mut self, params: &Params, long_edge: u32) -> anyhow::Result<Rgba8Image>;
    /// 给结果文件用的名称，如 "cpu"、"gpu: <显卡型号>"。
    fn name(&self) -> String;
}

/// 按长边缩放后的尺寸，不放大。
pub fn fit_size(width: u32, height: u32, long_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= long_edge {
        return (width, height);
    }
    let f = long_edge as f64 / long as f64;
    (
        ((width as f64 * f).round() as u32).max(1),
        ((height as f64 * f).round() as u32).max(1),
    )
}

/// 合成测试图：渐变加细节加噪点，含少量超过 1.0 的高光。同样参数每次结果相同。
pub fn synthetic_image(width: u32, height: u32, seed: u64) -> LinearImage {
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    };
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        let v = y as f32 / height as f32;
        for x in 0..width {
            let u = x as f32 / width as f32;
            let ring = (((u - 0.5).hypot(v - 0.5) * 120.0).sin() * 0.5 + 0.5) * 0.25;
            let n = (next() - 0.5) * 0.02;
            data.extend_from_slice(&[
                (u * 1.2 + ring + n).max(0.0),
                (v * 0.9 + ring * 0.5 + n).max(0.0),
                ((1.0 - u) * 0.7 + n).max(0.0),
                1.0,
            ]);
        }
    }
    LinearImage {
        width,
        height,
        data,
    }
}
