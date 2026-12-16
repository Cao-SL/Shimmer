#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! 技术验证界面（A、D4）。不带参数双击运行；`--auto <输出文件>` 自动测完退出；`--crash-test` 做崩溃检查。
mod crash;
mod engine;
#[cfg_attr(windows, path = "platform_windows.rs")]
#[cfg_attr(not(windows), path = "platform_other.rs")]
mod platform;

use engine::{Engine, Request, Sink};
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::atomic::Ordering};
use tauri::{
    AppHandle, Manager, State,
    ipc::{Channel, InvokeResponseBody},
};
use tv_core::{AdapterInfo, GpuRenderer};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Env {
    mode: &'static str,
    os: String,
    logical_cpus: usize,
    adapters: Vec<AdapterInfo>,
    webview: platform::WebViewInfo,
    /// WebView2 自己写下的崩溃上传开关，应为 false；读不出时为空
    crash_uploads_enabled: Option<bool>,
    /// 自动测试每组拖几次、每次几秒
    repeats: u32,
    seconds: f64,
}

struct Output {
    /// --auto 指定的文件；手动模式为 None，写到程序所在目录
    auto: Option<PathBuf>,
    dir: PathBuf,
}

#[tauri::command]
fn attach(engine: State<Engine>, channel: Channel<InvokeResponseBody>) -> Result<(), String> {
    engine.attach(channel);
    if cfg!(windows) { text(platform::init_shared()) } else { Ok(()) }
}

#[tauri::command]
fn submit(engine: State<Engine>, request: Request, shared: bool) {
    engine.submit(request, if shared { Sink::Shared } else { Sink::Channel });
}

#[tauri::command]
fn ack(engine: State<Engine>, slot: i32) {
    engine.ack(slot);
}

#[tauri::command(async)]
fn set_renderer(engine: State<Engine>, kind: String) -> Result<String, String> {
    engine.switch(kind)
}

/// 空往返，用来看网页与程序之间一次调用本身要多久
#[tauri::command]
fn ping() {}

/// 自动模式没有人看界面，把进度写到标准错误
#[tauri::command]
fn log(text: String) {
    eprintln!("{text}");
}

#[tauri::command]
fn environment(env: State<Env>) -> Env {
    let mut env = env.inner().clone();
    env.crash_uploads_enabled = crash::upload_settings(&env.webview.failure_report_folder).ok().map(|s| s.0);
    env
}

/// 用浏览器的输入管线拖动滑块；不支持的平台返回错误，网页改用内置事件
#[tauri::command(async)]
fn drag(app: AppHandle, x0: f64, x1: f64, y: f64, seconds: f64, hz: f64) -> Result<(), String> {
    text(platform::drag(&app, x0, x1, y, seconds, hz))
}

/// 保存结果，返回文件名。自动模式保存后退出。
#[tauri::command(async)]
fn save(app: AppHandle, output: State<Output>, name: String, result: Value) -> Result<String, String> {
    let name: String = name.chars().filter(|c| c.is_alphanumeric() || "-_".contains(*c)).collect();
    let path = output.auto.clone().unwrap_or_else(|| output.dir.join(format!("{name}.json")));
    let body = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    std::fs::write(&path, body).map_err(|e| format!("写不了结果文件：{e}"))?;
    if output.auto.is_some() {
        app.exit(0);
    }
    Ok(path.file_name().unwrap_or_default().to_string_lossy().into_owned())
}

#[tauri::command]
fn page_alive() {
    crash::PAGE_ALIVE.fetch_add(1, Ordering::SeqCst);
}

fn text<T>(r: anyhow::Result<T>) -> Result<T, String> {
    r.map_err(|e| format!("{e:#}"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let crash_test = args.iter().any(|a| a == "--crash-test");
    let auto = value("--auto").map(PathBuf::from);
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).expect("找不到程序所在目录");
    let data_dir = dir.join(if crash_test { "webview2-crash-test" } else { "webview2-data" });
    let mode = if crash_test { "crash" } else if auto.is_some() { "auto" } else { "manual" };
    let repeats = value("--repeats").and_then(|v| v.parse().ok()).unwrap_or(10);
    let seconds = value("--seconds").and_then(|v| v.parse().ok()).unwrap_or(10.0);

    tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol("frame", |ctx, request, responder| {
            let engine = ctx.app_handle().state::<Engine>();
            match serde_json::from_slice::<Request>(request.body()) {
                Ok(request) => engine.submit(request, Sink::Protocol(responder)),
                Err(_) => responder.respond(engine::empty_response()),
            }
        })
        .invoke_handler(tauri::generate_handler![
            attach, submit, ack, set_renderer, ping, log, environment, drag, save, page_alive
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            app.manage(Engine::start(handle.clone()));
            app.manage(Output { auto, dir: dir.clone() });
            let webview = platform::create_window(&handle, &data_dir, mode == "auto")?;
            let report_dir = webview.failure_report_folder.clone();
            let env = Env {
                mode,
                os: platform::os_version(),
                logical_cpus: std::thread::available_parallelism()?.get(),
                adapters: GpuRenderer::adapters(),
                webview,
                crash_uploads_enabled: None,
                repeats,
                seconds,
            };
            app.manage(env.clone());
            if crash_test {
                std::thread::spawn(move || {
                    let (code, result) = match crash::run(&handle, &data_dir, &report_dir) {
                        Ok(report) => (0, json!({ "environment": env, "crash": report })),
                        Err(e) => (1, json!({ "environment": env, "error": format!("{e:#}") })),
                    };
                    let _ = std::fs::write(dir.join("结果-崩溃检查.json"), format!("{result:#}"));
                    handle.exit(code);
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("程序启动失败");
}
