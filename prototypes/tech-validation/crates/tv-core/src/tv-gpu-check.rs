//! 技术验证 B 项的完整检查。结果 JSON 输出到标准输出，进度输出到标准错误。
//!
//! 用法：tv-gpu-check [--out 结果文件]。有 --out 时每完成一步就更新文件，中途崩溃也留下已有结果。
//! 退出码：0 全部达标；1 有不达标；2 没有适配器（只测了 CPU）。
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    process::{Command, ExitCode},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use tv_core::*;

const P: Params = Params {
    exposure: 0.6,
    contrast: 0.3,
    saturation: 0.4,
};
const STEADY_RUNS: usize = 60;
static PANICS: AtomicUsize = AtomicUsize::new(0);

fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|info| {
        PANICS.fetch_add(1, Ordering::Relaxed);
        eprintln!("内部崩溃：{info}");
    }));
    let mut args = std::env::args().skip(1);
    let mut out = None;
    while let Some(a) = args.next() {
        match (a.as_str(), args.next()) {
            ("--out", Some(path)) => out = Some(PathBuf::from(path)),
            _ => {
                eprintln!("用法：tv-gpu-check [--out 结果文件]");
                return ExitCode::from(64);
            }
        }
    }

    // 必须是进程里第一次使用 GPU，才能测到首次初始化的时间
    let start = Instant::now();
    let first = GpuRenderer::new(AdapterChoice::Any);
    let cold_init = ms(start.elapsed());
    let first_error = first.err().map(|e| format!("{e:#}"));
    let adapters = GpuRenderer::adapters();

    let mut report = json!({
        "check": "tv-gpu-check",
        "status": "中途中断",
        "system": system(),
        "adapters": adapters,
        "cold_init_ms": if adapters.is_empty() { Value::Null } else { cold_init.into() },
    });
    let save = |report: &Value| {
        if let Some(path) = &out
            && let Err(e) = std::fs::write(path, pretty(report))
        {
            eprintln!("写结果文件失败：{e}");
        }
    };
    save(&report);

    let mut pass = first_error.is_none();
    if let Some(e) = first_error {
        eprintln!("GPU 不可用：{e}");
        report["init_error"] = e.into();
    }
    let mut results = vec![json!({}); adapters.len()];
    for (i, a) in adapters.iter().enumerate() {
        eprintln!("[{}] {}，{}，驱动 {}", i, a.name, a.backend, a.driver);
        let choice = AdapterChoice::Index(i);
        results[i]["adapter"] = json!(a);
        for (key, check) in [
            ("b2_consistency", consistency as fn(_) -> _),
            ("b4_faults", faults),
        ] {
            eprintln!("  {key}……");
            let (ok, mut value) =
                check(choice).unwrap_or_else(|e| (false, json!({ "error": format!("{e:#}") })));
            pass &= ok;
            eprintln!("  {key}：{}", if ok { "达标" } else { "不达标" });
            value["pass"] = ok.into();
            results[i][key] = value;
            report["results"] = json!(results);
            save(&report);
        }
    }
    eprintln!("b3_timing……");
    match timing(adapters.len()) {
        Ok(v) => report["b3_timing"] = v,
        Err(e) => {
            pass = false;
            report["b3_timing"] = json!({ "error": format!("{e:#}") });
        }
    }
    let panics = PANICS.load(Ordering::Relaxed);
    report["panics"] = panics.into();
    let (status, code) = match (adapters.is_empty(), pass && panics == 0) {
        (true, _) => ("没有适配器", 2),
        (_, true) => ("达标", 0),
        _ => ("不达标", 1),
    };
    report["status"] = status.into();
    save(&report);
    println!("{}", pretty(&report));
    eprintln!("{status}");
    ExitCode::from(code)
}

