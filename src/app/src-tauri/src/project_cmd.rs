//! 项目与照片的命令（`IO-20261216-02` 变更单 1，给界面 N08 用）。
//!
//! - 界面不接触路径：选文件夹、选照片得到的是**不透明的令牌**，打开时把令牌交回来；
//! - 打开文件夹自动建立或打开项目，打开单张照片进"散图"项目，结果里带只读的原因（`locked` / `newerVersion`）；
//! - **编辑不另开命令**：界面、测试、AI 都走通用操作接口 `edit_command`（`edit.rs`，CORE-20261216-01）。
//!   这里给它装上 [`DocumentStore`]：按 `{照片, 修法}` 在打开的项目里找到文档引擎，改动后由 `shimmer-io` 自动保存；
//! - 扫描、照片状态通过通道（Channel）推给界面；缩略图按二进制返回，不转成 JSON 数组。
//!
//! 所有文件读写都经过 `shimmer-io`；平台的系统错误码表（`shimmer_platform::fs_errors`）在 [`manage`] 里装上。
//! 逻辑都在不依赖 tauri 的 [`Hub`] 里，命令只是薄薄一层转发，便于单元测试。
use crate::edit::{DocRef, DocumentStore, EditSession, Purpose};
use serde::Serialize;
use serde_json::Value;
use shimmer_contract::{CommandError, Engine, ErrorCode};
use shimmer_io::{
    CloseError, Fs, FsConfig, Library, LibraryConfig, PhotoView, Project, ProjectEvent, ProjectSummary, ScanControl,
    ScanOptions, SourcePath, ThumbCache, WritableRoot,
    project::{OpenError, PhotoVariants, ProjectError, ProjectErrorCode, VariantView},
    scan::{RASTER_EXTENSIONS, RAW_EXTENSIONS},
};
use shimmer_platform::paths::DataDirs;
use std::{
    collections::HashMap,
    ops::Deref,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use tauri::{
    App, AppHandle, Manager, Runtime, State, Window, WindowEvent,
    ipc::{Channel, Response},
};
use tauri_plugin_dialog::DialogExt;

/// 令牌表最多记多少个路径（超过时清掉最早的一半；界面再选一次即可）。
const MAX_TOKENS: usize = 100_000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 命令的错误：`{code, message}`，与 `shimmer-io` 的错误一致。
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct CmdError(Value);

impl CmdError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self(serde_json::json!({ "code": code, "message": message.into() }))
    }

    #[cfg(test)]
    fn code(&self) -> &str {
        self.0["code"].as_str().unwrap_or_default()
    }
}

impl From<ProjectError> for CmdError {
    fn from(e: ProjectError) -> Self {
        Self(serde_json::to_value(e).unwrap_or_default())
    }
}

impl From<OpenError> for CmdError {
    fn from(e: OpenError) -> Self {
        Self(serde_json::to_value(e).unwrap_or_default())
    }
}

/// 关闭时有内容没写进磁盘：`code` 是 `notSaved`，`unsaved` 说明是哪些、为什么（`CloseError`）。
impl From<CloseError> for CmdError {
    fn from(e: CloseError) -> Self {
        let mut out = Self::new("notSaved", format!("{e}。项目还开着，改动还在，可以再试"));
        out.0["unsaved"] = serde_json::to_value(e).unwrap_or_default();
        out
    }
}

type R<T> = Result<T, CmdError>;

// ---------------------------------------------------------------- 路径令牌

/// 路径令牌：界面只拿到随机编号，不拿到路径。同一路径总是同一个令牌。
struct Tokens {
    by_token: HashMap<String, PathBuf>,
    by_path: HashMap<PathBuf, String>,
    /// 发放的先后（清理时先清早的）
    order: Vec<String>,
    limit: usize,
}

impl Tokens {
    fn new(limit: usize) -> Self {
        Self { by_token: HashMap::new(), by_path: HashMap::new(), order: Vec::new(), limit: limit.max(2) }
    }

    fn issue(&mut self, p: PathBuf) -> String {
        if let Some(t) = self.by_path.get(&p) {
            return t.clone();
        }
        if self.order.len() >= self.limit {
            for t in self.order.drain(..self.limit / 2) {
                if let Some(p) = self.by_token.remove(&t) {
                    self.by_path.remove(&p);
                }
            }
        }
        let t = shimmer_io::random_id();
        self.by_token.insert(t.clone(), p.clone());
        self.by_path.insert(p, t.clone());
        self.order.push(t.clone());
        t
    }

    fn path(&self, t: &str) -> R<SourcePath> {
        self.by_token
            .get(t)
            .map(SourcePath::new)
            .ok_or_else(|| CmdError::new("unknownToken", "不认识的位置令牌，请重新选择"))
    }
}

// ---------------------------------------------------------------- 打开的项目

type EventSink = Arc<dyn Fn(ProjectEvent) + Send + Sync>;

/// 打开的项目、令牌和扫描。不依赖 tauri，命令和测试共用。
pub struct Hub {
    lib: Library,
    /// 扫描线程也要发令牌，所以放进 Arc
    tokens: Arc<Mutex<Tokens>>,
    open: Mutex<HashMap<String, Project>>,
    scans: Mutex<HashMap<String, ScanControl>>,
    events: Arc<Mutex<Option<EventSink>>>,
    /// 交给 `edit_command` 的文档属于哪个项目（照片编号 → 项目）。
    /// `DocumentStore::changed` 调用时还拿着引擎锁，不能再去问项目（会拿项目状态的锁，与自动保存的锁顺序相反），
    /// 所以在 `engine` 里记下来。这把锁里面只做查表，不再拿别的锁。
    doc_owner: Mutex<HashMap<String, Project>>,
    /// 上一次关窗口因为有内容写不进去被拦下了，之后还没有写成过
    exit_refused: Arc<AtomicBool>,
}

