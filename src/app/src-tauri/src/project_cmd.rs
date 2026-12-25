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
use crate::{
    edit::{DocRef, DocumentStore, EditSession, Purpose},
    io_cmd::{Relinking, Watch},
    local::{self, Known, LocalStore, ProjectKind},
    photo::Opener,
    thumbs::ThumbDecoder,
    view_cmd::Views,
};
use serde::Serialize;
use serde_json::Value;
use shimmer_contract::{
    CommandError, EditDocument, Engine, ErrorCode,
    project::{PhotoEntry, PhotoSourceKind, ProjectFile, layout, load_photo_edits, load_project},
};
use shimmer_core::AdapterChoice;
use shimmer_decode::DecodeCache;
use shimmer_io::{
    CancelToken, CloseError, ErrorKind, Fs, FsConfig, IoError, Library, LibraryConfig, LocationKind, Opts, Originals,
    PhotoView, Project, ProjectEvent, ProjectScanEvent, ProjectSummary, RelinkPlan, RelinkReport, ScanControl,
    ScanOptions, SourcePath, ThumbCache, Thumbnail, ThumbnailDecoder, WritableRoot,
    fingerprint::is_pending,
    originals,
    project::{OpenError, PhotoTarget, PhotoVariants, ProjectError, ProjectErrorCode, VariantView},
    scan::{RASTER_EXTENSIONS, RAW_EXTENSIONS},
};
use shimmer_platform::paths::DataDirs;
use std::{
    collections::{HashMap, HashSet},
    ops::Deref,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{
    App, AppHandle, Manager, Runtime, State, WebviewWindow,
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
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Self {
        Self(serde_json::json!({ "code": code, "message": message.into() }))
    }

    /// 再带一项细节（例如打不开照片的原因代码）
    pub(crate) fn with(code: &str, message: impl Into<String>, key: &str, value: impl Into<Value>) -> Self {
        let mut e = Self::new(code, message);
        e.0[key] = value.into();
        e
    }
}

impl From<CommandError> for CmdError {
    fn from(e: CommandError) -> Self {
        Self(serde_json::to_value(e).unwrap_or_default())
    }
}

impl From<IoError> for CmdError {
    fn from(e: IoError) -> Self {
        Self::with("io", e.kind().label(), "io", serde_json::json!({ "kind": e.kind() }))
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

pub(crate) type R<T> = Result<T, CmdError>;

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

/// 送给界面的项目事件。
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum HubEvent {
    Project(ProjectEvent),
    /// 程序自己重新读文件夹时（位置恢复后）列到的：`{type: "listed", projectId, photos, folders, others}`。
    /// `photos` 只有项目里原来没有的，`folders`、`others` 是全部（界面按编号去重）
    Listed(Value),
}

type EventSink = Arc<dyn Fn(HubEvent) + Send + Sync>;

/// 扫描事件转成给界面的 JSON：子文件夹带上令牌，不带路径。
fn scan_json(e: &ProjectScanEvent, tokens: &Mutex<Tokens>) -> Value {
    let mut v = serde_json::to_value(e).unwrap_or_default();
    if let ProjectScanEvent::Batch { folders, .. } = e
        && let Some(arr) = v.get_mut("folders").and_then(Value::as_array_mut)
    {
        let mut t = lock(tokens);
        for (item, f) in arr.iter_mut().zip(folders) {
            item["token"] = Value::String(t.issue(f.path.as_path().to_path_buf()));
        }
    }
    v
}

/// 打开的项目、令牌和扫描。不依赖 tauri，命令和测试共用。
pub struct Hub {
    /// 项目库。用户改了项目存放位置时换一个新的；已经打开的项目不受影响
    lib: RwLock<Library>,
    /// 缩略图缓存和解码器（换项目库时要再接一次；没打开的项目的封面也用）
    thumbs: Option<(ThumbCache, Arc<dyn ThumbnailDecoder>)>,
    /// 本机记住的项目（测试里可以没有）
    local: Option<Arc<LocalStore>>,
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
            lib: RwLock::new(lib),
            thumbs: None,
            local: None,
            tokens: Arc::new(Mutex::new(Tokens::new(limit))),
            open: Mutex::default(),
            scans: Mutex::default(),
            events: Arc::default(),
            doc_owner: Mutex::default(),
            exit_refused: Arc::default(),
        }
    }

    /// 接上缩略图和本机记录（UI-20261216-02）
    pub fn with_local(mut self, local: Arc<LocalStore>, cache: ThumbCache, decoder: Arc<dyn ThumbnailDecoder>) -> Self {
        self.local = Some(local);
        self.thumbs = Some((cache, decoder));
        let lib = self.attach_thumbs(self.lib());
        self.lib = RwLock::new(lib);
        self
    }

    fn attach_thumbs(&self, lib: Library) -> Library {
        match &self.thumbs {
            Some((cache, decoder)) => lib.with_thumbnails(cache.clone(), Some(decoder.clone())),
            None => lib,
        }
    }

    pub(crate) fn lib(&self) -> Library {
        self.lib.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn issue_token(&self, p: PathBuf) -> String {
        lock(&self.tokens).issue(p)
    }

    pub(crate) fn token_path(&self, token: &str) -> R<SourcePath> {
        lock(&self.tokens).path(token)
    }

    pub(crate) fn project(&self, id: &str) -> R<Project> {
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
                sink(HubEvent::Project(e));
            }
        });
        let s = p.summary();
        self.remember(&p);
        lock(&self.open).insert(s.id.clone(), p);
        s
    }

    /// 记下这个项目在哪里，之后凭编号就能再打开
    fn remember(&self, p: &Project) {
        let Some(local) = &self.local else { return };
        let file = p.project_file();
        let id = file.id.clone();
        local.remember(&id, self.known_from(p.package(), &file));
    }

    fn known_from(&self, package: &Path, file: &ProjectFile) -> Known {
        let source = file.sources.iter().find(|s| s.kind == PhotoSourceKind::Folder).map(|s| PathBuf::from(&s.path));
        Known {
            package: package.to_path_buf(),
            kind: if source.is_some() { ProjectKind::Folder } else { ProjectKind::Loose },
            name: file.name.clone(),
            source,
            photo_count: shimmer_io::project::shown_count(file),
            cover: file.photos.first().map(|p| p.id.clone()),
            last_opened: String::new(),
            extra: Default::default(),
        }
    }

    pub(crate) fn open_folder(&self, token: &str) -> R<ProjectSummary> {
        let src = self.token_path(token)?;
        let lib = self.lib();
        // 改过项目存放位置、或整批重新关联到这个文件夹以后，它的项目不在按文件夹名算出来的位置：
        // 接着用记着的那一个，修改记录才不会"不见"
        let elsewhere = self.local.as_ref().and_then(|local| {
            let package = local.package_of(|p| same_path(p, src.as_path()))?;
            (package != lib.package_for_folder(&src, 0) && local.exists(&package, PROBE)).then_some(package)
        });
        let p = match elsewhere {
            Some(package) => lib.open_project(&package)?,
            None => lib.open_folder(&src)?,
        };
        Ok(self.opened(p))
    }

    /// 看一遍各个项目的照片所在的位置还在不在；从连不上变回来的，在后台重新读一遍它的文件夹：
    /// 照片的状态、配对经项目事件送出，断开期间新增的照片和文件夹经 [`HubEvent::Listed`] 送出。
    pub(crate) fn check_locations(&self) {
        let all: Vec<Project> = lock(&self.open).values().cloned().collect();
        for p in all {
            if p.check_locations() {
                log::info!("照片所在的位置恢复了，重新核对照片");
                let known: HashSet<String> = p.summary().photo_ids.into_iter().collect();
                let (id, events, tokens) = (p.id().to_owned(), self.events.clone(), self.tokens.clone());
                p.scan(ScanOptions::default(), move |mut e| {
                    let ProjectScanEvent::Batch { photos, folders, others, .. } = &mut e else { return };
                    photos.retain(|x| !known.contains(&x.id));
                    if photos.is_empty() && folders.is_empty() && others.is_empty() {
                        return;
                    }
                    let mut v = scan_json(&e, &tokens);
                    v["type"] = "listed".into();
                    v["projectId"] = id.as_str().into();
                    let sink = lock(&events).clone();
                    if let Some(sink) = sink {
                        sink(HubEvent::Listed(v));
                    }
                });
            }
        }
    }

    /// 核对项目的照片能不能整批重新关联到令牌指的文件夹，什么都不改。
    pub(crate) fn plan_relink(
        &self,
        project_id: &str,
        token: &str,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(usize, usize),
    ) -> R<RelinkPlan> {
        let folder = self.token_path(token)?;
        Ok(self.project(project_id)?.plan_relink(&folder, cancel, progress)?)
    }

    /// 用户确认了：照核对好的改，并记下新的位置，以后打开那个文件夹得到的还是这个项目。
    pub(crate) fn apply_relink(&self, project_id: &str, plan: RelinkPlan) -> R<RelinkReport> {
        let p = self.project(project_id)?;
        let report = p.apply_relink(plan)?;
        if report.applied {
            self.remember(&p);
        }
        Ok(report)
    }

    /// 上一层文件夹的令牌（界面的"回到上一层"）。只有上一层以前在浮光里打开过才给：
    /// 用户自己选的最上面那个文件夹没有上一层，不带他去没选过的地方。只查本机记录，不碰磁盘。
    pub(crate) fn parent_folder(&self, project_id: &str) -> Option<String> {
        let file = self.project(project_id).ok()?.project_file();
        let source = file.sources.iter().find(|s| s.kind == PhotoSourceKind::Folder)?;
        let parent = SourcePath::new(&source.path).parent()?;
        self.local.as_ref()?.package_of(|p| same_path(p, parent.as_path()))?;
        Some(self.issue_token(parent.as_path().to_path_buf()))
    }

    pub(crate) fn open_photos(&self, tokens: &[String]) -> R<ProjectSummary> {
        let files = {
            let t = lock(&self.tokens);
            tokens.iter().map(|x| t.path(x)).collect::<R<Vec<_>>>()?
        };
        let p = self.lib().open_photos(&files)?;
        Ok(self.opened(p))
    }

    /// 这几个令牌的照片在项目里的编号，次序不变；不在项目里的（不是照片）为 None。
    pub(crate) fn photo_ids(&self, project_id: &str, tokens: &[String]) -> R<Vec<Option<String>>> {
        let file = self.project(project_id)?.project_file();
        let t = lock(&self.tokens);
        tokens
            .iter()
            .map(|token| {
                let path = t.path(token)?;
                let same = |p: &&PhotoEntry| same_path(Path::new(&p.path), path.as_path());
                Ok(file.photos.iter().find(same).map(|p| p.id.clone()))
            })
            .collect()
    }

    /// 按编号打开以前打开过的项目（首页的"最近"）。
    pub(crate) fn open_known(&self, project_id: &str) -> R<ProjectSummary> {
        // 正在关的不直接用：改不了，关完就没了。往下走，项目库会等它写完再打开
        if let Ok(p) = self.project(project_id)
            && !p.is_closing()
            && !p.is_closed()
        {
            return Ok(self.opened(p));
        }
        let package = self.package_of(project_id).ok_or_else(project_gone)?;
        let p = self.lib().open_project(&package)?;
        if p.id() != project_id {
            // 那个位置上现在是别的项目。只丢自己这一份：它可能正开着（同一个项目在本进程里只有一份），不能替别处关掉
            drop(p);
            return Err(project_gone());
        }
        Ok(self.opened(p))
    }

    /// 项目包在哪里：先看本机记录，再在项目存放位置里找（本机记录丢了也找得回来）
    fn package_of(&self, project_id: &str) -> Option<PathBuf> {
        let local = self.local.as_ref()?;
        if let Some(k) = local.known(project_id) {
            return Some(k.package);
        }
        let lib = self.lib();
        let dir = &lib.config().projects_dir;
        let items = lib.fs().list_dir(&SourcePath::new(dir), Opts::default().timeout(PROBE)).wait().ok()?;
        items
            .into_iter()
            .map(|e| dir.join(e.name))
            .filter(|p| p.extension().is_some_and(|e| e == layout::PACKAGE_EXTENSION))
            .find(|p| self.read_project(p).is_ok_and(|f| f.id == project_id))
    }

    /// 只读地看一眼项目描述：不建锁、不写
    fn read_project(&self, package: &Path) -> R<ProjectFile> {
        let local = self.local.as_ref().ok_or_else(project_gone)?;
        let bytes = local.read_file(package.join(layout::PROJECT_FILE))?;
        let text = String::from_utf8(bytes).map_err(|_| CmdError::new("unreadable", "项目描述损坏"))?;
        Ok(load_project(&text)?.value)
    }

    /// 首页和侧栏显示的项目概要；项目包已经不在的为 None。
    pub(crate) fn cards(&self, ids: &[String]) -> Vec<Option<ProjectCard>> {
        ids.iter().map(|id| self.card(id)).collect()
    }

    fn card(&self, id: &str) -> Option<ProjectCard> {
        let local = self.local.as_ref()?;
        let remembered = local.known(id);
        let (known, reachable) = if let Ok(p) = self.project(id) {
            (self.known_from(p.package(), &p.project_file()), true)
        } else {
            let package = self.package_of(id)?;
            match self.read_project(&package) {
                Ok(f) if f.id == id => (self.known_from(&package, &f), true),
                // 项目包所在的文件夹还在，包不在了：被删掉了
                _ if package.parent().is_some_and(|d| local.exists(d, PROBE)) && !local.exists(&package, PROBE) => {
                    return None;
                }
                // 盘没插、网络断了、文件暂时读不了：照上次看到的显示
                _ => (remembered.clone()?, false),
            }
        };
        let source_ok = known.source.as_deref().is_none_or(|s| local.exists(s, PROBE));
        Some(ProjectCard {
            id: id.to_owned(),
            name: known.name,
            kind: known.kind,
            location_label: known.source.as_deref().map(local::label).unwrap_or_default(),
            storage: known.source.as_deref().map_or(LocationKind::Local, |s| self.lib().fs().location_kind(s)),
            online: reachable && source_ok,
            photo_count: known.photo_count,
            last_opened: remembered.map(|r| r.last_opened).unwrap_or_default(),
            cover_photo_id: known.cover,
        })
    }

    pub(crate) fn photo_target(&self, project_id: &str, photo_id: &str) -> R<PhotoTarget> {
        self.project(project_id)?
            .photo_target(photo_id)
            .ok_or_else(|| CmdError::new("unknownPhoto", "项目里没有这张照片"))
    }

    /// 出缩略图要用的东西：原图、指纹、改过时的编辑文档（没改过为 None）。项目没有打开时直接看项目包。
    pub(crate) fn thumb_target(&self, project_id: &str, photo_id: &str, variant: Option<&str>) -> R<ThumbTarget> {
        let unknown = || CmdError::new("unknownPhoto", "项目里没有这张照片");
        let edited = |d: &EditDocument| *d != EditDocument::new();
        if let Ok(p) = self.project(project_id) {
            let view = p.describe(&[photo_id.to_owned()]).pop().ok_or_else(unknown)?;
            let variant = variant.unwrap_or(&view.active_variant);
            let changed = view.variants.iter().any(|v| v.id == variant && v.edited);
            let document = if changed { p.document(photo_id, Some(variant)).ok().filter(edited) } else { None };
            let target = p.photo_target(photo_id).ok_or_else(unknown)?;
            return Ok(ThumbTarget { target, document, project: Some(p) });
        }
        let package = self.package_of(project_id).ok_or_else(project_gone)?;
        let entry = self.read_project(&package)?.photos.into_iter().find(|e| e.id == photo_id).ok_or_else(unknown)?;
        let local = self.local.as_ref().ok_or_else(project_gone)?;
        // 编辑文件读不了、读不懂时给原图的缩略图
        let edits = local
            .read_file(package.join(layout::PHOTOS_DIR).join(photo_id).join(layout::EDIT_FILE))
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| load_photo_edits(&t).ok());
        let document = edits.and_then(|e| {
            let want = variant.unwrap_or(&e.value.active_variant).to_owned();
            e.value.variants.into_iter().find(|v| v.id == want).map(|v| v.document).filter(edited)
        });
        let target = PhotoTarget { src: SourcePath::new(&entry.path), fingerprint: entry.fingerprint, offline: false };
        Ok(ThumbTarget { target, document, project: None })
    }

    /// 原图的缩略图（没改过的照片）
    pub(crate) fn plain_thumbnail(&self, t: &ThumbTarget, photo_id: &str, edge: u32) -> R<Thumbnail> {
        let (src, mut fp) = (&t.target.src, t.target.fingerprint.clone());
        if let Some(p) = &t.project {
            let late = match p.thumbnail(photo_id, None, edge) {
                Err(e) if e.io.as_ref().is_some_and(|i| i.kind == ErrorKind::Timeout) => e,
                r => return Ok(r?),
            };
            // 访问层的期限是给读写文件定的。大尺寸 RAW 没有能用的内嵌预览时要整张解码，慢机器上会超过它：
            // 照片还够得着就再等久一点（头一次解出来的已经在缓存里时马上就有）
            if !self.local.as_ref().is_some_and(|l| l.exists(src.as_path(), PROBE)) {
                return Err(late.into());
            }
            if let Some(now) = p.photo_target(photo_id) {
                fp = now.fingerprint;
            }
        }
        let (cache, decoder) = self.thumbs.as_ref().ok_or_else(|| CmdError::new("other", "缩略图没有接上"))?;
        if is_pending(&fp) {
            fp = self.lib().fs().quick_fingerprint(src, Opts::default()).wait()?;
        }
        Ok(cache.get_or_make(src, &fp, edge, decoder.clone(), Opts::default().timeout(SLOW_THUMB)).wait()?)
    }

    /// 项目存放在哪里（只用来显示）
    fn projects_label(&self) -> String {
        local::label(&self.lib().config().projects_dir)
    }

    /// 改项目存放位置：以后新建的项目放在这里，已有的留在原处。
    pub(crate) fn move_projects_dir(&self, token: &str) -> R<String> {
        let dir = self.token_path(token)?;
        let old = self.lib();
        if old.fs().is_protected(dir.as_path()) {
            return Err(CmdError::new("invalidInput", "这是照片文件夹，不能用来存放项目"));
        }
        let mut cfg = LibraryConfig::new(dir.as_path(), old.config().app_version.clone());
        cfg.autosave_delay = old.config().autosave_delay;
        cfg.registry = old.config().registry.clone();
        let lib = self.attach_thumbs(Library::new(old.fs().clone(), cfg));
        if let Some(local) = &self.local {
            local.set_projects_dir(dir.as_path())?;
        }
        *self.lib.write().unwrap_or_else(|e| e.into_inner()) = lib;
        log::info!("项目存放位置改为 {}", shimmer_io::PathTag::of(dir.as_path()));
        Ok(self.projects_label())
    }

    fn open_project(&self, token: &str) -> R<ProjectSummary> {
        let src = self.token_path(token)?;
        let p = self.lib().open_project(src.as_path())?;
        Ok(self.opened(p))
    }

    /// 关闭项目：写完改动、释放项目锁。先写完再从表里移除：写的这段时间里来的修改得到 `readOnly`
    /// （项目正在关闭），同一个项目的另一次关闭等它写完再返回。
    ///
    /// 有内容写不进去时返回错误，项目留在表里、还能改，可以再关一次。`discard` 为真（用户决定放弃）时
    /// 再写一次，写不成也关掉。没有打开的项目算已经关好。
    pub(crate) fn close(&self, project_id: &str, discard: bool) -> Result<(), CloseError> {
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

    /// 窗口要关了：先把所有项目写一遍，都写成了就全部关闭。
    ///
    /// 有项目写不进去时返回是哪些内容、为什么，窗口先不能关：内容只在内存里，窗口一关就没了。
    /// `can_prompt`（界面能出提示让用户选再试还是放弃）时每次都拦；不能时用户再关一次就放行
    /// （盘可能一直回不来，不能让窗口关不掉），再写一次就关；中间写成过则重新算。
    ///
    /// 看起来能关了、还没关项目时调一次 `before`（停掉导出，要几秒）；这次关不了就不调。这几秒里界面还能改，
    /// 所以调完再写一遍、逐个关：新的改动写不进去时照样返回错误，窗口不关。
    pub(crate) fn close_window(&self, can_prompt: bool, before: impl FnOnce()) -> Result<(), Vec<CloseError>> {
        let check = can_prompt || !self.exit_refused.load(Ordering::Acquire);
        if check {
            self.flush_all()?;
        }
        before();
        if check {
            self.flush_all()?;
            // 上一步之后来的改动：关闭一开始就不再收新的，已经收下的写不进去会说
            let all = lock(&self.open).values().cloned().collect();
            self.close_these(all)?;
        }
        self.close_all();
        Ok(())
    }

    /// 把所有项目写一遍。写不进去时返回是哪些内容、为什么，项目都还开着。
    fn flush_all(&self) -> Result<(), Vec<CloseError>> {
        let all: Vec<Project> = lock(&self.open).values().cloned().collect();
        // flush 只说写没写成；是哪些内容要问 close
        self.close_these(all.into_iter().filter(|p| p.flush().is_err()).collect())
    }

    /// 关掉这几个项目。有一个写不进去就返回错误，窗口先不关：没写成的那些还开着，已经关了的再打开。
    fn close_these(&self, projects: Vec<Project>) -> Result<(), Vec<CloseError>> {
        let (mut unsaved, mut closed) = (Vec::new(), Vec::new());
        for p in projects {
            match p.close() {
                Ok(()) => closed.push(p.id().to_owned()),
                Err(e) => unsaved.push(e),
            }
        }
        self.forget_closed();
        if unsaved.is_empty() {
            return Ok(());
        }
        self.exit_refused.store(true, Ordering::Release);
        log::error!("有 {} 个项目的改动没能写进磁盘，这次先不关窗口", unsaved.len());
        for id in closed {
            if let Err(e) = self.open_known(&id) {
                log::error!("窗口没有关，但有一个项目已经关了，再打开时出错：{}", e.0["code"]);
            }
        }
        Err(unsaved)
    }

    /// 写完所有项目未保存的改动，全部关闭。写不进去的只能记日志（窗口已经没了，或用户第二次要求关）。
    pub(crate) fn close_all(&self) {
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

    pub(crate) fn subscribe(&self, sink: EventSink) {
        *lock(&self.events) = Some(sink);
    }

    fn scan(&self, project_id: &str, mut sink: impl FnMut(Value) + Send + 'static) -> R<String> {
        let p = self.project(project_id)?;
        let scan_id = shimmer_io::random_id();
        let tokens = self.tokens.clone();
        let ctl = p.scan(ScanOptions::default(), move |e| sink(scan_json(&e, &tokens)));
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

/// 看一个位置在不在时最多等多久：盘没插、共享目录断了时首页不能一直转圈
const PROBE: Duration = Duration::from_secs(3);
/// 出一张缩略图最多等多久（要整张解码的大尺寸 RAW）
const SLOW_THUMB: Duration = Duration::from_secs(90);

fn project_gone() -> CmdError {
    CmdError::new("unknownProject", "找不到这个项目")
}

/// 两个路径是不是同一个位置（只比写法；Windows、macOS 不分大小写），规则同 `shimmer-io` 的路径键
fn same_path(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        let s = p.to_string_lossy();
        let s = if cfg!(windows) { s.replace('/', "\\") } else { s.into_owned() };
        let s = if s.len() > 3 { s.trim_end_matches(['/', '\\']).to_owned() } else { s };
        if cfg!(any(windows, target_os = "macos")) { s.to_lowercase() } else { s }
    };
    key(a) == key(b)
}

/// 出缩略图要用的东西，见 [`Hub::thumb_target`]
pub(crate) struct ThumbTarget {
    pub target: PhotoTarget,
    pub document: Option<EditDocument>,
    project: Option<Project>,
}

/// 首页和侧栏显示的项目概要。形状与界面的 `ProjectSummary`（contract/project.ts）一致。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCard {
    id: String,
    name: String,
    kind: ProjectKind,
    /// 照片文件夹的最后两级，只用来显示
    location_label: String,
    /// 照片在本机硬盘、网络位置还是移动盘上
    storage: LocationKind,
    online: bool,
    photo_count: usize,
    last_opened: String,
    cover_photo_id: Option<String>,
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

/// 文件访问层的设置：装上平台的系统错误码表、"隐藏"属性的判断和位置种类的判断（网络、移动盘）
fn fs_config() -> FsConfig {
    FsConfig {
        os_error_classifier: Some(shimmer_platform::fs_errors::classify_os_error),
        hidden_attribute: Some(shimmer_platform::fs_attrs::is_hidden),
        location_classifier: Some(shimmer_platform::volumes::classify),
        ..FsConfig::default()
    }
}

/// 在应用启动时调用：建立文件访问层（见 [`fs_config`]）、项目库和缩略图缓存，
/// 并把按照片和修法找文档的实现装到 `edit_command` 上。
pub fn manage<R: Runtime>(
    app: &App<R>,
    data: &DataDirs,
    explicit_data_dir: bool,
    renderer: Option<AdapterChoice>,
) -> anyhow::Result<()> {
    let fs = Fs::new(fs_config());
    // 本机的设置和记录用单独的文件访问层，原因见 local.rs
    let local = Arc::new(LocalStore::open(Fs::new(fs.config().clone()), &data.root));
    let projects_dir = local.projects_dir().unwrap_or_else(|| projects_dir(app.handle(), data, explicit_data_dir));
    // 日志不记完整路径（里面常有用户名），只记不可逆的短标识
    log::info!("项目放在 {}", shimmer_io::PathTag::of(&projects_dir));
    let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(&data.cache))?
        .with_limit(shimmer_io::thumbcache::DEFAULT_MAX_BYTES);
    // 项目里的文档用内核标好"有算法"的登记表，调整面板据此列出滑块
    let registry = Arc::new(shimmer_core::viewer::registry());
    let mut cfg = LibraryConfig::new(projects_dir, crate::VERSION);
    cfg.registry = registry.clone();
    let decoder = Arc::new(ThumbDecoder::new(shimmer_decode::Config::next_to_current_exe().ok()));
    let hub = Arc::new(Hub::new(Library::new(fs.clone(), cfg)).with_local(local.clone(), cache.clone(), decoder));
    app.state::<EditSession>().set_store(hub.clone());
    app.manage(Watch::start(&hub));
    app.manage(Relinking::default());
    app.manage(Projects(hub));
    app.manage(Local(local));
    // 解码缓存放在缓存目录的 decoded 子目录（`--data-dir` 时在它里面）
    let decoded = DecodeCache::new(data.cache.join("decoded"));
    {
        // 升级后留下的旧格式条目，放在后台删，不拖慢启动
        let decoded = decoded.clone();
        let spawned = std::thread::Builder::new().name("decode-cache-outdated".into()).spawn(move || {
            let n = decoded.remove_outdated();
            if n > 0 {
                log::info!("解码缓存：删掉旧格式的条目 {n} 条");
            }
        });
        if let Err(e) = spawned {
            log::warn!("起不了清理解码缓存的线程：{:?}", e.kind());
        }
    }
    let copies = Originals::new(fs.clone(), WritableRoot::cache(&data.cache), originals::DEFAULT_MAX_BYTES)?;
    let opener = Opener::new(fs.clone(), Some(copies), Some(decoded));
    app.manage(Views::new(opener, fs, cache, registry, renderer));
    log::info!("项目库已建立，edit_command 已接上项目里的文档");
    Ok(())
}

// ---------------------------------------------------------------- 选择与打开

/// 选一个文件夹。取消时返回 null。对话框的标题由界面按语言给出。
#[tauri::command(async)]
pub fn project_pick_folder(window: WebviewWindow, projects: State<'_, Projects>, title: String) -> Option<String> {
    let p = window.dialog().file().set_parent(&window).set_title(title).blocking_pick_folder()?;
    let p = p.into_path().ok()?;
    Some(projects.issue_token(p))
}

/// 选几张照片。取消时返回空列表。对话框的标题和类型名由界面按语言给出。
#[tauri::command(async)]
pub fn project_pick_photos(
    window: WebviewWindow,
    projects: State<'_, Projects>,
    title: String,
    filter: String,
) -> Vec<String> {
    let exts: Vec<&str> = RAW_EXTENSIONS.iter().chain(RASTER_EXTENSIONS).copied().collect();
    let files =
        window.dialog().file().set_parent(&window).set_title(title).add_filter(filter, &exts).blocking_pick_files();
    files.unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).map(|p| projects.issue_token(p)).collect()
}

