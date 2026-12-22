use crate::{
    Params, PreviewSource, Renderer,
    image::{Rgba8Image, reserve},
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

const PIXEL_BYTES: u64 = 16;
const WAIT_LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterChoice {
    /// 只用真实显卡
    Hardware,
    /// 只用软件渲染（Windows 上是 WARP）。只用于测试：软件渲染上传很慢
    Software,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AdapterInfo {
    pub name: String,
    pub backend: String,
    pub software: bool,
}

/// GPU 渲染器。出任何错都返回 Err，不 panic；出错后应丢弃并重建（见 `AutoRenderer`）。
pub struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    shade: wgpu::Buffer,
    info: AdapterInfo,
    /// wgpu 回调报告的第一个错误
    error: Arc<Mutex<Option<String>>>,
    source: Option<Arc<PreviewSource>>,
    /// 与预览源的各级一一对应
    levels: Vec<Level>,
}

/// 一级缩小图在显卡上的全部资源。尺寸不变，每次只更新参数。
struct Level {
    width: u32,
    height: u32,
    bytes: u64,
    group: wgpu::BindGroup,
    packed: wgpu::Buffer,
    readback: wgpu::Buffer,
    // 绑定组引用着它们，这里持有只为说明生命周期
    _pixels: wgpu::Buffer,
    _size: wgpu::Buffer,
}

impl GpuRenderer {
    /// 列出本机能用的适配器：独立显卡在前，软件渲染在最后。
    pub fn adapters() -> Vec<AdapterInfo> {
        enumerate(&instance()).iter().map(describe).collect()
    }

    pub fn new(choice: AdapterChoice) -> Result<Self> {
        let adapters = enumerate(&instance());
        let adapter = adapters
            .iter()
            .find(|a| describe(a).software == (choice == AdapterChoice::Software))
            .with_context(|| format!("没有可用的适配器（要求 {choice:?}，共找到 {} 个）", adapters.len()))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            // 大块缓冲都是长期使用的，不需要预留额外空间
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .context("创建 GPU 设备失败")?;

        // wgpu 默认遇到错误就 panic，这里改为记下来，由 check_error 返回
        let error = Arc::new(Mutex::new(None));
        let store = |error: &Arc<Mutex<Option<String>>>, text: String| {
            error.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(text);
        };
        let e = error.clone();
        device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| store(&e, format!("GPU 错误：{err}"))));
        let e = error.clone();
        device.set_device_lost_callback(move |reason, text| store(&e, format!("GPU 设备丢失（{reason:?}）：{text}")));

        let module = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("develop"),
            layout: None,
            module: &module,
            entry_point: Some("develop"),
            compilation_options: Default::default(),
            cache: None,
        });
        let shade = uniform(&device, &queue, &Shade::new(&Params::default()));
        let renderer =
            Self { info: describe(adapter), device, queue, pipeline, shade, error, source: None, levels: Vec::new() };
        renderer.check_error()?;
        Ok(renderer)
    }

    pub fn info(&self) -> &AdapterInfo {
        &self.info
    }

    /// 取出并清除回调记下的错误。
    fn check_error(&self) -> Result<()> {
        match self.error.lock().unwrap_or_else(PoisonError::into_inner).take() {
            Some(e) => Err(anyhow!(e)),
            None => Ok(()),
        }
    }

    fn buffer(&self, size: u64, usage: Usage) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false })
    }

    fn wait(&self) -> Result<()> {
        self.device
            .poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(WAIT_LIMIT) })
            .context("等待 GPU 超时")?;
        self.check_error()
    }

    fn level(&self, image: &crate::LinearImage) -> Result<Level> {
        let (w, h) = (image.width, image.height);
        let size = w as u64 * h as u64 * PIXEL_BYTES;
        let limits = self.device.limits();
        ensure!(
            size <= limits.max_storage_buffer_binding_size && size <= limits.max_buffer_size,
            "缩小图 {w}x{h} 超过显卡的缓冲上限"
        );
        let pixels = self.buffer(size, Usage::STORAGE | Usage::COPY_DST);
        self.queue.write_buffer(&pixels, 0, bytemuck::cast_slice(&image.data));
        self.queue.submit([]);
        self.wait()?;
        let bytes = w as u64 * h as u64 * 4;
        let packed = self.buffer(bytes, Usage::STORAGE | Usage::COPY_SRC);
        let size_buf = uniform(&self.device, &self.queue, &[w, h, 0, 0]);
        let entries = [(0, &pixels), (1, &packed), (2, &size_buf), (3, &self.shade)]
            .map(|(binding, b)| wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        Ok(Level {
            width: w,
            height: h,
            bytes,
            group,
            packed,
            readback: self.buffer(bytes, Usage::MAP_READ | Usage::COPY_DST),
            _pixels: pixels,
            _size: size_buf,
        })
    }

    #[cfg(test)]
    pub(crate) fn destroy_device_for_test(&self) {
        self.device.destroy();
    }
}