impl Hub {
    pub fn new(lib: Library) -> Self {
        Self::with_token_limit(lib, MAX_TOKENS)
    }

    fn with_token_limit(lib: Library, limit: usize) -> Self {
        Self {
            lib,
            tokens: Arc::new(Mutex::new(Tokens::new(limit))),
            open: Mutex::default(),
            scans: Mutex::default(),
            events: Arc::default(),
            doc_owner: Mutex::default(),
            exit_refused: Arc::default(),
        }
    }

    fn issue_token(&self, p: PathBuf) -> String {
        lock(&self.tokens).issue(p)
    }

    fn token_path(&self, token: &str) -> R<SourcePath> {
        lock(&self.tokens).path(token)
    }

    fn project(&self, id: &str) -> R<Project> {
        lock(&self.open).get(id).cloned().ok_or_else(|| CmdError::new("unknownProject", "项目没有打开"))
    }

    fn opened(&self, p: Project) -> ProjectSummary {
        let (events, refused) = (self.events.clone(), self.exit_refused.clone());
        p.on_event(move |e| {
            if matches!(e, ProjectEvent::SaveRecovered { .. }) {
                refused.store(false, Ordering::Release);
            }
            let sink = lock(&events).clone();
            if let Some(sink) = sink {
                sink(e);
            }
        });
        let s = p.summary();
        lock(&self.open).insert(s.id.clone(), p);
        s
    }

    fn open_folder(&self, token: &str) -> R<ProjectSummary> {
        let src = self.token_path(token)?;
        let p = self.lib.open_folder(&src)?;
        Ok(self.opened(p))
    }

    fn open_photos(&self, tokens: &[String]) -> R<ProjectSummary> {
        let files = {
            let t = lock(&self.tokens);
            tokens.iter().map(|x| t.path(x)).collect::<R<Vec<_>>>()?
        };
        let p = self.lib.open_photos(&files)?;
        Ok(self.opened(p))
    }

    fn open_project(&self, token: &str) -> R<ProjectSummary> {
        let src = self.token_path(token)?;
        let p = self.lib.open_project(src.as_path())?;
        Ok(self.opened(p))
    }

    /// 关闭项目：写完改动、释放项目锁。先写完再从表里移除：写的这段时间里来的修改得到 `readOnly`
    /// （项目正在关闭），同一个项目的另一次关闭等它写完再返回。
    ///
    /// 有内容写不进去时返回错误，项目留在表里、还能改，可以再关一次。`discard` 为真（用户决定放弃）时
    /// 再写一次，写不成也关掉。没有打开的项目算已经关好。
    fn close(&self, project_id: &str, discard: bool) -> Result<(), CloseError> {
        let Some(p) = lock(&self.open).get(project_id).cloned() else { return Ok(()) };
        let r = if discard { p.close_anyway() } else { p.close() };
        self.forget_closed();
        match r {
            Err(e) if discard => {
                log::warn!("按用户的要求放弃没写成的改动：{e}");
                Ok(())
            }
            r => r,
        }
    }

    /// 从表里去掉已经关闭的项目。只看"关没关"不看编号：写盘期间同一个项目可能又被打开，新的那份要留着。
    fn forget_closed(&self) {
        lock(&self.open).retain(|_, p| !p.is_closed());
        lock(&self.doc_owner).retain(|_, p| !p.is_closed());
    }

    /// 窗口要关了：能不能让它关。先把所有项目写一遍，都写成了就全部关闭，返回真。
    ///
    /// 有项目写不进去时返回假，一个项目都不关：内容只在内存里，窗口一关就没了。界面已经收到 `saveFailed`。
    /// 用户再关一次时不再拦（盘可能一直回不来，不能让窗口关不掉），再写一次就关；中间写成过则重新算。
    fn close_window(&self) -> bool {
        if !self.exit_refused.load(Ordering::Acquire) {
            let all: Vec<Project> = lock(&self.open).values().cloned().collect();
            let failed = all.iter().filter(|p| p.flush().is_err()).count();
            if failed > 0 {
                self.exit_refused.store(true, Ordering::Release);
                log::error!("有 {failed} 个项目的改动没能写进磁盘，这次先不关窗口");
                return false;
            }
        }
        self.close_all();
        true
    }

    /// 写完所有项目未保存的改动，全部关闭。写不进去的只能记日志（窗口已经没了，或用户第二次要求关）。
    fn close_all(&self) {
        for (_, c) in lock(&self.scans).drain() {
            c.cancel();
        }
        let all: Vec<Project> = lock(&self.open).values().cloned().collect();
        for p in &all {
            if let Err(e) = p.close_anyway() {
                log::error!("关闭窗口时{e}，这些改动丢了");
            }
        }
        self.forget_closed();
        self.exit_refused.store(false, Ordering::Release);
    }

    fn subscribe(&self, sink: EventSink) {
        *lock(&self.events) = Some(sink);
    }

    fn scan(&self, project_id: &str, mut sink: impl FnMut(Value) + Send + 'static) -> R<String> {
        let p = self.project(project_id)?;
        let scan_id = shimmer_io::random_id();
        let tokens = self.tokens.clone();
        let ctl = p.scan(ScanOptions::default(), move |e| {
            let mut v = serde_json::to_value(&e).unwrap_or_default();
            if let shimmer_io::ProjectScanEvent::Batch { folders, .. } = &e
                && let Some(arr) = v.get_mut("folders").and_then(Value::as_array_mut)
            {
                let mut t = lock(&tokens);
                for (item, f) in arr.iter_mut().zip(folders) {
                    item["token"] = Value::String(t.issue(f.path.as_path().to_path_buf()));
                }
            }
            sink(v);
        });
        lock(&self.scans).insert(scan_id.clone(), ctl);
        Ok(scan_id)
    }

