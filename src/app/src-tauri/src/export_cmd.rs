//! 导出的命令（`IO-20261216-03`，N09）。干活的是 `shimmer-export` 的队列，这里负责：
//! 按编号找照片、点导出那一刻的编辑文档、打开照片、把导出记录写进项目、记住上一次的位置。
//!
//! - 界面不接触路径：目标文件夹用不透明的令牌，另给只含最后两级的说明（同 `project_cmd.rs`）。
//! - 编辑文档在加进队列时就取好：排队期间接着修图，不影响已经点了导出的内容。
//! - 导出过程中项目被关掉（回了首页、换了文件夹）不影响导出；写记录时临时把项目包打开一下。
//! - 日志只记格式、尺寸、耗时、错误种类（铁律 7），在队列里记。
use crate::{
    local::{self, LocalStore},
    photo::OpenError,
    project_cmd::{CmdError, Hub, Local, Projects, R},
    view_cmd::Views,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shimmer_contract::EditDocument;
use shimmer_core::pipeline::prepare;
use shimmer_decode::reason;
use shimmer_export::{
    ExportError, ExportSettings, Reason,
    job::{Env, Exported, clean_stale, free_space, read_exif},
    queue::{Batch, Phase, Queue, Ready, Source, Status},
    record::{Done, document_hash, to_record},
    settings::SETTINGS_VERSION,
};
use shimmer_io::{CancelToken, ErrorKind, ExportDir, Opts, Project, SourcePath, project::ProjectErrorCode};
use shimmer_platform::paths::DataDirs;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, mpsc},
    time::Duration,
};
use tauri::{App, AppHandle, Manager, Runtime, State, WebviewWindow, ipc::Channel};
use tauri_plugin_dialog::DialogExt;

/// 退出程序时最多等正在写的那张收尾这么久
const STOP_LIMIT: Duration = Duration::from_secs(6);
/// 扫描时还不知道尺寸的照片，估算体积时按这个大小算
const ASSUMED_SIZE: (u32, u32) = (6000, 4000);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 队列里的一张。
#[derive(Clone)]
pub struct Job {
    project_id: String,
    photo_id: String,
    variant_id: String,
    file_name: String,
    package: PathBuf,
    /// 照片已经不在项目里时为 None：照样排进去，算失败并说明原因，不能悄悄少一张
    src: Option<SourcePath>,
    /// 点导出时的编辑文档；读不出来时这一张算失败，不能当作没改过导出去
    document: Option<Arc<EditDocument>>,
}

// ---------------------------------------------------------------- 给界面的形状

/// 队列里一张照片的标识，给界面显示名字、点回去看
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    project_id: String,
    photo_id: String,
    file_name: String,
}

impl From<&Job> for JobView {
    fn from(j: &Job) -> Self {
        Self { project_id: j.project_id.clone(), photo_id: j.photo_id.clone(), file_name: j.file_name.clone() }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureView {
    #[serde(flatten)]
    item: JobView,
    reason: Reason,
}

/// 一批的进展。形状与界面的 `ExportStatus`（contract/export.ts）一致。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusView {
    id: u64,
    phase: Phase,
    total: usize,
    succeeded: usize,
    failures: Vec<FailureView>,
    current: Option<JobView>,
    progress: f32,
    unrecorded: usize,
    incomplete: usize,
}

impl From<&Status<Job>> for StatusView {
    fn from(s: &Status<Job>) -> Self {
        Self {
            id: s.id,
            phase: s.phase,
            total: s.total,
            succeeded: s.succeeded,
            failures: s.failures.iter().map(|f| FailureView { item: (&f.item).into(), reason: f.reason }).collect(),
            current: s.current.as_ref().map(Into::into),
            progress: s.progress,
            unrecorded: s.unrecorded,
            incomplete: s.incomplete,
        }
    }
}

/// 导出到哪里：令牌和只用来显示的说明
#[derive(Debug, Serialize)]
pub struct Target {
    token: String,
    label: String,
}

#[derive(Debug, Serialize)]
pub struct Info {
    target: Target,
}

/// 开始之前的估算
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
    bytes: u64,
    /// `bytes` 是准数，不是经验值
    exact: bool,
    /// 目标位置还能写多少；查不到时为 null
    free_bytes: Option<u64>,
    /// 只选了一张、并且知道它的尺寸时：导出的宽高
    size: Option<(u32, u32)>,
    /// 目标尺寸超过格式上限的张数
    too_large: usize,
}

/// 要导出的一张：`variant_id` 不给时取当前修法
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pick {
    photo_id: String,
    #[serde(default)]
    variant_id: Option<String>,
}

// ---------------------------------------------------------------- 打开照片、写记录

/// 用一下应用里的 [`Hub`] 和 [`Views`]。应用里它们由 tauri 管理，测试里直接给
type Reach = Arc<dyn Fn(&mut dyn FnMut(&Hub, &Views)) + Send + Sync>;

struct AppSource(Reach);

impl AppSource {
    fn with<T>(&self, f: impl FnOnce(&Hub, &Views) -> T) -> T {
        let (mut f, mut out) = (Some(f), None);
        (self.0)(&mut |hub, views| {
            if let Some(f) = f.take() {
                out = Some(f(hub, views));
            }
        });
        out.expect("Reach 一定会调用一次")
    }
}

