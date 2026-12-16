//! 只有 Windows 才有的部分：自建 WebView2 环境、共享内存传图、模拟鼠标拖动、崩溃感知。
use crate::engine::{FrameInfo, SLOTS};
use anyhow::{Context, Result, anyhow, ensure};
use serde::Serialize;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicPtr, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, WebviewUrl, WebviewWindowBuilder};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    ProcessFailedEventHandler, take_pwstr, wait_with_pump,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, E_POINTER, E_UNEXPECTED},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            Diagnostics::Debug::ReadProcessMemory,
            Memory::{
                MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQueryEx,
            },
            Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ},
        },
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR},
};

/// 与 wry 的默认值相同。自定义参数会整个替换默认值，SmartScreen 那一项必须自己带上。
pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
/// 一个共享槽能放下长边 2560 的任意比例图
const SLOT_BYTES: usize = 2560 * 2560 * 4;

struct WebView {
    environment: ICoreWebView2Environment12,
    webview: ICoreWebView2_17,
    buffers: Vec<ICoreWebView2SharedBuffer>,
}

thread_local! {
    /// COM 对象只能在主线程使用
    static WEBVIEW: RefCell<Option<WebView>> = const { RefCell::new(None) };
}
/// 共享内存的地址，渲染线程直接写入。缓冲区随程序存活，不释放。
static SLOT_PTR: [AtomicPtr<u8>; SLOTS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; SLOTS];
pub static FAILURES: Mutex<Vec<ProcessFailure>> = Mutex::new(Vec::new());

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
    /// 创建环境后从交给 WebView2 的选项对象读回
    pub custom_crash_reporting_enabled: bool,
    pub browser_args: String,
    #[serde(skip)]
    pub failure_report_folder: PathBuf,
}

pub fn create_window(app: &AppHandle, data_dir: &Path, topmost: bool) -> Result<WebViewInfo> {
    std::fs::create_dir_all(data_dir)?;
    let (environment, custom_crash_reporting_enabled) = create_environment(data_dir)?;
    let mut text = PWSTR::null();
    unsafe { environment.BrowserVersionString(&mut text)? };
    let version = take_pwstr(text);
    unsafe { environment.cast::<ICoreWebView2Environment11>()?.FailureReportFolderPath(&mut text)? };
    let failure_report_folder = PathBuf::from(take_pwstr(text));

    // 程序上次被强行结束时，WebView2 进程可能还没退完，占着数据目录，会报 ERROR_BUSY，稍等再试
    let start = Instant::now();
    let window = loop {
        let built = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
            .title("浮光技术验证：拖动延迟")
            .inner_size(1500.0, 900.0)
            .center()
            .always_on_top(topmost)
            .data_directory(data_dir.to_path_buf())
            .with_environment(environment.clone())
            .build();
        match built {
            Ok(window) => break window,
            Err(e) if e.to_string().contains("0x800700AA") && start.elapsed() < Duration::from_secs(90) => {
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) => return Err(e.into()),
        }
    };
    let handle = app.clone();
    let (tx, rx) = mpsc::channel();
    window.with_webview(move |w| {
        let _ = tx.send(setup_webview(handle, &w));
    })?;
    rx.recv()??;
    Ok(WebViewInfo {
        version,
        custom_crash_reporting_enabled,
        browser_args: BROWSER_ARGS.into(),
        failure_report_folder,
    })
}

fn create_environment(data_dir: &Path) -> Result<(ICoreWebView2Environment, bool)> {
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(BROWSER_ARGS.into());
        options.set_language("zh-CN".into());
        options.set_is_custom_crash_reporting_enabled(true);
    }
    let options = ICoreWebView2EnvironmentOptions::from(options);
    let (tx, rx) = mpsc::channel();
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
    unsafe { options.cast::<ICoreWebView2EnvironmentOptions3>()?.IsCustomCrashReportingEnabled(&mut enabled)? };
    Ok((environment, enabled.as_bool()))
}

fn setup_webview(app: AppHandle, w: &tauri::webview::PlatformWebview) -> Result<()> {
    let webview: ICoreWebView2_17 = unsafe { w.controller().CoreWebView2()? }.cast()?;
    let environment = w.environment().cast()?;
    let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
        let mut exit_code = 0;
        unsafe {
            args.ProcessFailedKind(&mut kind)?;
            args.cast::<ICoreWebView2ProcessFailedEventArgs2>()?.ExitCode(&mut exit_code)?;
        }
        let name = match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => "browser",
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => "renderer",
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => "renderer-unresponsive",
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => "gpu",
            COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED => "utility",
            _ => "other",
        };
        FAILURES.lock().unwrap().push(ProcessFailure { kind: name, exit_code });
        // 网页渲染进程没了就重新加载；其他辅助进程由 WebView2 自己重启
        if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
            let _ = on_webview(&app, |w| unsafe { Ok(w.webview.Reload()?) });
        }
        Ok(())
    }));
    let mut token = 0;
    unsafe { webview.add_ProcessFailed(&handler, &mut token)? };
    WEBVIEW.set(Some(WebView { environment, webview, buffers: Vec::new() }));
    Ok(())
}

fn with_current<T>(f: impl FnOnce(&mut WebView) -> Result<T>) -> Result<T> {
    WEBVIEW.with_borrow_mut(|w| f(w.as_mut().context("网页视图还没有准备好")?))
}

/// 排到主线程执行，不等结果。
fn on_webview(app: &AppHandle, f: impl FnOnce(&mut WebView) -> Result<()> + Send + 'static) -> Result<()> {
    app.run_on_main_thread(move || {
        if let Err(e) = with_current(f) {
            eprintln!("主线程任务失败：{e:#}");
        }
    })?;
    Ok(())
}

