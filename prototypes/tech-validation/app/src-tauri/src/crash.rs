//! D4：让网页相关进程真的崩溃，然后检查本机的转储文件里有没有画面像素。
use crate::platform;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use tauri::AppHandle;
use tv_core::{LinearImage, Params, Renderer, Rgba8Image, fit_size};

/// 上半张每 8 个像素重复一次的独特图案；缩放后也认得出的纯色放在下半张。
const TILE: [u8; 32] = *b"SHI\xffMER\xff-PX\xffQ7Z\xffK3v\xffW9j\xffT5u\xffH2y\xff";
const SOLID: [u8; 4] = [0x5A, 0xC3, 0x97, 0xFF];

/// 页面每画 6 帧图案加一；崩溃后又开始增加，说明页面恢复了
pub static PAGE_ALIVE: AtomicU32 = AtomicU32::new(0);

pub struct PatternRenderer;

impl Renderer for PatternRenderer {
    fn set_source(&mut self, _: &LinearImage) -> Result<()> {
        Ok(())
    }

    fn render(&mut self, _: &Params, long_edge: u32) -> Result<Rgba8Image> {
        let (width, height) = fit_size(6000, 4000, long_edge);
        let row = width as usize * 4;
        let mut data: Vec<u8> = TILE.iter().copied().cycle().take(row).collect::<Vec<_>>().repeat(height as usize / 2);
        data.resize(row * height as usize, 0);
        data[row * (height as usize / 2)..].as_chunks_mut::<4>().0.fill(SOLID);
        Ok(Rgba8Image { width, height, data })
    }

    fn name(&self) -> String {
        "pattern".into()
    }
}

/// 画面里任取 4 个像素（16 字节）就能命中其一；浏览器内部多用 BGRA，两种字节序都找。
fn needles() -> Vec<[u8; 16]> {
    let swap = |v: [u8; 16]| {
        let mut v = v;
        v.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
        v
    };
    let tile: [u8; 16] = TILE[..16].try_into().unwrap();
    let solid: [u8; 16] = std::array::from_fn(|i| SOLID[i % 4]);
    vec![tile, swap(tile), solid, swap(solid)]
}