/// `f` 执行期间，文件访问层的取消标记被取消时，把解码的取消标记也取消
fn with_decode_cancel<T>(cancel: &CancelToken, f: impl FnOnce(&shimmer_decode::CancelToken) -> T) -> T {
    let decode = shimmer_decode::CancelToken::new();
    std::thread::scope(|s| {
        let (done, wait) = mpsc::channel::<()>();
        let watched = decode.clone();
        s.spawn(move || {
            // `done` 丢掉（`f` 返回或出错）时马上结束
            while let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(Duration::from_millis(50)) {
                if cancel.is_cancelled() {
                    watched.cancel();
                    return;
                }
            }
        });
        let out = f(&decode);
        drop(done);
        out
    })
}

fn open_failed(e: &OpenError) -> ExportError {
    let r = if e.reason == reason::OUT_OF_MEMORY { Reason::OutOfMemory } else { Reason::CannotOpen };
    ExportError::new(r, format!("打不开照片：{}", e.code))
}

impl Source<Job> for AppSource {
    fn open(&self, job: &Job, cancel: &CancelToken) -> Result<Ready, ExportError> {
        let src = job.src.as_ref().ok_or_else(|| ExportError::new(Reason::NotInProject, "照片不在项目里了"))?;
        let document =
            job.document.as_ref().ok_or_else(|| ExportError::new(Reason::EditsUnreadable, "编辑记录读不出来"))?;
        let fs = self.with(|hub, _| hub.lib().fs().clone());
        // 先看在不在：照片被移走、盘没插，和"文件坏了"是两回事
        if let Err(e) = fs.metadata(src, Opts::default().cancel(cancel)).wait() {
            return Err(match e.kind() {
                ErrorKind::NotFound | ErrorKind::Offline | ErrorKind::Timeout => {
                    ExportError::new(Reason::OriginalMissing, e.kind().label())
                }
                ErrorKind::Cancelled => ExportError::cancelled(),
                _ => ExportError::new(Reason::CannotOpen, e.kind().label()),
            });
        }
        let (pyramid, assets) =
            with_decode_cancel(cancel, |token| self.with(|_, views| views.photo_for_export(&job.photo_id, src, token)))
                .map_err(|e| if cancel.is_cancelled() { ExportError::cancelled() } else { open_failed(&e) })?;
        let prep = prepare(document, &pyramid.source, &assets, None)
            .map_err(|e| ExportError::new(Reason::Other, format!("编辑文档用不了：{e:#}")))?;
        if !prep.skipped.is_empty() {
            // 与预览一致：这个版本还没有算法的操作跳过不做。成片会离开软件，所以结果里要说一声
            log::warn!("导出：有 {} 项编辑这个版本不会做，已跳过", prep.skipped.len());
        }
        let exif = read_exif(&fs, src, cancel);
        let stem = src.as_path().file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let incomplete = !prep.skipped.is_empty();
        Ok(Ready { pyramid, prep, exif, stem, incomplete })
    }

    fn exported(&self, job: &Job, settings: &ExportSettings, done: &Exported) -> bool {
        let record = to_record(
            settings,
            Done {
                photo_id: &job.photo_id,
                variant_id: &job.variant_id,
                document_hash: job.document.as_deref().and_then(|d| document_hash(d).ok()),
                exported_at: shimmer_io::time::now_rfc3339(),
                exported: done,
            },
        );
        for attempt in 1.. {
            // 项目已经关掉、正在关（回了首页）时临时打开项目包，写完就放掉；正在关的由项目库等它写完
            let open =
                self.with(|hub, _| hub.project(&job.project_id).ok()).filter(|p| !p.is_closing() && !p.is_closed());
            let closed = open.is_none();
            let project = match open {
                Some(p) => p,
                None => match self.with(|hub, _| hub.lib().open_project(&job.package)) {
                    Ok(p) if p.id() == job.project_id => p,
                    _ => {
                        log::warn!("导出记录没有写进项目：项目打不开");
                        return false;
                    }
                },
            };
            match project.add_export_record(record.clone()) {
                Ok(()) => return true,
                // 项目正在关：锁马上就放掉，等一下再写
                Err(e)
                    if (closed || project.is_closing() || project.is_closed())
                        && e.code == ProjectErrorCode::ReadOnly
                        && attempt < 5 =>
                {
                    drop(project);
                    std::thread::sleep(Duration::from_millis(300));
                }
                Err(e) => {
                    log::warn!("导出记录没有写进项目：{:?}", e.code);
                    return false;
                }
            }
        }
        false
    }
}

// ---------------------------------------------------------------- 状态和命令的内容

type StatusSink = Box<dyn Fn(StatusView) + Send + Sync>;

/// 导出的状态（tauri 管理）。
pub struct Exports {
    app: AppSource,
    queue: Queue<Job>,
    env: Env,
    local: Arc<LocalStore>,
    default_dir: PathBuf,
    sink: Arc<Mutex<Option<StatusSink>>>,
}

fn bad_settings(message: impl Into<String>) -> CmdError {
    CmdError::with("invalidValue", message, "field", "settings")
}

fn parse_settings(v: Value) -> R<ExportSettings> {
    let s: ExportSettings = serde_json::from_value(v).map_err(|e| bad_settings(format!("导出设置看不懂：{e}")))?;
    if s.version != SETTINGS_VERSION {
        return Err(CmdError::new("unsupportedVersion", format!("导出设置的版本 {} 这个程序不支持", s.version)));
    }
    Ok(s)
}

