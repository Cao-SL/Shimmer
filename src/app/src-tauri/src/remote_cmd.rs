//! ARCH-20261216-02：测试版的远程调试。界面调的命令，和远程请求在这个程序里怎么回答。
//!
//! 本文件只在编译开关 `remote-debug` 打开时编译。程序启动时只登记一个空的 [`Remote`]：不监听、不开线程、
//! 不读写文件；用户在"设置 → 开发者"里打开之后才建 [`Server`]。没有启动参数、设置项能让它自动打开。
//!
//! [`AppDevice`] 只回答协议里登记的那几种请求（[`Call`]）。它拿得到的东西就是下面几个字段：日志目录
//! （固定读两个文件）、测试执行器、界面的渲染状态。没有任何一条路能读到照片、项目或别的文件。
use crate::view_cmd::Views;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::Serialize;
use serde_json::{Value, json};
use shimmer_core::GpuRenderer;
use shimmer_decode::{Config as DecodeConfig, Decoder};
use shimmer_export::job::Env;
use shimmer_io::{Fs, Opts, SourcePath, WritableRoot};
use shimmer_platform::{device_info, logging, paths::DataDirs};
use shimmer_remote::{
    audit::{Audit, Entry},
    proto::{
        AppInfo, ArtifactChunk, Call, DEFAULT_PORT, DeviceInfo, ErrorCode, GpuInfo, Level, LogsInfo, RemoteError,
        RendererInfo, RunInfo,
    },
    scrub::scrub,
    server::{Config, Device, Limits, Scope, Server, ServerView},
    store::{ClientStore, ClientView},
};
use shimmer_selftest::{gpu_info, runs::Runs};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use tauri::{App, AppHandle, Manager, Runtime, Window, WindowEvent, Wry};

/// 日志一次最多传出多少字节（协议的应答上限是 4 MB）
const MAX_LOG_BYTES: usize = 1 << 20;

/// 远程调试的总开关：里面有 [`Server`] 就是开着。
pub struct Remote {
    fs: Fs,
    /// `<数据目录>/remote`
    root: WritableRoot,
    device: Arc<AppDevice>,
    server: Mutex<Option<Server>>,
}

struct AppDevice {
    app: AppHandle<Wry>,
    fs: Fs,
    logs: PathBuf,
    runs: Runs,
    /// LibRaw 版本，问到过一次就记住
    libraw: OnceLock<String>,
}

type R<T> = Result<T, RemoteError>;

fn internal(m: impl Into<String>) -> RemoteError {
    RemoteError::new(ErrorCode::Internal, m)
}

fn to_value(v: impl Serialize) -> R<Value> {
    serde_json::to_value(v).map_err(|_| internal("内部错误"))
}

pub fn manage(app: &App<Wry>, data: &DataDirs) {
    let fs = app.state::<crate::project_cmd::Projects>().lib().fs().clone();
    let root = WritableRoot::cache(data.root.join("remote"));
    let env = Env { fs: fs.clone(), hooks: shimmer_platform::fs_export::hooks() };
    // 量拖动延迟时再启动一份自己。取不到路径时，那项测试会报"打不开测量窗口"
    let exe = std::env::current_exe().unwrap_or_default();
    let device = AppDevice {
        app: app.handle().clone(),
        fs: fs.clone(),
        logs: data.logs.clone(),
        runs: Runs::new(env, root.clone(), exe),
        libraw: OnceLock::new(),
    };
    app.manage(Remote { fs, root, device: Arc::new(device), server: Mutex::new(None) });
}

/// 窗口关了，服务也关：断开连接，停下正在跑的测试（包括测量窗口）。
pub fn on_window_event<Rt: Runtime>(window: &Window<Rt>, event: &WindowEvent) {
    if matches!(event, WindowEvent::Destroyed)
        && let Some(r) = window.try_state::<Remote>()
    {
        let server = r.lock().take();
        drop(server);
    }
}

impl Remote {
    fn lock(&self) -> MutexGuard<'_, Option<Server>> {
        self.server.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn state(&self) -> R<StateView> {
        let open = self.lock().as_ref().map(Server::view);
        let clients = match &open {
            Some(s) => s.clients.clone(),
            None => ClientStore::open(self.fs.clone(), &self.root)?.list(),
        };
        Ok(StateView { open, clients, default_port: DEFAULT_PORT })
    }

