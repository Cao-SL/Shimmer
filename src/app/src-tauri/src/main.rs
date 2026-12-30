#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! 浮光 Shimmer 应用外壳：命令行参数、日志、主窗口、渲染线程和界面调用的命令。
//!
//! 命令行参数（都是给测试和排查用的，平时不需要）：
//! - `--data-dir <目录>`：程序自己的数据（日志、WebView2 数据）全部放进这个目录；
//! - `--lang <zh-CN|en>`：界面语言，不给时跟随系统；
//! - `--renderer <auto|cpu|software>`：渲染方式，默认 auto（有显卡用显卡，否则用 CPU）；
//! - `--bench-drag <结果.json> [--repeats N] [--seconds S]`：只在用 `bench` 功能编译时有效，测完拖动延迟后退出；
//! - `--open <照片路径>`：**只在调试构建里有效**（CORE-20261216-02），界面就绪后直接打开这张照片，不弹对话框，
//!   给自动冒烟和实机验收用；发布构建里不认这个参数（当作不认识的参数记一条警告）。
mod close; // UI-20261216-02：关窗口
mod edit; // CORE-20261216-01：通用操作接口
mod engine;
mod export_cmd; // IO-20261216-03：导出
mod io_cmd; // IO-20261216-01：原图副本、缓存占用、照片所在的位置
mod local; // UI-20261216-02：本机设置和打开过的项目
#[cfg(test)]
mod open_faults; // IO-20261216-01：打开照片的故障注入
mod photo; // CORE-20261216-02：打开照片
mod project_cmd; // IO-20261216-02
#[cfg(feature = "remote-debug")]
mod remote_cmd; // ARCH-20261216-02：远程调试，只在测试版
mod thumbs; // UI-20261216-02：缩略图
mod tokens;
mod view_cmd; // UI-20261216-02：正式界面的打开照片、预览、测量、缩略图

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
    /// 调试构建：启动后直接打开的照片（`--open`）
    #[cfg(debug_assertions)]
    open: Option<PathBuf>,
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
            // 发布构建里也要把路径吃掉，不然它会被当成另一个不认识的参数
            "--open" => {
                let path = value().map(PathBuf::from);
                #[cfg(debug_assertions)]
                {
                    a.open = path;
                }
                #[cfg(not(debug_assertions))]
                {
                    let _ = path;
                    unknown.push("--open（只在调试构建里有效）".into());
                }
            }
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

/// 不认识的参数只记个数，不记内容：把照片拖到程序图标上时，参数就是照片的完整路径（含用户名和文件名）。
fn unknown_args_message(count: usize) -> String {
    format!("忽略 {count} 个不认识的启动参数")
}

struct Shell {
    engine: Engine,
    presenter: Arc<dyn PreviewPresenter<Wry>>,
    lang: Option<String>,
    bench: Option<Bench>,
    /// 用的是不是系统的软件渲染（`--renderer software`），测量结果里要写明（ARCH-20261216-02）
    #[cfg(feature = "bench")]
    software: bool,
    #[cfg(debug_assertions)]
    startup_photo: Option<PathBuf>,
}

impl Shell {
    /// 调试构建里 `--open` 给的照片
    #[cfg(debug_assertions)]
    fn startup_photo(&self) -> Option<PathBuf> {
        self.startup_photo.clone()
    }

