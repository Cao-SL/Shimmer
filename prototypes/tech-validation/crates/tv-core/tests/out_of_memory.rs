//! 给子进程设内存上限，制造真实的内存不足。软件渲染的"显存"就是内存，所以能测到 D3D12 真正返回的错误；
//! 真实显卡的显存不受这个上限约束，不在这里测。
#![cfg(windows)]
use std::process::Command;
use tv_core::*;
use windows::Win32::System::{JobObjects::*, ProcessStatus::*, Threading::GetCurrentProcess};

const CHILD: &str = "TV_OOM_EXTRA_MB";
const P: Params = Params {
    exposure: 0.6,
    contrast: 0.3,
    saturation: 0.4,
};

#[test]
fn 内存不足时不退出() {
    if !GpuRenderer::adapters().iter().any(|a| a.software) {
        eprintln!("跳过：没有软件渲染适配器");
        return;
    }
    // 依次对应：连原图都复制不下、上传时不足、缩小时不足、够用
    for extra_mb in ["200", "450", "600", "750", "900", "1500"] {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["子进程", "--exact", "--nocapture"])
            .env(CHILD, extra_mb)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        println!(
            "多给 {extra_mb} MB：{}",
            text.lines()
                .filter(|l| l.contains("结果"))
                .collect::<String>()
        );
        assert!(
            out.status.success(),
            "多给 {extra_mb} MB 时子进程异常退出：{:?}\n{text}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn 子进程() {
    let Ok(extra_mb) = std::env::var(CHILD) else {
        return;
    };
    let image = synthetic_image(6000, 4000, 7);
    let mut cpu = CpuRenderer::default();
    cpu.set_source(&image).unwrap();
    let expected = [1280, 2560].map(|edge| cpu.render(&P, edge).unwrap());
    drop(cpu);

    limit_memory(extra_mb.parse().unwrap());
    let mut r = AutoRenderer::new(AdapterChoice::Software);
    let mut results = vec![];
    match r.set_source(&image) {
        Err(e) => results.push(format!("打不开（{e:#}）")),
        Ok(()) => {
            for e in &expected {
                // 内存实在不够时可以返回错误，但只要出图就必须正确
                results.push(match r.render(&P, e.width) {
                    Ok(out) => {
                        assert!(compare(e, &out).unwrap().max <= 1);
                        r.name()
                    }
                    Err(err) => format!("返回错误（{err:#}）"),
                });
            }
        }
    }
    println!("结果 {results:?}");
}

fn limit_memory(extra_mb: usize) {
    // SAFETY: 结构体大小与传入的长度一致，句柄有效
    unsafe {
        let process = GetCurrentProcess();
        let mut used = PROCESS_MEMORY_COUNTERS_EX::default();
        GetProcessMemoryInfo(process, (&raw mut used).cast(), size_of_val(&used) as u32).unwrap();
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        info.ProcessMemoryLimit = used.PrivateUsage + (extra_mb << 20);
        let job = CreateJobObjectW(None, None).unwrap();
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        )
        .unwrap();
        AssignProcessToJobObject(job, process).unwrap();
    }
}
