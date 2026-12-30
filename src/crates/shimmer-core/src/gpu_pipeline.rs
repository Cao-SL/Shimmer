//! 三段管线的 GPU 版（`pipeline.wgsl`），以及出错时自动改用 CPU 的 [`AutoPipeline`]。
//!
//! 一次渲染一个计算调度：每个像素从下到上做完所有图层，再加观感、做输出转换。
//! 输入是 CPU 从缩小图取好的那一块（[`Pyramid::view`]），每次上传；常驻显存的缩小图和
//! GPU 端取样是以后的性能优化，不改变结果。

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use bytemuck::{Pod, Zeroable};
use wgpu::BufferUsages as Usage;

use crate::adjust::{FLAG_PIXELS, LayerUniform};
use crate::gpu::{AdapterChoice, AdapterInfo, describe, enumerate, instance};
use crate::output::{CUBE_SIZE, CURVE_SIZE, NeutralLook, OutputTransform};
use crate::pipeline::{CpuPipeline, Prepared, View, grain_views};
use crate::source::{Plane, Pyramid, Region};
use crate::tools::FLAG_TOOLS;

const WAIT_LIMIT: Duration = Duration::from_secs(60);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    width: u32,
    height: u32,
    layer_count: u32,
    raw_look: u32,
    region: [f32; 4],
    out_kind: u32,
    curve_size: u32,
    cube_size: u32,
    look_gain: f32,
    out_m: [[f32; 4]; 3],
    // 中性显示曲线（output.rs 的 `NeutralLook`）
    look_a: f32,
    look_ad: f32,
    look_k: f32,
    look_neg_inv_d: f32,
    look_knee: f32,
    pad: f32,
    /// 原图的宽高
    size: [f32; 2],
}

/// GPU 渲染器。出任何错都返回 Err，不 panic；出错后应丢弃并重建（见 [`AutoPipeline`]）。
pub struct GpuPipeline {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    info: AdapterInfo,
    error: Arc<Mutex<Option<String>>>,
}

