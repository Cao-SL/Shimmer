use crate::{
    LinearImage, Params, Renderer, Rgba8Image,
    cpu::{check, reserve},
    fit_size,
    params::Shade,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use bytemuck::Pod;
use serde::Serialize;
use std::{
    sync::{Arc, Mutex, PoisonError, mpsc},
    time::Duration,
};
use wgpu::BufferUsages as Usage;

/// 每段缓冲的上限。取 WebGPU 保证的最低值 128 MB，大图按行分段，就不依赖各显卡的上限。
const MAX_BAND_BYTES: u64 = 128 << 20;
const PIXEL_BYTES: u64 = 16;
/// 软件渲染时，上传用的中转缓冲大小。
#[cfg(windows)]
const STAGING_BYTES: usize = 32 << 20;
const WAIT_LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterChoice {
    /// 只用真实显卡
    Hardware,
    /// 只用软件渲染（Windows 上是 WARP）
    Software,
    /// 优先真实显卡，没有就用软件渲染
    Any,
    /// `GpuRenderer::adapters()` 中的第几个
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AdapterInfo {
    pub name: String,
    pub backend: String,
    pub driver: String,
    pub software: bool,
}

/// 测试用：人为制造的 GPU 故障。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// 调用 wgpu 的 device.destroy()
    DestroyDevice,
    /// 让 D3D12 真的移除设备，效果与驱动重置相同。只有 Windows 支持
    RemoveDevice,
    /// 申请一个超过任何显卡上限的缓冲
    HugeBuffer,
}

/// 用过即丢：它持有设备的引用，留着会让 D3D12 设备无法重建。
pub struct FaultInjector(wgpu::Device);

impl FaultInjector {
    pub fn inject(self, fault: Fault) -> Result<()> {
        match fault {
            Fault::DestroyDevice => self.0.destroy(),
            Fault::RemoveDevice => remove_device(&self.0)?,
            Fault::HugeBuffer => {
                let scope = self.0.push_error_scope(wgpu::ErrorFilter::Validation);
                _ = self.0.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: 1 << 40,
                    usage: Usage::STORAGE,
                    mapped_at_creation: false,
                });
                pollster::block_on(scope.pop()).context("申请 1 TB 缓冲没有报错")?;
            }
        }
        Ok(())
    }
}

/// GPU 渲染器。出任何错都返回 Err，不 panic；出错后应丢弃并重建（见 `AutoRenderer`）。
pub struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    resize_h: wgpu::ComputePipeline,
    resize_v: wgpu::ComputePipeline,
    develop: wgpu::ComputePipeline,
    shade: wgpu::Buffer,
    info: AdapterInfo,
    /// wgpu 回调报告的第一个错误
    error: Arc<Mutex<Option<String>>>,
    source: Option<Source>,
    /// 最近用过的两种输出尺寸
    views: Vec<View>,
}

struct Source {
    width: u32,
    height: u32,
    bands: Vec<Band>,
}

/// 图的连续若干行，每像素 4 个 f32。
#[derive(Clone)]
struct Band {
    buffer: wgpu::Buffer,
    first: u32,
    rows: u32,
}

/// 一种输出尺寸所需的全部资源，尺寸不变时只更新参数。
struct View {
    width: u32,
    height: u32,
    parts: Vec<Part>,
}

struct Part {
    rows: u32,
    bytes: u64,
    group: wgpu::BindGroup,
    packed: wgpu::Buffer,
    readback: wgpu::Buffer,
}

impl GpuRenderer {
    /// 列出本机能用的适配器：独立显卡在前，软件渲染在最后。
    pub fn adapters() -> Vec<AdapterInfo> {
        enumerate(&instance(None)).iter().map(describe).collect()
    }

    pub fn new(choice: AdapterChoice) -> Result<Self> {
        Self::with_memory_budget(choice, None)
    }

