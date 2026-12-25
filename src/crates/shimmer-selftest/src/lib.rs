//! 设备自测的执行器：远程调试的"测试级"命令实际做的事。
//!
//! - [`golden`]：每个金样用例在 GPU 和同一台机器的 CPU 上各渲染一次并比较；
//! - [`drag`]：另开一个测量窗口量拖动延迟；
//! - [`export`]：大图导出计时；
//! - [`runs`]：一次只跑一项，记住最近几次的结果和产物。
//!
//! 只用程序生成的图（`shimmer_core::synth` 和本包生成的大图），不接受任何文件路径。
//! 如实性：要求硬件显卡却建不出来、着色器编译失败，都是"失败"加原因，不换成软件渲染，也不报"未运行"。
pub mod drag;
pub mod export;
pub mod golden;
pub mod runs;

use shimmer_core::{AdapterInfo, GpuRenderer};
use shimmer_remote::proto::{Detail, GpuInfo, RunState, TestReport};
use std::time::Instant;

/// 一份产物：名字和内容。只放在内存里。
pub type Artifact = (String, Vec<u8>);

/// 一项测试的结果和产物。`artifacts` 的清单由 [`runs`] 填进报告。
pub struct Finished {
    pub report: TestReport,
    pub artifacts: Vec<Artifact>,
}

impl Finished {
    pub(crate) fn failed(suite: &str, started: Instant, reason: impl Into<String>) -> Self {
        Self::new(suite, started, RunState::Failed, Some(reason.into()), None, Detail::None)
    }

    pub(crate) fn new(
        suite: &str,
        started: Instant,
        state: RunState,
        reason: Option<String>,
        renderer: Option<GpuInfo>,
        detail: Detail,
    ) -> Self {
        let seconds = started.elapsed().as_secs_f64();
        let suite = suite.to_owned();
        Self {
            report: TestReport { suite, state, reason, renderer, seconds, detail, artifacts: Vec::new() },
            artifacts: Vec::new(),
        }
    }
}

pub fn gpu_info(a: &AdapterInfo) -> GpuInfo {
    GpuInfo {
        name: a.name.clone(),
        backend: a.backend.clone(),
        software: a.software,
        driver: None,
        dedicated_memory_bytes: None,
    }
}

/// 这台机器上有哪些渲染设备，失败的原因里附上，不用再问一遍
pub(crate) fn adapters_text() -> String {
    let all = GpuRenderer::adapters();
    if all.is_empty() {
        return "系统里没有找到任何渲染设备".into();
    }
    let one = |a: &AdapterInfo| format!("{}（{}{}）", a.name, a.backend, if a.software { "，软件渲染" } else { "" });
    format!("系统里的渲染设备：{}", all.iter().map(one).collect::<Vec<_>>().join("、"))
}
