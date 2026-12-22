use crate::{AdapterChoice, CpuRenderer, GpuRenderer, Params, PreviewSource, Renderer, Rgba8Image};
use anyhow::{Context, Result, anyhow};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

/// 优先 GPU；没有可用显卡时直接用 CPU。GPU 出错时重建一次，仍不行就改用 CPU，不退出（R-007）。
pub struct AutoRenderer {
    choice: Option<AdapterChoice>,
    source: Option<Arc<PreviewSource>>,
    gpu: Option<GpuRenderer>,
    cpu: CpuRenderer,
}

impl AutoRenderer {
    /// `choice` 为 None 时只用 CPU。默认应传 `Some(AdapterChoice::Hardware)`：
    /// 软件渲染（WARP）上传大图极慢，不如直接用 CPU。
    pub fn new(choice: Option<AdapterChoice>) -> Self {
        let mut r = Self { choice, source: None, gpu: None, cpu: CpuRenderer::default() };
        r.rebuild();
        r
    }

    /// 当前是否在用 GPU。
    pub fn on_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// 丢弃旧的 GPU 环境并重建，重新上传预览源。失败时 `gpu` 为 None。
    fn rebuild(&mut self) {
        // D3D12 在同一进程里对同一块显卡只给一个设备，旧的不释放，新的也拿不到
        if let Some(old) = self.gpu.take() {
            _ = guard(|| {
                drop(old);
                Ok(())
            });
        }
        let Some(choice) = self.choice else { return };
        let built = guard(|| {
            let mut gpu = GpuRenderer::new(choice)?;
            if let Some(source) = &self.source {
                gpu.set_source(source.clone())?;
            }
            Ok(gpu)
        });
        match built {
            Ok(gpu) => {
                log::info!("渲染改用 {}", gpu.name());
                self.gpu = Some(gpu);
            }
            Err(e) => log::warn!("GPU 不可用，改用 CPU：{e:#}"),
        }
    }

    /// 在 GPU 上执行；失败时重建后再试一次。返回 None 表示应改用 CPU。
    fn try_gpu<T>(&mut self, mut f: impl FnMut(&mut GpuRenderer) -> Result<T>) -> Option<T> {
        for _ in 0..2 {
            let gpu = self.gpu.as_mut()?;
            match guard(|| f(gpu)) {
                Ok(v) => return Some(v),
                Err(e) => {
                    log::warn!("GPU 出错，重建：{e:#}");
                    self.rebuild();
                }
            }
        }
        log::warn!("GPU 重建后仍然出错，改用 CPU");
        self.gpu = None;
        self.choice = None;
        None
    }
}

impl Renderer for AutoRenderer {
    fn set_source(&mut self, source: Arc<PreviewSource>) -> Result<()> {
        self.source = Some(source.clone());
        self.cpu.set_source(source.clone())?;
        if self.gpu.is_some() {
            self.try_gpu(|gpu| gpu.set_source(source.clone()));
        }
        Ok(())
    }

    fn render(&mut self, params: &Params, long_edge: u32) -> Result<Rgba8Image> {
        self.source.as_ref().context("还没有设置预览源")?;
        match self.try_gpu(|gpu| gpu.render(params, long_edge)) {
            Some(image) => Ok(image),
            None => guard(|| self.cpu.render(params, long_edge)),
        }
    }

    fn name(&self) -> String {
        self.gpu.as_ref().map_or_else(|| self.cpu.name(), |g| g.name())
    }
}

/// 兜底：wgpu 对少数内部错误仍会 panic，标准库在建不出线程时也会。
fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|e| {
        let text = e.downcast_ref::<String>().map(String::as_str).or(e.downcast_ref::<&str>().copied());
        Err(anyhow!("内部崩溃：{}", text.unwrap_or("原因未知")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_image;

    fn source(w: u32, h: u32) -> Arc<PreviewSource> {
        Arc::new(PreviewSource::from_full(&test_image(w, h, 5).unwrap()).unwrap())
    }

    /// 本机没有任何 GPU 适配器（包括软件渲染）时跳过，并在输出里说明。
    fn software() -> Option<GpuRenderer> {
        match GpuRenderer::new(AdapterChoice::Software) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("跳过：没有软件渲染适配器（{e:#}）");
                None
            }
        }
    }

    fn max_diff(a: &[u8], b: &[u8]) -> u8 {
        a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0)
    }

    #[test]
    fn 只用_cpu() {
        let mut r = AutoRenderer::new(None);
        assert!(!r.on_gpu());
        r.set_source(source(300, 200)).unwrap();
        let out = r.render(&Params { exposure: 1.0 }, 100).unwrap();
        assert_eq!((out.width, out.height), (300, 200));
        assert_eq!(r.name(), "CPU");
    }

    #[test]
    fn 没有预览源时报错() {
        assert!(AutoRenderer::new(None).render(&Params::default(), 100).is_err());
    }

    /// GPU 与 CPU 用同一份参数，每个通道最多差 1 级（pow 的实现不同）。
    #[test]
    fn gpu_与_cpu_一致() {
        let _one = crate::gpu::one_software_device_at_a_time();
        let Some(mut gpu) = software() else { return };
        let mut cpu = CpuRenderer::default();
        // 含坏像素和高光
        let mut img = test_image(640, 427, 9).unwrap();
        img.data[0] = f32::NAN;
        img.data[5] = f32::INFINITY;
        img.data[10] = -3.0;
        img.data[20] = 1e9;
        let src = Arc::new(PreviewSource::from_full(&img).unwrap());
        gpu.set_source(src.clone()).unwrap();
        cpu.set_source(src).unwrap();
        for ev in [-16.0, -2.5, 0.0, 0.7, 3.0, 16.0, f32::NAN] {
            let p = Params { exposure: ev };
            let (a, b) = (gpu.render(&p, 640).unwrap(), cpu.render(&p, 640).unwrap());
            assert_eq!((a.width, a.height), (b.width, b.height));
            let d = max_diff(&a.data, &b.data);
            assert!(d <= 1, "曝光 {ev} 时最多差 {d} 级");
        }
    }

    /// 设备丢失后自动重建，重建不了就用 CPU，结果始终正确。
    #[test]
    fn 设备丢失后继续出图() {
        let _one = crate::gpu::one_software_device_at_a_time();
        let Some(_probe) = software() else { return };
        drop(_probe);
        let mut r = AutoRenderer::new(Some(AdapterChoice::Software));
        let src = source(320, 200);
        r.set_source(src.clone()).unwrap();
        let mut cpu = CpuRenderer::default();
        cpu.set_source(src).unwrap();
        let p = Params { exposure: 0.5 };
        let want = cpu.render(&p, 320).unwrap();
        for _ in 0..3 {
            if let Some(gpu) = &r.gpu {
                gpu.destroy_device_for_test();
            }
            let got = r.render(&p, 320).unwrap();
            assert!(max_diff(&got.data, &want.data) <= 1);
        }
    }
}