impl GpuPipeline {
    pub fn new(choice: AdapterChoice) -> Result<Self> {
        let adapters = enumerate(&instance());
        let adapter = adapters
            .iter()
            .find(|a| describe(a).software == (choice == AdapterChoice::Software))
            .with_context(|| format!("没有可用的适配器（要求 {choice:?}，共找到 {} 个）", adapters.len()))?;
        let limits = adapter.limits();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            required_limits: wgpu::Limits {
                max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
                max_buffer_size: limits.max_buffer_size,
                ..Default::default()
            },
            ..Default::default()
        }))
        .context("创建 GPU 设备失败")?;
        let error = Arc::new(Mutex::new(None));
        let store = |error: &Arc<Mutex<Option<String>>>, text: String| {
            error.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(text);
        };
        let e = error.clone();
        device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| store(&e, format!("GPU 错误：{err}"))));
        let e = error.clone();
        device.set_device_lost_callback(move |reason, text| store(&e, format!("GPU 设备丢失（{reason:?}）：{text}")));
        let module = device.create_shader_module(wgpu::include_wgsl!("pipeline.wgsl"));
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("render"),
            layout: None,
            module: &module,
            entry_point: Some("render"),
            compilation_options: Default::default(),
            cache: None,
        });
        let this = Self { info: describe(adapter), device, queue, pipeline, error };
        this.check_error()?;
        Ok(this)
    }

    pub fn info(&self) -> &AdapterInfo {
        &self.info
    }

    fn check_error(&self) -> Result<()> {
        match self.error.lock().unwrap_or_else(PoisonError::into_inner).take() {
            Some(e) => Err(anyhow!(e)),
            None => Ok(()),
        }
    }

    fn storage(&self, bytes: &[u8]) -> Result<wgpu::Buffer> {
        let limits = self.device.limits();
        let size = (bytes.len() as u64).max(16).next_multiple_of(4);
        ensure!(
            size <= limits.max_storage_buffer_binding_size && size <= limits.max_buffer_size,
            "数据超过显卡的缓冲上限"
        );
        let b = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: Usage::STORAGE | Usage::COPY_DST,
            mapped_at_creation: false,
        });
        if !bytes.is_empty() {
            self.queue.write_buffer(&b, 0, bytes);
        }
        Ok(b)
    }

    /// 对一块已经取好的像素（`region` 是它在整张图上的归一化位置）做全部图层和输出段，
    /// 返回 0～1 的编码值。
    pub fn render_plane(
        &self,
        prep: &Prepared,
        plane: &Plane,
        region: Region,
        transform: &OutputTransform,
    ) -> Result<Vec<[f32; 4]>> {
        let (w, h) = (plane.width, plane.height);
        let bytes = plane.data.len() as u64 * 16;
        let src = self.storage(bytemuck::cast_slice(&plane.data))?;
        // 蒙版和像素图层放进各自的大数组，位置表里前面是蒙版、后面是像素图层
        let mut masks: Vec<f32> = Vec::new();
        let mut pixels: Vec<[f32; 4]> = Vec::new();
        let mut info: Vec<[u32; 4]> = Vec::new();
        for m in &prep.masks {
            info.push([masks.len() as u32, m.width, m.height, 0]);
            masks.extend_from_slice(&m.data);
        }
        for p in &prep.pixels {
            info.push([pixels.len() as u32, p.width, p.height, 0]);
            pixels.extend_from_slice(&p.data);
        }
        let (out_kind, out_m, mut table) = transform.tables();
        // 第二批工具的系数接在输出表后面，不另占一个缓冲（一个阶段最多 8 个存储缓冲，已经用了 7 个）
        let starts: Vec<u32> = prep
            .tools
            .iter()
            .zip(grain_views(prep, region, w, h))
            .map(|(t, grain)| {
                let start = table.len() as u32;
                table.extend(t.gpu_block(&grain));
                start
            })
            .collect();
        let layers: Vec<LayerUniform> = prep
            .layers
            .iter()
            .map(|l| {
                let mut l = *l;
                if l.flags & FLAG_PIXELS != 0 {
                    l.pixels += prep.masks.len() as u32;
                }
                if l.flags & FLAG_TOOLS != 0 {
                    l.tools = starts[l.tools as usize];
                }
                l
            })
            .collect();
        let look = NeutralLook::default();
        let view = ViewUniform {
            width: w,
            height: h,
            layer_count: layers.len() as u32,
            raw_look: prep.raw_look as u32,
            region: [region.x, region.y, region.w, region.h],
            out_kind,
            curve_size: CURVE_SIZE as u32,
            cube_size: CUBE_SIZE as u32,
            look_gain: look.gain,
            out_m,
            look_a: look.a,
            look_ad: look.ad,
            look_k: look.k,
            look_neg_inv_d: look.neg_inv_d,
            look_knee: look.knee,
            pad: 0.0,
            size: prep.size,
        };
        let view_buf = crate::gpu::uniform(&self.device, &self.queue, &view);
        // 没有图层时也要放一个元素：绑定的缓冲不能小于着色器里一个 `Layer` 的大小
        let layers_buf = if layers.is_empty() {
            self.storage(bytemuck::bytes_of(&LayerUniform::identity()))?
        } else {
            self.storage(bytemuck::cast_slice(&layers))?
        };
        let masks_buf = self.storage(bytemuck::cast_slice(&masks))?;
        let pixels_buf = self.storage(bytemuck::cast_slice(&pixels))?;
        let info_buf = self.storage(bytemuck::cast_slice(&info))?;
        let table_buf = self.storage(bytemuck::cast_slice(&table))?;
        let dst = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes.max(16),
            usage: Usage::STORAGE | Usage::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes.max(16),
            usage: Usage::MAP_READ | Usage::COPY_DST,
            mapped_at_creation: false,
        });
        let buffers = [&src, &view_buf, &layers_buf, &masks_buf, &pixels_buf, &info_buf, &table_buf, &dst];
        let entries: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() })
            .collect();
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        encoder.copy_buffer_to_buffer(&dst, 0, &readback, 0, bytes);
        self.queue.submit([encoder.finish()]);
        let (done, result) = mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |r| _ = done.send(r));
        self.device
            .poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(WAIT_LIMIT) })
            .context("等待 GPU 超时")?;
        self.check_error()?;
        match result.try_recv() {
            Ok(r) => r.context("读回结果失败")?,
            Err(_) => bail!("GPU 没有返回结果"),
        }
        let out: Vec<[f32; 4]> = {
            let mapped = readback.get_mapped_range(..bytes).context("读回结果失败")?;
            bytemuck::cast_slice::<u8, [f32; 4]>(&mapped).to_vec()
        };
        readback.unmap();
        self.check_error()?;
        Ok(out)
    }

    pub fn render(
        &self,
        source: &Pyramid,
        prep: &Prepared,
        view: View,
        transform: &OutputTransform,
    ) -> Result<Vec<[f32; 4]>> {
        let (plane, _) = source.view(view.region, view.width, view.height)?;
        self.render_plane(prep, &plane, view.region, transform)
    }

    #[cfg(test)]
    pub(crate) fn destroy_device_for_test(&self) {
        self.device.destroy();
    }
}

