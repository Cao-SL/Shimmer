//! tv-infer-check：用同一个随机权重网络比较各推理后端（验证项 D2）。
//!
//! 每个后端放在单独的子进程里跑：某个后端崩溃或卡死只影响它自己，首次加载时间也不受别的后端影响。
//! 动态库只从环境变量 ORT_DYLIB_PATH 或本程序所在目录加载。绝不能只给文件名：Windows 的 System32 里
//! 有微软自带的另一个版本的 onnxruntime.dll，会被悄悄加载进来。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use ort::ep::{self, ExecutionProviderDispatch};
use ort::session::{Session, builder::SessionBuilder};
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};
use tv_infer::{model, sysinfo};

#[cfg(target_os = "macos")]
const BACKENDS: &[&str] = &["cpu", "coreml", "webgpu"];
#[cfg(not(target_os = "macos"))]
const BACKENDS: &[&str] = &["cpu", "directml", "webgpu"];

const WARMUP: usize = 5;
/// 子进程最后一行结果的前缀，用来和 ONNX Runtime 自己的输出区分
const MARK: &str = "TV-RESULT ";

#[derive(Serialize)]
struct Report {
    system: sysinfo::SystemInfo,
    model: ModelInfo,
    runtime: Option<Runtime>,
    backends: Vec<Backend>,
}

#[derive(Serialize)]
struct ModelInfo {
    description: &'static str,
    nodes: usize,
    bytes: usize,
}

#[derive(Serialize, Deserialize, Clone)]
struct Runtime {
    build_info: String,
    providers: Vec<String>,
    load_ms: f64,
}

#[derive(Serialize, Deserialize, Default)]
struct Backend {
    name: String,
    /// 正常 / 部分退回 CPU / 不可用
    status: String,
    reason: Option<String>,
    /// 影响解读结果的情况，例如只有软件渲染
    note: Option<String>,
    /// 创建会话，含图优化和着色器编译
    session_ms: Option<f64>,
    first_run_ms: Option<f64>,
    runs: usize,
    median_ms: Option<f64>,
    p95_ms: Option<f64>,
    /// 与 CPU 后端结果的差，输出范围 0～1
    max_abs_diff: Option<f32>,
    mean_abs_diff: Option<f32>,
    /// 输出的最小值和最大值，用来确认结果没有全部饱和成一个数
    output_range: Option<(f32, f32)>,
    /// 性能记录里每个后端实际执行的节点数（融合后的一组算一个）
    executed_nodes: std::collections::BTreeMap<String, usize>,
    runtime: Option<Runtime>,
}

struct Args {
    out: Option<String>,
    runs: usize,
    budget: f64,
    only: Option<String>,
    require: Option<String>,
    child: Option<String>,
}

fn main() {
    // 必须在动态库加载之前、还没有其他线程时设置
    unsafe { std::env::set_var("ORT_DISABLE_TELEMETRY", "1") };
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("错误：{}", scrub(&format!("{e:#}")));
            std::process::exit(2);
        }
    }
}