    /// `percent`：显存用量超过系统给出的预算的这个百分比时，wgpu 按显存不足处理。只用于测试。
    pub fn with_memory_budget(choice: AdapterChoice, percent: Option<u8>) -> Result<Self> {
        let instance = instance(percent);
        let adapters = enumerate(&instance);
        let adapter = match choice {
            AdapterChoice::Hardware => adapters.iter().find(|a| !describe(a).software),
            AdapterChoice::Software => adapters.iter().find(|a| describe(a).software),
            AdapterChoice::Any => adapters.first(),
            AdapterChoice::Index(i) => adapters.get(i),
        };
        let adapter = adapter.with_context(|| {
            format!(
                "没有适配器（要求 {choice:?}，共找到 {} 个）",
                adapters.len()
            )
        })?;

        // 只有软件渲染的上传用得到，见 upload_cached
        let software = cfg!(windows) && describe(adapter).software;
        let features = if software {
            adapter.features() & wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
        } else {
            wgpu::Features::empty()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: features,
            // 大块缓冲都是长期使用的，不需要预留额外空间
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .context("创建 GPU 设备失败")?;
        // wgpu 默认遇到错误就 panic，这里改为记下来，由 check_error 返回
        let error = Arc::new(Mutex::new(None));
        let store = |error: &Arc<Mutex<Option<String>>>, text: String| {
            error
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert(text);
        };
        let e = error.clone();
        device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| {
            store(&e, format!("GPU 错误：{err}"))
        }));
        let e = error.clone();
        device.set_device_lost_callback(move |reason, text| {
            store(&e, format!("GPU 设备丢失（{reason:?}）：{text}"))
        });

        let module = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let pipeline = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (resize_h, resize_v, develop) = (
            pipeline("resize_h"),
            pipeline("resize_v"),
            pipeline("develop"),
        );
        let shade = uniform(&device, &queue, &Shade::new(&Params::default()));
        let renderer = Self {
            info: describe(adapter),
            device,
            queue,
            resize_h,
            resize_v,
            develop,
            shade,
            error,
            source: None,
            views: vec![],
        };
        renderer.check_error()?;
        Ok(renderer)
    }

    pub fn info(&self) -> &AdapterInfo {
        &self.info
    }

    /// 测试用：取得可以在别的线程里制造故障的句柄。
    pub fn fault_injector(&self) -> FaultInjector {
        FaultInjector(self.device.clone())
    }

    /// 取出并清除回调记下的错误。
    fn check_error(&self) -> Result<()> {
        match self
            .error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            Some(e) => Err(anyhow!(e)),
            None => Ok(()),
        }
    }

    fn buffer(&self, size: u64, usage: Usage) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    }

    fn wait(&self) -> Result<()> {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(WAIT_LIMIT),
            })
            .context("等待 GPU 超时")?;
        self.check_error()
    }

    fn upload(&self, buffer: &wgpu::Buffer, data: &[u8]) -> Result<()> {
        #[cfg(windows)]
        if self
            .device
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
        {
            return self.upload_cached(buffer, data);
        }
        self.queue.write_buffer(buffer, 0, data);
        // 逐段提交并等待，上传用的临时内存最多占一段
        self.queue.submit([]);
        self.wait()
    }

    /// 软件渲染专用。wgpu 的上传缓冲是"写合并"内存，真实显卡读它没问题，但 WARP 是用 CPU 去读，
    /// 实测只有约 9 MB/s。这里改用普通的可缓存内存中转，快约 300 倍。
    #[cfg(windows)]
    fn upload_cached(&self, buffer: &wgpu::Buffer, data: &[u8]) -> Result<()> {
        use windows::Win32::Graphics::Direct3D12::D3D12_RANGE;
        // D3D12 上 MAP_READ 的缓冲放在可缓存内存里
        let staging = self.buffer(
            STAGING_BYTES.min(data.len()) as u64,
            Usage::MAP_READ | Usage::COPY_SRC,
        );
        // 先映射一次，让 wgpu 认为它已初始化，否则第一次复制前会被清零
        staging.map_async(wgpu::MapMode::Read, .., |_| ());
        self.wait()?;
        staging.unmap();
        for (i, part) in data.chunks(STAGING_BYTES).enumerate() {
            // SAFETY: 上一次复制已经等待完成，GPU 不再使用这块内存；写入长度不超过缓冲大小
            unsafe {
                let hal = staging
                    .as_hal::<wgpu::hal::api::Dx12>()
                    .context("上传缓冲无效")?;
                let mut target = std::ptr::null_mut();
                hal.raw_resource()
                    .Map(
                        0,
                        Some(&D3D12_RANGE { Begin: 0, End: 0 }),
                        Some(&mut target),
                    )
                    .context("映射上传缓冲失败")?;
                ensure!(!target.is_null(), "映射上传缓冲失败");
                std::ptr::copy_nonoverlapping(part.as_ptr(), target.cast(), part.len());
                hal.raw_resource().Unmap(0, None);
            }
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(
                &staging,
                0,
                buffer,
                (i * STAGING_BYTES) as u64,
                part.len() as u64,
            );
            self.queue.submit([encoder.finish()]);
            self.wait()?;
        }
        Ok(())
    }

    fn group(
        &self,
        pipeline: &wgpu::ComputePipeline,
        buffers: &[(u32, &wgpu::Buffer)],
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = buffers
            .iter()
            .map(|(binding, b)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: b.as_entire_binding(),
            })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        })
    }

    /// 在 GPU 上缩小到目标尺寸。先横后竖，与 CPU 版的求和顺序相同。
    fn resize(&self, src: &Source, w: u32, h: u32) -> Vec<Band> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut dispatch = |pipeline: &wgpu::ComputePipeline,
                            args: Resize,
                            input: &Band,
                            output: &Band,
                            width: u32| {
            let args = uniform(&self.device, &self.queue, &args);
            let group = self.group(
                pipeline,
                &[(0, &args), (1, &input.buffer), (2, &output.buffer)],
            );
            run(&mut encoder, pipeline, &group, width, output.rows);
        };
        // 横向：输入输出的行一一对应，沿用原图的分段
        let narrow: Vec<Band> = src
            .bands
            .iter()
            .map(|b| {
                let out = Band {
                    buffer: self.pixels(w, b.rows),
                    ..b.clone()
                };
                let args = Resize {
                    src_len: src.width,
                    dst_len: w,
                    rows: b.rows,
                    ..Default::default()
                };
                dispatch(&self.resize_h, args, b, &out, w);
                out
            })
            .collect();
        // 竖向：一段输出可能要读几段输入，逐段累加
        let small: Vec<Band> = split(w, h)
            .map(|(first, rows)| {
                let out = Band {
                    buffer: self.pixels(w, rows),
                    first,
                    rows,
                };
                let begin = first as u64 * src.height as u64 / h as u64;
                let end = ((first + rows) as u64 * src.height as u64).div_ceil(h as u64);
                for b in narrow
                    .iter()
                    .filter(|b| (b.first as u64) < end && (b.first + b.rows) as u64 > begin)
                {
                    let args = Resize {
                        src_len: src.height,
                        dst_len: h,
                        src_first: b.first,
                        dst_first: first,
                        src_rows: b.rows,
                        rows,
                        width: w,
                        _pad: 0,
                    };
                    dispatch(&self.resize_v, args, b, &out, w);
                }
                out
            })
            .collect();
        self.queue.submit([encoder.finish()]);
        small
    }

    fn pixels(&self, width: u32, rows: u32) -> wgpu::Buffer {
        self.buffer(
            width as u64 * rows as u64 * PIXEL_BYTES,
            Usage::STORAGE | Usage::COPY_DST,
        )
    }

    fn view(&self, src: &Source, w: u32, h: u32) -> View {
        let bands = if (w, h) == (src.width, src.height) {
            src.bands.clone()
        } else {
            self.resize(src, w, h)
        };
        let parts = bands
            .iter()
            .map(|b| {
                let bytes = w as u64 * b.rows as u64 * 4;
                let packed = self.buffer(bytes, Usage::STORAGE | Usage::COPY_SRC);
                let size = uniform(&self.device, &self.queue, &[w, b.rows, 0, 0]);
                Part {
                    rows: b.rows,
                    bytes,
                    group: self.group(
                        &self.develop,
                        &[(1, &b.buffer), (3, &packed), (4, &size), (5, &self.shade)],
                    ),
                    packed,
                    readback: self.buffer(bytes, Usage::MAP_READ | Usage::COPY_DST),
                }
            })
            .collect();
        View {
            width: w,
            height: h,
            parts,
        }
    }
}