    fn scan_control(&self, scan_id: &str, action: &str) -> R<()> {
        let scans = lock(&self.scans);
        let c = scans.get(scan_id).ok_or_else(|| CmdError::new("unknownScan", "没有这次扫描"))?;
        match action {
            "pause" => c.pause(),
            "resume" => c.resume(),
            "cancel" => c.cancel(),
            _ => return Err(CmdError::new("invalidValue", "action 应为 pause、resume 或 cancel")),
        }
        Ok(())
    }

    /// 照片在哪个打开的项目里。照片编号是随机的、跨项目唯一，所以 `DocRef` 不带项目编号。
    fn project_of_photo(&self, photo: &str) -> Result<Project, CommandError> {
        let all: Vec<Project> = lock(&self.open).values().cloned().collect();
        pick_one(all.into_iter().filter(|p| p.has_photo(photo)).collect())
    }
}

/// 找到的项目：一个都没有 → `unknownDocument`；多于一个（编号碰撞，几乎不会发生）→ `invalidValue`，不猜。
fn pick_one<T>(mut found: Vec<T>) -> Result<T, CommandError> {
    match found.len() {
        0 => Err(CommandError::new(
            ErrorCode::UnknownDocument,
            "打开的项目里没有这张照片（项目没有打开，或照片编号不对）",
        )
        .with_field("doc.photoId")),
        1 => Ok(found.remove(0)),
        n => Err(CommandError::new(
            ErrorCode::InvalidValue,
            format!("有 {n} 个打开的项目里都有这个照片编号，无法确定是哪一张"),
        )
        .with_field("doc.photoId")
        .with_arg("projects", n)),
    }
}

/// 项目层的错误换成通用接口的错误。`args.projectError` 是项目层原来的错误码，界面要细分时用。
fn doc_error(e: ProjectError) -> CommandError {
    let (code, field) = match e.code {
        ProjectErrorCode::UnknownPhoto => (ErrorCode::UnknownDocument, "doc.photoId"),
        ProjectErrorCode::UnknownVariant => (ErrorCode::UnknownDocument, "doc.variantId"),
        ProjectErrorCode::ReadOnly => (ErrorCode::ReadOnly, "doc"),
        ProjectErrorCode::EditsUnreadable => (ErrorCode::InvalidDocument, "doc"),
        ProjectErrorCode::InvalidValue | ProjectErrorCode::LastVariant => (ErrorCode::InvalidValue, "doc"),
        // 读编辑文件出错（项目包所在的盘掉线、超时等）：通用接口没有文件错误码，按"拿不到这份文档"给，细节在 args.io
        ProjectErrorCode::Io => (ErrorCode::UnknownDocument, "doc"),
    };
    let project_error = serde_json::to_value(e.code).unwrap_or_default();
    let mut out = CommandError::new(code, e.message).with_field(field).with_arg("projectError", project_error);
    if let Some(io) = e.io
        && let Ok(v) = serde_json::to_value(io)
    {
        out = out.with_arg("io", v);
    }
    out
}

impl DocumentStore for Hub {
    /// 只读的项目（被另一个实例占用、编辑文件只读）：看照样给引擎，改返回 `readOnly`。
    /// `changed` 只在"改"成功之后才会被调用，所以只读项目的引擎不会触发写盘（被占用的项目本来也不写）。
    fn engine(&self, doc: &DocRef, purpose: Purpose) -> Result<Arc<Mutex<Engine>>, CommandError> {
        let project = self.project_of_photo(&doc.photo_id)?;
        let engine = project.engine(&doc.photo_id, &doc.variant_id, purpose == Purpose::Edit).map_err(doc_error)?;
        lock(&self.doc_owner).insert(doc.photo_id.clone(), project);
        Ok(engine)
    }

    /// 只做记号，写盘由 `shimmer-io` 的自动保存线程在约 1 秒后做；这里不拿项目状态的锁。
    fn changed(&self, doc: &DocRef, _engine: &Engine) {
        let owner = lock(&self.doc_owner).get(&doc.photo_id).cloned();
        match owner.filter(|p| !p.is_closed()) {
            Some(p) => p.mark_edited(&doc.photo_id),
            // 项目在命令执行期间被关掉了：关闭时已经写完，这次改动不会再保存
            None => log::warn!("文档改了，但所在的项目已经关闭，这次改动没有保存"),
        }
    }
}

// ---------------------------------------------------------------- 接到应用上

/// 界面用的状态（tauri 管理），里面是和 `edit_command` 共用的 [`Hub`]。
pub struct Projects(Arc<Hub>);

impl Deref for Projects {
    type Target = Hub;
    fn deref(&self) -> &Hub {
        &self.0
    }
}

/// 项目的存放位置：默认是"文档/浮光/项目"（macOS 上显示为"文稿/浮光/项目"）；
/// 命令行指定了 `--data-dir` 时（测试、排查）放进那个目录，不碰用户的文档目录。
pub fn projects_dir<R: Runtime>(app: &AppHandle<R>, data: &DataDirs, explicit_data_dir: bool) -> PathBuf {
    if explicit_data_dir {
        return data.root.join("projects");
    }
    match app.path().document_dir() {
        Ok(d) => d.join("浮光").join("项目"),
        Err(e) => {
            log::warn!("找不到文档目录（{e}），项目放在程序数据目录");
            data.root.join("projects")
        }
    }
}