/// B2：各种图、尺寸、参数下，每个通道最多差 1 级。
fn consistency(choice: AdapterChoice) -> Result<(bool, Value)> {
    let mut gpu = GpuRenderer::new(choice)?;
    let mut cpu = CpuRenderer::default();
    let (mut total, mut images, mut failures) = (Diff::default(), vec![], vec![]);
    let mut check = |name: &str,
                     image: LinearImage,
                     params: &[Params],
                     edges: &[u32]|
     -> Result<()> {
        eprintln!("    {name} {}x{}", image.width, image.height);
        gpu.set_source(&image)?;
        let size = [image.width, image.height];
        cpu.set_source_shared(image.into())?;
        let mut sum = Diff::default();
        for p in params {
            for &edge in edges {
                let d = compare(&cpu.render(p, edge)?, &gpu.render(p, edge)?)
                    .context("输出尺寸不同")?;
                if d.max > 1 {
                    failures.push(json!({ "image": name, "size": size, "long_edge": edge, "params": p, "diff": diff(&d) }));
                }
                sum.merge(d);
            }
        }
        total.merge(sum);
        images.push(json!({ "image": name, "size": size, "long_edges": edges, "params": params.len(), "diff": diff(&sum) }));
        Ok(())
    };

    let params = check_params();
    for (w, h) in [
        (1, 1),
        (2, 1),
        (1, 7),
        (3, 2),
        (33, 17),
        (601, 403),
        (5000, 3),
        (3, 5000),
        (40000, 20),
        (1501, 1001),
    ] {
        check(
            "合成图",
            synthetic_image(w, h, 7),
            &params,
            &[1, 64, 333, 1280, 65535],
        )?;
    }
    check(
        "全 0",
        LinearImage {
            width: 64,
            height: 48,
            data: vec![0.0; 64 * 48 * 4],
        },
        &params,
        &[10, 64],
    )?;
    check(
        "极端像素值",
        extreme_image(1201, 803),
        &params,
        &[100, 450, 1201],
    )?;
    check(
        "合成图 24MP",
        synthetic_image(6000, 4000, 7),
        &params,
        &[1280, 2560, 6000],
    )?;
    check(
        "合成图 61MP",
        synthetic_image(9504, 6336, 7),
        &params[..4],
        &[1280, 2560, 9504],
    )?;
    Ok((
        failures.is_empty(),
        json!({ "total": diff(&total), "images": images, "failures": failures }),
    ))
}

fn diff(d: &Diff) -> Value {
    json!({
        "max": d.max,
        "pixels": d.pixels,
        "differing_pixels": d.differing,
        "differing_percent": d.differing as f64 * 100.0 / d.pixels.max(1) as f64,
        "over_one_pixels": d.over_one,
    })
}

/// B4：设备丢失、显存不足后程序不退出，下一次渲染仍能出图且结果正确。
fn faults(choice: AdapterChoice) -> Result<(bool, Value)> {
    let image = synthetic_image(1500, 1000, 5);
    let mut cpu = CpuRenderer::default();
    cpu.set_source(&image)?;
    let expected = cpu.render(&P, 1280)?;
    let mut cases = vec![];
    let mut all_ok = true;
    let mut record = |name: &str, f: &mut dyn FnMut() -> Result<Value>| {
        let (ok, detail) = match f() {
            Ok(v) => (true, v),
            Err(e) => (false, format!("{e:#}").into()),
        };
        all_ok &= ok;
        cases.push(json!({ "case": name, "pass": ok, "detail": detail }));
    };
    let check = |r: &mut dyn Renderer| -> Result<f64> {
        let start = Instant::now();
        let out = r.render(&P, 1280)?;
        let time = ms(start.elapsed());
        let max = compare(&expected, &out).context("输出尺寸不同")?.max;
        ensure!(max <= 1, "恢复后结果不对，最大差 {max}");
        Ok(time)
    };
    let start = || -> Result<AutoRenderer> {
        let mut r = AutoRenderer::new(choice);
        r.set_source(&image)?;
        check(&mut r)?;
        ensure!(r.gpu().is_some(), "一开始就没用上 GPU：{:?}", r.events());
        Ok(r)
    };

    let mut lost = vec![("device.destroy()", Fault::DestroyDevice)];
    if cfg!(windows) {
        lost.push(("D3D12 RemoveDevice", Fault::RemoveDevice));
    }
    for (name, fault) in lost {
        record(
            &format!("{name}，渲染之间，连续 10 次"),
            &mut || {
                let mut r = start()?;
                let mut times = vec![];
                for _ in 0..10 {
                    r.gpu()
                        .context("没能重建 GPU")?
                        .fault_injector()
                        .inject(fault)?;
                    times.push(check(&mut r)?);
                }
                ensure!(r.gpu().is_some(), "没能重建 GPU：{:?}", r.events());
                Ok(
                    json!({ "recover_ms": stats(times), "renderer": r.name(), "last_event": r.events().iter().rev().nth(1) }),
                )
            },
        );
        record(&format!("{name}，换原图之前"), &mut || {
            let mut r = start()?;
            r.gpu()
                .context("没有 GPU")?
                .fault_injector()
                .inject(fault)?;
            r.set_source(&image)?;
            check(&mut r)?;
            Ok(json!({ "renderer": r.name() }))
        });
        record(
            &format!("{name}，渲染途中由另一线程触发，20 次"),
            &mut || {
                let mut r = start()?;
                let mut on_cpu = 0;
                for delay in 0..20 {
                    if let Some(gpu) = r.gpu() {
                        let injector = gpu.fault_injector();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(delay / 2));
                            injector.inject(fault)
                        });
                    }
                    for _ in 0..4 {
                        check(&mut r)?;
                    }
                    if r.gpu().is_none() {
                        on_cpu += 1;
                        r.set_source(&image)?;
                    }
                }
                Ok(json!({ "fell_back_to_cpu": on_cpu }))
            },
        );
    }
    record("申请 1 TB 缓冲，同一设备继续可用", &mut || {
        let mut gpu = GpuRenderer::new(choice)?;
        gpu.set_source(&image)?;
        gpu.fault_injector().inject(Fault::HugeBuffer)?;
        check(&mut gpu)?;
        Ok(Value::Null)
    });
    // wgpu 只在 D3D12 上支持预算阈值，Metal 上不会触发
    for percent in [0, 1] {
        record(
            &format!("显存预算限为 {percent}%，打开 24MP 图"),
            &mut || {
                let big = synthetic_image(6000, 4000, 7);
                let mut r = AutoRenderer::with_memory_budget(choice, Some(percent));
                r.set_source(&big)?;
                let mut cpu = CpuRenderer::default();
                cpu.set_source_shared(big.into())?;
                let max = compare(&cpu.render(&P, 1280)?, &r.render(&P, 1280)?)
                    .context("输出尺寸不同")?
                    .max;
                ensure!(max <= 1, "结果不对，最大差 {max}");
                Ok(json!({ "renderer": r.name(), "last_event": r.events().last() }))
            },
        );
    }
    Ok((all_ok, json!({ "cases": cases })))
}

