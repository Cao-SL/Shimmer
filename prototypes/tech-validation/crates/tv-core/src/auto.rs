use crate::{
    AdapterChoice, CpuRenderer, GpuRenderer, LinearImage, Params, Renderer, Rgba8Image,
    cpu::{check, copy},
};
use anyhow::{Context, Result, anyhow};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

/// 优先 GPU；GPU 出错时重建一次，仍不行就退回 CPU。换原图时会再试一次 GPU。
pub struct AutoRenderer {
    choice: AdapterChoice,
    memory_budget: Option<u8>,
    source: Option<Arc<LinearImage>>,
    gpu: Option<GpuRenderer>,
    cpu: CpuRenderer,
    events: Vec<String>,
}

impl AutoRenderer {
    pub fn new(choice: AdapterChoice) -> Self {
        Self::with_memory_budget(choice, None)
    }

    /// 见 `GpuRenderer::with_memory_budget`，只用于测试。
    pub fn with_memory_budget(choice: AdapterChoice, memory_budget: Option<u8>) -> Self {
        let mut r = Self {
            choice,
            memory_budget,
            source: None,
            gpu: None,
            cpu: CpuRenderer::default(),
            events: vec![],
        };
        r.rebuild();
        r
    }

    /// 出错和恢复的记录，按发生顺序。
    pub fn events(&self) -> &[String] {
        &self.events
    }

    /// 当前在用的 GPU 渲染器；退回 CPU 后是 None。
    pub fn gpu(&self) -> Option<&GpuRenderer> {
        self.gpu.as_ref()
    }

    /// 丢弃旧的 GPU 环境并重建，重新上传原图。失败时 `gpu` 为 None。
    fn rebuild(&mut self) {
        // D3D12 在同一进程里对同一块显卡只给一个设备，旧的不释放，新的也拿不到
        if let Some(old) = self.gpu.take() {
            _ = guard(|| {
                drop(old);
                Ok(())
            });
        }
        let built = guard(|| {
            let mut gpu = GpuRenderer::with_memory_budget(self.choice, self.memory_budget)?;
            if let Some(source) = &self.source {
                gpu.set_source(source)?;
            }
            Ok(gpu)
        });
        match built {
            Ok(gpu) => {
                self.events.push(format!("启用 {}", gpu.name()));
                self.gpu = Some(gpu);
            }
            Err(e) => self.events.push(format!("GPU 不可用，改用 CPU：{e:#}")),
        }
    }

    /// 在 GPU 上执行；失败时重建后再试一次。返回 None 表示应改用 CPU。
    fn on_gpu<T>(&mut self, mut f: impl FnMut(&mut GpuRenderer) -> Result<T>) -> Option<T> {
        for _ in 0..2 {
            let gpu = self.gpu.as_mut()?;
            match guard(|| f(gpu)) {
                Ok(v) => return Some(v),
                Err(e) => {
                    self.events.push(format!("GPU 出错，重建：{e:#}"));
                    self.rebuild();
                }
            }
        }
        self.events.push("重建后仍然出错，改用 CPU".into());
        self.gpu = None;
        None
    }
}

impl Renderer for AutoRenderer {
    fn set_source(&mut self, image: &LinearImage) -> Result<()> {
        check(image)?;
        let image = Arc::new(copy(image)?);
        self.source = Some(image.clone());
        self.cpu.set_source_shared(image.clone())?;
        if self.gpu.is_none() {
            self.rebuild();
        } else {
            self.on_gpu(|gpu| gpu.set_source(&image));
        }
        Ok(())
    }

    fn render(&mut self, params: &Params, long_edge: u32) -> Result<Rgba8Image> {
        self.source.as_ref().context("还没有设置原图")?;
        match self.on_gpu(|gpu| gpu.render(params, long_edge)) {
            Some(image) => Ok(image),
            None => guard(|| self.cpu.render(params, long_edge)),
        }
    }

    fn name(&self) -> String {
        self.gpu
            .as_ref()
            .map_or_else(|| self.cpu.name(), |g| g.name())
    }
}

/// 兜底：wgpu 对少数内部错误仍会 panic，标准库在建不出线程时也会。
fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|e| {
        let text = e
            .downcast_ref::<String>()
            .map(String::as_str)
            .or(e.downcast_ref::<&str>().copied());
        Err(anyhow!("内部崩溃：{}", text.unwrap_or("原因未知")))
    })
}