/// 在应用启动时调用：建立文件访问层（装上平台的错误码表）、项目库和缩略图缓存，
/// 并把按照片和修法找文档的实现装到 `edit_command` 上。
pub fn manage<R: Runtime>(app: &App<R>, data: &DataDirs, explicit_data_dir: bool) -> anyhow::Result<()> {
    let fs = Fs::new(FsConfig {
        os_error_classifier: Some(shimmer_platform::fs_errors::classify_os_error),
        ..FsConfig::default()
    });
    let projects_dir = projects_dir(app.handle(), data, explicit_data_dir);
    // 日志不记完整路径（里面常有用户名），只记不可逆的短标识
    log::info!("项目放在 {}", shimmer_io::PathTag::of(&projects_dir));
    let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(data.root.join("cache")))?;
    // 解码器由内核（N06）提供；接上之前取缩略图返回"解码器还没有接上"
    let lib = Library::new(fs, LibraryConfig::new(projects_dir, crate::VERSION)).with_thumbnails(cache, None);
    let hub = Arc::new(Hub::new(lib));
    app.state::<EditSession>().set_store(hub.clone());
    app.manage(Projects(hub));
    log::info!("项目库已建立，edit_command 已接上项目里的文档");
    Ok(())
}

/// 窗口关闭时写完所有项目的改动、释放项目锁。写不进去时第一次先不关窗口，见 [`Hub::close_window`]。
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    let Some(p) = window.try_state::<Projects>() else { return };
    match event {
        WindowEvent::CloseRequested { api, .. } if !p.close_window() => api.prevent_close(),
        WindowEvent::Destroyed => p.close_all(),
        _ => {}
    }
}

// ---------------------------------------------------------------- 选择与打开

/// 选一个文件夹。取消时返回 null。
#[tauri::command(async)]
pub fn project_pick_folder(app: AppHandle, projects: State<'_, Projects>) -> Option<String> {
    let p = app.dialog().file().set_title("选择照片文件夹").blocking_pick_folder()?;
    let p = p.into_path().ok()?;
    Some(projects.issue_token(p))
}

/// 选几张照片。取消时返回空列表。
#[tauri::command(async)]
pub fn project_pick_photos(app: AppHandle, projects: State<'_, Projects>) -> Vec<String> {
    let exts: Vec<&str> = RAW_EXTENSIONS.iter().chain(RASTER_EXTENSIONS).copied().collect();
    let files = app.dialog().file().set_title("选择照片").add_filter("照片", &exts).blocking_pick_files();
    files.unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).map(|p| projects.issue_token(p)).collect()
}

/// 打开文件夹（第一次时建立项目）。也接受项目包（`.shimmer`）。
#[tauri::command(async)]
pub fn project_open_folder(projects: State<'_, Projects>, token: String) -> R<ProjectSummary> {
    projects.open_folder(&token)
}

/// 打开单张或几张照片：进"散图"项目。
#[tauri::command(async)]
pub fn project_open_photos(projects: State<'_, Projects>, tokens: Vec<String>) -> R<ProjectSummary> {
    projects.open_photos(&tokens)
}

/// 打开项目包。
#[tauri::command(async)]
pub fn project_open_project(projects: State<'_, Projects>, token: String) -> R<ProjectSummary> {
    projects.open_project(&token)
}

/// 关闭项目：写完改动、释放项目锁。有内容写不进去时返回 `notSaved`（带 `unsaved`），项目还开着，可以再试；
/// 用户决定放弃这些改动时带上 `discard: true` 再调一次。
#[tauri::command(async)]
pub fn project_close(projects: State<'_, Projects>, project_id: String, discard: Option<bool>) -> R<()> {
    Ok(projects.close(&project_id, discard.unwrap_or(false))?)
}

/// 订阅所有打开的项目的事件（照片状态、保存失败）。后订阅的替换先订阅的。
#[tauri::command]
pub fn project_subscribe(projects: State<'_, Projects>, events: Channel<ProjectEvent>) {
    projects.subscribe(Arc::new(move |e| {
        let _ = events.send(e);
    }));
}

// ---------------------------------------------------------------- 照片

#[tauri::command(async)]
pub fn project_describe(projects: State<'_, Projects>, project_id: String, ids: Vec<String>) -> R<Vec<PhotoView>> {
    Ok(projects.project(&project_id)?.describe(&ids))
}

/// 扫描项目的照片来源。事件见 `shimmer_io::ProjectScanEvent`；其中的子文件夹带令牌（`token`），可以直接打开。
/// 返回扫描编号，用 [`project_scan_control`] 暂停、继续、取消。
#[tauri::command(async)]
pub fn project_scan(projects: State<'_, Projects>, project_id: String, events: Channel<Value>) -> R<String> {
    projects.scan(&project_id, move |v| {
        let _ = events.send(v);
    })
}

/// `action`：`pause` / `resume` / `cancel`。
#[tauri::command]
pub fn project_scan_control(projects: State<'_, Projects>, scan_id: String, action: String) -> R<()> {
    projects.scan_control(&scan_id, &action)
}

#[tauri::command(async)]
pub fn project_set_rating(projects: State<'_, Projects>, project_id: String, photo_id: String, rating: u8) -> R<()> {
    Ok(projects.project(&project_id)?.set_rating(&photo_id, rating)?)
}

#[tauri::command(async)]
pub fn project_set_flag(
    projects: State<'_, Projects>,
    project_id: String,
    photo_id: String,
    flag: shimmer_contract::project::PhotoFlag,
) -> R<()> {
    Ok(projects.project(&project_id)?.set_flag(&photo_id, flag)?)
}

/// 同一路径上的文件换了内容、用户确认还是这张：保留编辑。
#[tauri::command(async)]
pub fn project_accept_replacement(projects: State<'_, Projects>, project_id: String, photo_id: String) -> R<()> {
    Ok(projects.project(&project_id)?.accept_replacement(&photo_id)?)
}