    /// 发布构建里永远没有
    #[cfg(not(debug_assertions))]
    fn startup_photo(&self) -> Option<PathBuf> {
        None
    }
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

/// 出一帧。界面在修改命令有了回复之后才请求，这里取到的文档已经包含那次修改。
#[tauri::command]
fn preview_request(shell: State<Shell>, session: State<EditSession>, request: Request) {
    shell.engine.submit(request, session.document());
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
fn bench_save(app: AppHandle, shell: State<Shell>, mut result: serde_json::Value) -> Result<(), String> {
    let bench = shell.bench.as_ref().ok_or("没有在测量模式下启动")?;
    // ARCH-20261216-02：写明实际用的渲染设备。用 CPU 时 software 是 null（没有用上 GPU）
    let renderer = shell.engine.renderer();
    result["software"] = renderer.starts_with("GPU").then_some(shell.software).into();
    result["renderer"] = renderer.into();
    let body = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    std::fs::write(&bench.out, body).map_err(|e| format!("写不了结果文件：{e}"))?;
    app.exit(0);
    Ok(())
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color(r, g, b, 255)
}

fn main() {
    // ARCH-20261216-02：只打印版本、提交号、带不带 RAW 解码就退出，自动构建打完测试版后用它核对
    #[cfg(feature = "remote-debug")]
    if std::env::args().nth(1).as_deref() == Some("--app-info") {
        println!("{}", serde_json::json!(remote_cmd::app_info(remote_cmd::libraw_version())));
        return;
    }
    let (args, unknown) = parse_args(std::env::args().skip(1));
    let renderer = match args.renderer.as_deref() {
        Some("cpu") => None,
        Some("software") => Some(AdapterChoice::Software),
        _ => Some(AdapterChoice::Hardware),
    };

    // CORE-20261216-01；CORE-20261216-02 起内存文档用内核标好"有算法"的登记表
    let builder =
        tauri::Builder::default().manage(EditSession::with_registry(Arc::new(shimmer_core::viewer::registry())));
    #[cfg(feature = "bench")]
    let builder = builder.invoke_handler(tauri::generate_handler![
        app_info,
        preview_attach,
        preview_request,
        preview_ack,
        edit::edit_command,         // CORE-20261216-01
        view_cmd::view_open,        // UI-20261216-02：正式界面
        view_cmd::view_open_cancel, // IO-20261216-01
        view_cmd::view_preview,
        view_cmd::view_thumbnail,
        view_cmd::engine_info,
        view_cmd::engine_subscribe,
        io_cmd::cache_info,
        io_cmd::cache_clear,
        io_cmd::originals_clear,
        io_cmd::io_configure,
        io_cmd::project_relink_folder,
        io_cmd::project_relink_apply,
        io_cmd::project_relink_cancel,
        project_cmd::startup_photos,
        project_cmd::project_open_known,
        project_cmd::project_cards,
        project_cmd::project_photo_ids,
        project_cmd::settings_load,
        project_cmd::settings_save,
        project_cmd::projects_location,
        project_cmd::projects_location_set,
        window_ready,
        close::close_subscribe, // UI-20261216-02：关窗口前请界面写完
        close::close_ready,
        close::close_window,
        log_error,
        // IO-20261216-02：项目与照片（编辑走上面的 edit_command）
        project_cmd::project_pick_folder,
        project_cmd::project_pick_photos,
        project_cmd::project_open_folder,
        project_cmd::project_parent, // UI-20261216-02 变更单 1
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
        // IO-20261216-03：导出
        export_cmd::export_info,
        export_cmd::export_pick_folder,
        export_cmd::export_estimate,
        export_cmd::export_start,
        export_cmd::export_cancel,
        export_cmd::export_dismiss,
        export_cmd::export_reveal,
        export_cmd::export_subscribe,
        bench_save,
        // ARCH-20261216-02：远程调试（remote-debug 开关包含 bench，所以只加在这一份里）
        #[cfg(feature = "remote-debug")]
        remote_cmd::remote_debug_state,
        #[cfg(feature = "remote-debug")]
        remote_cmd::remote_debug_open,
        #[cfg(feature = "remote-debug")]
        remote_cmd::remote_debug_close,
        #[cfg(feature = "remote-debug")]
        remote_cmd::remote_debug_new_code,
        #[cfg(feature = "remote-debug")]
        remote_cmd::remote_debug_revoke,
        #[cfg(feature = "remote-debug")]
        remote_cmd::remote_debug_audit,
    ]);
    #[cfg(not(feature = "bench"))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        app_info,
        preview_attach,
        preview_request,
        preview_ack,
        edit::edit_command,         // CORE-20261216-01
        view_cmd::view_open,        // UI-20261216-02：正式界面
        view_cmd::view_open_cancel, // IO-20261216-01
        view_cmd::view_preview,
        view_cmd::view_thumbnail,
        view_cmd::engine_info,
        view_cmd::engine_subscribe,
        io_cmd::cache_info,
        io_cmd::cache_clear,
        io_cmd::originals_clear,
        io_cmd::io_configure,
        io_cmd::project_relink_folder,
        io_cmd::project_relink_apply,
        io_cmd::project_relink_cancel,
        project_cmd::startup_photos,
        project_cmd::project_open_known,
        project_cmd::project_cards,
        project_cmd::project_photo_ids,
        project_cmd::settings_load,
        project_cmd::settings_save,
        project_cmd::projects_location,
        project_cmd::projects_location_set,
        window_ready,
        close::close_subscribe, // UI-20261216-02：关窗口前请界面写完
        close::close_ready,
        close::close_window,
        // IO-20261216-02：项目与照片（编辑走上面的 edit_command）
        project_cmd::project_pick_folder,
        project_cmd::project_pick_photos,
        project_cmd::project_open_folder,
        project_cmd::project_parent, // UI-20261216-02 变更单 1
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
        // IO-20261216-03：导出
        export_cmd::export_info,
        export_cmd::export_pick_folder,
        export_cmd::export_estimate,
        export_cmd::export_start,
        export_cmd::export_cancel,
        export_cmd::export_dismiss,
        export_cmd::export_reveal,
        export_cmd::export_subscribe,
        log_error
    ]);