impl Renderer for GpuRenderer {
    fn set_source(&mut self, source: Arc<PreviewSource>) -> Result<()> {
        self.levels.clear();
        self.source = None;
        let levels = source.levels().iter().map(|l| self.level(l)).collect::<Result<Vec<_>>>()?;
        self.check_error()?;
        self.levels = levels;
        self.source = Some(source);
        Ok(())
    }

    fn render(&mut self, params: &Params, long_edge: u32) -> Result<Rgba8Image> {
        let source = self.source.as_ref().context("还没有设置预览源")?;
        let image = source.level_for(long_edge);
        let level = self
            .levels
            .iter()
            .find(|l| (l.width, l.height) == (image.width, image.height))
            .context("预览源与显卡上的数据不一致")?;

        self.queue.write_buffer(&self.shade, 0, bytemuck::bytes_of(&Shade::new(params)));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &level.group, &[]);
            pass.dispatch_workgroups(level.width.div_ceil(8), level.height.div_ceil(8), 1);
        }
        encoder.copy_buffer_to_buffer(&level.packed, 0, &level.readback, 0, level.bytes);
        self.queue.submit([encoder.finish()]);
        let (done, result) = mpsc::channel();
        level.readback.map_async(wgpu::MapMode::Read, .., move |r| _ = done.send(r));
        self.wait()?;
        match result.try_recv() {
            Ok(r) => r.context("读回结果失败")?,
            Err(_) => bail!("GPU 没有返回结果"),
        }
        let mut data = reserve(level.bytes as usize)?;
        {
            let mapped = level.readback.get_mapped_range(..).context("读回结果失败")?;
            data.extend_from_slice(&mapped);
        }
        level.readback.unmap();
        self.check_error()?;
        Ok(Rgba8Image { width: level.width, height: level.height, data })
    }

    fn name(&self) -> String {
        format!("GPU：{}（{}）", self.info.name, self.info.backend)
    }
}

pub(crate) fn instance() -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.flags = wgpu::InstanceFlags::empty();
    // FXC 是 Windows 自带的；DXC 要随软件附带。其他平台忽略这一项
    desc.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    wgpu::Instance::new(desc)
}

pub(crate) fn enumerate(instance: &wgpu::Instance) -> Vec<wgpu::Adapter> {
    let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    adapters.sort_by_key(|a| match a.get_info().device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
        wgpu::DeviceType::Cpu => 3,
    });
    adapters
}

pub(crate) fn describe(adapter: &wgpu::Adapter) -> AdapterInfo {
    let i = adapter.get_info();
    AdapterInfo {
        name: i.name,
        backend: match i.backend {
            wgpu::Backend::Dx12 => "Direct3D 12".into(),
            b => format!("{b:?}"),
        },
        software: i.device_type == wgpu::DeviceType::Cpu,
    }
}

/// 测试里一次只让一个测试用软件渲染设备，用到的测试开头先拿这把锁。
///
/// 微软的软件渲染器（WARP）在一个进程里有几个设备同时编译着色器时，偶尔在它自己的线程里访问冲突
/// （`d3d10warp!PixelJitProgram::ClassifyVars`），整个测试程序以 0xc0000005 退出。只在新机器第一次跑时出现。
/// 产品只建一个设备，而且只用真实显卡，不受影响。经过见 CORE-20261216-02 计划的执行记录（2026-12-23）。
#[cfg(test)]
pub(crate) fn one_software_device_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 不用 wgpu 自带的 create_buffer_init：设备丢失时它会 panic。
pub(crate) fn uniform<T: Pod>(device: &wgpu::Device, queue: &wgpu::Queue, value: &T) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: size_of::<T>() as u64,
        usage: Usage::UNIFORM | Usage::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, bytemuck::bytes_of(value));
    buffer
}