impl Renderer for GpuRenderer {
    fn set_source(&mut self, image: &LinearImage) -> Result<()> {
        check(image)?;
        // 着色器用 32 位整数算坐标
        ensure!(
            image.width.max(image.height) <= 65535,
            "GPU 路径只支持边长不超过 65535 的图"
        );
        self.views.clear();
        self.source = None;
        let row = image.width as usize * 4;
        let mut bands = vec![];
        for (first, rows) in split(image.width, image.height) {
            let buffer = self.pixels(image.width, rows);
            let data = &image.data[first as usize * row..(first + rows) as usize * row];
            self.upload(&buffer, bytemuck::cast_slice(data))?;
            bands.push(Band {
                buffer,
                first,
                rows,
            });
        }
        self.source = Some(Source {
            width: image.width,
            height: image.height,
            bands,
        });
        Ok(())
    }

    fn render(&mut self, params: &Params, long_edge: u32) -> Result<Rgba8Image> {
        let src = self.source.as_ref().context("还没有设置原图")?;
        let (w, h) = fit_size(src.width, src.height, long_edge.max(1));
        match self
            .views
            .iter()
            .position(|v| (v.width, v.height) == (w, h))
        {
            Some(i) => self.views.swap(0, i),
            None => {
                self.views.truncate(1);
                let view = self.view(src, w, h);
                self.check_error()?;
                self.views.insert(0, view);
            }
        }
        let view = &self.views[0];

        self.queue
            .write_buffer(&self.shade, 0, bytemuck::bytes_of(&Shade::new(params)));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for p in &view.parts {
            run(&mut encoder, &self.develop, &p.group, w, p.rows);
            encoder.copy_buffer_to_buffer(&p.packed, 0, &p.readback, 0, p.bytes);
        }
        self.queue.submit([encoder.finish()]);
        let (done, results) = mpsc::channel();
        for p in &view.parts {
            let done = done.clone();
            p.readback
                .map_async(wgpu::MapMode::Read, .., move |r| _ = done.send(r));
        }
        self.wait()?;

        let mut data = reserve(w as usize * h as usize * 4)?;
        for p in &view.parts {
            match results.try_recv() {
                Ok(r) => r.context("读回结果失败")?,
                Err(_) => bail!("GPU 没有返回结果"),
            }
            let mapped = p.readback.get_mapped_range(..).context("读回结果失败")?;
            data.extend_from_slice(&mapped);
            drop(mapped);
            p.readback.unmap();
        }
        self.check_error()?;
        Ok(Rgba8Image {
            width: w,
            height: h,
            data,
        })
    }