/// 照片被移走或改名后，用户选了新的位置（令牌来自 [`project_pick_photos`]）。返回 `same` / `likely` / `different`。
#[tauri::command(async)]
pub fn project_relink(
    projects: State<'_, Projects>,
    project_id: String,
    photo_id: String,
    token: String,
) -> R<shimmer_io::Identity> {
    let src = projects.token_path(&token)?;
    Ok(projects.project(&project_id)?.relink(&photo_id, &src)?)
}

/// 缩略图：编码好的图片（JPEG/PNG/WebP）原样按二进制返回。`variant_id` 现在不起作用（按修法渲染等内核 N06）。
#[tauri::command(async)]
pub fn project_thumbnail(
    projects: State<'_, Projects>,
    project_id: String,
    photo_id: String,
    variant_id: Option<String>,
    long_edge: u32,
) -> R<Response> {
    let t = projects.project(&project_id)?.thumbnail(&photo_id, variant_id.as_deref(), long_edge)?;
    Ok(Response::new(t.data))
}

// ---------------------------------------------------------------- 修法（编辑本身走 edit_command）

#[tauri::command(async)]
pub fn project_variants(projects: State<'_, Projects>, project_id: String, photo_id: String) -> R<PhotoVariants> {
    Ok(projects.project(&project_id)?.variants(&photo_id)?)
}

/// 新建修法：`from` 给出时复制那种修法，否则空白。新修法成为当前修法。
#[tauri::command(async)]
pub fn project_create_variant(
    projects: State<'_, Projects>,
    project_id: String,
    photo_id: String,
    from: Option<String>,
    name: Option<String>,
) -> R<VariantView> {
    Ok(projects.project(&project_id)?.create_variant(&photo_id, from.as_deref(), name)?)
}

#[tauri::command(async)]
pub fn project_delete_variant(
    projects: State<'_, Projects>,
    project_id: String,
    photo_id: String,
    variant_id: String,
) -> R<()> {
    Ok(projects.project(&project_id)?.delete_variant(&photo_id, &variant_id)?)
}

#[tauri::command(async)]
pub fn project_set_active_variant(
    projects: State<'_, Projects>,
    project_id: String,
    photo_id: String,
    variant_id: String,
) -> R<()> {
    Ok(projects.project(&project_id)?.set_active_variant(&photo_id, &variant_id)?)
}

#[tauri::command(async)]
pub fn project_rename_variant(
    projects: State<'_, Projects>,
    project_id: String,
    photo_id: String,
    variant_id: String,
    name: String,
) -> R<()> {
    Ok(projects.project(&project_id)?.rename_variant(&photo_id, &variant_id, &name)?)
}

