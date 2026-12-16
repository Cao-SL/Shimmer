//! 主窗口。窗口先隐藏，网页画好第一帧后由外壳调用 `show`，避免启动时闪一下别的颜色。
use crate::paths::DataDirs;
use anyhow::Result;
use serde::Serialize;
use tauri::{AppHandle, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder, window::Color};

pub const MAIN_LABEL: &str = "main";

pub struct WindowOptions<'a> {
    pub title: &'a str,
    pub data: &'a DataDirs,
    /// 界面语言，如 "zh-CN"、"en"；None 时跟随系统
    pub language: Option<&'a str>,
    /// 浅色、深色外观的窗口底色（来自设计 token），网页加载前显示
    pub background: (Color, Color),
}

/// 网页运行环境的信息，写日志用。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewInfo {
    pub version: String,
    /// Windows：崩溃转储只留本机（读回的设置）；其他平台为 None
    pub crash_upload_disabled: Option<bool>,
    pub browser_args: &'static str,
}

pub fn create_main_window<R: Runtime>(
    app: &AppHandle<R>,
    o: &WindowOptions,
) -> Result<(WebviewWindow<R>, WebViewInfo)> {
    let make = || {
        WebviewWindowBuilder::new(app, MAIN_LABEL, WebviewUrl::default())
            .title(o.title)
            .inner_size(1280.0, 800.0)
            .min_inner_size(640.0, 400.0)
            .center()
            .visible(false)
            .theme(None)
            .background_color(o.background.0)
    };
    let (window, info) = imp::build(app, make, o)?;
    if let Ok(tauri::Theme::Dark) = window.theme() {
        let _ = window.set_background_color(Some(o.background.1));
    }
    Ok((window, info))
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::webview2;
    use anyhow::Context;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    pub fn build<'a, R: Runtime>(
        app: &'a AppHandle<R>,
        make: impl Fn() -> WebviewWindowBuilder<'a, R, AppHandle<R>>,
        o: &WindowOptions,
    ) -> Result<(WebviewWindow<R>, WebViewInfo)> {
        std::fs::create_dir_all(&o.data.webview).context("建不了 WebView2 数据目录")?;
        let (environment, version, disabled) = webview2::create_environment(&o.data.webview, o.language)?;
        // 程序上次被强行结束时，WebView2 进程可能还没退完，占着数据目录，会报 ERROR_BUSY，稍等再试
        let start = Instant::now();
        let window = loop {
            let built = make().data_directory(o.data.webview.clone()).with_environment(environment.clone()).build();
            match built {
                Ok(window) => break window,
                Err(e) if e.to_string().contains("0x800700AA") && start.elapsed() < Duration::from_secs(30) => {
                    std::thread::sleep(Duration::from_secs(1));
                }
                Err(e) => return Err(e.into()),
            }
        };
        let (tx, rx) = mpsc::channel();
        let handle = app.clone();
        window.with_webview(move |w| {
            let _ = tx.send(webview2::attach(handle, &w));
        })?;
        rx.recv()??;
        Ok((
            window,
            WebViewInfo { version, crash_upload_disabled: Some(disabled), browser_args: webview2::BROWSER_ARGS },
        ))
    }
}

/// macOS 等平台：系统网页视图不需要额外设置。macOS 未验证。
#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn build<'a, R: Runtime>(
        _app: &'a AppHandle<R>,
        make: impl Fn() -> WebviewWindowBuilder<'a, R, AppHandle<R>>,
        _o: &WindowOptions,
    ) -> Result<(WebviewWindow<R>, WebViewInfo)> {
        let window = make().build()?;
        let version = tauri::webview_version().unwrap_or_default();
        Ok((window, WebViewInfo { version, crash_upload_disabled: None, browser_args: "" }))
    }
}