/// B3：同一张 24MP 图在 CPU 多线程和各适配器上的耗时。各渲染器轮流测，外界干扰对它们大致相同。
fn timing(adapters: usize) -> Result<Value> {
    let image = synthetic_image(6000, 4000, 7);
    let mut engines: Vec<Box<dyn Renderer>> = vec![Box::new(CpuRenderer::default())];
    let mut init = vec![None];
    for i in 0..adapters {
        let mut times = vec![];
        for _ in 0..5 {
            let start = Instant::now();
            let gpu = GpuRenderer::new(AdapterChoice::Index(i))?;
            times.push(ms(start.elapsed()));
            drop(gpu);
        }
        init.push(Some(stats(times)));
        engines.push(Box::new(GpuRenderer::new(AdapterChoice::Index(i))?));
    }

    let mut open = vec![[const { vec![] }; 3]; engines.len()];
    for _ in 0..5 {
        for (r, t) in engines.iter_mut().zip(&mut open) {
            let mut lap = Instant::now();
            let mut next = || ms(std::mem::replace(&mut lap, Instant::now()).elapsed());
            r.set_source(&image)?;
            t[0].push(next());
            r.render(&P, 1280)?;
            t[1].push(next());
            r.render(&P, 2560)?;
            t[2].push(next());
        }
    }
    let mut drag = vec![[const { vec![] }; 2]; engines.len()];
    for run in 0..STEADY_RUNS / 10 {
        for (r, t) in engines.iter_mut().zip(&mut drag) {
            for (edge, t) in [1280, 2560].into_iter().zip(t) {
                for i in 0..10 {
                    let p = Params {
                        exposure: (run * 10 + i) as f32 / 30.0 - 1.0,
                        ..P
                    };
                    let start = Instant::now();
                    r.render(&p, edge)?;
                    t.push(ms(start.elapsed()));
                }
            }
        }
    }
    let results = engines.iter().zip(init).zip(open).zip(drag).map(
        |(((r, init), [source, first1, first2]), [drag1, drag2])| {
            json!({
                "renderer": r.name(),
                "init_ms": init,
                "set_source_ms": stats(source),
                "first_render_1280_ms": stats(first1),
                "first_render_2560_ms": stats(first2),
                "render_1280_ms": stats(drag1),
                "render_2560_ms": stats(drag2),
            })
        },
    );
    Ok(json!({ "source": "6000x4000", "renderers": results.collect::<Vec<_>>() }))
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e5).round() / 100.0
}

fn stats(mut v: Vec<f64>) -> Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() as f64 * q).ceil() as usize).clamp(1, v.len()) - 1];
    json!({ "runs": v.len(), "min": v[0], "median": at(0.5), "p95": at(0.95), "max": v[v.len() - 1] })
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).expect("JSON 一定能序列化")
}

/// 只取系统版本和处理器型号，不取电脑名、用户名和路径。
fn system() -> Value {
    let run = |cmd: &str, args: &[&str]| {
        let out = Command::new(cmd).args(args).output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let (os, cpu) = if cfg!(windows) {
        let key = r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0";
        (
            // 输出随系统语言变化，只取其中的版本号
            run("cmd", &["/c", "ver"]).and_then(|s| {
                let version = s
                    .split(|c: char| !c.is_ascii_digit() && c != '.')
                    .max_by_key(|p| p.len())?;
                Some(format!("Windows {version}"))
            }),
            run("reg", &["query", key, "/v", "ProcessorNameString"])
                .and_then(|s| Some(s.split("REG_SZ").nth(1)?.trim().to_string())),
        )
    } else {
        (
            run("sw_vers", &["-productVersion"]).map(|v| format!("macOS {v}")),
            run("sysctl", &["-n", "machdep.cpu.brand_string"]),
        )
    };
    json!({
        "os": os,
        "cpu": cpu,
        "threads": std::thread::available_parallelism().map_or(0, |n| n.get()),
        "optimized_build": !cfg!(debug_assertions),
    })
}