impl Exports {
    fn new(reach: Reach, env: Env, local: Arc<LocalStore>, default_dir: PathBuf) -> Self {
        let sink: Arc<Mutex<Option<StatusSink>>> = Arc::default();
        let out = sink.clone();
        let queue = Queue::new(env.clone(), Arc::new(AppSource(reach.clone())), move |s| {
            if let Some(send) = lock(&out).as_ref() {
                send(s.into());
            }
        });
        Self { app: AppSource(reach), queue, env, local, default_dir, sink }
    }

    /// 停掉全部导出，正写着的收拾干净（关窗口时）。
    pub fn stop(&self) {
        if self.queue.is_busy() {
            log::info!("关窗口：还有导出没做完，取消");
            self.queue.stop(STOP_LIMIT);
        }
    }

    /// 清掉上一次的导出文件夹里、以前被强制结束时留下的临时文件。文件夹不在、连不上、没权限都不算什么事。
    /// 会读写磁盘（可能是网络盘），在后台线程上调用。
    fn clean_leftovers(&self) {
        let Some(dir) = self.local.export_dir() else { return };
        if let Err(e) = clean_stale(&self.env.fs, &ExportDir::new(&dir), Opts::default()) {
            log::info!("没能查看上一次的导出文件夹有没有遗留的临时文件：{}", e.kind().label());
        }
    }

    fn target(&self, hub: &Hub, dir: PathBuf) -> Target {
        let label = local::label(&dir);
        Target { token: hub.issue_token(dir), label }
    }

    fn info(&self, hub: &Hub) -> Info {
        let dir = self.local.export_dir().unwrap_or_else(|| self.default_dir.clone());
        Info { target: self.target(hub, dir) }
    }

    fn estimate(&self, hub: &Hub, project_id: &str, ids: &[String], settings: Value, token: &str) -> R<Estimate> {
        let settings = parse_settings(settings)?;
        let dir = ExportDir::new(hub.token_path(token)?.as_path());
        let photos = hub.project(project_id)?.describe(ids);
        let (mut bytes, mut exact, mut too_large, mut size) = (0u64, true, 0, None);
        for p in &photos {
            // 扫描时不读尺寸；正开着的那张，内核里有
            let known = p.width.zip(p.height).or_else(|| self.app.with(|_, views| views.opened_size(&p.id)));
            let (w, h) = known.unwrap_or(ASSUMED_SIZE);
            exact &= known.is_some();
            match settings.target_size(w, h) {
                Ok((w, h)) => {
                    let e = settings.estimate_bytes(w, h);
                    bytes = bytes.saturating_add(e.bytes);
                    exact &= e.exact;
                    size = (photos.len() == 1 && known.is_some()).then_some((w, h));
                }
                Err(_) => too_large += 1,
            }
        }
        Ok(Estimate { bytes, exact, free_bytes: free_space(&self.env, &dir), size, too_large })
    }

    fn start(
        &self,
        hub: &Hub,
        project_id: &str,
        picks: &[Pick],
        settings: Value,
        token: &str,
        today: &str,
    ) -> R<StatusView> {
        let settings = parse_settings(settings)?;
        if today.len() != 8 || !today.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CmdError::new("invalidValue", "日期应为 YYYYMMDD"));
        }
        let dir = hub.token_path(token)?;
        let project = hub.project(project_id)?;
        let items: Vec<Job> = picks.iter().map(|p| job(&project, project_id, p)).collect();
        if items.is_empty() {
            return Err(CmdError::new("invalidInput", "没有可以导出的照片"));
        }
        if let Err(e) = self.local.set_export_dir(dir.as_path()) {
            log::warn!("没能记住导出位置：{}", e.kind().label());
        }
        let status =
            self.queue.add(Batch { items, settings, dir: ExportDir::new(dir.as_path()), today: today.to_owned() });
        Ok((&status).into())
    }

    fn reveal_path(&self, id: u64) -> R<PathBuf> {
        let file = self.queue.last_file(id).ok_or_else(|| CmdError::new("invalidInput", "这一批还没有导出的文件"))?;
        Ok(file.as_path().to_path_buf())
    }
}

/// 项目里没有这张照片时 `src` 为 None，名字是空的（界面另有说法）
fn job(project: &Project, project_id: &str, pick: &Pick) -> Job {
    let view = project.describe(std::slice::from_ref(&pick.photo_id)).pop();
    let (active, file_name) = view.map(|v| (v.active_variant, v.file_name)).unwrap_or_default();
    let variant_id = pick.variant_id.clone().unwrap_or(active);
    Job {
        project_id: project_id.to_owned(),
        src: project.photo_path(&pick.photo_id),
        document: project.document(&pick.photo_id, Some(&variant_id)).ok().map(Arc::new),
        photo_id: pick.photo_id.clone(),
        variant_id,
        file_name,
        package: project.package().to_path_buf(),
    }
}