/// 返回命中次数：[图案 RGBA, 图案 BGRA, 纯色 RGBA, 纯色 BGRA]
fn count(data: &[u8], needles: &[[u8; 16]]) -> Vec<usize> {
    needles
        .iter()
        .map(|n| {
            let (mut i, mut hits) = (0, 0);
            while i + 16 <= data.len() {
                if data[i] == n[0] && data[i..i + 16] == *n {
                    hits += 1;
                    i += 16;
                } else {
                    i += 1;
                }
            }
            hits
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessHits {
    kind: &'static str,
    /// [图案 RGBA, 图案 BGRA, 纯色 RGBA, 纯色 BGRA]
    hits: Vec<usize>,
}

/// 转储里由画面像素组成的连续片段（至少 2 个像素）
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dump {
    file_kb: u64,
    pixel_fragments: usize,
    pixel_bytes: usize,
    longest_fragment_bytes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scenario {
    trigger: &'static str,
    /// 崩溃前各进程内存里的命中次数，证明画面确实在里面、搜索方法有效。每种方式只查第一次
    memory_before: Vec<ProcessHits>,
    failures: Vec<platform::ProcessFailure>,
    page_recovered: bool,
    recover_ms: Option<u128>,
    dumps: Vec<Dump>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashReport {
    scenarios: Vec<Scenario>,
    dumps_written: usize,
    dumps_with_pixels: usize,
    /// 结束时还在本机的转储数；WebView2 会自己清理旧的
    dumps_remaining: usize,
    /// 用户数据目录里（不含转储）搜到图案的文件，相对路径
    files_with_pixels: Vec<String>,
    upload: Option<UploadState>,
}

/// Crashpad 自己记录的上传状态。文件格式没有公开文档，认不出时为空
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadState {
    /// settings.dat 里的上传开关
    uploads_enabled: bool,
    last_upload_time: i64,
    reports: usize,
    uploaded: usize,
    upload_attempts: i32,
}

pub fn run(app: &AppHandle, data_dir: &Path, report_dir: &Path) -> Result<CrashReport> {
    let needles = needles();
    let alive = || PAGE_ALIVE.load(Ordering::SeqCst);
    wait_until(Duration::from_secs(60), || alive() > 0).context("页面没有准备好")?;
    let mut scenarios: Vec<Scenario> = Vec::new();
    for trigger in ["Page.crash"; 10].into_iter().chain(["edge://crash"; 5]).chain(["Browser.crashGpuProcess"; 5]) {
        std::thread::sleep(Duration::from_secs(1)); // 页面一直在画，崩溃时正在处理像素
        let mut memory_before = Vec::new();
        if scenarios.iter().all(|s| s.trigger != trigger) {
            for (pid, kind) in platform::webview_processes(app)? {
                let mut hits = vec![0; needles.len()];
                let read = platform::read_process_memory(pid, |block| {
                    hits.iter_mut().zip(count(block, &needles)).for_each(|(a, b)| *a += b);
                });
                if read.is_ok() {
                    memory_before.push(ProcessHits { kind, hits });
                }
            }
        }
        let (dumps_before, failed_before) = (list_dumps(report_dir), platform::failures().len());
        let start = Instant::now();
        match trigger {
            "edge://crash" => platform::navigate(app, trigger)?,
            method => platform::cdp(app, method, "{}".into())?,
        }
        let crashed = wait_until(Duration::from_secs(20), || platform::failures().len() > failed_before).is_ok();
        let alive_before = alive();
        let page_recovered = crashed && wait_until(Duration::from_secs(20), || alive() > alive_before).is_ok();
        let recover_ms = page_recovered.then(|| start.elapsed().as_millis());
        std::thread::sleep(Duration::from_secs(2)); // 等转储写完
        let dumps = list_dumps(report_dir)
            .into_iter()
            .filter(|d| !dumps_before.contains(d))
            .map(|d| Ok(pixel_fragments(&std::fs::read(&d)?)))
            .collect::<Result<_>>()?;
        let failures = platform::failures().split_off(failed_before);
        scenarios.push(Scenario { trigger, memory_before, failures, page_recovered, recover_ms, dumps });
    }
    let mut files_with_pixels = Vec::new();
    for file in walk(data_dir) {
        if file.extension().is_some_and(|e| e == "dmp") {
            continue;
        }
        // 正在使用的文件可能打不开，跳过
        if std::fs::read(&file).is_ok_and(|d| count(&d, &needles).iter().any(|&n| n > 0)) {
            files_with_pixels.push(file.strip_prefix(data_dir)?.to_string_lossy().into_owned());
        }
    }
    let dumps: Vec<&Dump> = scenarios.iter().flat_map(|s| &s.dumps).collect();
    Ok(CrashReport {
        dumps_written: dumps.len(),
        dumps_with_pixels: dumps.iter().filter(|d| d.pixel_bytes > 0).count(),
        dumps_remaining: list_dumps(report_dir).len(),
        scenarios,
        files_with_pixels,
        upload: upload_state(report_dir).ok(),
    })
}

fn pixel_fragments(data: &[u8]) -> Dump {
    let mut pixels: Vec<[u8; 4]> = TILE.as_chunks::<4>().0.to_vec();
    pixels.push(SOLID);
    pixels.extend(pixels.clone().iter().map(|p| [p[2], p[1], p[0], p[3]]));
    let mut dump = Dump { file_kb: data.len() as u64 / 1024, pixel_fragments: 0, pixel_bytes: 0, longest_fragment_bytes: 0 };
    let mut i = 0;
    while i + 4 <= data.len() {
        let len = data[i..].as_chunks::<4>().0.iter().take_while(|p| pixels.contains(p)).count() * 4;
        if len >= 8 {
            dump.pixel_fragments += 1;
            dump.pixel_bytes += len;
            dump.longest_fragment_bytes = dump.longest_fragment_bytes.max(len);
        }
        i += len.max(1);
    }
    dump
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> Result<()> {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > limit {
            bail!("等待超时");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() { files.extend(walk(&path)) } else { files.push(path) }
    }
    files
}

fn list_dumps(dir: &Path) -> Vec<PathBuf> {
    walk(dir).into_iter().filter(|p| p.extension().is_some_and(|e| e == "dmp")).collect()
}

fn crashpad_file(report_dir: &Path, name: &str, magic: &[u8]) -> Result<Vec<u8>> {
    let root = if report_dir.ends_with("reports") { report_dir.parent().unwrap() } else { report_dir };
    let data = std::fs::read(root.join(name))?;
    ensure!(data.starts_with(magic), "不认识的 {name} 格式");
    Ok(data)
}

fn long(data: &[u8], at: usize) -> Result<i64> {
    let bytes = data.get(at..at + 8).context("文件不完整")?;
    Ok(i64::from_le_bytes(bytes.try_into().unwrap()))
}

/// Crashpad 的上传开关和上次上传时间
pub fn upload_settings(report_dir: &Path) -> Result<(bool, i64)> {
    let settings = crashpad_file(report_dir, "settings.dat", b"sdPC")?;
    Ok((long(&settings, 8)? & 1 != 0, long(&settings, 16)?))
}

/// metadata：16 字节文件头，之后每条记录 56 字节。
fn upload_state(report_dir: &Path) -> Result<UploadState> {
    let (uploads_enabled, last_upload_time) = upload_settings(report_dir)?;
    let data = crashpad_file(report_dir, "metadata", b"DAPC")?;
    let int = |at: usize| long(&data, at).map(|v| v as i32);
    let mut state = UploadState { uploads_enabled, last_upload_time, ..Default::default() };
    for i in 0..int(8)? as usize {
        let record = 16 + i * 56;
        state.reports += 1;
        state.upload_attempts += int(record + 40)?;
        state.uploaded += (int(record + 48)? & 1) as usize;
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 图案能被搜到() {
        let image = PatternRenderer.render(&Params::default(), 1280).unwrap();
        assert_eq!((image.width, image.height, image.data.len()), (1280, 853, 1280 * 853 * 4));
        let hits = count(&image.data, &needles());
        assert!(hits[0] > 10_000 && hits[2] > 10_000 && hits[1] == 0 && hits[3] == 0, "{hits:?}");
        assert_eq!(count(&[0; 4096], &needles()), [0; 4]);

        let mut dump = vec![0u8; 1000];
        dump[101..101 + 64].copy_from_slice(&image.data[..64]);
        let found = pixel_fragments(&dump);
        assert_eq!((found.pixel_fragments, found.pixel_bytes, found.longest_fragment_bytes), (1, 64, 64));
    }
}