/// 优先用 GPU，GPU 不可用或出错时改用 CPU，不退出、不丢编辑（R-007）。
/// GPU 出错后丢弃并在下一次渲染时重建一次；重建也失败就一直用 CPU。
pub struct AutoPipeline {
    gpu: Option<GpuPipeline>,
    choice: AdapterChoice,
    rebuilds_left: u32,
    pub cpu: CpuPipeline,
    /// 最近一次 GPU 出错的说明（给日志和界面）
    pub last_gpu_error: Option<String>,
}

impl AutoPipeline {
    /// `use_gpu` 为 false 时只用 CPU（测试和"关闭硬件加速"设置用）
    pub fn new(use_gpu: bool, choice: AdapterChoice) -> Self {
        let mut last_gpu_error = None;
        let gpu = if use_gpu {
            match GpuPipeline::new(choice) {
                Ok(g) => Some(g),
                Err(e) => {
                    log::warn!("GPU 不可用，改用 CPU：{e:#}");
                    last_gpu_error = Some(format!("{e:#}"));
                    None
                }
            }
        } else {
            None
        };
        Self { gpu, choice, rebuilds_left: if use_gpu { 1 } else { 0 }, cpu: CpuPipeline::default(), last_gpu_error }
    }

    /// "CPU" 或 "GPU：<适配器>"
    pub fn name(&self) -> String {
        match &self.gpu {
            Some(g) => format!("GPU：{}（{}）", g.info.name, g.info.backend),
            None => "CPU".into(),
        }
    }

