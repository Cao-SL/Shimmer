//! shimmer-net-check：记录一个进程和它全部子孙进程的网络连接。只支持 Windows。
//! 用法见 USAGE；通常由 tools/dev/net-check.ps1 调用。

#[cfg(not(windows))]
fn main() {
    eprintln!("shimmer-net-check 只支持 Windows");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("错误：{e:#}");
            std::process::exit(2);
        }
    }
}

#[cfg(windows)]
fn run() -> anyhow::Result<i32> {
    use anyhow::{Context, bail};
    use std::time::Duration;

    const USAGE: &str = "用法：shimmer-net-check --pid <进程号> --seconds <秒> [--interval-ms <不超过 100，默认 25>] \
                         [--out <结果.json>] [--fail-on-webview2]\n\
                         有非 WebView2 的连接时退出码为 1；加 --fail-on-webview2 时 WebView2 的连接也算失败。";
    let (mut pid, mut seconds, mut interval, mut out, mut strict) = (None, None, 25u64, None, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().with_context(|| format!("{a} 后面缺少内容\n{USAGE}"));
        match a.as_str() {
            "--pid" => pid = Some(value()?.parse::<u32>()?),
            "--seconds" => seconds = Some(value()?.parse::<u64>()?),
            "--interval-ms" => interval = value()?.parse()?,
            "--out" => out = Some(value()?),
            "--fail-on-webview2" => strict = true,
            _ => bail!("不认识的参数 {a}\n{USAGE}"),
        }
    }
    let (Some(pid), Some(seconds)) = (pid, seconds) else { bail!("{USAGE}") };

    let r = shimmer_net_check::monitor(pid, Duration::from_secs(seconds), Duration::from_millis(interval))?;
    println!(
        "记录 {:.1} 秒，采样 {} 次，最大间隔 {:.0} 毫秒{}",
        r.duration_s,
        r.samples,
        r.max_gap_ms,
        if r.ended_early { "；目标进程已全部退出，提前结束" } else { "" }
    );
    for p in &r.processes {
        println!("进程 {}  共 {} 个{}", p.name, p.count, if p.webview2 { "（WebView2）" } else { "" });
    }
    println!("\n归属\t进程\t协议\t远端地址\t端口\t状态\t出现时间（秒）");
    for c in &r.connections {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{:.1}～{:.1}",
            if c.webview2 { "WebView2" } else { "非 WebView2" },
            c.process,
            c.protocol,
            c.remote,
            c.port,
            c.states.join(","),
            c.first_s,
            c.last_s
        );
    }
    println!("\n非 WebView2：{} 项；WebView2：{} 项", r.non_webview2_count, r.webview2_count);
    for l in r.limits {
        println!("限制：{l}");
    }
    if let Some(out) = out {
        std::fs::write(&out, serde_json::to_vec_pretty(&r)?).context("写结果文件失败")?;
    }
    let failed = r.non_webview2_count > 0 || (strict && r.webview2_count > 0);
    Ok(if failed { 1 } else { 0 })
}