fn run() -> Result<i32> {
    const USAGE: &str =
        "用法：tv-infer-check [--out <结果.json>] [--runs <次数，默认 50>] [--budget <每个后端最多秒数，默认 120>] \
         [--only cpu,directml,webgpu,coreml] [--require <库里必须编入的后端，逗号分隔>]";
    let mut a = Args { out: None, runs: 50, budget: 120.0, only: None, require: None, child: None };
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let value = args.next().with_context(|| format!("{name} 后面缺少内容\n{USAGE}"))?;
        match name.as_str() {
            "--out" => a.out = Some(value),
            "--runs" => a.runs = value.parse()?,
            "--budget" => a.budget = value.parse()?,
            "--only" => a.only = Some(value),
            "--require" => a.require = Some(value),
            "--child" => a.child = Some(value),
            _ => bail!("不认识的参数 {name}\n{USAGE}"),
        }
    }
    let library = library_path()?;
    if let Some(backend) = &a.child {
        let result = measure(backend, &library, a.runs, a.budget);
        println!("\n{MARK}{}", serde_json::to_string(&result)?);
        return Ok(0);
    }

    let (bytes, nodes) = model::build();
    let mut report = Report {
        system: sysinfo::collect(),
        model: ModelInfo { description: "随机权重 U-Net，输入 1x3x512x512", nodes, bytes: bytes.len() },
        runtime: None,
        backends: Vec::new(),
    };
    println!("{}  {}  {} 线程", report.system.os, report.system.cpu, report.system.logical_cpus);
    for g in &report.system.gpus {
        let software = if g.software { "（软件渲染）" } else { "" };
        println!("显卡 {}  驱动 {}  显存 {} MB{software}", g.name, g.driver, g.vram_mb);
    }
    for backend in BACKENDS.iter().filter(|b| a.only.as_ref().is_none_or(|o| o.split(',').any(|x| x == **b))) {
        let mut r = run_child(backend, &a).unwrap_or_else(|e| unavailable(backend, &e));
        if r.median_ms.is_some() {
            r.note = match *backend {
                "directml" | "webgpu" if report.system.gpus.iter().all(|g| g.software) => {
                    Some("没有硬件显卡，是软件渲染的速度，不能代表显卡".into())
                }
                "coreml" => Some("只能证明节点交给了 CoreML；CoreML 内部用 CPU、显卡还是神经网络引擎由系统决定".into()),
                _ => None,
            };
        }
        if let Some(rt) = r.runtime.take()
            && report.runtime.is_none()
        {
            println!("{}\n可用后端 {}", rt.build_info, rt.providers.join(", "));
            report.runtime = Some(rt);
        }
        print_backend(&r);
        report.backends.push(r);
    }
    if let Some(out) = &a.out {
        std::fs::write(out, serde_json::to_vec_pretty(&report)?).context("写结果文件失败")?;
    }
    // 没有显卡时 GPU 后端不可用属正常，只有 CPU 后端必须成功
    let cpu_ok = report.backends.iter().all(|b| b.name != "cpu" || b.status == "正常");
    let built_in = report.runtime.as_ref().map(|r| r.providers.as_slice()).unwrap_or_default();
    let missing: Vec<&str> =
        a.require.iter().flat_map(|r| r.split(',')).filter(|r| !built_in.iter().any(|p| p == r)).collect();
    if !missing.is_empty() {
        eprintln!("错误：动态库里没有编入 {}", missing.join(", "));
    }
    Ok(if cpu_ok && missing.is_empty() { 0 } else { 1 })
}

fn print_backend(r: &Backend) {
    let ms = |v: Option<f64>| v.map_or("-".into(), |v| format!("{v:.1}"));
    let diff = |v: Option<f32>| v.map_or("-".into(), |v| format!("{v:.2e}"));
    println!(
        "[{}] {}  创建会话 {} ms  首次 {} ms  中位 {} ms  95% {} ms（{} 次）  与 CPU 最大差 {} 平均差 {}  输出范围 {:.3?}  执行节点 {:?}{}{}",
        r.name,
        r.status,
        ms(r.session_ms),
        ms(r.first_run_ms),
        ms(r.median_ms),
        ms(r.p95_ms),
        r.runs,
        diff(r.max_abs_diff),
        diff(r.mean_abs_diff),
        r.output_range,
        r.executed_nodes,
        r.reason.as_ref().map_or(String::new(), |s| format!("\n    原因：{s}")),
        r.note.as_ref().map_or(String::new(), |s| format!("\n    注意：{s}"))
    );
}

fn unavailable(name: &str, e: &anyhow::Error) -> Backend {
    Backend {
        name: name.into(),
        status: "不可用".into(),
        reason: Some(scrub(&format!("{e:#}"))),
        ..Default::default()
    }
}

