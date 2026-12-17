#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! 浮光 Shimmer 应用外壳：命令行参数、日志、主窗口、渲染线程和界面调用的命令。
//!
//! 命令行参数（都是给测试和排查用的，平时不需要）：
//! - `--data-dir <目录>`：程序自己的数据（日志、WebView2 数据）全部放进这个目录；
//! - `--lang <zh-CN|en>`：界面语言，不给时跟随系统；
//! - `--renderer <auto|cpu|software>`：渲染方式，默认 auto（有显卡用显卡，否则用 CPU）；
//! - `--bench-drag <结果.json> [--repeats N] [--seconds S]`：只在用 `bench` 功能编译时有效，测完拖动延迟后退出。
mod edit; // CORE-20261216-01：通用操作接口
mod engine;
mod project_cmd; // IO-20261216-02
mod tokens;

use edit::EditSession; // CORE-20261216-01
use engine::{Engine, Request, Status};
use serde::Serialize;
use shimmer_core::AdapterChoice;
use shimmer_platform::{
    logging,
    paths::DataDirs,
    preview::{self, PreviewKind, PreviewPresenter},
    window::{self, WindowOptions},
};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tauri::{
    AppHandle, Manager, State, WebviewWindow, Wry,
    ipc::{Channel, InvokeResponseBody},
    window::Color,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
struct Args {
    data_dir: Option<PathBuf>,
    lang: Option<String>,
    renderer: Option<String>,
    bench: Option<Bench>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Bench {
    #[serde(skip)]
    #[cfg_attr(not(feature = "bench"), allow(dead_code))]
    out: PathBuf,
    repeats: u32,
    seconds: f64,
}

fn parse_args(args: impl Iterator<Item = String>) -> (Args, Vec<String>) {
    let mut a = Args::default();
    let mut unknown = Vec::new();
    let (mut repeats, mut seconds, mut bench_out) = (10, 10.0, None);
    let mut it = args.peekable();
    while let Some(arg) = it.next() {
        let mut value = || it.next();
        match arg.as_str() {
            "--data-dir" => a.data_dir = value().map(PathBuf::from),
            "--lang" => a.lang = value(),
            "--renderer" => a.renderer = value(),
            "--bench-drag" => bench_out = value().map(PathBuf::from),
            "--repeats" => repeats = value().and_then(|v| v.parse().ok()).unwrap_or(repeats),
            "--seconds" => seconds = value().and_then(|v| v.parse().ok()).unwrap_or(seconds),
            _ => unknown.push(arg),
        }
    }
    if cfg!(feature = "bench") {
        a.bench = bench_out.map(|out| Bench { out, repeats, seconds });
    } else if bench_out.is_some() {
        unknown.push("--bench-drag（这个版本没有编译测量功能）".into());
    }
    (a, unknown)
}

struct Shell {
    engine: Engine,
    presenter: Arc<dyn PreviewPresenter<Wry>>,
    lang: Option<String>,
    bench: Option<Bench>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: &'static str,
    /// 命令行指定的界面语言；None 时界面按系统语言选
    lang: Option<String>,
    preview: PreviewKind,
    bench: Option<Bench>,
}

#[tauri::command]
fn app_info(shell: State<Shell>) -> AppInfo {
    AppInfo { version: VERSION, lang: shell.lang.clone(), preview: shell.presenter.kind(), bench: shell.bench.clone() }
}

/// 网页（重新）加载后调用一次。同步命令，在主线程执行（WebView2 的要求）。
#[tauri::command]
fn preview_attach(
    app: AppHandle,
    shell: State<Shell>,
    frames: Channel<InvokeResponseBody>,
    status: Channel<Status>,
) -> Result<(), String> {
    shell.presenter.attach(&app, frames).map_err(|e| format!("{e:#}"))?;
    shell.engine.attach(status);
    Ok(())
}

#[tauri::command]
fn preview_request(shell: State<Shell>, request: Request) {
    shell.engine.submit(request);
}

#[tauri::command]
fn preview_ack(shell: State<Shell>, slot: u32) {
    shell.engine.ack(slot);
}

/// 网页画好第一帧后调用：设标题，显示窗口。
#[tauri::command]
fn window_ready(window: WebviewWindow, title: String) {
    let _ = window.set_title(&title);
    if let Err(e) = window.show() {
        log::warn!("显示窗口失败：{e}");
    }
    let _ = window.set_focus();
}

/// 网页里的错误记进日志。只记文字，长度由日志模块截断。
#[tauri::command]
fn log_error(message: String) {
    log::warn!("界面：{message}");
}

#[cfg(feature = "bench")]
#[tauri::command(async)]
fn bench_save(app: AppHandle, shell: State<Shell>, result: serde_json::Value) -> Result<(), String> {
    let bench = shell.bench.as_ref().ok_or("没有在测量模式下启动")?;
    let body = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    std::fs::write(&bench.out, body).map_err(|e| format!("写不了结果文件：{e}"))?;
    app.exit(0);
    Ok(())
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color(r, g, b, 255)
}

fn main() {
    let (args, unknown) = parse_args(std::env::args().skip(1));
    let renderer = match args.renderer.as_deref() {
        Some("cpu") => None,
        Some("software") => Some(AdapterChoice::Software),
        _ => Some(AdapterChoice::Hardware),
    };

    let builder = tauri::Builder::default().manage(EditSession::new()); // CORE-20261216-01
    #[cfg(feature = "bench")]
    let builder = builder.invoke_handler(tauri::generate_handler![
        app_info,
        preview_attach,
        preview_request,
        preview_ack,
        edit::edit_command, // CORE-20261216-01
        window_ready,
        log_error,
        // IO-20261216-02：项目与照片（编辑走上面的 edit_command）
        project_cmd::project_pick_folder,
        project_cmd::project_pick_photos,
        project_cmd::project_open_folder,
        project_cmd::project_open_photos,
        project_cmd::project_open_project,
        project_cmd::project_close,
        project_cmd::project_subscribe,
        project_cmd::project_describe,
        project_cmd::project_scan,
        project_cmd::project_scan_control,
        project_cmd::project_set_rating,
        project_cmd::project_set_flag,
        project_cmd::project_accept_replacement,
        project_cmd::project_relink,
        project_cmd::project_thumbnail,
        project_cmd::project_variants,
        project_cmd::project_create_variant,
        project_cmd::project_delete_variant,
        project_cmd::project_set_active_variant,
        project_cmd::project_rename_variant,
        bench_save
    ]);
    #[cfg(not(feature = "bench"))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        app_info,
        preview_attach,
        preview_request,
        preview_ack,
        edit::edit_command, // CORE-20261216-01
        window_ready,
        // IO-20261216-02：项目与照片（编辑走上面的 edit_command）
        project_cmd::project_pick_folder,
        project_cmd::project_pick_photos,
        project_cmd::project_open_folder,
        project_cmd::project_open_photos,
        project_cmd::project_open_project,
        project_cmd::project_close,
        project_cmd::project_subscribe,
        project_cmd::project_describe,
        project_cmd::project_scan,
        project_cmd::project_scan_control,
        project_cmd::project_set_rating,
        project_cmd::project_set_flag,
        project_cmd::project_accept_replacement,
        project_cmd::project_relink,
        project_cmd::project_thumbnail,
        project_cmd::project_variants,
        project_cmd::project_create_variant,
        project_cmd::project_delete_variant,
        project_cmd::project_set_active_variant,
        project_cmd::project_rename_variant,
        log_error
    ]);

    let builder = builder.plugin(tauri_plugin_dialog::init()).on_window_event(project_cmd::on_window_event); // IO-20261216-02
    let result = builder
        .setup(move |app| {
            let handle = app.handle().clone();
            let data = DataDirs::resolve(&handle, args.data_dir.clone())?;
            match logging::init(Some(&data.logs), cfg!(debug_assertions)) {
                Ok(path) => eprintln!("日志：{}", path.display()),
                Err(e) => eprintln!("{e}"),
            }
            std::panic::set_hook(Box::new(|info| log::error!("程序内部错误：{info}")));
            log::info!("浮光 {VERSION} 启动，{}，逻辑核 {}", shimmer_platform::os_version(), cpus());
            for arg in &unknown {
                log::warn!("忽略不认识的参数：{arg}");
            }

            let (window, webview) = window::create_main_window(
                &handle,
                &WindowOptions {
                    title: "Shimmer",
                    data: &data,
                    language: args.lang.as_deref(),
                    background: (rgb(tokens::WINDOW_BG_LIGHT), rgb(tokens::WINDOW_BG_DARK)),
                },
            )?;
            log::info!(
                "网页运行环境 {}，崩溃转储只留本机：{:?}，启动参数：{}",
                webview.version,
                webview.crash_upload_disabled,
                webview.browser_args
            );

            let presenter: Arc<dyn PreviewPresenter<Wry>> = Arc::from(preview::create(&handle));
            log::info!("预览通道：{:?}", presenter.kind());
            let engine = Engine::start(presenter.clone(), renderer);
            app.manage(Shell { engine, presenter, lang: args.lang.clone(), bench: args.bench.clone() });
            project_cmd::manage(app, &data, args.data_dir.is_some())?; // IO-20261216-02：项目库，并给 edit_command 装上按照片和修法找文档

            // 网页出错没能调用 window_ready 时，也要让用户看到窗口
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(10));
                if let Ok(false) = window.is_visible() {
                    log::warn!("网页 10 秒内没有就绪，直接显示窗口");
                    let _ = window.show();
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(e) = result {
        log::error!("程序启动失败：{e}");
        eprintln!("程序启动失败：{e}");
        std::process::exit(1);
    }
}

fn cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> (Args, Vec<String>) {
        parse_args(s.split_whitespace().map(String::from))
    }

    #[test]
    fn 解析命令行() {
        let (a, unknown) = parse("--data-dir D:/x --lang en --renderer cpu -psn_0_1");
        assert_eq!(a.data_dir, Some(PathBuf::from("D:/x")));
        assert_eq!(a.lang.as_deref(), Some("en"));
        assert_eq!(a.renderer.as_deref(), Some("cpu"));
        assert_eq!(unknown, ["-psn_0_1"]);
    }

    #[test]
    fn 缺少值时不崩溃() {
        let (a, _) = parse("--lang");
        assert!(a.lang.is_none());
    }

    #[test]
    fn 版本只有一个来源() {
        // 与 src/Cargo.toml 的 workspace.package.version 相同；tauri.conf.json 不写版本
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert!(conf.get("version").is_none(), "tauri.conf.json 不应再写版本号");
        assert!(!VERSION.is_empty());
    }
}