/// 第一次导出时的位置：图片文件夹里的"浮光导出"；命令行指定了 `--data-dir`（测试、排查）时放进那个目录。
fn default_dir<Rt: Runtime>(app: &AppHandle<Rt>, data: &DataDirs, explicit_data_dir: bool) -> PathBuf {
    if !explicit_data_dir {
        match app.path().picture_dir() {
            Ok(d) => return d.join("浮光导出"),
            Err(e) => log::warn!("找不到图片文件夹（{e}），导出放在程序数据目录"),
        }
    }
    data.root.join("exports")
}

/// 在应用启动时、`project_cmd::manage` 之后调用。
pub fn manage<Rt: Runtime>(app: &App<Rt>, data: &DataDirs, explicit_data_dir: bool) {
    let handle = app.handle().clone();
    let reach: Reach = Arc::new(move |f| f(&handle.state::<Projects>(), &handle.state::<Views>()));
    let env = Env { fs: app.state::<Projects>().lib().fs().clone(), hooks: shimmer_platform::fs_export::hooks() };
    let dir = default_dir(app.handle(), data, explicit_data_dir);
    app.manage(Exports::new(reach, env, app.state::<Local>().0.clone(), dir));
    // 上次导出到一半被强制结束时留下的临时文件（V4）。文件夹可能在网络盘上，不能让启动等它
    let handle = app.handle().clone();
    let clean = move || handle.state::<Exports>().clean_leftovers();
    if let Err(e) = std::thread::Builder::new().name("shimmer-export-clean".into()).spawn(clean) {
        log::warn!("没能清理遗留的导出临时文件：{:?}", e.kind());
    }
}

// ---------------------------------------------------------------- 命令

/// 打开导出窗口时要的：上一次的位置（第一次为默认位置）、现在能用的格式。
#[tauri::command(async)]
pub fn export_info(exports: State<'_, Exports>, projects: State<'_, Projects>) -> Info {
    exports.info(&projects)
}

/// 选导出到哪个文件夹，从 `from`（当前位置的令牌）开始找。取消时返回 null。
#[tauri::command(async)]
pub fn export_pick_folder(
    window: WebviewWindow,
    exports: State<'_, Exports>,
    projects: State<'_, Projects>,
    title: String,
    from: Option<String>,
) -> Option<Target> {
    let mut dialog = window.dialog().file().set_parent(&window).set_title(title);
    let start = from.and_then(|t| projects.token_path(&t).ok()).and_then(|p| existing(&exports.local, p.as_path()));
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    let picked = dialog.blocking_pick_folder()?.into_path().ok()?;
    Some(exports.target(&projects, picked))
}

/// 这个文件夹；还没建过时是它的上一级。都不在就不指定
fn existing(local: &LocalStore, dir: &Path) -> Option<PathBuf> {
    let there = |p: &Path| local.exists(p, Duration::from_secs(1));
    [Some(dir), dir.parent()].into_iter().flatten().find(|p| there(p)).map(Path::to_path_buf)
}

/// 估算一共多大、放不放得下。
#[tauri::command(async)]
pub fn export_estimate(
    exports: State<'_, Exports>,
    projects: State<'_, Projects>,
    project_id: String,
    photo_ids: Vec<String>,
    settings: Value,
    target: String,
) -> R<Estimate> {
    exports.estimate(&projects, &project_id, &photo_ids, settings, &target)
}

/// 加一批到队列。`today` 是本地日期 `YYYYMMDD`，读不到拍摄日期的照片在文件名里用它。
#[tauri::command(async)]
pub fn export_start(
    exports: State<'_, Exports>,
    projects: State<'_, Projects>,
    project_id: String,
    photos: Vec<Pick>,
    settings: Value,
    target: String,
    today: String,
) -> R<StatusView> {
    exports.start(&projects, &project_id, &photos, settings, &target, &today)
}

#[tauri::command(async)]
pub fn export_cancel(exports: State<'_, Exports>, id: u64) {
    exports.queue.cancel(id);
}

/// 界面收起了一批的结果
#[tauri::command]
pub fn export_dismiss(exports: State<'_, Exports>, id: u64) {
    exports.queue.dismiss(id);
}

/// 在资源管理器或访达里显示这一批最后导出的文件
#[tauri::command(async)]
pub fn export_reveal(exports: State<'_, Exports>, id: u64) -> R<()> {
    let file = exports.reveal_path(id)?;
    shimmer_platform::reveal::reveal(&file).map_err(|_| CmdError::new("other", "打不开文件管理器"))
}

/// 订阅进展；后订阅的替换先订阅的。返回已经在队列里的（网页重新载入之后接着显示）。
#[tauri::command]
pub fn export_subscribe(exports: State<'_, Exports>, events: Channel<StatusView>) -> Vec<StatusView> {
    *lock(&exports.sink) = Some(Box::new(move |s| {
        let _ = events.send(s);
    }));
    exports.queue.statuses().iter().map(Into::into).collect()
}

#[cfg(test)]
mod tests {
    //! 用程序生成的 PNG、真的解码子进程，从命令的内容一直走到磁盘上的成片和项目里的导出记录（V9）。
    use super::*;
    use crate::view_cmd::tests::{TempDir, World, active, doc, expose, open_folder, world, write_png};
    use serde_json::json;
    use std::time::Instant;

    struct Bed {
        w: Arc<World>,
        exports: Exports,
        project: String,
        photos: Vec<String>,
    }

    fn bed(name: &str) -> Bed {
        bed_in(TempDir::new(name))
    }