/// 启动子进程跑一个后端，超时就结束它。
fn run_child(backend: &str, a: &Args) -> Result<Backend> {
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--child", backend, "--runs", &a.runs.to_string(), "--budget", &a.budget.to_string()])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().context("没有输出管道")?;
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = stdout.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    // 除正式计时外，还要留出加载、热身、性能记录和 CPU 对照的时间
    let deadline = Instant::now() + Duration::from_secs_f64(a.budget * 3.0 + 300.0);
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() > deadline {
            child.kill()?;
            child.wait()?;
            bail!("超时，已结束子进程");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = reader.join().map_err(|_| anyhow!("读取子进程输出失败"))?;
    match text.lines().rev().find_map(|l| l.strip_prefix(MARK)) {
        Some(json) => {
            let mut r: Backend = serde_json::from_str(json)?;
            if !status.success() {
                // 结果已经算完，但进程在清理阶段出错，也要如实写出来
                r.reason = Some(format!("{}结束时进程异常退出：{status}", r.reason.unwrap_or_default()));
            }
            Ok(r)
        }
        None => bail!("子进程异常退出：{status}"),
    }
}

/// 在子进程里执行。任何失败都变成“不可用”加原因。
fn measure(name: &str, library: &Path, runs: usize, budget: f64) -> Backend {
    let mut result = Backend { name: name.into(), ..Default::default() };
    match measure_inner(name, library, runs, budget, &mut result) {
        Ok(()) => {}
        Err(e) => {
            result.status = "不可用".into();
            let last = scrub(format!("{e:#}").trim());
            result.reason = Some(match result.reason.take() {
                Some(first) if !first.ends_with(&last) => format!("{first}；允许退回 CPU 时：{last}"),
                _ => last,
            });
        }
    }
    result
}

fn measure_inner(name: &str, library: &Path, runs: usize, budget: f64, r: &mut Backend) -> Result<()> {
    let t = Instant::now();
    prefer_library_dir(library);
    // with_telemetry 默认是 true，会主动打开遥测事件，必须关掉
    let env = ort::init_from(library)?.with_telemetry(false).build()?;
    r.runtime = Some(Runtime {
        build_info: ort::info().to_string(),
        providers: available_providers()?,
        load_ms: t.elapsed().as_secs_f64() * 1000.0,
    });

    let (bytes, _) = model::build();
    let input = model::test_input();
    let expected = provider_name(name);

    // 先要求所有计算都在这个后端上，做不到就创建失败；这是判断有没有退回 CPU 的第一道检查
    let t = Instant::now();
    let strict = configure(Session::builder(&env)?, name, true).and_then(|mut b| Ok(b.commit_from_memory(&bytes)?));
    let (mut session, strict_ok) = match strict {
        Ok(s) => (s, true),
        Err(e) if name == "cpu" => return Err(e),
        Err(e) => {
            r.reason = Some(scrub(format!("不允许退回 CPU 时：{e:#}").trim()));
            let t2 = Instant::now();
            let s = configure(Session::builder(&env)?, name, false)?.commit_from_memory(&bytes)?;
            r.session_ms = Some(t2.elapsed().as_secs_f64() * 1000.0);
            (s, false)
        }
    };
    if strict_ok {
        r.session_ms = Some(t.elapsed().as_secs_f64() * 1000.0);
    }

    let t = Instant::now();
    let output = infer(&mut session, &input)?;
    r.first_run_ms = Some(t.elapsed().as_secs_f64() * 1000.0);
    if output.iter().any(|v| !v.is_finite()) {
        bail!("输出里有无效数值");
    }
    let range = output.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    r.output_range = Some(range);
    for _ in 1..WARMUP {
        infer(&mut session, &input)?;
    }
    let begin = Instant::now();
    let mut times = Vec::with_capacity(runs);
    while times.len() < runs && (times.len() < 5 || begin.elapsed().as_secs_f64() < budget) {
        let t = Instant::now();
        infer(&mut session, &input)?;
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    r.runs = times.len();
    r.median_ms = Some(percentile(&times, 50));
    r.p95_ms = Some(percentile(&times, 95));
    drop(session);

    // 第二道检查：另开一个带性能记录的会话跑一次，数每个节点实际由谁执行
    let profile = std::env::temp_dir().join(format!("tv-infer-{}", std::process::id()));
    let builder = configure(Session::builder(&env)?, name, strict_ok)?;
    let mut session = builder.with_profiling(&profile).map_err(plain)?.commit_from_memory(&bytes)?;
    infer(&mut session, &input)?;
    let file = session.end_profiling()?;
    let text = std::fs::read_to_string(&file).context("读取性能记录失败")?;
    let _ = std::fs::remove_file(&file);
    r.executed_nodes = count_nodes(&text)?;
    drop(session);

    let on_backend = r.executed_nodes.get(expected).copied().unwrap_or(0);
    let total: usize = r.executed_nodes.values().sum();
    if on_backend == 0 {
        bail!("没有任何节点在 {expected} 上执行，实际为 {:?}", r.executed_nodes);
    }
    r.status = if on_backend == total { "正常" } else { "部分退回 CPU" }.into();

    if name != "cpu" {
        let mut cpu = configure(Session::builder(&env)?, "cpu", true)?.commit_from_memory(&bytes)?;
        let reference = infer(&mut cpu, &input)?;
        let diffs = || output.iter().zip(&reference).map(|(a, b)| (a - b).abs());
        r.max_abs_diff = Some(diffs().fold(0.0, f32::max));
        r.mean_abs_diff = Some((diffs().map(f64::from).sum::<f64>() / reference.len() as f64) as f32);
    }
    Ok(())
}

fn plain<T>(e: ort::Error<T>) -> anyhow::Error {
    anyhow!("{}", e.message())
}

fn provider_name(backend: &str) -> &'static str {
    match backend {
        "directml" => "DmlExecutionProvider",
        "webgpu" => "WebGpuExecutionProvider",
        "coreml" => "CoreMLExecutionProvider",
        _ => "CPUExecutionProvider",
    }
}

fn configure(builder: SessionBuilder, backend: &str, strict: bool) -> Result<SessionBuilder> {
    use ep::ArbitrarilyConfigurableExecutionProvider as _;
    let provider: Option<ExecutionProviderDispatch> = match backend {
        "cpu" => None,
        // 有多块显卡时都选性能高的那块
        "directml" => Some(
            ep::DirectML::default()
                .with_performance_preference(ep::directml::PerformancePreference::HighPerformance)
                .build(),
        ),
        "webgpu" => {
            Some(ep::WebGPU::default().with_arbitrary_config("powerPreference", "high-performance").build())
        }
        "coreml" => Some(ep::CoreML::default().with_model_format(ep::coreml::ModelFormat::MLProgram).build()),
        _ => bail!("不认识的后端 {backend}"),
    };
    let Some(provider) = provider else { return Ok(builder) };
    let mut builder = builder.with_execution_providers([provider.error_on_failure()]).map_err(plain)?;
    if backend == "directml" {
        // DirectML 后端要求关闭内存复用规划
        builder = builder.with_memory_pattern(false).map_err(plain)?;
    }
    if strict {
        builder = builder.with_disable_cpu_fallback().map_err(plain)?;
    }
    Ok(builder)
}

fn infer(session: &mut Session, input: &[f32]) -> Result<Vec<f32>> {
    let tensor = TensorRef::from_array_view(([1usize, 3, model::SIZE, model::SIZE], input))?;
    let outputs = session.run(ort::inputs![tensor])?;
    // 复制到本进程内存，GPU 后端的回读时间算在内
    let (_, data) = outputs[0].try_extract_tensor::<f32>()?;
    if data.len() != model::OUTPUT_LEN {
        bail!("输出大小不对：{}", data.len());
    }
    Ok(data.to_vec())
}

/// 最近名次法：50 次的 95% 分位是从小到大第 48 个。
fn percentile(sorted: &[f64], p: usize) -> f64 {
    sorted[(sorted.len() * p).div_ceil(100).max(1) - 1]
}

/// 统计性能记录里各后端执行的节点。
fn count_nodes(profile: &str) -> Result<std::collections::BTreeMap<String, usize>> {
    let events: Vec<serde_json::Value> = serde_json::from_str(profile).context("性能记录格式不对")?;
    let mut counts = std::collections::BTreeMap::new();
    for e in &events {
        let is_kernel = e["cat"] == "Node" && e["name"].as_str().is_some_and(|n| n.ends_with("_kernel_time"));
        if let (true, Some(p)) = (is_kernel, e["args"]["provider"].as_str()) {
            *counts.entry(p.to_string()).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

fn available_providers() -> Result<Vec<String>> {
    let api = ort::api();
    let mut names: *mut *mut std::ffi::c_char = std::ptr::null_mut();
    let mut count = 0;
    unsafe {
        ort::Error::result_from_status((api.GetAvailableProviders)(&mut names, &mut count))?;
        let list = (0..count as usize)
            .map(|i| std::ffi::CStr::from_ptr(*names.add(i)).to_string_lossy().into_owned())
            .collect();
        let _ = ort::Error::result_from_status((api.ReleaseAvailableProviders)(names, count));
        Ok(list)
    }
}

fn library_path() -> Result<PathBuf> {
    let name = if cfg!(windows) { "onnxruntime.dll" } else { "libonnxruntime.dylib" };
    let path = match std::env::var_os("ORT_DYLIB_PATH") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => std::env::current_exe()?.parent().context("找不到程序目录")?.join(name),
    };
    if !path.is_file() {
        bail!("没有找到 {name}：请放在本程序同一目录，或用环境变量 ORT_DYLIB_PATH 给出完整路径");
    }
    Ok(std::path::absolute(path)?)
}

/// 让 DirectML.dll、dxcompiler.dll 优先从 ONNX Runtime 所在目录加载，而不是用系统里的旧版本。
fn prefer_library_dir(_library: &Path) {
    #[cfg(windows)]
    if let Some(dir) = _library.parent() {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        unsafe { windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW(wide.as_ptr()) };
    }
}

/// 去掉文字里的完整路径，只留文件名。路径里可能有用户名。
fn scrub(text: &str) -> String {
    let is_end = |c: char| c.is_whitespace() || "\"'`<>|()（）：；，".contains(c);
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let b = rest.as_bytes();
        // 前一个字符是字母的不算盘符，例如 http://
        let drive = b.len() > 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/')
            && !out.ends_with(|c: char| c.is_ascii_alphanumeric());
        let unix = ["/Users/", "/home/", "/private/", "/var/", "/Volumes/"].iter().any(|p| rest.starts_with(p));
        if drive || unix {
            let end = rest.find(is_end).unwrap_or(rest.len());
            out.push_str(rest[..end].rsplit(['\\', '/']).next().unwrap_or(""));
            rest = &rest[end..];
        } else {
            let c = rest.chars().next().unwrap_or_default();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // 假路径分段写，免得被仓库的敏感信息扫描当成真路径
    #[test]
    fn 路径只留文件名() {
        assert_eq!(scrub(concat!(r"打不开 `C:\Us", r"ers\某人\a b.dll`")), "打不开 `a b.dll`");
        assert_eq!(scrub("D:\\a\\x\\y.cc:120 出错"), "y.cc:120 出错");
        assert_eq!(scrub(concat!("/Us", "ers/me/lib.dylib missing")), "lib.dylib missing");
        assert_eq!(scrub("比例 1:2，http://x"), "比例 1:2，http://x");
    }

    #[test]
    fn 分位数() {
        let v: Vec<f64> = (1..=50).map(f64::from).collect();
        assert_eq!(percentile(&v, 50), 25.0);
        assert_eq!(percentile(&v, 95), 48.0);
        assert_eq!(percentile(&v[..1], 95), 1.0);
    }

    #[test]
    fn 节点统计只数实际执行的() {
        let log = r#"[{"cat":"Session","name":"model_run"},
            {"cat":"Node","name":"a_kernel_time","args":{"provider":"DmlExecutionProvider"}},
            {"cat":"Node","name":"a_fence_before","args":{}},
            {"cat":"Node","name":"b_kernel_time","args":{"provider":"CPUExecutionProvider"}}]"#;
        let n = count_nodes(log).unwrap();
        assert_eq!(n["DmlExecutionProvider"], 1);
        assert_eq!(n["CPUExecutionProvider"], 1);
    }
}