    // 系统文件对话框：只在 Rust 里调用（选文件夹、选照片），不给网页开权限
    let builder = builder
        .plugin(tauri_plugin_dialog::init())
        .manage(close::Closing::default())
        .on_window_event(close::on_window_event);
    #[cfg(feature = "remote-debug")]
    let builder = builder.on_window_event(remote_cmd::on_window_event);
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
            if !unknown.is_empty() {
                log::warn!("{}", unknown_args_message(unknown.len()));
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
            app.manage(Shell {
                engine,
                presenter,
                lang: args.lang.clone(),
                bench: args.bench.clone(),
                #[cfg(feature = "bench")]
                software: renderer == Some(AdapterChoice::Software),
                #[cfg(debug_assertions)]
                startup_photo: args.open.clone(),
            });
            // IO-20261216-02：项目库，并给 edit_command 装上按照片和修法找文档；UI-20261216-02：加上打开照片、预览、缩略图
            project_cmd::manage(app, &data, args.data_dir.is_some(), renderer)?;
            export_cmd::manage(app, &data, args.data_dir.is_some()); // IO-20261216-03
            #[cfg(feature = "remote-debug")]
            remote_cmd::manage(app, &data); // ARCH-20261216-02：只登记，不监听、不开线程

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

    /// 拖照片到程序图标上启动：日志里只有个数，没有路径
    #[test]
    fn 不认识的参数_日志只记个数() {
        let args = [r"D:\照片\IMG_0001.CR3", "/Volumes/card/IMG_0002.CR3"];
        let (_, unknown) = parse_args(args.iter().map(|s| s.to_string()));
        assert_eq!(unknown.len(), 2);
        assert_eq!(unknown_args_message(unknown.len()), "忽略 2 个不认识的启动参数");
    }

    /// CORE-20261216-02：`--open` 只在调试构建里认（测试按调试构建编译）
    #[test]
    #[cfg(debug_assertions)]
    fn 调试构建认得启动时打开照片的参数() {
        let (a, unknown) = parse("--open D:/x/a.nef --lang en");
        assert!(unknown.is_empty());
        assert_eq!(a.open, Some(PathBuf::from("D:/x/a.nef")));
        assert_eq!(a.lang.as_deref(), Some("en"));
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