    fn bed_in(dir: TempDir) -> Bed {
        let w = Arc::new(world(dir));
        let (project, photos) = open_folder(&w);
        let reach: Reach = {
            let w = w.clone();
            Arc::new(move |f| f(&w.hub, &w.views))
        };
        let env = Env { fs: w.hub.lib().fs().clone(), hooks: shimmer_platform::fs_export::hooks() };
        let exports = Exports::new(reach, env, w.local.clone(), w.dir.0.join("default"));
        Bed { w, exports, project, photos }
    }

    fn png_settings() -> Value {
        json!({"version": 1, "format": "png"})
    }

    impl Bed {
        fn picks(&self) -> Vec<Pick> {
            self.photos.iter().map(|p| Pick { photo_id: p.clone(), variant_id: None }).collect()
        }

        fn start(&self, settings: Value, dir: &str) -> R<StatusView> {
            let token = self.w.hub.issue_token(self.w.dir.0.join(dir));
            self.exports.start(&self.w.hub, &self.project, &self.picks(), settings, &token, "20261216")
        }

        fn wait(&self, id: u64) -> StatusView {
            let end = Instant::now() + Duration::from_secs(120);
            loop {
                let s = self.exports.queue.statuses().into_iter().find(|s| s.id == id).unwrap();
                if matches!(s.phase, Phase::Finished | Phase::Cancelled) {
                    return (&s).into();
                }
                assert!(Instant::now() < end, "导出没有结束");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn records(&self) -> Vec<shimmer_contract::project::ExportRecord> {
            let p = self.w.hub.project(&self.project).unwrap();
            p.export_log().unwrap().records
        }
    }

    #[test]
    fn 导出成片_记进项目_记住位置() {
        let b = bed("export-basic");
        assert_eq!(b.exports.info(&b.w.hub).target.label.split(" › ").last(), Some("default"));
        let s = b.start(png_settings(), "out").unwrap();
        assert_eq!((s.total, s.succeeded), (2, 0));
        let s = b.wait(s.id);
        assert_eq!((s.succeeded, s.failures.len(), s.unrecorded), (2, 0, 0), "{s:?}");
        let out = b.w.dir.0.join("out");
        assert!(out.join("a.png").is_file() && out.join("b.png").is_file());
        assert_eq!(b.exports.reveal_path(s.id).unwrap(), out.join("b.png"));

        let records = b.records();
        assert_eq!(records.len(), 2);
        let r = &records[0];
        assert_eq!((r.photo_id.as_str(), Path::new(&r.path)), (b.photos[0].as_str(), out.join("a.png").as_path()));
        assert_eq!(r.render_version, shimmer_core::RENDER_VERSION.to_string());
        assert!(r.document_hash.as_deref().unwrap().starts_with("sha256:"));

        // 导出不往解码缓存里写：几百张一批会多写几十 GB，还会挤掉正在修的
        let decoded = shimmer_decode::DecodeCache::new(b.w.dir.0.join("cache/decoded"));
        assert_eq!(decoded.usage(), 0);

        // 下一次从这里开始；重开程序也记得
        assert_eq!(b.exports.info(&b.w.hub).target.label.split(" › ").last(), Some("out"));
        let again = LocalStore::open(b.w.hub.lib().fs().clone(), &b.w.dir.0.join("data"));
        assert_eq!(again.export_dir(), Some(out));
    }

    /// 四种格式各导一张，设置各不相同：成片、项目里记下的、设置三样对得上
    #[test]
    fn 四种格式的记录与设置对得上() {
        let b = bed("export-record");
        let picks = &b.picks()[..1];
        let cases = [
            json!({"version": 1, "format": "jpeg", "quality": 80, "size": {"mode": "longEdge", "value": 160},
                "sharpen": {"level": "high", "medium": "print"}, "metadata": "all"}),
            json!({"version": 1, "format": "png", "bitDepth": 16, "sharpen": {"level": "off"}, "colorSpace": "displayP3"}),
            json!({"version": 1, "format": "tiff", "tiffCompress": true, "size": {"mode": "percent", "value": 150, "enlarge": true}}),
            json!({"version": 1, "format": "webp", "quality": 70, "size": {"mode": "shortEdge", "value": 100}, "metadata": "none"}),
        ];
        for s in cases {
            let token = b.w.hub.issue_token(b.w.dir.0.join("out"));
            let s = b.exports.start(&b.w.hub, &b.project, picks, s, &token, "20261216").unwrap();
            let s = b.wait(s.id);
            assert_eq!((s.succeeded, s.unrecorded), (1, 0), "{s:?}");
        }
        let records = b.records();
        let got: Vec<Value> = records
            .iter()
            .map(|r| {
                assert!(Path::new(&r.path).is_file());
                let mut v = serde_json::to_value(r).unwrap();
                let o = v.as_object_mut().unwrap();
                for k in ["id", "photoId", "variantId", "exportedAt", "path", "renderVersion", "documentHash"] {
                    assert!(o.remove(k).is_some(), "{k}");
                }
                v
            })
            .collect();
        // 原图 320×200
        assert_eq!(
            got,
            [
                json!({"fileFormat": "jpeg", "width": 160, "height": 100, "sizeMode": "longEdge", "sizeValue": 160,
                    "longEdge": 160, "enlarge": false, "quality": 80, "colorSpace": "sRGB", "bitDepth": 8,
                    "sharpenLevel": "high", "sharpenMedium": "print", "metadata": "all"}),
                json!({"fileFormat": "png", "width": 320, "height": 200, "sizeMode": "original", "enlarge": false,
                    "colorSpace": "Display P3", "bitDepth": 16, "sharpenLevel": "off", "metadata": "shooting"}),
                json!({"fileFormat": "tiff", "width": 480, "height": 300, "sizeMode": "percent", "sizeValue": 150,
                    "longEdge": 480, "enlarge": true, "colorSpace": "sRGB", "bitDepth": 8, "compression": "deflate",
                    "sharpenLevel": "low", "sharpenMedium": "screen", "metadata": "shooting"}),
                json!({"fileFormat": "webp", "width": 160, "height": 100, "sizeMode": "shortEdge", "sizeValue": 100,
                    "longEdge": 160, "enlarge": false, "quality": 70, "lossless": false, "colorSpace": "sRGB",
                    "bitDepth": 8, "sharpenLevel": "low", "sharpenMedium": "screen", "metadata": "none"}),
            ]
        );
    }

    /// 目标就是原图所在的文件夹，名字和格式也和原图一样：成片加序号，原图的内容和修改时间都不变
    #[test]
    fn v3_导出到原图所在的文件夹_同名同格式_原图不变() {
        // 先导出几张真的 JPEG、PNG、TIFF 当原图
        let made = bed("export-beside-made");
        for format in ["jpeg", "png", "tiff"] {
            let s = made.start(json!({"version": 1, "format": format}), "made").unwrap();
            assert_eq!(made.wait(s.id).succeeded, 2);
        }
        let dir = TempDir::new("export-beside");
        let photos = dir.0.join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        // (原图, 导出格式, 成片想用的名字, 被占时的名字)。大写扩展名在 Windows 上和小写的是同一个名字
        let cases = [
            ("1.jpg", "jpeg", "1.jpg", "1-1.jpg"),
            ("2.JPG", "jpeg", "2.jpg", "2-1.jpg"),
            ("3.png", "png", "3.png", "3-1.png"),
            ("4.TIF", "tiff", "4.tif", "4-1.tif"),
        ];
        // 改到很久以前：同样的内容重写一遍也看得出来
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        for (original, ..) in cases {
            let ext = original[2..].to_lowercase();
            let path = photos.join(original);
            std::fs::copy(made.w.dir.0.join(format!("made/a.{ext}")), &path).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
        }
        let state = |name: &str| {
            let path = photos.join(name);
            (std::fs::read(&path).unwrap(), std::fs::metadata(&path).unwrap().modified().unwrap())
        };
        let before = cases.map(|c| state(c.0));

        let b = bed_in(dir);
        assert_eq!(b.photos.len(), cases.len());
        let mut want: Vec<String> = cases.iter().map(|c| c.0.to_owned()).collect();
        for (i, (original, format, plain, numbered)) in cases.into_iter().enumerate() {
            // 区分大小写的文件系统上 2.JPG 和 2.jpg 是两个文件，不用加序号
            let taken = photos.join(plain).exists();
            assert!(taken || (!cfg!(windows) && original != plain), "{original}");
            let expected = if taken { numbered } else { plain };
            // 改一下再导出，成片和原图内容不同，盖掉了一定看得出来
            expose(&b.w, &doc(&b.photos[i], &active(&b.w, &b.project, &b.photos[i])), 1.0);
            let token = b.w.hub.issue_token(photos.clone());
            let settings = json!({"version": 1, "format": format, "nameTemplate": "{name}"});
            let s = b.exports.start(&b.w.hub, &b.project, &b.picks()[i..=i], settings, &token, "20261216").unwrap();
            let s = b.wait(s.id);
            assert_eq!((s.succeeded, s.unrecorded), (1, 0), "{original}：{s:?}");
            assert_eq!(b.exports.reveal_path(s.id).unwrap(), photos.join(expected), "{original}");
            assert_ne!(state(expected).0, before[i].0, "{original}");
            want.push(expected.to_owned());
        }
        for (c, before) in cases.iter().zip(&before) {
            let after = state(c.0);
            assert!(after.0 == before.0, "{} 的内容变了", c.0);
            assert_eq!(after.1, before.1, "{} 的修改时间变了", c.0);
        }
        // 只有原图和成片，没有留下临时文件；原图的名字（含大小写）也没变
        let mut names: Vec<String> =
            std::fs::read_dir(&photos).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        want.sort();
        assert_eq!(names, want);
    }

    #[test]
    fn 项目关掉以后照样记_网页重新载入能看到进展() {
        let b = bed("export-closed");
        let s = b.start(png_settings(), "out").unwrap();
        // 回首页：项目关了，导出接着做
        b.w.hub.close(&b.project, false).unwrap();
        let s = b.wait(s.id);
        assert_eq!((s.succeeded, s.unrecorded), (2, 0), "{s:?}");
        assert_eq!(b.exports.queue.statuses().len(), 1);
        b.w.hub.open_known(&b.project).unwrap();
        assert_eq!(b.records().len(), 2);
        // 没有因为临时打开而留下只读的项目
        assert!(b.w.hub.project(&b.project).unwrap().summary().read_only.is_none());
    }

    #[test]
    fn 点了导出以后再改_不影响已经排队的() {
        let b = bed("export-snapshot");
        let project = b.w.hub.project(&b.project).unwrap();
        let before = document_hash(&project.document(&b.photos[1], None).unwrap()).unwrap();
        let s = b.start(png_settings(), "out").unwrap();
        expose(&b.w, &doc(&b.photos[1], &active(&b.w, &b.project, &b.photos[1])), 1.5);
        let after = document_hash(&project.document(&b.photos[1], None).unwrap()).unwrap();
        b.wait(s.id);
        assert_ne!(before, after);
        assert_eq!(b.records()[1].document_hash.as_deref(), Some(before.as_str()));
    }

    #[test]
    fn 一张不在了_另一张照常_原因分得清() {
        let b = bed("export-missing");
        std::fs::remove_file(b.w.dir.0.join("photos/a.png")).unwrap();
        write_png(&b.w.dir.0.join("photos/b.png"), 64, 48, 3);
        let s = b.start(png_settings(), "out").unwrap();
        let s = b.wait(s.id);
        assert_eq!((s.succeeded, s.failures.len()), (1, 1), "{s:?}");
        assert_eq!((s.failures[0].reason, s.failures[0].item.file_name.as_str()), (Reason::OriginalMissing, "a.png"));
    }

    #[test]
    fn 已经不在项目里的照片_算失败并说明_不悄悄少一张() {
        let b = bed("export-gone");
        let gone = Pick { photo_id: "no-such-photo".into(), variant_id: None };
        let start = |picks: &[Pick]| {
            let token = b.w.hub.issue_token(b.w.dir.0.join("out"));
            b.exports.start(&b.w.hub, &b.project, picks, png_settings(), &token, "20261216")
        };
        let s = start(&[b.picks(), vec![gone.clone()]].concat()).unwrap();
        assert_eq!(s.total, 3);
        let s = b.wait(s.id);
        assert_eq!((s.succeeded, s.failures.len()), (2, 1), "{s:?}");
        let f = &s.failures[0];
        assert_eq!(
            (f.reason, f.item.photo_id.as_str(), f.item.file_name.as_str()),
            (Reason::NotInProject, "no-such-photo", "")
        );
        // 全都不在也一样有结果
        let s = b.wait(start(&[gone]).unwrap().id);
        assert_eq!((s.phase, s.succeeded, s.failures.len()), (Phase::Finished, 0, 1));
        assert_eq!(start(&[]).unwrap_err().code(), "invalidInput");
    }

    /// 编辑文件里有这个版本不认识的修改（更新的版本写的）：照样导出、算成功，结果里说有几张
    #[test]
    fn 有不认识的修改_照样导出_结果里说明() {
        let b = bed("export-unknown-edit");
        for id in &b.photos {
            expose(&b.w, &doc(id, &active(&b.w, &b.project, id)), 0.5);
        }
        let project = b.w.hub.project(&b.project).unwrap();
        let file = project.package().join("photos").join(&b.photos[0]).join("edit.json");
        drop(project);
        b.w.hub.close(&b.project, false).unwrap();
        let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let ops = v.pointer_mut("/variants/0/document/layers/0/content/operations").unwrap().as_array_mut().unwrap();
        let mut op = ops[0].clone();
        (op["id"], op["type"]) = ("future".into(), "adjust.fromTheFuture".into());
        ops.push(op);
        std::fs::write(&file, v.to_string()).unwrap();
        b.w.hub.open_known(&b.project).unwrap();
        let s = b.start(png_settings(), "out").unwrap();
        let s = b.wait(s.id);
        assert_eq!((s.succeeded, s.failures.len(), s.incomplete), (2, 0, 1), "{s:?}");
    }

    /// V4：上次被强制结束时留下的临时文件，启动时清掉；别的一律不动
    #[test]
    fn v4_启动时清理上次导出文件夹里的遗留() {
        let b = bed("export-leftovers");
        // 还没导出过、文件夹不在：什么也不做
        b.exports.clean_leftovers();
        let out = b.w.dir.0.join("out");
        b.w.local.set_export_dir(&out).unwrap();
        b.exports.clean_leftovers();
        assert!(!out.exists(), "不能把文件夹建出来");

        std::fs::create_dir_all(out.join(".shimmer-export-dir.shimmer-tmp")).unwrap();
        std::fs::create_dir_all(out.join("sub")).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        let put = |name: &str, old_file: bool| {
            std::fs::write(out.join(name), b"x").unwrap();
            if old_file {
                std::fs::File::options().write(true).open(out.join(name)).unwrap().set_modified(old).unwrap();
            }
        };
        let left = ".shimmer-export-left.shimmer-tmp";
        put(left, true);
        put(&format!("sub/{left}"), true);
        put(".shimmer-export-now.shimmer-tmp", false);
        for name in ["photo.jpg", ".shimmer-export-x.jpg", ".other.shimmer-tmp"] {
            put(name, true);
        }
        // 别的文件夹里的也不管：只看记住的这一个
        let other = b.w.dir.0.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::rename(out.join("sub").join(left), other.join(left)).unwrap();
        put(&format!("sub/{left}"), true);

        b.exports.clean_leftovers();
        let mut names: Vec<_> =
            std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(
            names,
            [
                ".other.shimmer-tmp",
                ".shimmer-export-dir.shimmer-tmp",
                ".shimmer-export-now.shimmer-tmp",
                ".shimmer-export-x.jpg",
                "photo.jpg",
                "sub"
            ]
        );
        assert!(out.join("sub").join(left).is_file() && other.join(left).is_file());
    }

    #[test]
    fn 估算_和不能用的设置() {
        let b = bed("export-estimate");
        let token = b.w.hub.issue_token(b.w.dir.0.join("out"));
        let est = |s: Value, ids: &[String]| b.exports.estimate(&b.w.hub, &b.project, ids, s, &token);
        let e = est(png_settings(), &b.photos).unwrap();
        assert!(e.bytes > 0 && !e.exact && e.size.is_none() && e.too_large == 0);
        assert!(e.free_bytes.is_some_and(|n| n > 0));
        // 正开着的那张知道尺寸
        let a = &b.photos[0];
        b.w.views.open(a, &b.w.hub.photo_path(&b.project, a).unwrap()).unwrap();
        assert_eq!(est(png_settings(), std::slice::from_ref(a)).unwrap().size, Some((320, 200)));
        let big = json!({"version": 1, "format": "png", "size": {"mode": "percent", "value": 60000, "enlarge": true}});
        assert_eq!(est(big, &b.photos).unwrap().too_large, 2);

        assert_eq!(est(json!({"version": 2, "format": "png"}), &b.photos).unwrap_err().code(), "unsupportedVersion");
        assert_eq!(b.start(json!({"version": 1, "format": "gif"}), "out").unwrap_err().code(), "invalidValue");
        let bad_day = b.exports.start(&b.w.hub, &b.project, &b.picks(), png_settings(), &token, "../../x");
        assert_eq!(bad_day.unwrap_err().code(), "invalidValue");
        assert!(!b.w.dir.0.join("out").exists(), "没有开始就不建文件夹");
    }

    /// V7（要样张）：3300 万像素 RAW，原始尺寸、带锐化，从打开到写进项目，量耗时和内存峰值。
    /// 峰值按整个进程算，所以一次只跑一种格式，单独运行：
    /// `SHIMMER_EXPORT_FORMAT=tiff16 cargo test -p shimmer -- --ignored --exact export_cmd::tests::v7_大图的耗时和内存峰值`
    #[test]
    #[ignore = "要样张"]
    fn v7_大图的耗时和内存峰值() {
        let samples = PathBuf::from(std::env::var_os("SHIMMER_SAMPLES_DIR").expect("没有设 SHIMMER_SAMPLES_DIR"));
        let format = std::env::var("SHIMMER_EXPORT_FORMAT").unwrap_or_else(|_| "tiff16".into());
        let settings = match format.as_str() {
            "tiff16" => json!({"version": 1, "format": "tiff", "bitDepth": 16, "tiffCompress": false}),
            "tiff16-deflate" => json!({"version": 1, "format": "tiff", "bitDepth": 16, "tiffCompress": true}),
            "png16" => json!({"version": 1, "format": "png", "bitDepth": 16}),
            "png8" => json!({"version": 1, "format": "png", "bitDepth": 8}),
            // 默认设置：JPEG，质量 90
            "jpeg" => json!({"version": 1}),
            "jpeg100" => json!({"version": 1, "format": "jpeg", "quality": 100}),
            "webp" => json!({"version": 1, "format": "webp", "quality": 90}),
            "webp-lossless" => json!({"version": 1, "format": "webp", "webpLossless": true}),
            other => panic!("不认识的格式 {other}"),
        };
        let dir = TempDir::new("export-v7");
        std::fs::create_dir_all(dir.0.join("photos")).unwrap();
        let photo = dir.0.join("photos/sony-a7m5.ARW");
        std::fs::copy(samples.join("sony-a7m5.ARW"), &photo).unwrap();
        let before = std::fs::read(&photo).unwrap();
        let b = bed_in(dir);
        assert_eq!(b.photos.len(), 1);
        expose(&b.w, &doc(&b.photos[0], &active(&b.w, &b.project, &b.photos[0])), 0.4);

        let started = Instant::now();
        let s = b.start(settings, "out").unwrap();
        let s = b.wait(s.id);
        let secs = started.elapsed().as_secs_f64();
        assert_eq!((s.succeeded, s.failures.len()), (1, 0), "{s:?}");
        let (ws, private) = shimmer_decode::own_peak_memory().expect("这个系统上量不了内存峰值");
        // 解码子进程的峰值：主进程的数读完以后再单独解一次
        let mut d = shimmer_decode::Decoder::new(crate::photo::test_config());
        let img = d.decode_file(&photo, shimmer_decode::Want::Image, &shimmer_decode::CancelToken::new()).unwrap();
        let worker = img.worker_peak_memory.unwrap_or(0);
        let file = b.exports.reveal_path(s.id).unwrap();
        let mb = |n: u64| n >> 20;
        eprintln!(
            "V7 {format}：{secs:.1} 秒，文件 {} MB；主进程峰值 工作集 {} MB、私有 {} MB；解码子进程 {} MB",
            mb(std::fs::metadata(&file).unwrap().len()),
            mb(ws),
            mb(private),
            mb(worker)
        );
        assert_eq!(std::fs::read(&photo).unwrap(), before, "原图变了");
        assert!(ws.max(private) + worker <= 3 << 30, "内存峰值超过 3 GB");
    }
}