#[cfg(test)]
mod tests {
    //! V13：路径令牌、按照片和修法找文档、改动后自动保存、项目没打开 / 照片不存在时的结构化错误、只读项目拒绝修改。
    //! 只用程序生成的假照片，放在测试自己的临时目录里（`SHIMMER_TEST_TMP` 指定时放在那里，否则系统临时目录）。
    use super::*;
    use serde_json::json;
    use shimmer_io::backend::fault::{BackendOp, Fault, FaultBackend, Rule};
    use std::{
        path::Path,
        time::{Duration, Instant},
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let p = base.join(format!("{name}-{}", shimmer_io::random_id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 两张假照片（内容是确定的伪随机字节，扩展名是 .jpg）。
    fn fake_photos(dir: &Path) -> Vec<PathBuf> {
        let photos = dir.join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        (1..=2u64)
            .map(|seed| {
                let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
                let data: Vec<u8> = (0..50_000)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        x as u8
                    })
                    .collect();
                let p = photos.join(format!("IMG_000{seed}.jpg"));
                std::fs::write(&p, data).unwrap();
                p
            })
            .collect()
    }

    fn hub(projects: &Path) -> Arc<Hub> {
        let mut cfg = LibraryConfig::new(projects, "test");
        cfg.autosave_delay = Duration::from_millis(200);
        Arc::new(Hub::new(Library::new(Fs::new(FsConfig::default()), cfg)))
    }

    fn session(hub: &Arc<Hub>) -> EditSession {
        let s = EditSession::new();
        s.set_store(hub.clone());
        s
    }

    fn call(s: &EditSession, doc: &DocRef, cmd: &Value) -> Value {
        serde_json::from_str(&s.handle_json(Some(doc), &cmd.to_string())).unwrap()
    }

    fn tone(v: f64) -> Value {
        json!({"cmd": "setOperation", "layerId": "base", "type": "adjust.tone", "params": {"exposure": v}})
    }

    fn exposure(s: &EditSession, doc: &DocRef) -> Option<f64> {
        let r = call(s, doc, &json!({"cmd": "getDocument"}));
        let ops = r["result"]["document"]["layers"][0]["content"]["operations"].as_array()?.clone();
        ops.iter().find(|o| o["type"] == "adjust.tone")?["params"]["exposure"].as_f64()
    }

    fn doc(photo: &str, variant: &str) -> DocRef {
        DocRef { photo_id: photo.to_owned(), variant_id: variant.to_owned() }
    }

    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                // 锁文件被持有者独占锁住、心跳文件由持有者定时改写（与 shimmer-io 的 tests/project.rs 相同）
                if name.starts_with(shimmer_io::lock::LOCK_FILE) {
                    continue;
                }
                if p.is_dir() {
                    stack.push(p.clone());
                    out.push((p, Vec::new()));
                } else {
                    out.push((p.clone(), std::fs::read(&p).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn 令牌_发放_复用_未知_超上限清理() {
        let mut t = Tokens::new(4);
        let a = t.issue(PathBuf::from("X:/照片/a"));
        assert_eq!(t.issue(PathBuf::from("X:/照片/a")), a, "同一路径同一个令牌");
        let b = t.issue(PathBuf::from("X:/照片/b"));
        assert_ne!(a, b);
        assert_eq!(t.path(&a).unwrap().as_path(), Path::new("X:/照片/a"));
        let e = t.path("不存在的令牌").unwrap_err();
        assert_eq!(e.code(), "unknownToken");
        assert!(!a.contains("照片") && !a.contains('/'), "令牌里不带路径");

        let c = t.issue(PathBuf::from("X:/照片/c"));
        let d = t.issue(PathBuf::from("X:/照片/d"));
        // 第 5 个：清掉最早的一半（a、b）
        let e5 = t.issue(PathBuf::from("X:/照片/e"));
        assert_eq!(t.path(&a).unwrap_err().code(), "unknownToken");
        assert_eq!(t.path(&b).unwrap_err().code(), "unknownToken");
        for (tok, p) in [(&c, "X:/照片/c"), (&d, "X:/照片/d"), (&e5, "X:/照片/e")] {
            assert_eq!(t.path(tok).unwrap().as_path(), Path::new(p));
        }
        assert_eq!(t.by_token.len(), 3);
        assert_eq!(t.by_path.len(), 3);
        // 清掉的路径再选一次得到新令牌
        let a2 = t.issue(PathBuf::from("X:/照片/a"));
        assert_ne!(a2, a);
        assert_eq!(t.path(&a2).unwrap().as_path(), Path::new("X:/照片/a"));

        // 经 Hub：打开时用了不认识的令牌
        let dir = TempDir::new("cmd-token");
        let h = hub(&dir.0.join("projects"));
        assert_eq!(h.open_folder("没有发过").unwrap_err().code(), "unknownToken");
        assert_eq!(h.open_photos(&["没有发过".to_owned()]).unwrap_err().code(), "unknownToken");
    }

    #[test]
    fn 项目没打开或照片不存在_结构化错误() {
        let dir = TempDir::new("cmd-none");
        let h = hub(&dir.0.join("projects"));
        let s = session(&h);
        let r = call(&s, &doc("0123456789abcdef", "v1"), &tone(1.0));
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "unknownDocument");
        assert_eq!(r["error"]["field"], "doc.photoId");
        assert_eq!(h.project("没有").unwrap_err().code(), "unknownProject");
        assert_eq!(h.scan_control("没有", "pause").unwrap_err().code(), "unknownScan");

        // 打开了项目，但照片编号不对 / 修法不存在
        let files = fake_photos(&dir.0);
        let tokens: Vec<String> = files.iter().map(|p| h.issue_token(p.clone())).collect();
        let sum = h.open_photos(&tokens).unwrap();
        let photo = sum.photo_ids[0].clone();
        let r = call(&s, &doc("ffffffffffffffff", "v1"), &tone(1.0));
        assert_eq!(
            (r["error"]["code"].clone(), r["error"]["field"].clone()),
            (json!("unknownDocument"), json!("doc.photoId"))
        );
        let r = call(&s, &doc(&photo, "v9"), &tone(1.0));
        assert_eq!(
            (r["error"]["code"].clone(), r["error"]["field"].clone()),
            (json!("unknownDocument"), json!("doc.variantId"))
        );
        assert_eq!(r["error"]["args"]["projectError"], "unknownVariant");

        // 关闭项目之后同一份文档也找不到
        assert_eq!(call(&s, &doc(&photo, "v1"), &tone(1.0))["ok"], true);
        h.close(&sum.id, false).unwrap();
        let r = call(&s, &doc(&photo, "v1"), &tone(2.0));
        assert_eq!(r["error"]["code"], "unknownDocument");
        assert!(lock(&h.doc_owner).is_empty(), "关闭项目时清掉文档的归属");
    }

    /// 关闭要先写完再把项目移出表：写的这段时间里来的修改得到"只读"（正在关闭）而不是"找不到这份文档"，
    /// 同一个项目的另一次关闭、窗口关闭时的 `close_all` 都等它写完再返回。
    #[test]
    fn 关闭时先写完再移除_后来的关闭等它写完() {
        for all in [false, true] {
            let dir = TempDir::new("cmd-close");
            let files = fake_photos(&dir.0);
            let fb = Arc::new(FaultBackend::default());
            let slow = Fault::Delay(Duration::from_millis(1500));
            fb.add_rule(Rule::new(slow).ops(&[BackendOp::WriteNew]).path("edit.json"));
            // 自动保存的间隔很长：只有关闭会写
            let mut cfg = LibraryConfig::new(dir.0.join("projects"), "test");
            cfg.autosave_delay = Duration::from_secs(600);
            let h = Arc::new(Hub::new(Library::new(Fs::with_backend(fb.clone(), FsConfig::default()), cfg)));
            let s = session(&h);
            let tokens: Vec<String> = files.iter().map(|p| h.issue_token(p.clone())).collect();
            let sum = h.open_photos(&tokens).unwrap();
            let a = sum.photo_ids[0].clone();
            let edit_file = h.project(&sum.id).unwrap().package().join("photos").join(&a).join("edit.json");
            assert_eq!(call(&s, &doc(&a, "v1"), &tone(1.0))["ok"], true);

            let first = {
                let (h, id) = (h.clone(), sum.id.clone());
                std::thread::spawn(move || h.close(&id, false).unwrap())
            };
            let t0 = Instant::now();
            while !fb
                .accesses()
                .iter()
                .any(|x| x.op == BackendOp::WriteNew && x.path.starts_with(edit_file.parent().unwrap()))
            {
                assert!(t0.elapsed() < Duration::from_secs(30), "没有开始写");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(!edit_file.exists());
            let r = call(&s, &doc(&a, "v1"), &tone(2.0));
            assert_eq!(r["error"]["code"], "readOnly", "{r}");
            if all {
                h.close_all()
            } else {
                h.close(&sum.id, false).unwrap()
            }
            assert!(edit_file.is_file(), "返回时改动应当已经写完");
            assert!(lock(&h.open).is_empty() && lock(&h.doc_owner).is_empty());
            first.join().unwrap();

            // 写进去的是关闭之前的那次
            let h2 = hub(&dir.0.join("projects"));
            let tokens: Vec<String> = files.iter().map(|p| h2.issue_token(p.clone())).collect();
            assert!(h2.open_photos(&tokens).unwrap().read_only.is_none());
            assert_eq!(exposure(&session(&h2), &doc(&a, "v1")), Some(1.0));
            h2.close_all();
        }
    }

    /// 打开两张散图、改了第一张，写编辑文件一直报磁盘满。
    fn unsavable(dir: &Path) -> (Arc<FaultBackend>, Arc<Hub>, EditSession, String, String) {
        let files = fake_photos(dir);
        let fb = Arc::new(FaultBackend::default());
        let mut cfg = LibraryConfig::new(dir.join("projects"), "test");
        cfg.autosave_delay = Duration::from_secs(600);
        let h = Arc::new(Hub::new(Library::new(Fs::with_backend(fb.clone(), FsConfig::default()), cfg)));
        let s = session(&h);
        let tokens: Vec<String> = files.iter().map(|p| h.issue_token(p.clone())).collect();
        let sum = h.open_photos(&tokens).unwrap();
        let a = sum.photo_ids[0].clone();
        fb.add_rule(Rule::new(Fault::Fail(std::io::ErrorKind::StorageFull)).path("edit.json"));
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(1.0))["ok"], true);
        (fb, h, s, sum.id, a)
    }

    /// 重新打开，看磁盘上存的是多少。
    fn stored(dir: &Path, photo: &str) -> Option<f64> {
        let h = hub(&dir.join("projects"));
        let token = h.issue_token(dir.join("photos").join("IMG_0001.jpg"));
        assert!(h.open_photos(&[token]).unwrap().read_only.is_none());
        let v = exposure(&session(&h), &doc(photo, "v1"));
        h.close_all();
        v
    }

    #[test]
    fn 关闭项目写不进去_返回没写成的内容_项目还开着() {
        let dir = TempDir::new("cmd-close-fail");
        let (fb, h, s, id, a) = unsavable(&dir.0);
        let e = CmdError::from(h.close(&id, false).unwrap_err());
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(e.code(), "notSaved");
        assert_eq!((&v["unsaved"]["projectId"], &v["unsaved"]["unsavedPhotos"]), (&json!(id), &json!([a])));
        assert_eq!(
            (&v["unsaved"]["unsavedProject"], &v["unsaved"]["error"]["kind"]),
            (&json!(false), &json!("diskFull"))
        );
        // 还在表里、还能改
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(1.5))["ok"], true);
        assert_eq!(exposure(&s, &doc(&a, "v1")), Some(1.5));
        // 盘好了再关一次就写成
        fb.clear_rules();
        h.close(&id, false).unwrap();
        assert_eq!(h.project(&id).unwrap_err().code(), "unknownProject");
        h.close(&id, false).unwrap();
        assert_eq!(stored(&dir.0, &a), Some(1.5));

        // 用户决定放弃：关掉，磁盘上没有这次的改动
        let dir = TempDir::new("cmd-discard");
        let (_fb, h, _s, id, a) = unsavable(&dir.0);
        h.close(&id, true).unwrap();
        assert!(lock(&h.open).is_empty() && lock(&h.doc_owner).is_empty());
        assert_eq!(stored(&dir.0, &a), None);
    }

