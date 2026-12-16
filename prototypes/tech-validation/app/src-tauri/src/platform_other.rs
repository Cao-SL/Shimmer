//! macOS 等平台：没有共享内存传图和崩溃检查，网页用内置事件模拟拖动。macOS 未验证。
use crate::engine::FrameInfo;
use anyhow::{Result, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, WebviewUrl, WebviewWindowBuilder};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessFailure {
    pub kind: &'static str,
    pub exit_code: i32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewInfo {
    pub version: String,
    pub custom_crash_reporting_enabled: bool,
    pub browser_args: String,
    #[serde(skip)]
    pub failure_report_folder: PathBuf,
}

pub fn create_window(app: &AppHandle, _data_dir: &Path, topmost: bool) -> Result<WebViewInfo> {
    WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
        .title("浮光技术验证：拖动延迟")
        .inner_size(1500.0, 900.0)
        .always_on_top(topmost)
        .build()?;
    Ok(WebViewInfo {
        version: tauri::webview_version().unwrap_or_default(),
        custom_crash_reporting_enabled: false,
        browser_args: String::new(),
        failure_report_folder: PathBuf::new(),
    })
}

pub fn init_shared() -> Result<()> {
    bail!("共享内存传图只支持 Windows")
}

pub fn send_shared(_: &AppHandle, _: FrameInfo, _: &[u8]) -> Result<()> {
    bail!("共享内存传图只支持 Windows")
}

pub fn drag(_: &AppHandle, _: f64, _: f64, _: f64, _: f64, _: f64) -> Result<()> {
    bail!("只支持 Windows")
}

pub fn cdp(_: &AppHandle, _: &'static str, _: String) -> Result<()> {
    bail!("只支持 Windows")
}

pub fn navigate(_: &AppHandle, _: &'static str) -> Result<()> {
    bail!("只支持 Windows")
}

pub fn webview_processes(_: &AppHandle) -> Result<Vec<(u32, &'static str)>> {
    bail!("只支持 Windows")
}

pub fn read_process_memory(_: u32, _: impl FnMut(&[u8])) -> Result<()> {
    bail!("只支持 Windows")
}

pub fn failures() -> Vec<ProcessFailure> {
    Vec::new()
}

pub fn os_version() -> String {
    std::env::consts::OS.into()
}