    pub fn render(
        &mut self,
        source: &Pyramid,
        prep: &Prepared,
        view: View,
        transform: &OutputTransform,
    ) -> Result<Vec<[f32; 4]>> {
        if self.gpu.is_none() && self.rebuilds_left > 0 && self.last_gpu_error.is_some() {
            self.rebuilds_left -= 1;
            self.gpu = GpuPipeline::new(self.choice).ok();
        }
        if let Some(gpu) = &self.gpu {
            match gpu.render(source, prep, view, transform) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    log::warn!("GPU 渲染出错，本次改用 CPU：{e:#}");
                    self.last_gpu_error = Some(format!("{e:#}"));
                    self.gpu = None;
                }
            }
        }
        self.cpu.render(source, prep, view, transform)
    }

    #[cfg(test)]
    pub(crate) fn gpu(&self) -> Option<&GpuPipeline> {
        self.gpu.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_contract::EditDocument;
    use shimmer_contract::document::{BlendMode as DocBlend, LayerContent, MaskMode};
    use shimmer_contract::open::Open;

    use crate::compare;
    use crate::doc::build::{adjustment_layer, bitmap_part, mask, operation, pixel_layer, png_asset};
    use crate::doc::{AssetImage, Assets};
    use crate::output::OutputSpace;
    use crate::pipeline::{LayerCache, Prepared, prepare};
    use crate::synth;

    /// 各种东西都用上：三种调整、九种混合模式、羽化的蒙版、摆放各不相同的像素图层
    fn busy_prepared(pyramid: &Pyramid) -> Prepared {
        let mut assets = Assets::new();
        let sweep = png_asset(&"a".repeat(64), 1, 1);
        assets.insert(&sweep, AssetImage::Color(Arc::new(synth::hue_sweep_alpha())));
        let mut doc = EditDocument::new();
        doc.layers[0] = adjustment_layer(
            "base",
            vec![
                operation("wb", "adjust.whiteBalance", &[("temperature", 20.0), ("tint", -10.0)]),
                operation(
                    "tone",
                    "adjust.tone",
                    &[
                        ("exposure", 0.4),
                        ("contrast", 30.0),
                        ("highlights", -60.0),
                        ("shadows", 40.0),
                        ("whites", 10.0),
                        ("blacks", -20.0),
                    ],
                ),
                operation("color", "adjust.color", &[("saturation", 15.0), ("vibrance", 40.0)]),
            ],
        );
        for (i, mode) in DocBlend::KNOWN.iter().enumerate() {
            let disc = png_asset(&format!("{i:064x}"), 128, 96);
            assets.insert(&disc, AssetImage::Gray(Arc::new(synth::disc(0.1 + 0.1 * i as f32, 0.5, 0.3))));
            let id = format!("L{i}");
            let mut l = if i % 2 == 0 {
                let mut l = pixel_layer(&id, sweep.clone());
                if let Open::Known(LayerContent::Pixel(p)) = &mut l.content {
                    p.center = [0.3 + 0.05 * i as f64, 0.55];
                    p.scale = 0.4 + 0.1 * i as f64;
                    p.rotation = -30.0 + 15.0 * i as f64;
                }
                l
            } else {
                adjustment_layer(&id, vec![operation(&format!("{id}t"), "adjust.tone", &[("exposure", -0.5)])])
            };
            l.opacity = 0.7;
            l.blend_mode = DocBlend::parse(mode);
            l.mask = Some(mask(vec![bitmap_part(disc, MaskMode::Add, false, 0.03)]));
            doc.layers.push(l);
        }
        let prep = prepare(&doc, &pyramid.source, &assets, None).unwrap();
        assert!(prep.skipped.is_empty(), "{:?}", prep.skipped);
        assert_eq!(prep.layers.len(), 10);
        prep
    }
    /// V3：软件渲染（WARP）上 GPU 与 CPU 的差异。真实显卡上的数待实测。
    #[test]
    fn gpu_与_cpu_一致() {
        let _one = crate::gpu::one_software_device_at_a_time();
        let gpu = match GpuPipeline::new(AdapterChoice::Software) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("跳过：没有软件渲染适配器：{e:#}");
                return;
            }
        };
        let pyramid = Pyramid::build(Arc::new(synth::checker())).unwrap();
        let prep = busy_prepared(&pyramid);
        let view = View::fit(pyramid.source.width, pyramid.source.height, 4096);
        for space in [OutputSpace::Srgb, OutputSpace::DisplayP3] {
            let t = OutputTransform::builtin(space);
            let a = gpu.render(&pyramid, &prep, view, &t).unwrap();
            let b = CpuPipeline { cache: LayerCache::new(0) }.render(&pyramid, &prep, view, &t).unwrap();
            let d = compare::diff(view.width, view.height, &a, &b);
            eprintln!("GPU/CPU 差异（{space:?}）：{d:?}");
            assert!(d.max_abs_8bit <= 1.0 && d.mean_de < 0.05, "{d:?}");
        }
    }

    /// V5：RAW 的中性显示曲线，GPU 与 CPU 用同一公式。鲜艳颜色从暗 10 档到亮 8 档（高光向灰靠拢的部分也覆盖到），
    /// 全部内置输出空间（矩阵+曲线、三维表两种形式都有），容差与上面的 V3 相同。
    #[test]
    fn gpu_与_cpu_一致_中性显示曲线() {
        let _one = crate::gpu::one_software_device_at_a_time();
        use crate::color;
        use crate::source::{RawColor, SourceColor, SourceImage, SourceLayout};
        let gpu = match GpuPipeline::new(AdapterChoice::Software) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("跳过：没有软件渲染适配器：{e:#}");
                return;
            }
        };
        let (w, h) = (192u32, 144u32);
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let ev = -10.0 + 18.0 * y as f32 / (h - 1) as f32;
            for x in 0..w {
                // 24 种色相 × 8 档饱和度（含灰）
                let hue = (x % 24) as f32 / 24.0 * std::f32::consts::TAU;
                let sat = (x / 24) as f32 / 7.0;
                let c = [0.0f32, 2.094, 4.189].map(|o| 1.0 + sat * (hue - o).cos());
                let k = 0.18 * ev.exp2() / color::luminance(c).max(1e-6);
                v.extend([c[0] * k, c[1] * k, c[2] * k, 1.0]);
            }
        }
        let raw = RawColor {
            as_shot_mul: [1.0; 3],
            cam_to_working: color::to_f32(&color::IDENTITY),
            xyz_to_cam: None,
            monochrome: false,
        };
        let src = SourceImage::new(w, h, SourceLayout::RgbaF32, SourceColor::Raw(raw), Arc::new(v)).unwrap();
        let pyramid = Pyramid::build(Arc::new(src)).unwrap();
        let prep = prepare(&EditDocument::new(), &pyramid.source, &Assets::new(), None).unwrap();
        assert!(prep.raw_look);
        let view = View::fit(w, h, w);
        let mut worst = 0.0f32;
        for space in OutputSpace::ALL {
            let t = OutputTransform::builtin(space);
            let a = gpu.render(&pyramid, &prep, view, &t).unwrap();
            let b = CpuPipeline { cache: LayerCache::new(0) }.render(&pyramid, &prep, view, &t).unwrap();
            let d = compare::diff(view.width, view.height, &a, &b);
            eprintln!("中性显示曲线 GPU/CPU 差异（{space:?}）：{d:?}");
            assert!(d.max_abs_8bit <= 1.0 && d.mean_de < 0.05, "{d:?}");
            worst = worst.max(d.max_abs_8bit);
        }
        eprintln!("中性显示曲线 GPU/CPU 最大差 {worst:.4}/255");
    }

    /// V14d：RAW 白平衡（按拍摄设置、自定义色温）在 GPU 和 CPU 上一致，容差与 V3 相同。
    /// 相机矩阵用工作空间自己的（XYZ → Rec.2020），拍摄光源 3200 K，所以按拍摄设置也有一层补偿。
    #[test]
    fn gpu_与_cpu_一致_raw_白平衡() {
        let _one = crate::gpu::one_software_device_at_a_time();
        use crate::color;
        use crate::source::{RawColor, SourceColor, SourceImage, SourceLayout};
        use shimmer_contract::document::WhiteBalanceMode;
        let gpu = match GpuPipeline::new(AdapterChoice::Software) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("跳过：没有软件渲染适配器：{e:#}");
                return;
            }
        };
        let (w, h) = (96u32, 64u32);
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let ev = -6.0 + 9.0 * y as f32 / (h - 1) as f32;
            for x in 0..w {
                let hue = (x % 24) as f32 / 24.0 * std::f32::consts::TAU;
                let sat = (x / 24) as f32 / 3.0;
                let c = [0.0f32, 2.094, 4.189].map(|o| 1.0 + sat * (hue - o).cos());
                let k = 0.18 * ev.exp2() / color::luminance(c).max(1e-6);
                v.extend([c[0] * k, c[1] * k, c[2] * k, 1.0]);
            }
        }
        let xyz_to_cam = color::inverse(&color::rgb_to_xyz(&color::WORKING)).unwrap();
        let a = crate::adjust::raw_multipliers(&xyz_to_cam, 3200.0, 0.0).unwrap();
        let raw = RawColor {
            as_shot_mul: a.map(|v| v as f32),
            cam_to_working: color::to_f32(&color::IDENTITY),
            xyz_to_cam: Some(color::to_f32(&xyz_to_cam)),
            monochrome: false,
        };
        let src = SourceImage::new(w, h, SourceLayout::RgbaF32, SourceColor::Raw(raw), Arc::new(v)).unwrap();
        let pyramid = Pyramid::build(Arc::new(src)).unwrap();
        let view = View::fit(w, h, w);
        let mut worst = 0.0f32;
        for (mode, kelvin) in [(WhiteBalanceMode::AsShot, None), (WhiteBalanceMode::Custom, Some(7500.0))] {
            let mut doc = EditDocument::new();
            doc.develop.color.white_balance.mode = mode;
            doc.develop.color.white_balance.temperature = kelvin;
            let prep = prepare(&doc, &pyramid.source, &Assets::new(), None).unwrap();
            assert_eq!(prep.layers.len(), 1);
            for space in OutputSpace::ALL {
                let t = OutputTransform::builtin(space);
                let a = gpu.render(&pyramid, &prep, view, &t).unwrap();
                let b = CpuPipeline { cache: LayerCache::new(0) }.render(&pyramid, &prep, view, &t).unwrap();
                let d = compare::diff(view.width, view.height, &a, &b);
                assert!(d.max_abs_8bit <= 1.0 && d.mean_de < 0.05, "{kelvin:?} {space:?}：{d:?}");
                worst = worst.max(d.max_abs_8bit);
            }
        }
        eprintln!("RAW 白平衡 GPU/CPU 最大差 {worst:.4}/255");
    }

    #[test]
    fn gpu_丢失后改用_cpu() {
        let _one = crate::gpu::one_software_device_at_a_time();
        let mut auto = AutoPipeline::new(true, AdapterChoice::Software);
        let Some(gpu) = auto.gpu() else {
            eprintln!("跳过：没有软件渲染适配器");
            return;
        };
        gpu.destroy_device_for_test();
        let pyramid = Pyramid::build(Arc::new(synth::ramps())).unwrap();
        let prep = busy_prepared(&pyramid);
        let t = OutputTransform::builtin(OutputSpace::Srgb);
        let view = View::fit(384, 280, 200);
        let got = auto.render(&pyramid, &prep, view, &t).unwrap();
        assert_eq!(got.len(), (view.width * view.height) as usize);
        assert!(auto.last_gpu_error.is_some());
    }
}
