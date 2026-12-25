//! 拖动延迟：把自己的程序再启动一份，进入测量模式（`--bench-drag`，方法见 `src/app/ui/src/bench.ts`），
//! 界面自己来回拖滑块，量完把结果写进文件后退出。用单独的进程，正在用的窗口和里面的照片不受影响。
//!
//! 启动参数全部由程序自己拼，远程只能给次数和秒数（范围在协议里核对过）。
use crate::Finished;
use serde_json::Value;
use shimmer_io::{Fs, Opts, WritablePath};
use shimmer_remote::proto::{Detail, GpuInfo, RendererChoice, RunState};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// 丢掉时一定结束子进程
struct Window(Child);

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Params {
    pub renderer: RendererChoice,
    pub repeats: u32,
    pub seconds: u32,
}

/// `exe` 是正在运行的程序自己；`work` 是程序数据目录里的一个空目录，由调用方建、用完由调用方删。
/// `progress` 返回 false 时停下。
pub fn run(exe: &Path, fs: &Fs, work: &WritablePath, p: &Params, progress: &dyn Fn(u32, u32) -> bool) -> Finished {
    let started = Instant::now();
    let fail = |reason: String| Finished::failed("drag", started, reason);
    let (Ok(out), Ok(data)) = (work.join("drag.json"), work.join("data")) else {
        return fail("数据目录不可用".into());
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--data-dir").arg(data.as_path()).arg("--bench-drag").arg(out.as_path());
    cmd.args(["--repeats", &p.repeats.to_string(), "--seconds", &p.seconds.to_string()]);
    cmd.args(["--lang", "zh-CN"]);
    if p.renderer == RendererChoice::Software {
        cmd.args(["--renderer", "software"]);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut window = match cmd.spawn() {
        Ok(c) => Window(c),
        Err(e) => return fail(format!("打不开测量窗口：{}", e.kind())),
    };
    // 与 tools/dev/measure-drag.ps1 相同的宽限
    let expected = p.repeats * (p.seconds + 1);
    let limit = Duration::from_secs(u64::from(p.repeats * (p.seconds + 5) + 120));
    let code = loop {
        match window.0.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) => {}
            Err(e) => return fail(format!("等不到测量窗口的结果：{}", e.kind())),
        }
        if started.elapsed() > limit {
            return fail(format!("超过 {} 秒还没有量完，已关掉测量窗口", limit.as_secs()));
        }
        let at = (started.elapsed().as_secs() as u32).min(expected.saturating_sub(1));
        if !progress(at, expected) {
            return Finished::new("drag", started, RunState::Cancelled, None, None, Detail::None);
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let Ok(body) = fs.read_all(&out, 1 << 20, Opts::default()).wait() else {
        return fail(format!("测量窗口没有给出结果就退出了（退出码 {code:?}）"));
    };
    let Ok(measurement) = serde_json::from_slice::<Value>(&body) else {
        return fail("测量结果读不懂".into());
    };
    progress(expected, expected);
    judge(measurement, p.renderer, started)
}

/// 核对结果能不能用。数字本身不设门槛，只看是不是真的量到了、用的是不是要求的渲染设备。
fn judge(m: Value, want: RendererChoice, started: Instant) -> Finished {
    let name = m["renderer"].as_str().unwrap_or_default().to_owned();
    let software = m["software"].as_bool();
    let mut problems = Vec::new();
    let renderer = software.map(|software| GpuInfo {
        name: name.clone(),
        backend: String::new(),
        software,
        driver: None,
        dedicated_memory_bytes: None,
    });
    match (want, software) {
        (RendererChoice::Hardware, Some(false)) | (RendererChoice::Software, Some(true)) => {}
        (_, None) => problems.push(format!("测量窗口没有用上 GPU，用的是 {name}")),
        (RendererChoice::Hardware, Some(true)) => problems.push(format!("要求硬件显卡，用的是软件渲染 {name}")),
        (RendererChoice::Software, Some(false)) => problems.push(format!("要求软件渲染，用的是 {name}")),
    }
    if m["visible"] != true {
        problems.push("测量时窗口被遮住或最小化了，数字不可信".into());
    }
    if m["events"].as_u64().unwrap_or(0) == 0 {
        problems.push("没有量到任何一次拖动".into());
    }
    let missing = m["missing"].as_u64().unwrap_or(0);
    if missing > 0 {
        problems.push(format!("有 {missing} 次拖动没有等到画面"));
    }
    let state = if problems.is_empty() { RunState::Passed } else { RunState::Failed };
    let reason = (!problems.is_empty()).then(|| problems.join("；"));
    Finished::new("drag", started, state, reason, renderer, Detail::Drag { measurement: m })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shimmer_io::{FsConfig, WritableRoot};

    fn state(m: Value, want: RendererChoice) -> (RunState, String) {
        let r = judge(m, want, Instant::now()).report;
        (r.state, r.reason.unwrap_or_default())
    }

    #[test]
    fn 渲染设备不对_窗口被遮住_没有画面都是失败() {
        use RendererChoice::*;
        let ok = json!({"renderer": "GPU：x", "software": false, "visible": true, "events": 100, "missing": 0});
        assert_eq!(state(ok.clone(), Hardware).0, RunState::Passed);
        assert_eq!(state(ok.clone(), Software).0, RunState::Failed);
        for (k, v) in [
            ("software", json!(true)),
            ("software", Value::Null),
            ("visible", json!(false)),
            ("events", json!(0)),
            ("missing", json!(3)),
        ] {
            let mut m = ok.clone();
            m[k] = v;
            let (s, why) = state(m, Hardware);
            assert!(s == RunState::Failed && !why.is_empty(), "{k}");
        }
    }

    #[test]
    fn 程序打不开_或没有结果就退出_是失败() {
        let d = std::env::temp_dir().join(format!("shimmer-drag-{}", shimmer_io::random_id()));
        std::fs::create_dir_all(&d).unwrap();
        let (fs, work) = (Fs::new(FsConfig::default()), WritableRoot::cache(&d).join("w").unwrap());
        let p = Params { renderer: RendererChoice::Hardware, repeats: 1, seconds: 1 };
        // 第二个：一个会马上退出、不认识这些参数的程序
        let quits = if cfg!(windows) { "where.exe" } else { "false" };
        for exe in ["shimmer-no-such-program", quits] {
            let f = run(Path::new(exe), &fs, &work, &p, &|_, _| true);
            assert_eq!(f.report.state, RunState::Failed, "{exe}");
            assert!(f.report.reason.is_some());
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