/// 把共享缓冲区交给网页。页面每次加载后调用一次，必须在主线程。
pub fn init_shared() -> Result<()> {
    with_current(|w| unsafe {
        if w.buffers.is_empty() {
            for slot in &SLOT_PTR {
                let buffer = w.environment.CreateSharedBuffer(SLOT_BYTES as u64)?;
                let mut ptr = std::ptr::null_mut();
                buffer.Buffer(&mut ptr)?;
                slot.store(ptr, Ordering::Release);
                w.buffers.push(buffer);
            }
        }
        for (i, buffer) in w.buffers.iter().enumerate() {
            let data = HSTRING::from(format!("{{\"slot\":{i}}}"));
            w.webview.PostSharedBufferToScript(buffer, COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY, &data)?;
        }
        Ok(())
    })
}

/// 渲染线程调用：像素写进共享内存，再发一条小消息通知网页。
pub fn send_shared(app: &AppHandle, info: FrameInfo, pixels: &[u8]) -> Result<()> {
    let ptr = SLOT_PTR[info.slot as usize].load(Ordering::Acquire);
    ensure!(!ptr.is_null() && pixels.len() <= SLOT_BYTES, "共享内存不可用");
    // SAFETY: 槽由 Engine 分配，网页确认画完之前不会再写；长度已检查。
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), ptr, pixels.len()) };
    let json = HSTRING::from(serde_json::to_string(&info)?);
    on_webview(app, move |w| unsafe { Ok(w.webview.PostWebMessageAsJson(&json)?) })
}

pub fn cdp(app: &AppHandle, method: &'static str, params: String) -> Result<()> {
    on_webview(app, move |w| unsafe {
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        Ok(w.webview.CallDevToolsProtocolMethod(&HSTRING::from(method), &HSTRING::from(params), &done)?)
    })
}

pub fn navigate(app: &AppHandle, url: &'static str) -> Result<()> {
    on_webview(app, move |w| unsafe { Ok(w.webview.Navigate(&HSTRING::from(url))?) })
}

/// 通过浏览器的输入管线按固定频率拖动滑块（不动用户的真鼠标），产生 isTrusted 的 input 事件。
pub fn drag(app: &AppHandle, x0: f64, x1: f64, y: f64, seconds: f64, hz: f64) -> Result<()> {
    let mouse = |kind: &str, x: f64, buttons: u32| {
        cdp(
            app,
            "Input.dispatchMouseEvent",
            format!(r#"{{"type":"{kind}","x":{x:.2},"y":{y:.2},"button":"left","buttons":{buttons},"clickCount":1}}"#),
        )
    };
    let start = Instant::now();
    // 每 2 秒从一端到另一端
    let position = |t: f64| {
        let phase = (t / 2.0) % 2.0;
        x0 + (x1 - x0) * if phase < 1.0 { phase } else { 2.0 - phase }
    };
    mouse("mousePressed", x0, 1)?;
    for i in 1..=(seconds * hz) as u32 {
        let t = i as f64 / hz;
        std::thread::sleep(Duration::from_secs_f64(t).saturating_sub(start.elapsed()));
        mouse("mouseMoved", position(t), 1)?;
    }
    mouse("mouseReleased", position(seconds), 0)
}

pub fn os_version() -> String {
    let v = windows_version::OsVersion::current();
    format!("Windows {}.{}.{}", v.major, v.minor, v.build)
}

/// 本程序的全部 WebView2 进程：(进程号, 类型)
pub fn webview_processes(app: &AppHandle) -> Result<Vec<(u32, &'static str)>> {
    let (tx, rx) = mpsc::channel();
    on_webview(app, move |w| unsafe {
        let infos = w.environment.cast::<ICoreWebView2Environment8>()?.GetProcessInfos()?;
        let mut count = 0;
        infos.Count(&mut count)?;
        let mut list = Vec::new();
        for i in 0..count {
            let info = infos.GetValueAtIndex(i)?;
            let (mut pid, mut kind) = (0, COREWEBVIEW2_PROCESS_KIND_BROWSER);
            info.ProcessId(&mut pid)?;
            info.Kind(&mut kind)?;
            let name = match kind {
                COREWEBVIEW2_PROCESS_KIND_BROWSER => "browser",
                COREWEBVIEW2_PROCESS_KIND_RENDERER => "renderer",
                COREWEBVIEW2_PROCESS_KIND_GPU => "gpu",
                COREWEBVIEW2_PROCESS_KIND_UTILITY => "utility",
                _ => "other",
            };
            list.push((pid as u32, name));
        }
        let _ = tx.send(list);
        Ok(())
    })?;
    Ok(rx.recv()?)
}

/// 读出另一个进程的全部可读内存，逐块交给 f。
pub fn read_process_memory(pid: u32, mut f: impl FnMut(&[u8])) -> Result<()> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid)?;
        let mut address = 0usize;
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let size = std::mem::size_of_val(&info);
        while VirtualQueryEx(process, Some(address as _), &mut info, size) != 0 {
            let readable = info.State == MEM_COMMIT && info.Protect.0 & (PAGE_NOACCESS | PAGE_GUARD).0 == 0;
            if readable && info.RegionSize <= 1 << 30 {
                let mut block = vec![0u8; info.RegionSize];
                let mut read = 0;
                if ReadProcessMemory(process, info.BaseAddress, block.as_mut_ptr() as _, block.len(), Some(&mut read)).is_ok() {
                    f(&block[..read]);
                }
            }
            address = info.BaseAddress as usize + info.RegionSize;
        }
        CloseHandle(process)?;
    }
    Ok(())
}

pub fn failures() -> Vec<ProcessFailure> {
    FAILURES.lock().unwrap().clone()
}