/// 调试构建带了 `--open` 时，那张照片的令牌：界面就绪后当作用户选的照片打开。发布构建里总是空的。
#[tauri::command]
pub fn startup_photos(shell: State<'_, crate::Shell>, projects: State<'_, Projects>) -> Vec<String> {
    shell.startup_photo().map(|p| projects.issue_token(p)).into_iter().collect()
}

/// 按编号打开以前打开过的项目。
#[tauri::command(async)]
pub fn project_open_known(projects: State<'_, Projects>, project_id: String) -> R<ProjectSummary> {
    projects.open_known(&project_id)
}

/// 首页和侧栏显示的项目概要；项目包已经不在的为 null。
#[tauri::command(async)]
pub fn project_cards(projects: State<'_, Projects>, ids: Vec<String>) -> Vec<Option<ProjectCard>> {
    projects.cards(&ids)
}

/// 选的照片在项目里的编号（次序不变；不是照片的为 null）。
#[tauri::command(async)]
pub fn project_photo_ids(
    projects: State<'_, Projects>,
    project_id: String,
    tokens: Vec<String>,
) -> R<Vec<Option<String>>> {
    projects.photo_ids(&project_id, &tokens)
}

// ---------------------------------------------------------------- 本机设置（local.rs）

/// 本机设置和记录（tauri 管理）
pub struct Local(pub(crate) Arc<LocalStore>);