    fn open(&self, scope: Scope, port: u16, level: Level) -> R<()> {
        let mut server = self.lock();
        if server.is_some() {
            return Err(internal("已经打开了"));
        }
        if port < 1024 {
            return Err(RemoteError::new(ErrorCode::BadArgs, "端口要在 1024～65535 之间"));
        }
        let cfg = Config { scope, port, level, limits: Limits::default() };
        *server = Some(Server::start(cfg, self.device.clone(), self.fs.clone(), &self.root)?);
        Ok(())
    }

    fn revoke(&self, id: &str) -> R<bool> {
        if let Some(s) = self.lock().as_ref() {
            return s.revoke(id);
        }
        // 没打开时也能撤销，同样记审计日志
        use shimmer_remote::audit::{Client, Event, Note, Outcome};
        let audit = Audit::open(self.fs.clone(), &self.root)?;
        let removed = ClientStore::open(self.fs.clone(), &self.root)?.remove(id)?;
        if let Some(c) = &removed {
            let who = Client { id: c.id.clone(), name: c.name.clone() };
            audit.record(Note::new(Event::Revoked, Outcome::Ok).client(Some(who)))?;
        }
        Ok(removed.is_some())
    }

    fn audit(&self, max: usize) -> R<Vec<Entry>> {
        match self.lock().as_ref() {
            Some(s) => s.audit(max),
            None => Audit::open(self.fs.clone(), &self.root)?.recent(max),
        }
    }
}

// ---------------------------------------------------------------- 回答远程的请求

impl Device for AppDevice {
    fn call(&self, call: Call) -> R<Value> {
        match call {
            Call::Status => Err(internal("由服务自己回答")),
            Call::DeviceInfo => to_value(self.device_info()),
            Call::AppInfo => to_value(app_info(self.libraw())),
            Call::RendererInfo => {
                // 和界面状态栏里显示的是同一个
                let info = to_value(self.app.state::<Views>().engine_info())?;
                to_value(serde_json::from_value::<RendererInfo>(info).map_err(|_| internal("内部错误"))?)
            }
            Call::Logs(a) => to_value(LogsInfo { lines: self.log_lines(a.lines as usize) }),
            Call::TestStart(spec) => to_value(self.runs.start(spec)?),
            Call::TestStatus(a) => to_value(self.runs.status(&a.run)?),
            Call::TestResult(a) => {
                let mut r = self.runs.result(&a.run)?;
                if let Some(g) = &mut r.renderer {
                    add_driver(g);
                }
                to_value(r)
            }
            Call::TestCancel(a) => to_value(self.runs.cancel(&a.run)?),
            Call::TestArtifact(a) => {
                let (total, data) = self.runs.artifact(&a)?;
                let data = BASE64_STANDARD.encode(data);
                to_value(ArtifactChunk { name: a.name, offset: a.offset, total, data })
            }
        }
    }

    fn running(&self) -> Option<RunInfo> {
        self.runs.running()
    }

