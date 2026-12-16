//! Windows：自建 WebView2 环境，持有网页视图的 COM 对象。窗口和共享内存预览共用这里。
//!
//! COM 对象只能在主线程使用，所以放在主线程的线程局部变量里；别的线程用 [`on_main`] 排队执行。
use anyhow::{Context, Result, anyhow};
use std::{cell::RefCell, path::Path, sync::mpsc};
use tauri::{AppHandle, Runtime};
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    ProcessFailedEventHandler, take_pwstr, wait_with_pump,
};
use windows::{
    Win32::{
        Foundation::{E_POINTER, E_UNEXPECTED},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR},
};

/// 浏览器启动参数。自定义参数会整个替换 wry 的默认值，前一项（与 wry 默认相同，含 SmartScreen）必须自己带上。
/// 后两项关掉 WebView2 自己的联网：启动时取远程配置、约 60 秒后查组件更新（技术验证 D3 实测）。
pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                                --disable-component-update --disable-background-networking";

pub(crate) struct WebView {
    pub environment: ICoreWebView2Environment12,
    pub webview: ICoreWebView2_17,
    pub buffers: Vec<ICoreWebView2SharedBuffer>,
}

thread_local! {
    static WEBVIEW: RefCell<Option<WebView>> = const { RefCell::new(None) };
}

/// 创建 WebView2 环境。返回环境、WebView2 版本、崩溃上传是否已关掉（读回的 IsCustomCrashReportingEnabled）。
pub(crate) fn create_environment(
    data_dir: &Path,
    language: Option<&str>,
) -> Result<(ICoreWebView2Environment, String, bool)> {
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: 只设置选项对象的字段
    unsafe {
        options.set_additional_browser_arguments(BROWSER_ARGS.into());
        if let Some(lang) = language {
            options.set_language(lang.into());
        }
        // true 表示崩溃转储只留本机，不发给微软
        options.set_is_custom_crash_reporting_enabled(true);
    }
    let options = ICoreWebView2EnvironmentOptions::from(options);
    let (tx, rx) = mpsc::channel();
    // SAFETY: 在主线程调用；回调只发送结果
    unsafe {
        // 这时 Tauri 还没有初始化 COM，不先调用会报 CO_E_NOTINITIALIZED
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(data_dir),
            &options,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |code, env| {
                let result = code.and_then(|()| env.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                tx.send(result).map_err(|_| windows::core::Error::from(E_UNEXPECTED))
            })),
        )?;
    }
    let environment = wait_with_pump(rx).map_err(|e| anyhow!("创建 WebView2 环境失败：{e:?}"))??;
    let mut enabled = BOOL(0);
    let mut text = PWSTR::null();
    // SAFETY: 读取 COM 对象的属性
    unsafe {
        options.cast::<ICoreWebView2EnvironmentOptions3>()?.IsCustomCrashReportingEnabled(&mut enabled)?;
        environment.BrowserVersionString(&mut text)?;
    }
    Ok((environment, take_pwstr(text), enabled.as_bool()))
}

/// 窗口建好后在主线程调用：记下 COM 对象；网页进程崩溃时自动重新加载。
pub(crate) fn attach<R: Runtime>(app: AppHandle<R>, w: &tauri::webview::PlatformWebview) -> Result<()> {
    // SAFETY: 在主线程读取控制器持有的网页视图
    let webview: ICoreWebView2_17 = unsafe { w.controller().CoreWebView2()? }.cast()?;
    let environment = w.environment().cast()?;
    let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
        // SAFETY: 读取事件参数
        unsafe { args.ProcessFailedKind(&mut kind)? };
        log::warn!("WebView2 进程退出：{kind:?}");
        // 网页渲染进程没了就重新加载；其他辅助进程由 WebView2 自己重启
        if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
            on_main(&app, |w| {
                // SAFETY: 在主线程调用
                unsafe { w.webview.Reload()? };
                Ok(())
            });
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: 在主线程注册事件
    unsafe { webview.add_ProcessFailed(&handler, &mut token)? };
    WEBVIEW.set(Some(WebView { environment, webview, buffers: Vec::new() }));
    Ok(())
}

/// 在主线程上使用网页视图。只能在主线程调用。
pub(crate) fn with<T>(f: impl FnOnce(&mut WebView) -> Result<T>) -> Result<T> {
    WEBVIEW.with_borrow_mut(|w| f(w.as_mut().context("网页视图还没有准备好")?))
}

/// 排到主线程执行，不等结果；失败只记日志。
pub(crate) fn on_main<R: Runtime>(app: &AppHandle<R>, f: impl FnOnce(&mut WebView) -> Result<()> + Send + 'static) {
    let queued = app.run_on_main_thread(move || {
        if let Err(e) = with(f) {
            log::warn!("主线程任务失败：{e:#}");
        }
    });
    if let Err(e) = queued {
        log::warn!("无法排到主线程：{e}");
    }
}