/// 设置文件的内容；还没有时为 null。
#[tauri::command(async)]
pub fn settings_load(local: State<'_, Local>) -> R<Value> {
    Ok(local.0.load_settings()?)
}

#[tauri::command(async)]
pub fn settings_save(local: State<'_, Local>, value: Value) -> R<()> {
    Ok(local.0.save_settings(&value)?)
}

/// 项目存放位置的说明（最后两级，不是完整路径）。
#[tauri::command]
pub fn projects_location(projects: State<'_, Projects>) -> String {
    projects.projects_label()
}

/// 改项目存放位置：令牌来自 [`project_pick_folder`]。返回新位置的说明。
#[tauri::command(async)]
pub fn projects_location_set(projects: State<'_, Projects>, token: String) -> R<String> {
    projects.move_projects_dir(&token)
}

/// 打开文件夹（第一次时建立项目）。也接受项目包（`.shimmer`）。
#[tauri::command(async)]
pub fn project_open_folder(projects: State<'_, Projects>, token: String) -> R<ProjectSummary> {
    projects.open_folder(&token)
}

/// 这个项目的上一层文件夹（令牌，交给 [`project_open_folder`]）；上一层没在浮光里打开过、散图、项目没打开时为 null。
#[tauri::command]
pub fn project_parent(projects: State<'_, Projects>, project_id: String) -> Option<String> {
    projects.parent_folder(&project_id)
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
pub fn project_close(
    projects: State<'_, Projects>,
    views: State<'_, Views>,
    project_id: String,
    discard: Option<bool>,
) -> R<()> {
    let project = projects.project(&project_id).ok();
    projects.close(&project_id, discard.unwrap_or(false))?;
    // 关成了才放掉画面；没关成时项目还开着，照片还能接着改
    if let Some(p) = project {
        views.release(|photo| p.has_photo(photo));
    }
    Ok(())
}

/// 订阅所有打开的项目的事件（照片状态、保存失败、位置恢复后新列到的，见 [`HubEvent`]）。后订阅的替换先订阅的。
#[tauri::command]
pub fn project_subscribe(projects: State<'_, Projects>, events: Channel<HubEvent>) {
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

/// 别的模块的测试用
#[cfg(test)]
impl CmdError {
    pub(crate) fn code(&self) -> &str {
        self.0["code"].as_str().unwrap_or_default()
    }

    pub(crate) fn detail(&self, key: &str) -> &Value {
        &self.0[key]
    }
}

#[cfg(test)]
impl Hub {
    pub(crate) fn scan_blocking(&self, project_id: &str) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.scan(project_id, move |e| {
            let _ = tx.send(e["type"] == "done");
        })
        .unwrap();
        while !rx.recv_timeout(Duration::from_secs(30)).expect("扫描没有结束") {}
    }

    /// 全部照片的编号，按文件名排
    pub(crate) fn photo_ids_by_name(&self, project_id: &str) -> Vec<String> {
        let mut photos = self.project(project_id).unwrap().project_file().photos;
        photos.sort_by(|a, b| a.path.cmp(&b.path));
        photos.into_iter().map(|p| p.id).collect()
    }

    pub(crate) fn active_variant(&self, project_id: &str, photo_id: &str) -> String {
        self.project(project_id).unwrap().describe(&[photo_id.to_owned()]).remove(0).active_variant
    }
}

#[cfg(test)]
mod tests {
    //! V13：路径令牌、按照片和修法找文档、改动后自动保存、项目没打开 / 照片不存在时的结构化错误、只读项目拒绝修改。
    //! 只用程序生成的假照片，放在测试自己的临时目录里（`SHIMMER_TEST_TMP` 指定时放在那里，否则系统临时目录）。
    use super::*;
    use serde_json::json;
    use shimmer_io::backend::fault::{BackendOp, Fault, FaultBackend, Rule};
    use std::time::Instant;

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

    /// 接了本机记录的一套；同一个目录可以建第二套，相当于关掉重开
    fn hub_with_local(dir: &Path) -> Arc<Hub> {
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let fs = Fs::new(fs_config());
        let local = Arc::new(LocalStore::open(Fs::new(FsConfig::default()), &dir.join("data")));
        let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(dir.join("cache"))).unwrap();
        let lib = Library::new(fs, LibraryConfig::new(dir.join("projects"), "test"));
        Arc::new(Hub::new(lib).with_local(local, cache, Arc::new(ThumbDecoder::new(None))))
    }

    /// 扫描完，返回子文件夹的（名字，令牌）和照片张数
    fn scan_folders(h: &Hub, project_id: &str) -> (Vec<(String, String)>, usize) {
        let (tx, rx) = std::sync::mpsc::channel();
        h.scan(project_id, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        let mut folders = Vec::new();
        loop {
            let e = rx.recv_timeout(Duration::from_secs(30)).expect("扫描没有结束");
            for f in e["folders"].as_array().into_iter().flatten() {
                assert!(f.get("path").is_none(), "不把路径交给界面");
                folders.push((f["name"].as_str().unwrap().to_owned(), f["token"].as_str().unwrap().to_owned()));
            }
            if e["type"] == "done" {
                folders.sort();
                return (folders, e["photos"].as_u64().unwrap() as usize);
            }
        }
    }

    #[test]
    fn 子文件夹_逐层进出_重开还能回上一层_照片文件夹不变() {
        let dir = TempDir::new("cmd-sub");
        fake_photos(&dir.0);
        let top = dir.0.join("photos");
        let day = top.join("第 2 天");
        std::fs::create_dir_all(day.join("精选")).unwrap();
        std::fs::create_dir_all(top.join("空的")).unwrap();
        std::fs::copy(top.join("IMG_0001.jpg"), day.join("A.jpg")).unwrap();
        std::fs::copy(top.join("IMG_0002.jpg"), day.join("精选").join("B.jpg")).unwrap();
        let before = snapshot(&top);
        let packages = || std::fs::read_dir(dir.0.join("projects")).unwrap().count();
        let name = |v: &(String, String)| v.0.clone();

        let h = hub_with_local(&dir.0);
        let a = h.open_folder(&h.issue_token(top.clone())).unwrap();
        assert_eq!(h.parent_folder(&a.id), None, "用户自己选的文件夹没有上一层");
        let (folders, photos) = scan_folders(&h, &a.id);
        assert_eq!(folders.iter().map(name).collect::<Vec<_>>(), ["空的", "第 2 天"], "只列这一层");
        assert_eq!(photos, 2, "子文件夹里的照片不算在这一层");
        assert_eq!(packages(), 1, "只是列出来，不给子文件夹建项目");

        // 逐层点进去
        let b = h.open_folder(&folders[1].1).unwrap();
        h.close(&a.id, false).unwrap();
        let (folders, photos) = scan_folders(&h, &b.id);
        assert_eq!((folders.iter().map(name).collect::<Vec<_>>(), photos), (vec!["精选".to_owned()], 1));
        let c = h.open_folder(&folders[0].1).unwrap();
        h.close(&b.id, false).unwrap();
        assert_eq!(scan_folders(&h, &c.id), (vec![], 1), "最里面一层没有子文件夹");
        assert_eq!(packages(), 3, "点进去的文件夹各有一个项目包，没点的没有");
        h.close_all();

        // 关掉重开，从最里面一层逐层回来，还是原来的项目
        let h = hub_with_local(&dir.0);
        h.open_known(&c.id).unwrap();
        let up = h.open_folder(&h.parent_folder(&c.id).unwrap()).unwrap();
        assert_eq!((up.id.as_str(), up.read_only.is_none()), (b.id.as_str(), true));
        let up = h.open_folder(&h.parent_folder(&b.id).unwrap()).unwrap();
        assert_eq!(up.id, a.id);
        assert_eq!(h.parent_folder(&a.id), None);
        assert_eq!(packages(), 3, "来回走不再多建");
        h.close_all();
        assert_eq!(snapshot(&top), before, "照片文件夹一个字节都没变、一个文件都没多");
    }

    #[test]
    fn 隐藏的文件夹和项目包不列成子文件夹_自己直接选仍能打开() {
        let dir = TempDir::new("cmd-hidden");
        fake_photos(&dir.0);
        let top = dir.0.join("photos");
        let (dot, plain) = (top.join(".隐藏的"), top.join("普通的"));
        for d in [&dot, &plain, &top.join("空壳.shimmer")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::copy(top.join("IMG_0001.jpg"), dot.join("A.jpg")).unwrap();
        let mut direct = vec![dot];
        if cfg!(windows) {
            let hidden = top.join("藏起来的");
            std::fs::create_dir_all(&hidden).unwrap();
            std::fs::copy(top.join("IMG_0002.jpg"), hidden.join("B.jpg")).unwrap();
            assert!(std::process::Command::new("attrib").arg("+h").arg(&hidden).status().unwrap().success());
            direct.push(hidden);
        }
        let before = snapshot(&top);

        let h = hub_with_local(&dir.0);
        let a = h.open_folder(&h.issue_token(top.clone())).unwrap();
        let (folders, photos) = scan_folders(&h, &a.id);
        assert_eq!(folders.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["普通的"]);
        assert_eq!(photos, 2);
        for d in direct {
            let p = h.open_folder(&h.issue_token(d)).unwrap();
            assert_eq!(scan_folders(&h, &p.id).1, 1, "自己选的照常打开、列出里面的照片");
            assert!(h.parent_folder(&p.id).is_some(), "上一层打开过，照常能回去");
        }
        h.close_all();
        assert_eq!(snapshot(&top), before, "照片文件夹没有变");

        // 直接选一个项目包：打开的就是那个项目
        let h = hub_with_local(&dir.0);
        let package = h.local.as_ref().unwrap().known(&a.id).unwrap().package;
        assert_eq!(h.open_folder(&h.issue_token(package)).unwrap().id, a.id);
        h.close_all();
    }

    #[test]
    fn 上一层没打开过_散图_没打开的项目_都没有上一层() {
        let dir = TempDir::new("cmd-parent");
        let files = fake_photos(&dir.0);
        let sub = dir.0.join("photos").join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let h = hub_with_local(&dir.0);
        let s = h.open_folder(&h.issue_token(sub)).unwrap();
        assert_eq!(h.parent_folder(&s.id), None, "直接选的子文件夹：上一层没有打开过");
        let loose = h.open_photos(&[h.issue_token(files[0].clone())]).unwrap();
        assert_eq!(h.parent_folder(&loose.id), None);
        assert_eq!(h.parent_folder("没有"), None);
        // 之后打开了上一层，就能回去了
        h.open_folder(&h.issue_token(dir.0.join("photos"))).unwrap();
        assert!(h.parent_folder(&s.id).is_some());
        h.close_all();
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
        let unsaved = h.close_window(false, || ()).expect_err("内容只在内存里，先不能关");
        assert_eq!((unsaved.len(), &unsaved[0].project_id, &unsaved[0].unsaved_photos), (1, &id, &vec![a.clone()]));
        assert!(
            lock(&events).iter().any(|e| matches!(e, HubEvent::Project(ProjectEvent::SaveFailed { .. }))),
            "界面收到保存失败"
        );
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(2.0))["ok"], true, "窗口还在，照常能改");

        // 写成过一次，之后又写不进去：重新拦一次
        fb.clear_rules();
        h.project(&id).unwrap().flush().unwrap();
        fb.add_rule(Rule::new(Fault::Fail(std::io::ErrorKind::StorageFull)).path("edit.json"));
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(3.0))["ok"], true);
        assert!(h.close_window(false, || ()).is_err());
        let refused = h.close_window(true, || panic!("没关成，不能停掉导出"));
        assert!(refused.is_err(), "界面能出提示时每次都拦，不悄悄放弃");
        assert!(h.close_window(false, || ()).is_ok(), "界面出不了提示：第二次不再拦，免得窗口关不掉");
        assert!(lock(&h.open).is_empty());
        assert_eq!(stored(&dir.0, &a), Some(2.0));

        // 写得进去时一次就关，内容都在
        let dir = TempDir::new("cmd-window-ok");
        let (fb, h, _s, id, a) = unsavable(&dir.0);
        fb.clear_rules();
        // 停导出时项目还开着，已经导出的才记得进去
        let mut stopped = 0;
        let stop = || {
            stopped += 1;
            assert!(!h.project(&id).unwrap().is_closed());
        };
        assert!(h.close_window(true, stop).is_ok());
        assert_eq!(stopped, 1);
        assert_eq!(stored(&dir.0, &a), Some(1.0));
    }

    /// 停导出要几秒，这期间界面还能改：新的改动写不进去时不能悄悄丢，窗口不关
    #[test]
    fn 停导出的时候又改了_写不进去就不关_写得进去就都存下() {
        for can_prompt in [true, false] {
            let dir = TempDir::new("cmd-window-late");
            let (fb, h, s, id, a) = unsavable(&dir.0);
            fb.clear_rules();
            let late = || {
                fb.add_rule(Rule::new(Fault::Fail(std::io::ErrorKind::StorageFull)).path("edit.json"));
                assert_eq!(call(&s, &doc(&a, "v1"), &tone(2.0))["ok"], true);
            };
            let unsaved = h.close_window(can_prompt, late).expect_err("第一遍写成了，后来的没有");
            assert_eq!((&unsaved[0].project_id, &unsaved[0].unsaved_photos), (&id, &vec![a.clone()]));
            // 项目还开着、改动还在，照常能改
            assert_eq!(exposure(&s, &doc(&a, "v1")), Some(2.0));
            assert_eq!(call(&s, &doc(&a, "v1"), &tone(2.5))["ok"], true);
            // 盘好了再关：停导出时来的改动也存下了
            fb.clear_rules();
            let late = || assert_eq!(call(&s, &doc(&a, "v1"), &tone(3.0))["ok"], true);
            assert!(h.close_window(can_prompt, late).is_ok());
            assert!(lock(&h.open).is_empty());
            assert_eq!(stored(&dir.0, &a), Some(3.0), "{can_prompt}");
        }
    }

    #[test]
    fn 改了存放位置后再选正开着的文件夹_是同一个项目_还能改() {
        let dir = TempDir::new("cmd-moved");
        fake_photos(&dir.0);
        let top = dir.0.join("photos");
        let h = hub_with_local(&dir.0);
        let a = h.open_folder(&h.issue_token(top.clone())).unwrap();
        assert!(a.read_only.is_none());
        let other = dir.0.join("elsewhere");
        std::fs::create_dir_all(&other).unwrap();
        h.move_projects_dir(&h.issue_token(other)).unwrap();
        let b = h.open_folder(&h.issue_token(top)).unwrap();
        h.close_all();
        assert_eq!((b.id == a.id, b.read_only.is_none()), (true, true));
    }

    /// 旧编号记的位置上，现在是另一个正开着的项目：不能把那个项目关掉。
    #[test]
    fn 按旧编号打开_位置上是别的正开着的项目_不关它() {
        let dir = TempDir::new("cmd-known-other");
        let files = fake_photos(&dir.0);
        let h = hub_with_local(&dir.0);
        let token = h.issue_token(files[0].parent().unwrap().to_path_buf());
        let sum = h.open_folder(&token).unwrap();
        let local = h.local.as_ref().unwrap();
        let mut old = local.known(&sum.id).unwrap();
        old.name = "旧的".into();
        local.remember("0123456789abcdef", old);
        assert_eq!(h.open_known("0123456789abcdef").unwrap_err().code(), project_gone().code());
        let p = h.project(&sum.id).unwrap();
        assert!(!p.is_closing() && !p.is_closed());
        h.scan_blocking(&sum.id);
        let photo = h.photo_ids_by_name(&sum.id)[0].clone();
        p.set_rating(&photo, 3).unwrap();
        h.close_all();
    }

    /// 正在关（还没写完）时按编号再打开：等它写完，打开的是能改的、内容是新的。
    #[test]
    fn 正在关的项目按编号再打开_等它写完() {
        let dir = TempDir::new("cmd-reopen-closing");
        let files = fake_photos(&dir.0);
        let fb = Arc::new(FaultBackend::default());
        let slow = Fault::Delay(Duration::from_millis(1500));
        fb.add_rule(Rule::new(slow).ops(&[BackendOp::WriteNew]).path("edit.json"));
        let mut cfg = LibraryConfig::new(dir.0.join("projects"), "test");
        cfg.autosave_delay = Duration::from_secs(600);
        std::fs::create_dir_all(dir.0.join("data")).unwrap();
        let fs = Fs::with_backend(fb.clone(), FsConfig::default());
        let local = Arc::new(LocalStore::open(Fs::new(FsConfig::default()), &dir.0.join("data")));
        let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(dir.0.join("cache"))).unwrap();
        let hub = Hub::new(Library::new(fs, cfg)).with_local(local, cache, Arc::new(ThumbDecoder::new(None)));
        let h = Arc::new(hub);
        let s = session(&h);
        let tokens: Vec<String> = files.iter().map(|p| h.issue_token(p.clone())).collect();
        let sum = h.open_photos(&tokens).unwrap();
        let a = sum.photo_ids[0].clone();
        let p = h.project(&sum.id).unwrap();
        assert_eq!(call(&s, &doc(&a, "v1"), &tone(1.0))["ok"], true);
        let closing = {
            let (h, id) = (h.clone(), sum.id.clone());
            std::thread::spawn(move || h.close(&id, false).unwrap())
        };
        let t0 = Instant::now();
        while !p.is_closing() {
            assert!(t0.elapsed() < Duration::from_secs(30), "没有开始关");
            std::thread::sleep(Duration::from_millis(1));
        }
        let again = h.open_known(&sum.id).unwrap();
        let now = h.project(&sum.id).unwrap();
        assert!(again.read_only.is_none() && !now.is_closing() && !now.is_closed(), "打开的是新的一份");
        assert_eq!(exposure(&s, &doc(&a, "v1")), Some(1.0));
        closing.join().unwrap();
        assert!(h.project(&sum.id).is_ok(), "关完的是旧的那份，新打开的留着");
        h.close_all();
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