    fn stopped(&self) {
        self.runs.cancel_all();
        // 等测量窗口关掉。别的测试停得慢一点没关系，不让关闭一直等
        let until = Instant::now() + Duration::from_secs(2);
        while self.runs.running().is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// 补上系统登记的驱动版本和显存。名字对不上就不填，不猜
fn add_driver(g: &mut GpuInfo) {
    if let Some(d) = device_info::gpus().into_iter().find(|d| !d.name.is_empty() && g.name.contains(&d.name)) {
        g.driver = d.driver;
        g.dedicated_memory_bytes = d.dedicated_memory_bytes;
    }
}

impl AppDevice {
    fn device_info(&self) -> DeviceInfo {
        let mut gpus: Vec<GpuInfo> = GpuRenderer::adapters().iter().map(gpu_info).collect();
        gpus.iter_mut().for_each(add_driver);
        DeviceInfo {
            os: device_info::os(),
            arch: std::env::consts::ARCH.into(),
            cpu: device_info::cpu_name(),
            logical_cores: std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
            memory_bytes: device_info::memory_bytes(),
            gpus,
        }
    }

    /// 问解码子进程带不带 LibRaw。起不来时这次报"没有"，下次再问
    fn libraw(&self) -> Option<String> {
        if self.libraw.get().is_none()
            && let Some(v) = libraw_version()
        {
            let _ = self.libraw.set(v);
        }
        self.libraw.get().cloned()
    }

    /// 最近的日志，传出去之前再过滤一遍
    fn log_lines(&self, max: usize) -> Vec<String> {
        let names: Vec<String> =
            ["USERNAME", "USER", "COMPUTERNAME", "HOSTNAME"].iter().filter_map(|k| std::env::var(k).ok()).collect();
        let mut text = String::new();
        // 只有这两个固定的文件名
        for name in [logging::OLD_FILE_NAME, logging::FILE_NAME] {
            let p = SourcePath::new(self.logs.join(name));
            if let Ok(b) = self.fs.read_all(&p, 2 * logging::MAX_FILE_BYTES, Opts::default()).wait() {
                text += &String::from_utf8_lossy(&b);
            }
        }
        last_lines(&text, max, &names)
    }
}

pub fn app_info(raw_decoder: Option<String>) -> AppInfo {
    AppInfo {
        version: crate::VERSION.into(),
        commit: option_env!("SHIMMER_COMMIT").map(Into::into),
        dirty: option_env!("SHIMMER_DIRTY") == Some("true"),
        profile: if cfg!(debug_assertions) { "debug" } else { "release" }.into(),
        raw_decoder,
        render_version: shimmer_core::RENDER_VERSION,
    }
}

/// 启动一次解码子进程，看它报到时说自己带哪一版 LibRaw。没带或起不来时为空
pub fn libraw_version() -> Option<String> {
    let mut d = Decoder::new(DecodeConfig::next_to_current_exe().ok()?);
    if let Err(e) = d.ensure_started() {
        log::warn!("远程调试：解码子进程起不来（{}）", e.reason());
        return None;
    }
    d.libraw_version().filter(|v| !v.is_empty()).map(String::from)
}

fn last_lines(text: &str, max: usize, names: &[String]) -> Vec<String> {
    let mut bytes = 0;
    let mut out: Vec<String> = text
        .lines()
        .rev()
        .take(max)
        .map(|l| scrub(l, names))
        .take_while(|l| {
            bytes += l.len();
            bytes <= MAX_LOG_BYTES
        })
        .collect();
    out.reverse();
    out
}

// ---------------------------------------------------------------- 界面调的命令

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateView {
    /// 没打开时为 null
    open: Option<ServerView>,
    clients: Vec<ClientView>,
    default_port: u16,
}

async fn run<T: Send + 'static>(app: AppHandle, f: impl FnOnce(&Remote) -> R<T> + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(move || f(&app.state::<Remote>()))
        .await
        .unwrap_or_else(|_| Err(internal("内部错误")))
}

#[tauri::command]
pub async fn remote_debug_state(app: AppHandle) -> R<StateView> {
    run(app, Remote::state).await
}

/// 打开：开始监听，生成配对码。只有界面上的开关会调它
#[tauri::command]
pub async fn remote_debug_open(app: AppHandle, scope: Scope, port: u16, level: Level) -> R<StateView> {
    run(app, move |r| r.open(scope, port, level).and_then(|()| r.state())).await
}

#[tauri::command]
pub async fn remote_debug_close(app: AppHandle) -> R<StateView> {
    run(app, |r| {
        let server = r.lock().take();
        drop(server);
        r.state()
    })
    .await
}

#[tauri::command]
pub async fn remote_debug_new_code(app: AppHandle) -> R<StateView> {
    run(app, |r| {
        r.lock().as_ref().ok_or_else(|| internal("还没有打开"))?.new_code()?;
        r.state()
    })
    .await
}

#[tauri::command]
pub async fn remote_debug_revoke(app: AppHandle, id: String) -> R<StateView> {
    run(app, move |r| {
        r.revoke(&id)?;
        r.state()
    })
    .await
}

/// 最近的审计记录，新的在前
#[tauri::command]
pub async fn remote_debug_audit(app: AppHandle) -> R<Value> {
    run(app, |r| Ok(json!(r.audit(200)?))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 日志取最后几行_顺序不变_路径遮掉() {
        let text = "一\n二\n打不开 C:\\x\\y.jpg\n四\n";
        assert_eq!(last_lines(text, 2, &[]), ["打不开 [路径]", "四"]);
        assert_eq!(last_lines(text, 100, &[]).len(), 4);
        let big = "字".repeat(1000) + "\n";
        assert!(last_lines(&big.repeat(1000), 2000, &[]).iter().map(String::len).sum::<usize>() <= MAX_LOG_BYTES);
    }

    /// 测试版的标识常量确实进了程序（发布版的特征搜索靠它们，见 tools/dev/check-release-clean.ps1）
    #[test]
    fn 编译时记下了提交号() {
        if let Some(c) = option_env!("SHIMMER_COMMIT") {
            assert_eq!(c.len(), 40);
        }
    }
}
