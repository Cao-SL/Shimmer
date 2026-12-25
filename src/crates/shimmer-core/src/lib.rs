//! 浮光图像内核。与平台无关：这里不得出现 Windows 或 macOS 专用的代码（铁律 5）。
//!
//! 本需求（N04）只有最小的一条通路：程序生成测试图 → 生成预览用的缩小图 → 曝光 → 8 位 sRGB。
//! 曝光有两种实现：GPU（`shader.wgsl`）和 CPU（`cpu.rs`），算法一一对应，CPU 版是正确性的标准答案。
//! 没有可用显卡或显卡出错时，[`AutoRenderer`] 自动改用 CPU，不退出。
//!
//! 照片解码、色彩管线、图层合成和分块处理在 N05、N06。
//!
//! N06（`CORE-20261216-02`）新增的三段管线在下面这些模块里，设计见 `docs/02-设计/CORE-图像内核.md`：
//! `color`（色彩数学）、`source`（照片源和缩小图）、`adjust`（调整算法）、`tools`（第二批调色工具）、`blend`（混合模式）、
//! `mask`（蒙版）、`output`（观感和输出转换）、`doc`（契约编辑文档 → 内核）、`viewer`（契约的看图和量数）、`pipeline`（CPU 管线）、
//! `gpu_pipeline`（GPU 管线）、`measure`（量出来的数）、`compare`（图像差异）、`synth`（测试图）。
//! 上面 N04 的 `Renderer` 一组暂时保留，第二段接入应用外壳时替换。
mod auto;
mod cpu;
mod gpu;
mod image;
mod params;
mod proxy;
mod test_image;

pub mod adjust;
pub mod blend;
pub mod color;
pub mod compare;
pub mod doc;
pub mod gpu_pipeline;
pub mod mask;
pub mod measure;
pub mod output;
pub mod pipeline;
pub mod source;
pub mod synth;
pub mod tools;
pub mod viewer;

pub use pipeline::RENDER_VERSION;

pub use auto::AutoRenderer;
pub use cpu::CpuRenderer;
pub use gpu::{AdapterChoice, AdapterInfo, GpuRenderer};
pub use image::{LinearImage, Rgba8Image, fit_size};
pub use params::Params;
pub use proxy::{PREVIEW_LEVELS, PreviewSource};
pub use test_image::{MAX_TEST_IMAGE_PIXELS, TEST_IMAGE_SIZE, test_image};

/// 渲染器：把预览源按参数渲染成 8 位 sRGB 的预览图。
pub trait Renderer: Send {
    /// 设置预览源。允许较慢（GPU 版要上传）。
    fn set_source(&mut self, source: std::sync::Arc<PreviewSource>) -> anyhow::Result<()>;
    /// 按长边像素数渲染预览。实际尺寸取不小于请求的最小一级缩小图，没有就取最大一级。
    fn render(&mut self, params: &Params, long_edge: u32) -> anyhow::Result<Rgba8Image>;
    /// 给界面和日志用的名称，如 "CPU"、"GPU：<显卡型号>"。
    fn name(&self) -> String;
}