    fn name(&self) -> String {
        format!("gpu: {}（{}）", self.info.name, self.info.backend)
    }
}

/// 与 shader.wgsl 的 Resize 布局相同
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Resize {
    src_len: u32,
    dst_len: u32,
    src_first: u32,
    dst_first: u32,
    src_rows: u32,
    rows: u32,
    width: u32,
    _pad: u32,
}

fn instance(memory_budget: Option<u8>) -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.flags = wgpu::InstanceFlags::empty();
    desc.memory_budget_thresholds.for_resource_creation = memory_budget;
    // FXC 是系统自带的；DXC 要随软件附带
    desc.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    wgpu::Instance::new(desc)
}

fn enumerate(instance: &wgpu::Instance) -> Vec<wgpu::Adapter> {
    let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    adapters.sort_by_key(|a| match a.get_info().device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
        wgpu::DeviceType::Cpu => 3,
    });
    adapters
}

fn describe(adapter: &wgpu::Adapter) -> AdapterInfo {
    let i = adapter.get_info();
    AdapterInfo {
        name: i.name,
        backend: match i.backend {
            wgpu::Backend::Dx12 => "Direct3D 12".into(),
            b => format!("{b:?}"),
        },
        driver: [i.driver, i.driver_info].join(" ").trim().into(),
        software: i.device_type == wgpu::DeviceType::Cpu,
    }
}

/// 不用 wgpu 自带的 create_buffer_init：设备丢失时它会 panic。
fn uniform<T: Pod>(device: &wgpu::Device, queue: &wgpu::Queue, value: &T) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: size_of::<T>() as u64,
        usage: Usage::UNIFORM | Usage::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, bytemuck::bytes_of(value));
    buffer
}

/// 把一张图按行分段，返回每段的（起始行，行数）。
fn split(width: u32, height: u32) -> impl Iterator<Item = (u32, u32)> {
    let rows = (MAX_BAND_BYTES / (width as u64 * PIXEL_BYTES)).min(height as u64) as u32;
    (0..height)
        .step_by(rows as usize)
        .map(move |first| (first, rows.min(height - first)))
}

fn run(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::ComputePipeline,
    group: &wgpu::BindGroup,
    w: u32,
    h: u32,
) {
    let mut pass = encoder.begin_compute_pass(&Default::default());
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
}

#[cfg(windows)]
fn remove_device(device: &wgpu::Device) -> Result<()> {
    use windows::{Win32::Graphics::Direct3D12::ID3D12Device5, core::Interface};
    // SAFETY: 只在 wgpu 持有设备期间借用原始指针，不保留引用
    unsafe {
        let hal = device
            .as_hal::<wgpu::hal::api::Dx12>()
            .context("不是 Direct3D 12 设备")?;
        hal.raw_device().cast::<ID3D12Device5>()?.RemoveDevice();
    }
    Ok(())
}

#[cfg(not(windows))]
fn remove_device(_: &wgpu::Device) -> Result<()> {
    bail!("只有 Windows 支持")
}