    #[test]
    fn 关窗口时写不进去_第一次拦下_写成过重新算_第二次放行() {
        let dir = TempDir::new("cmd-window");
        let (fb, h, s, id, a) = unsavable(&dir.0);
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        h.subscribe(Arc::new(move |e| lock(&sink).push(e)));
        assert!(!h.close_window(), "内容只在内存里，先不能关");
        assert!(lock(&events).iter().any(|e| matches!(e, ProjectEvent::SaveFailed { .. })), "界面收到保存失败");
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(2.0))["ok"], true, "窗口还在，照常能改");

        // 写成过一次，之后又写不进去：重新拦一次
        fb.clear_rules();
        h.project(&id).unwrap().flush().unwrap();
        fb.add_rule(Rule::new(Fault::Fail(std::io::ErrorKind::StorageFull)).path("edit.json"));
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(3.0))["ok"], true);
        assert!(!h.close_window());
        assert!(h.close_window(), "第二次不再拦，免得窗口关不掉");
        assert!(lock(&h.open).is_empty());
        assert_eq!(stored(&dir.0, &a), Some(2.0));

        // 写得进去时一次就关，内容都在
        let dir = TempDir::new("cmd-window-ok");
        let (fb, h, _s, _id, a) = unsavable(&dir.0);
        fb.clear_rules();
        assert!(h.close_window());
        assert_eq!(stored(&dir.0, &a), Some(1.0));
    }

    #[test]
    fn 编号碰撞时不猜() {
        assert_eq!(pick_one(vec![7]).unwrap(), 7);
        let e = pick_one::<u8>(vec![]).unwrap_err();
        assert_eq!((e.code, e.field.as_deref()), (ErrorCode::UnknownDocument, Some("doc.photoId")));
        let e = pick_one(vec![1, 2]).unwrap_err();
        assert_eq!((e.code, e.field.as_deref()), (ErrorCode::InvalidValue, Some("doc.photoId")));
    }

    #[test]
    fn 按照片和修法找文档_改动自动保存_重开能读到() {
        let dir = TempDir::new("cmd-save");
        let projects = dir.0.join("projects");
        let files = fake_photos(&dir.0);
        let photos_before = snapshot(&dir.0.join("photos"));
        let h = hub(&projects);
        let s = session(&h);
        let tokens: Vec<String> = files.iter().map(|p| h.issue_token(p.clone())).collect();
        let sum = h.open_photos(&tokens).unwrap();
        assert_eq!(sum.photo_ids.len(), 2);
        let (a, b) = (sum.photo_ids[0].clone(), sum.photo_ids[1].clone());
        let p = h.project(&sum.id).unwrap();

        // 第二种修法：通用接口按 {照片, 修法} 找到各自的文档
        let v2 = p.create_variant(&a, None, None).unwrap().id;
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(1.25))["ok"], true);
        assert_eq!(call(&s, &doc(&a, &v2), &tone(-0.5))["ok"], true);
        // 连续拖动（与自动保存线程并发），最后停在 0.75
        for i in 0..30 {
            assert_eq!(call(&s, &doc(&b, "v1"), &tone(f64::from(i) / 40.0))["ok"], true);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(call(&s, &doc(&b, "v1"), &tone(0.75))["ok"], true);
        assert_eq!(exposure(&s, &doc(&a, "v1")), Some(1.25));
        assert_eq!(exposure(&s, &doc(&a, &v2)), Some(-0.5));
        // 与项目层看到的是同一个引擎
        assert_eq!(p.document(&a, Some(&v2)).unwrap(), {
            let r = call(&s, &doc(&a, &v2), &json!({"cmd": "getDocument"}));
            serde_json::from_value(r["result"]["document"].clone()).unwrap()
        });

        // 不关项目，自动保存在后台写盘（has_unsaved 在写盘开始时就变成 false，所以等文件本身）
        let edit_file = |id: &str| p.package().join("photos").join(id).join("edit.json");
        let deadline = Instant::now() + Duration::from_secs(10);
        while p.has_unsaved() || !(edit_file(&a).is_file() && edit_file(&b).is_file()) {
            assert!(Instant::now() < deadline, "10 秒内没有自动保存，改过的两张照片都应写了编辑文件");
            std::thread::sleep(Duration::from_millis(50));
        }

        // 关闭（写完、释放锁），另一个库重新打开，读到改动
        drop(p);
        h.close_all();
        assert!(lock(&h.open).is_empty());
        let h2 = hub(&projects);
        let s2 = session(&h2);
        let tokens2: Vec<String> = files.iter().map(|p| h2.issue_token(p.clone())).collect();
        let sum2 = h2.open_photos(&tokens2).unwrap();
        assert_eq!(sum2.id, sum.id, "同一个散图项目");
        assert!(sum2.read_only.is_none(), "前一个已经释放了锁");
        assert_eq!(exposure(&s2, &doc(&a, "v1")), Some(1.25));
        assert_eq!(exposure(&s2, &doc(&a, &v2)), Some(-0.5));
        assert_eq!(exposure(&s2, &doc(&b, "v1")), Some(0.75));
        h2.close_all();
        assert_eq!(snapshot(&dir.0.join("photos")), photos_before, "原图一个字节都没变、一个文件都没多");
    }

    #[test]
    fn 只读项目能看不能改_什么都不写() {
        let dir = TempDir::new("cmd-ro");
        let projects = dir.0.join("projects");
        let files = fake_photos(&dir.0);
        let h1 = hub(&projects);
        let s1 = session(&h1);
        let t1: Vec<String> = files.iter().map(|p| h1.issue_token(p.clone())).collect();
        let sum1 = h1.open_photos(&t1).unwrap();
        let a = sum1.photo_ids[0].clone();
        assert_eq!(call(&s1, &doc(&a, "v1"), &tone(1.0))["ok"], true);
        let p1 = h1.project(&sum1.id).unwrap();
        p1.flush().unwrap();
        let pkg_before = snapshot(p1.package());

        // 另一个实例（另一个库）打开同一个项目：被占用，只读
        let h2 = hub(&projects);
        let s2 = session(&h2);
        let t2: Vec<String> = files.iter().map(|p| h2.issue_token(p.clone())).collect();
        let sum2 = h2.open_photos(&t2).unwrap();
        assert_eq!(sum2.id, sum1.id);
        assert!(sum2.read_only.is_some(), "应当只读");
        // 看：拿得到，内容是第一个实例保存下来的
        assert_eq!(exposure(&s2, &doc(&a, "v1")), Some(1.0));
        for view in [json!({"cmd": "getHistory"}), json!({"cmd": "listOperations"})] {
            assert_eq!(call(&s2, &doc(&a, "v1"), &view)["ok"], true, "{view}");
        }
        // 改：修改、合成一步、撤销、重做都被拒绝
        let batch = json!({"cmd": "batch", "commands": [tone(2.0)]});
        for cmd in [tone(2.0), batch, json!({"cmd": "undo"}), json!({"cmd": "redo"})] {
            let r = call(&s2, &doc(&a, "v1"), &cmd);
            assert_eq!(r["ok"], false, "{cmd}");
            assert_eq!(r["error"]["code"], "readOnly", "{cmd}");
            assert_eq!(r["error"]["args"]["projectError"], "readOnly");
        }
        assert_eq!(exposure(&s2, &doc(&a, "v1")), Some(1.0), "被拒绝的修改没有进内存");
        let p2 = h2.project(&sum2.id).unwrap();
        assert!(!p2.has_unsaved(), "只读实例没有待保存的改动");
        drop(p2);
        h2.close_all();
        assert_eq!(snapshot(p1.package()), pkg_before, "只读实例不写任何文件");
        // 第一个实例照常
        assert_eq!(call(&s1, &doc(&a, "v1"), &tone(0.5))["ok"], true);
        drop(p1);
        h1.close_all();
    }
}
