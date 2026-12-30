//! 项目包（`IO-20261216-02` 第二段）：建立、打开、自动保存、多种修法、版本。
//!
//! 文件格式全部来自契约（`shimmer_contract::project`，见 `docs/03-规范/契约/工程文件.md`），这里只管：
//! - 文件夹 → 项目包的对应关系（同一个文件夹总是得到同一个项目包），单张照片进"散图"项目；
//! - 项目锁、只读的原因（被另一个实例占用、文件来自更新版本）；
//! - 照片的编辑文件按需读入，每种修法一个文档引擎（[`Engine`]），按 `{照片, 修法}` 找到它；
//! - 自动保存：改动后最多约 [`AUTOSAVE_DELAY`] 写盘，一张照片一个文件，改一张只写一张，全部用原子写；
//! - 扫描照片来源、核对每张照片的状态（在线、离线、读不了、被替换）；
//! - 项目包里不认识的文件一概不碰；不认识的字段由契约类型原样保留。
//!
//! 所有读写都经过 [`Fs`]，原图只读。
mod edits;
mod exports;
mod locations;
mod pairs;
mod relink;
mod save;
mod sync;

pub use edits::{PhotoVariants, SharedEngine, VariantView};
pub use locations::LocationState;
pub use pairs::{PairChange, shown_count};
pub use relink::{RelinkPlan, RelinkReport};
pub use sync::{FolderItem, OtherItem, ProjectScanEvent};

use crate::{
    ErrorKind, Fs, IoError, IoErrorView, Op, Opts, ProjectLock, SourcePath, WritablePath, WritableRoot,
    fingerprint::{Identity, PhotoState, compare, pending},
    lock::LockOutcome,
    scan::{EntryKind, classify_name},
    thumbcache::{ThumbCache, Thumbnail, ThumbnailDecoder},
    time,
};
use edits::EditsSlot;
use serde::Serialize;
use shimmer_contract::{
    Access, Registry,
    project::{
        self as pf, ExportLogFile, PhotoEntry, PhotoFlag, PhotoSource, PhotoSourceKind, ProjectFile, ProjectSettings,
        layout,
    },
    version::ReadOnlyReason,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, RwLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// 改动后多久写盘。连续修改时从第一次改动算起，所以一直在改也会每秒左右落一次盘；
/// 意外退出最多丢最后约 2 秒的修改（计划第 8 节第 4 项）。
pub const AUTOSAVE_DELAY: Duration = Duration::from_secs(1);
/// 写盘失败后隔多久再试。
pub const RETRY_DELAY: Duration = Duration::from_secs(2);
/// "散图"项目的名称和项目包名。
pub const LOOSE_PROJECT_NAME: &str = "散图";
/// 项目描述、编辑文件读入的大小上限（防止坏文件把内存撑爆）。
pub const MAX_JSON_BYTES: u64 = 256 << 20;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- 对外的类型

/// 项目库的设置。
#[derive(Clone)]
pub struct LibraryConfig {
    /// 项目包默认放在哪里（应用里是"文档/浮光/项目"）
    pub projects_dir: PathBuf,
    /// 写进项目锁，方便看出是哪个版本占着项目
    pub app_version: String,
    /// 改动后多久写盘
    pub autosave_delay: Duration,
    /// 编辑操作登记表
    pub registry: Arc<Registry>,
}

impl LibraryConfig {
    pub fn new(projects_dir: impl Into<PathBuf>, app_version: impl Into<String>) -> Self {
        Self {
            projects_dir: projects_dir.into(),
            app_version: app_version.into(),
            autosave_delay: AUTOSAVE_DELAY,
            registry: Arc::new(Registry::builtin()),
        }
    }
}

/// 项目为什么只读。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReadOnlyKind {
    /// 另一个浮光窗口正在使用这个项目：整个项目只能看，什么都不写
    Locked,
    /// 项目描述（`project.json`）来自更新版本：星级、旗标、新加入的照片不能保存；
    /// 各张照片的编辑按它们自己的文件版本，照常可改
    NewerVersion,
}

/// 只读的原因和给用户看的说明。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnlyInfo {
    pub reason: ReadOnlyKind,
    pub message: String,
}

/// 打不开项目的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OpenErrorCode {
    /// 文件访问出错（见 `io`）
    Io,
    /// 项目描述来自更新版本、本程序读不懂：不写回，提示用户升级
    UnsupportedVersion,
    /// 项目描述损坏或不符合契约：不覆盖，提示用户
    Unreadable,
    /// 给的路径不是文件夹、照片或项目包
    InvalidInput,
}

/// 打不开项目。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenError {
    pub code: OpenErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io: Option<IoErrorView>,
}

impl OpenError {
    fn io(e: &IoError, what: &str) -> Self {
        Self { code: OpenErrorCode::Io, message: format!("{what}：{}", e.kind().label()), io: Some(e.into()) }
    }
    fn new(code: OpenErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), io: None }
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// 项目里的操作失败。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectErrorCode {
    UnknownPhoto,
    UnknownVariant,
    /// 项目或这张照片的编辑只读（原因见 message）
    ReadOnly,
    /// 不能删掉最后一种修法
    LastVariant,
    /// 这张照片的编辑文件读不懂（损坏，或来自读不懂的更新版本）：不覆盖
    EditsUnreadable,
    InvalidValue,
    /// 文件访问出错（见 `io`）
    Io,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectError {
    pub code: ProjectErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io: Option<IoErrorView>,
}

impl ProjectError {
    pub(crate) fn new(code: ProjectErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), io: None }
    }
    pub(crate) fn io(e: &IoError) -> Self {
        Self { code: ProjectErrorCode::Io, message: e.kind().label().to_owned(), io: Some(e.into()) }
    }
    fn unknown_photo(id: &str) -> Self {
        Self::new(ProjectErrorCode::UnknownPhoto, format!("项目里没有照片 {id}"))
    }
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// 关闭时有内容没能写进磁盘。**项目还开着**（[`Project::close`]）：内容还在内存里、项目锁还拿着、自动保存继续重试，
/// 可以再关一次；[`Project::close_anyway`] 返回它时项目已经关掉，这些内容丢了。
///
/// `Display` 不带路径，可以写日志；`error.path` 只给界面用。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseError {
    pub project_id: String,
    /// 项目描述没写进去：照片列表、星级、旗标、修法名称和当前修法
    pub unsaved_project: bool,
    /// 编辑没写进去的照片
    pub unsaved_photos: Vec<String>,
    /// 第一个出错的原因
    pub error: IoErrorView,
}

impl std::fmt::Display for CloseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let project = if self.unsaved_project { "项目描述和 " } else { "" };
        write!(f, "{project}{} 张照片的编辑没能写进磁盘（{}）", self.unsaved_photos.len(), self.error.kind.label())
    }
}

impl std::error::Error for CloseError {}

/// 照片的状态。只在内存里，不写进项目描述（契约里没有这个字段）；打开项目后、扫描核对之前是 `ok`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PhotoStatus {
    Ok,
    /// 不见了，或所在位置连不上
    Offline,
    /// 在，但读不了（无权限、被占用）
    Unreadable,
    /// 同一路径上的文件换了内容：提示用户，不自动套用原来的编辑
    Replaced,
}

/// 照片种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PhotoKind {
    Raw,
    Raster,
}

/// 给界面的一张照片。不含路径（界面不接触路径）。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoView {
    pub id: String,
    pub file_name: String,
    pub kind: PhotoKind,
    /// 扩展名的大写，如 `ARW`、`JPG`
    pub format: String,
    pub capture_time: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub size_bytes: u64,
    pub rating: u8,
    pub flag: PhotoFlag,
    pub status: PhotoStatus,
    /// 离线、读不了时的错误分类
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_reason: Option<ErrorKind>,
    pub variants: Vec<VariantView>,
    pub active_variant: String,
    /// 同时拍出的另一张（RAW 配 JPEG）的编号：界面把两张显示成一格
    #[serde(skip_serializing_if = "Option::is_none")]
    pub companion_id: Option<String>,
    /// 有没有改过（任何一种修法不是空文档）
    pub edited: bool,
    /// 这张照片的编辑只读时的原因（编辑文件来自更新版本、读不懂、或整个项目只读）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits_read_only: Option<String>,
}

/// 打开一张照片要用的，见 [`Project::photo_target`]。
#[derive(Clone, Debug)]
pub struct PhotoTarget {
    pub src: SourcePath,
    /// 项目里记着的指纹（可能还没算出快速哈希）
    pub fingerprint: crate::Fingerprint,
    /// 已经知道这个位置连不上：先看本机缓存，不去等
    pub offline: bool,
}

/// 给界面的照片来源（不含完整路径）。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    pub kind: PhotoSourceKind,
    /// 最后一级名字
    pub name: String,
}

/// 打开项目的结果。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only: Option<ReadOnlyInfo>,
    pub sources: Vec<SourceView>,
    pub photo_count: usize,
    /// 全部照片编号，按加入的先后
    pub photo_ids: Vec<String>,
    /// 这次打开时新加入的照片（打开单张照片时）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// 上一个持有者没有正常退出、锁被接管了
    pub took_over_lock: bool,
    /// 照片所在的位置现在怎么样（没看过时算在线）
    pub location: LocationState,
}

/// 项目发出的事件（界面订阅）。
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ProjectEvent {
    /// 一张照片的状态变了
    PhotoStatus { project_id: String, photo_id: String, status: PhotoStatus, reason: Option<ErrorKind> },
    /// 几张照片的状态一起变了（整个文件夹断开、恢复时可能有上万张，不逐张送）
    PhotoStatuses { project_id: String, photo_ids: Vec<String>, status: PhotoStatus, reason: Option<ErrorKind> },
    /// 这些照片配上了、或拆开了（同时拍出的 RAW 和 JPEG），连同共用的星级和旗标
    Pairs { project_id: String, pairs: Vec<PairChange> },
    /// 照片所在的位置断开、不见了或恢复了
    Location { project_id: String, state: LocationState },
    /// 保存失败（数据还在内存里）。写盘出错会自动重试；内容不合契约（分类 `other`）不自动重试
    SaveFailed { project_id: String, error: IoErrorView },
    /// 之前失败的保存已经写成功
    SaveRecovered { project_id: String },
}

type Listener = Arc<dyn Fn(ProjectEvent) + Send + Sync>;
type OpenProjects = HashMap<String, (Weak<Shared>, Weak<Owner>)>;

/// 本进程里打开的项目，按项目包的位置登记。跟着 [`Fs`] 走：用同一个 [`Fs`] 建的几个 [`Library`] 共用一份。
#[derive(Default)]
pub(crate) struct OpenTable {
    open: Mutex<OpenProjects>,
    /// 正在打开的项目包：同一个项目包一次只由一处打开，后来的等它打开完
    opening: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl OpenTable {
    /// 同一个项目包的打开过程拿着同一把锁。
    fn gate(&self, pkg_key: &str) -> Arc<Mutex<()>> {
        let mut g = lock(&self.opening);
        g.retain(|_, m| Arc::strong_count(m) > 1);
        g.entry(pkg_key.to_owned()).or_default().clone()
    }

    /// 登记着的（包括正在关闭、还没放掉项目锁的）。
    fn get(&self, pkg_key: &str) -> Option<(Arc<Shared>, Weak<Owner>)> {
        let mut open = lock(&self.open);
        open.retain(|_, (s, _)| s.strong_count() > 0);
        open.get(pkg_key).and_then(|(s, o)| Some((s.upgrade()?, o.clone())))
    }

    /// 照片来源是这个文件夹、还没关掉的项目的项目包位置；`dir` 里的优先。
    fn package_of_folder(&self, folder_key: &str, dir: &Path) -> Option<PathBuf> {
        // 先放掉表的锁再看各个项目的状态
        let all: Vec<Arc<Shared>> = lock(&self.open).values().filter_map(|(s, _)| s.upgrade()).collect();
        let is_source =
            |s: &PhotoSource| s.kind == PhotoSourceKind::Folder && path_key(Path::new(&s.path)) == folder_key;
        let mut found: Vec<PathBuf> = all
            .iter()
            .filter(|s| !s.is_closed() && lock(&s.state).file.sources.iter().any(is_source))
            .map(|s| s.root.path().to_path_buf())
            .collect();
        found.sort_by_key(|p| p.parent() != Some(dir));
        found.into_iter().next()
    }
}

// ---------------------------------------------------------------- 项目库

/// 项目库：按文件夹、照片或项目包打开项目。可以克隆。
#[derive(Clone)]
pub struct Library {
    fs: Fs,
    cfg: Arc<LibraryConfig>,
    thumbs: Option<Thumbs>,
}

#[derive(Clone)]
struct Thumbs {
    cache: ThumbCache,
    decoder: Option<Arc<dyn ThumbnailDecoder>>,
}

impl Library {
    pub fn new(fs: Fs, cfg: LibraryConfig) -> Self {
        // 项目目录是程序自己的：用户打开包含它的文件夹（"文档"、主目录、盘根）后，项目照样能保存
        fs.own_dir(&cfg.projects_dir);
        Self { fs, cfg: Arc::new(cfg), thumbs: None }
    }

    /// 本进程里已经打开的项目：再次打开同一个项目包时给同一个（否则会被自己的项目锁挡成只读）。
    fn table(&self) -> &OpenTable {
        &self.fs.inner.opened
    }

    /// 接上缩略图缓存和解码器（解码器由内核 N06 提供；没有时取缩略图返回错误）。
    pub fn with_thumbnails(mut self, cache: ThumbCache, decoder: Option<Arc<dyn ThumbnailDecoder>>) -> Self {
        self.thumbs = Some(Thumbs { cache, decoder });
        self
    }

    pub fn fs(&self) -> &Fs {
        &self.fs
    }

    pub fn config(&self) -> &LibraryConfig {
        &self.cfg
    }

    /// 文件夹对应的项目包位置：`<项目目录>/<文件夹名>-<路径哈希 8 位>.shimmer`。
    /// 同一个文件夹（Windows、macOS 上不分大小写）总是得到同一个位置；`n > 0` 是撞名时的备选。
    pub fn package_for_folder(&self, folder: &SourcePath, n: u32) -> PathBuf {
        let key = path_key(folder.as_path());
        let hash = twox_hash::XxHash3_64::oneshot(key.as_bytes());
        let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "根目录".to_owned());
        let suffix = if n == 0 { String::new() } else { format!("-{n}") };
        self.cfg.projects_dir.join(format!(
            "{}-{:08x}{suffix}.{}",
            sanitize_name(&name),
            hash as u32,
            layout::PACKAGE_EXTENSION
        ))
    }

    /// "散图"项目包的位置。
    pub fn loose_package(&self) -> PathBuf {
        self.cfg.projects_dir.join(format!("{LOOSE_PROJECT_NAME}.{}", layout::PACKAGE_EXTENSION))
    }

    /// 打开文件夹：第一次打开时建立项目，之后得到同一个项目。打开的是 `.shimmer` 项目包时按项目打开。
    /// 这个文件夹的项目正开着时，不管项目包放在哪里（例如之后改过项目存放位置）都给正开着的那一个。
    /// 只读入项目描述，不扫描；扫描用 [`Project::scan`]。
    pub fn open_folder(&self, folder: &SourcePath) -> Result<Project, OpenError> {
        if is_package(folder.as_path()) {
            return self.open_project(folder.as_path());
        }
        let meta = self.fs.metadata(folder, Opts::default()).wait().map_err(|e| OpenError::io(&e, "打不开文件夹"))?;
        if meta.kind != crate::FileKind::Dir {
            return Err(OpenError::new(OpenErrorCode::InvalidInput, "不是文件夹"));
        }
        // 项目目录、缓存目录本身或其中的文件夹不能当照片文件夹：登记成照片文件夹后，所有项目都存不了
        if self.fs.is_owned(folder.as_path()) {
            return Err(OpenError::new(
                OpenErrorCode::InvalidInput,
                "这是浮光存放项目或缓存的文件夹，不能当照片文件夹打开",
            ));
        }
        self.fs.protect_source(folder);
        let key = path_key(folder.as_path());
        if let Some(pkg) = self.table().package_of_folder(&key, &self.cfg.projects_dir) {
            return self.open_package(&pkg, None);
        }
        for n in 0..16 {
            let pkg = self.package_for_folder(folder, n);
            let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "根目录".into());
            let source = PhotoSource {
                kind: PhotoSourceKind::Folder,
                path: folder.as_path().to_string_lossy().into_owned(),
                extra: Default::default(),
            };
            let project = self.open_package(&pkg, Some((name, source)))?;
            // 撞名（哈希相同但不是这个文件夹）：换一个位置。正常情况下不会发生
            let mine = project.with_state(|st| {
                st.file.sources.iter().any(|s| s.kind == PhotoSourceKind::Folder && path_key(Path::new(&s.path)) == key)
            });
            if mine {
                return Ok(project);
            }
            log::warn!("项目包位置撞名，换下一个：{}", crate::PathTag::of(&pkg));
        }
        Err(OpenError::new(OpenErrorCode::InvalidInput, "找不到可用的项目包位置"))
    }

    /// 打开单张或几张照片：放进"散图"项目。已经在项目里的照片沿用原来的编号。
    pub fn open_photos(&self, files: &[SourcePath]) -> Result<Project, OpenError> {
        let pkg = self.loose_package();
        let project = self.open_package(&pkg, Some((LOOSE_PROJECT_NAME.to_owned(), loose_source(None))))?;
        let mut added = Vec::new();
        for f in files {
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !matches!(classify_name(&name, false), Some(EntryKind::Photo { .. })) {
                log::info!("不是照片，不加入：{}", crate::PathTag::of(f.as_path()));
                continue;
            }
            self.fs.protect_source(f);
            let meta = match self.fs.metadata(f, Opts::default()).wait() {
                Ok(m) => m,
                Err(e) => return Err(OpenError::io(&e, "打不开照片")),
            };
            let fp = pending(meta.size, meta.modified.map(time::rfc3339).unwrap_or_default());
            if let Some(id) = project.add_photo(f, fp, true) {
                added.push(id);
            }
        }
        project.with_state(|st| st.added = added);
        Ok(project)
    }

    /// 打开项目包（`.shimmer` 目录）。
    pub fn open_project(&self, package: &Path) -> Result<Project, OpenError> {
        if !is_package(package) {
            return Err(OpenError::new(OpenErrorCode::InvalidInput, "不是浮光项目包（.shimmer）"));
        }
        let project = self.open_package(package, None)?;
        // 登记照片来源：之后任何写入落在里面都会被拒绝
        project.with_state(|st| {
            for s in &st.file.sources {
                self.fs.protect_source(&SourcePath::new(&s.path));
            }
            for p in &st.file.photos {
                self.fs.protect_source(&SourcePath::new(&p.path));
            }
        });
        Ok(project)
    }

    /// 打开（必要时建立）项目包。`create` 为 None 时项目描述必须已经存在。
    fn open_package(&self, pkg: &Path, create: Option<(String, PhotoSource)>) -> Result<Project, OpenError> {
        let pkg_key = path_key(pkg);
        // 从查表到登记，同一个项目包只让一处走：两处同时第一次打开时，后来的等先来的登记好，拿到同一个项目
        let gate = self.table().gate(&pkg_key);
        let _opening = lock(&gate);
        if let Some(p) = self.already_open(&pkg_key)? {
            return Ok(p);
        }
        let root = WritableRoot::project_package(pkg);
        let fs = &self.fs;
        let o = Opts::default;
        if create.is_some() {
            fs.create_dir_all(&root.as_writable(), o()).wait().map_err(|e| OpenError::io(&e, "建不了项目包"))?;
        } else if !fs.exists(&root.as_writable(), o()).wait().map_err(|e| OpenError::io(&e, "打不开项目包"))? {
            return Err(OpenError::new(OpenErrorCode::InvalidInput, "项目包不存在"));
        }
        // 项目锁：拿不到就只读
        let (held, read_only, took_over) = match fs
            .lock_project(&root, &self.cfg.app_version, o())
            .wait()
            .map_err(|e| OpenError::io(&e, "项目锁出错"))?
        {
            LockOutcome::Acquired { lock, took_over } => {
                if took_over.is_some() {
                    log::warn!("上一个实例没有正常退出，接管了项目锁");
                }
                (Some(lock), None, took_over.is_some())
            }
            LockOutcome::ReadOnly { .. } => (
                None,
                Some(ReadOnlyInfo {
                    reason: ReadOnlyKind::Locked,
                    message: "这个项目正在另一个浮光窗口中打开，这里只能查看，修改不会保存".to_owned(),
                }),
                false,
            ),
        };
        if held.is_some() {
            // 拿着锁，项目包里遗留的临时文件一定是上次意外退出留下的
            if let Err(e) = fs.cleanup_temp_files(&root, Duration::ZERO, o()).wait() {
                log::warn!("清理项目包里的临时文件失败：{e}");
            }
        }
        let project_path = root.join(layout::PROJECT_FILE).map_err(|e| OpenError::io(&e, "项目包路径不对"))?;
        let text = match fs.read_all(&project_path, MAX_JSON_BYTES, o()).wait() {
            Ok(b) => Some(String::from_utf8(b).map_err(|_| {
                OpenError::new(OpenErrorCode::Unreadable, "项目描述（project.json）不是 UTF-8 文本，没有改动它")
            })?),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                confirm_missing(fs, &project_path).map_err(|e| OpenError::io(&e, "读不了项目描述"))?;
                None
            }
            Err(e) => return Err(OpenError::io(&e, "读不了项目描述")),
        };
        let mut file_access = Access::Editable;
        let mut fresh = false;
        let file = match (text, create) {
            (Some(text), _) => {
                let loaded = pf::load_project(&text).map_err(|e| {
                    if e.code == shimmer_contract::ErrorCode::UnsupportedVersion {
                        OpenError::new(
                            OpenErrorCode::UnsupportedVersion,
                            format!("这个项目来自更新版本的浮光，本程序读不懂，没有改动它（{}）", e.message),
                        )
                    } else {
                        OpenError::new(
                            OpenErrorCode::Unreadable,
                            format!("项目描述（project.json）损坏或不符合格式，没有改动它（{}）", e.message),
                        )
                    }
                })?;
                if loaded.upgraded_from.is_some() {
                    log::info!("项目描述从旧版本升级，下次保存时写成新版本");
                }
                file_access = loaded.access;
                loaded.value
            }
            (None, Some((name, source))) => {
                fresh = true;
                new_project_file(name, source)
            }
            (None, None) => {
                return Err(OpenError::new(
                    OpenErrorCode::Unreadable,
                    "项目包里没有项目描述（project.json），可能被删掉了；没有改动项目包",
                ));
            }
        };
        let read_only = read_only.or(match &file_access {
            Access::ReadOnly { reason: ReadOnlyReason::NewerVersion, message } => {
                Some(ReadOnlyInfo { reason: ReadOnlyKind::NewerVersion, message: message.clone() })
            }
            Access::ReadOnly { message, .. } => {
                Some(ReadOnlyInfo { reason: ReadOnlyKind::NewerVersion, message: message.clone() })
            }
            Access::Editable => None,
        });
        // 哪些照片已经有自己的目录（编辑过）：列一次 photos/。不在这里面的照片直接当成没编辑过、不读磁盘，
        // 所以列不出来时不能当成"都没编辑过"（一改就会把原来的编辑整个盖掉）：只有确实没有这个目录才算空，
        // 其他错误一律打不开。目录项不管是什么种类都算有（例如符号链接），由读编辑文件时判断
        let photos_dir = root.join(layout::PHOTOS_DIR).map_err(|e| OpenError::io(&e, "项目包路径不对"))?;
        let has_dir: HashSet<String> = match fs.list_dir(&photos_dir, o()).wait() {
            Ok(items) => items.into_iter().map(|i| i.name.to_string_lossy().into_owned()).collect(),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                confirm_missing(fs, &photos_dir)
                    .map_err(|e| OpenError::io(&e, "读不了照片的编辑目录，没有打开项目，也没有改动它"))?;
                HashSet::new()
            }
            Err(e) => return Err(OpenError::io(&e, "读不了照片的编辑目录，没有打开项目，也没有改动它")),
        };
        let project = Project::start(
            self.clone(),
            root,
            held,
            read_only,
            State {
                status: HashMap::new(),
                paths: file.photos.iter().map(|p| (path_key(Path::new(&p.path)), p.id.clone())).collect(),
                index: file.photos.iter().enumerate().map(|(i, p)| (p.id.clone(), i)).collect(),
                edits: HashMap::new(),
                has_dir,
                dirty_project: None,
                dirty_photos: HashMap::new(),
                retry_after: None,
                save_failed: false,
                rejected: HashSet::new(),
                added: Vec::new(),
                took_over_lock: took_over,
                file,
            },
        );
        if fresh && project.writable_project() {
            // 新项目：马上写出项目描述和空的导出记录
            project.with_state(|st| st.dirty_project = Some(Instant::now()));
            if let Ok(p) = project.shared.root.join(layout::EXPORTS_FILE)
                && let Ok(text) = pf::save_export_log(&ExportLogFile::new())
                && let Err(e) = fs.write_new_atomic(&p, text.into_bytes(), o()).wait()
                && !e.is_already_exists()
            {
                log::warn!("写不了导出记录：{e}");
            }
            if let Err(e) = project.flush() {
                return Err(OpenError::io(&e, "写不了项目描述"));
            }
        }
        let entry = (Arc::downgrade(&project.shared), Arc::downgrade(&project.owner));
        lock(&self.table().open).insert(pkg_key, entry);
        Ok(project)
    }

    /// 本进程里已经打开的这个项目。正在关闭时等它关完：关好了返回 None（重新打开），没关成（有内容写不进去）
    /// 时项目还开着，就给它。不等就打开会被自己的项目锁挡成只读，还可能读到没写完的内容。
    fn already_open(&self, pkg_key: &str) -> Result<Option<Project>, OpenError> {
        const POLL: Duration = Duration::from_millis(5);
        let mut closed_at: Option<Instant> = None;
        while let Some((shared, owner)) = self.table().get(pkg_key) {
            if !shared.is_closed() {
                match owner.upgrade() {
                    Some(owner) => {
                        let p = Project { shared, owner };
                        if !p.shared.closing() {
                            return Ok(Some(p));
                        }
                        drop(lock(&p.owner.close_lock));
                    }
                    // 最后一份刚被丢掉，正在收尾
                    None => std::thread::sleep(POLL),
                }
                continue;
            }
            if lock(&shared.lock).is_none() {
                break;
            }
            // 已经关了，但有一次改名还卡在系统里，项目锁要等它结束才放（见 `Shared::release_lock`）
            let since = *closed_at.get_or_insert_with(Instant::now);
            if since.elapsed() > self.fs.config().default_timeout {
                let e = IoError::new(ErrorKind::Timeout, Op::Lock, Some(shared.root.path().to_path_buf()), "");
                return Err(OpenError::io(&e, "这个项目上一次的写入还没有结束，请稍后再打开"));
            }
            std::thread::sleep(POLL);
        }
        Ok(None)
    }
}

/// 项目包里的一项报"不存在"时，核实它是真的没有，而不是整个项目包暂时不见了
/// （盘被拔掉、共享目录断开时，系统对里面的每个文件都报"不存在"）。
///
/// 从它的上一级往上找第一个列得出来的目录：里面确实没有这一项才返回 `Ok`；里面有、列目录出别的错、
/// 或者连项目包都不见了，都返回错误，调用方不能把它当成"还没有、可以新建"。
pub(crate) fn confirm_missing(fs: &Fs, path: &WritablePath) -> Result<(), IoError> {
    let gone = |detail: &str| {
        Err(IoError::new(ErrorKind::Offline, Op::ListDir, Some(path.as_path().to_path_buf()), detail.to_owned()))
    };
    let mut cur = path.clone();
    while let Some(parent) = cur.parent() {
        match fs.list_dir(&parent, Opts::default()).wait() {
            Ok(items) if items.iter().any(|i| Some(i.name.as_os_str()) == cur.file_name()) => {
                return gone("目录里有这一项，却打不开");
            }
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => cur = parent,
            Err(e) => return Err(e),
        }
    }
    gone("项目包暂时不见了")
}

fn new_project_file(name: String, source: PhotoSource) -> ProjectFile {
    ProjectFile {
        format: pf::PROJECT_FORMAT.to_owned(),
        format_version: pf::PROJECT_VERSION,
        upgraded_from: Vec::new(),
        id: crate::random_id(),
        name,
        created_at: time::now_rfc3339(),
        sources: if source.path.is_empty() { Vec::new() } else { vec![source] },
        photos: Vec::new(),
        settings: ProjectSettings::default(),
        extra: Default::default(),
    }
}

fn loose_source(path: Option<&Path>) -> PhotoSource {
    PhotoSource {
        kind: PhotoSourceKind::Files,
        path: path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        extra: Default::default(),
    }
}

/// 名字是不是项目包（以 `.shimmer` 结尾，不分大小写）。只看名字，不碰磁盘。
pub(crate) fn is_package(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(layout::PACKAGE_EXTENSION))
}

/// 比较路径用的键：统一分隔符、去掉末尾的分隔符；Windows 和 macOS 的文件系统默认不分大小写，转成小写。
pub(crate) fn path_key(p: &Path) -> String {
    let mut s = p.to_string_lossy().into_owned();
    if std::env::consts::OS == "windows" {
        s = s.replace('/', "\\");
    }
    while s.len() > 1 && (s.ends_with('\\') || s.ends_with('/')) && !s.ends_with(":\\") {
        s.pop();
    }
    if matches!(std::env::consts::OS, "windows" | "macos") { s.to_lowercase() } else { s }
}

/// 文件名里不能用的字符换成下划线，最长 60 个字符。
fn sanitize_name(name: &str) -> String {
    let mut s: String =
        name.chars()
            .map(|c| {
                if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                    '_'
                } else {
                    c
                }
            })
            .take(60)
            .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    if s.is_empty() { "项目".to_owned() } else { s }
}

// ---------------------------------------------------------------- 项目

pub(crate) struct State {
    pub(crate) file: ProjectFile,
    pub(crate) status: HashMap<String, (PhotoStatus, Option<ErrorKind>)>,
    /// 路径键 → 照片编号
    pub(crate) paths: HashMap<String, String>,
    /// 照片编号 → 在 `file.photos` 里的位置。照片只会往后加，不删不挪；上万张时不能逐张找
    pub(crate) index: HashMap<String, usize>,
    pub(crate) edits: HashMap<String, EditsSlot>,
    /// 已有 `photos/<编号>/` 目录的照片
    pub(crate) has_dir: HashSet<String>,
    pub(crate) dirty_project: Option<Instant>,
    pub(crate) dirty_photos: HashMap<String, Instant>,
    pub(crate) retry_after: Option<Instant>,
    /// 有保存失败还没告诉界面已经恢复
    pub(crate) save_failed: bool,
    /// 内容不合契约、没写进去的（不自动重试；再次改动、`flush`、关闭时再试）
    pub(crate) rejected: HashSet<save::Target>,
    added: Vec<String>,
    took_over_lock: bool,
}

impl State {
    pub(crate) fn photo(&self, id: &str) -> Option<&PhotoEntry> {
        self.file.photos.get(*self.index.get(id)?)
    }

    pub(crate) fn photo_mut(&mut self, id: &str) -> Option<&mut PhotoEntry> {
        self.file.photos.get_mut(*self.index.get(id)?)
    }

    /// 还没写进磁盘的：项目描述、照片编号（排好序）。先调 [`Shared::take_external_marks`]。
    pub(crate) fn unsaved(&self) -> (bool, Vec<String>) {
        let mut project = self.dirty_project.is_some();
        let mut photos: HashSet<&String> = self.dirty_photos.keys().collect();
        for t in &self.rejected {
            match t {
                save::Target::Project => project = true,
                save::Target::Photo(id) => _ = photos.insert(id),
            }
        }
        let mut photos: Vec<String> = photos.into_iter().cloned().collect();
        photos.sort();
        (project, photos)
    }
}

pub(crate) struct Shared {
    pub(crate) lib: Library,
    pub(crate) root: WritableRoot,
    pub(crate) read_only: Option<ReadOnlyInfo>,
    pub(crate) state: Mutex<State>,
    pub(crate) wake: Condvar,
    /// 保存一次只做一份，按顺序写
    pub(crate) save_lock: Mutex<()>,
    /// 上一次写项目描述（生成内容加写盘）用了多久，毫秒。扫描核对据此决定隔多久存一次
    pub(crate) project_save_ms: AtomicU64,
    /// 外部经共用的引擎改了文档、还没并进 `State::dirty_photos` 的照片（第一次改动的时刻）。
    /// 这把锁里面不再拿任何锁，所以拿着引擎锁时也可以记（见 `edits` 模块说明的锁顺序）。
    pub(crate) external_marks: Mutex<HashMap<String, Instant>>,
    listener: RwLock<Option<Listener>>,
    /// 照片所在的位置连不连得上。可以在拿着 `state` 时拿，反过来不行
    locations: Mutex<locations::Locations>,
    lock: Mutex<Option<ProjectLock>>,
    /// 正在关闭或已经关闭：修改都拒绝。只在拿着 `state` 的锁时改，所以拿着它判断时不会变；
    /// 关闭失败（有内容写不进去）时改回来
    closing: AtomicBool,
    /// 已经关闭：写完了、放掉了项目锁，之后一律不写盘。不用锁，拿着引擎锁时也可以看
    closed: AtomicBool,
    project_id: String,
}

/// 关闭之后再改时的说明。
pub(crate) const CLOSED_MESSAGE: &str = "项目已经关闭，改动不会再保存";

impl Shared {
    pub(crate) fn emit(&self, ev: ProjectEvent) {
        let l = self.listener.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(l) = l {
            l(ev);
        }
    }

    /// 是否拿着锁（没有锁时什么都不写）。
    pub(crate) fn locked_out(&self) -> bool {
        matches!(&self.read_only, Some(r) if r.reason == ReadOnlyKind::Locked)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// 正在关闭或已经关闭。
    pub(crate) fn closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    fn set_closing(&self, v: bool) {
        let _st = lock(&self.state);
        self.closing.store(v, Ordering::Release);
    }

    /// 放掉项目锁。项目包里还有卡住的改名时等它结束再放：它以后才落地，放早了会盖掉下一个持有者写的内容。
    fn release_lock(self: &Arc<Self>) {
        if !self.lib.fs.inner.commits.pending_under(self.root.path()) {
            if let Some(l) = lock(&self.lock).take() {
                l.release();
            }
            return;
        }
        log::warn!("项目关了，但还有一次改名卡在系统里，等它结束再放项目锁");
        let sh = self.clone();
        let wait = move || {
            while sh.lib.fs.inner.commits.pending_under(sh.root.path()) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if let Some(l) = lock(&sh.lock).take() {
                l.release();
            }
        };
        if let Err(e) = std::thread::Builder::new().name("shimmer-unlock".into()).spawn(wait) {
            log::error!("建不了等待改名结束的线程，项目锁要到程序退出才放：{:?}", e.kind());
        }
    }

    pub(crate) fn mark_project(&self, st: &mut State) {
        if self.read_only.is_none() {
            st.dirty_project.get_or_insert_with(Instant::now);
        }
    }

    pub(crate) fn mark_photo(&self, st: &mut State, id: &str) {
        if !self.locked_out() && !st.dirty_photos.contains_key(id) {
            st.dirty_photos.insert(id.to_owned(), Instant::now());
        }
    }

    /// 外部改了这张照片的文档：只记下来，由自动保存线程（或 `flush`、`close`）并进 `dirty_photos`。
    /// 不拿项目状态的锁，可以在拿着引擎锁时调用。
    pub(crate) fn mark_photo_external(&self, id: &str) {
        if !self.locked_out() {
            lock(&self.external_marks).entry(id.to_owned()).or_insert_with(Instant::now);
        }
    }

    /// 把外部记下的改动并进 `dirty_photos`（保留更早的时刻）。调用方拿着项目状态的锁。
    /// 只收编辑文件已读入且可写的照片：只读的（例如来自更新版本）即使被记了号也不写盘。
    pub(crate) fn take_external_marks(&self, st: &mut State) {
        for (id, t) in lock(&self.external_marks).drain() {
            if !matches!(st.edits.get(&id), Some(EditsSlot::Loaded(pe)) if pe.editable()) {
                continue;
            }
            let e = st.dirty_photos.entry(id).or_insert(t);
            *e = (*e).min(t);
        }
    }

    pub(crate) fn set_status(&self, st: &mut State, id: &str, status: PhotoStatus, reason: Option<ErrorKind>) {
        self.set_statuses(st, vec![id.to_owned()], status, reason);
    }

    /// 几张照片改成同一种状态；真正变了的合成一个事件。
    pub(crate) fn set_statuses(
        &self,
        st: &mut State,
        ids: Vec<String>,
        status: PhotoStatus,
        reason: Option<ErrorKind>,
    ) {
        let now = (status, reason);
        let mut changed: Vec<String> = ids
            .into_iter()
            // 没记过的照片当作正常
            .filter(|id| st.status.insert(id.clone(), now).unwrap_or((PhotoStatus::Ok, None)) != now)
            .collect();
        let project_id = self.project_id.clone();
        match changed.len() {
            0 => {}
            1 => self.emit(ProjectEvent::PhotoStatus { project_id, photo_id: changed.remove(0), status, reason }),
            _ => self.emit(ProjectEvent::PhotoStatuses { project_id, photo_ids: changed, status, reason }),
        }
    }
}

/// 拿着项目、负责收尾：最后一个 [`Project`] 放下时写完未保存的改动、停掉自动保存、释放锁。
struct Owner {
    shared: Arc<Shared>,
    saver: Mutex<Option<JoinHandle<()>>>,
    /// 关闭的全过程都拿着：后来的 `close` 等先来的写完再返回
    close_lock: Mutex<()>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        // 没有人能接着重试了，只能记日志。要知道写没写成，请先调 `Project::close`
        if let Err(e) = self.close(true) {
            log::error!("丢掉项目时{e}");
        }
    }
}

impl Owner {
    /// 返回 `Ok` 时改动都在磁盘上、项目锁已经放掉；几处同时关闭时后来的等先来的结束。
    /// 有内容写不进去时返回错误：`anyway` 为假时项目恢复成开着的样子（内容、项目锁、自动保存都在），
    /// 为真时照样关掉，那些内容就没了。
    fn close(&self, anyway: bool) -> Result<(), CloseError> {
        let sh = &self.shared;
        let _closing = lock(&self.close_lock);
        if sh.is_closed() {
            return Ok(());
        }
        sh.set_closing(true);
        sh.wake.notify_all();
        if let Some(t) = lock(&self.saver).take() {
            let _ = t.join();
        }
        let mut again = 2;
        loop {
            let r = save::save_due(sh, true);
            // 等正在写的 `flush` 写完再判断和放项目锁；之后的 `flush` 看到 closed，不再写盘
            let _order = lock(&sh.save_lock);
            let (unsaved_project, unsaved_photos) = {
                let mut st = lock(&sh.state);
                sh.take_external_marks(&mut st);
                if sh.locked_out() { (false, Vec::new()) } else { st.unsaved() }
            };
            let mut result = Ok(());
            if unsaved_project || !unsaved_photos.is_empty() {
                let error = match r {
                    // 写的时候又记下了新的改动（关闭之前就拿到引擎的一方）：再写一遍
                    Ok(_) if again > 0 => {
                        again -= 1;
                        continue;
                    }
                    Ok(_) => IoError::new(ErrorKind::Busy, Op::Write, None, "一直有新的改动"),
                    Err(e) => e,
                };
                let project_id = sh.project_id.clone();
                let e = CloseError { project_id, unsaved_project, unsaved_photos, error: (&error).into() };
                if !anyway {
                    log::error!("关闭项目时{e}：{error}。项目留着没关");
                    sh.set_closing(false);
                    *lock(&self.saver) = Project::spawn_saver(sh);
                    return Err(e);
                }
                result = Err(e);
            }
            sh.closed.store(true, Ordering::Release);
            sh.release_lock();
            return result;
        }
    }
}

/// 打开的项目。可以克隆，克隆的是同一个；最后一个放下时自动保存并释放锁（也可以调 [`Project::close`]）。
///
/// 只丢掉自己手里的这一份（`drop`）不等于已经关闭：扫描进行中时扫描线程也拿着一份，别处也可能还有克隆。
/// 要确定改动已经写完、项目锁已经放掉，请调 [`Project::close`]。
#[derive(Clone)]
pub struct Project {
    pub(crate) shared: Arc<Shared>,
    owner: Arc<Owner>,
}

impl std::fmt::Debug for Project {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Project({})", self.shared.project_id)
    }
}

impl Project {
    fn start(
        lib: Library,
        root: WritableRoot,
        lock: Option<ProjectLock>,
        read_only: Option<ReadOnlyInfo>,
        st: State,
    ) -> Self {
        let shared = Arc::new(Shared {
            lib,
            root,
            read_only,
            project_id: st.file.id.clone(),
            state: Mutex::new(st),
            wake: Condvar::new(),
            save_lock: Mutex::new(()),
            project_save_ms: AtomicU64::new(0),
            external_marks: Mutex::default(),
            listener: RwLock::new(None),
            locations: Mutex::default(),
            lock: Mutex::new(lock),
            closing: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });
        let saver = Mutex::new(Self::spawn_saver(&shared));
        let owner = Owner { shared: shared.clone(), saver, close_lock: Mutex::default() };
        Self { owner: Arc::new(owner), shared }
    }

    fn spawn_saver(shared: &Arc<Shared>) -> Option<JoinHandle<()>> {
        if shared.locked_out() {
            return None;
        }
        let s = shared.clone();
        std::thread::Builder::new().name("shimmer-autosave".into()).spawn(move || save::saver_loop(s)).ok()
    }

    pub(crate) fn with_state<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut lock(&self.shared.state))
    }

    fn writable_project(&self) -> bool {
        self.shared.read_only.is_none()
    }

    pub fn id(&self) -> &str {
        &self.shared.project_id
    }

    /// 项目包的位置。
    pub fn package(&self) -> &Path {
        self.shared.root.path()
    }

    pub fn read_only(&self) -> Option<&ReadOnlyInfo> {
        self.shared.read_only.as_ref()
    }

    /// 订阅事件（照片状态、保存失败）。只有一个订阅者，后设的替换先设的。
    pub fn on_event(&self, f: impl Fn(ProjectEvent) + Send + Sync + 'static) {
        *self.shared.listener.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
    }

    pub fn summary(&self) -> ProjectSummary {
        self.with_state(|st| ProjectSummary {
            id: st.file.id.clone(),
            name: st.file.name.clone(),
            read_only: self.shared.read_only.clone(),
            sources: st
                .file
                .sources
                .iter()
                .map(|s| SourceView {
                    kind: s.kind.clone(),
                    name: Path::new(&s.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                })
                .collect(),
            photo_count: st.file.photos.len(),
            photo_ids: st.file.photos.iter().map(|p| p.id.clone()).collect(),
            added: st.added.clone(),
            took_over_lock: st.took_over_lock,
            location: self.location(),
        })
    }

    /// 项目描述的当前内容（副本）。
    pub fn project_file(&self) -> ProjectFile {
        self.with_state(|st| st.file.clone())
    }

    /// 照片原图的位置（给缩略图、解码用；界面拿不到）。
    pub fn photo_path(&self, photo: &str) -> Option<SourcePath> {
        self.with_state(|st| st.photo(photo).map(|p| SourcePath::new(&p.path)))
    }

    /// 打开一张照片要用的：位置、记着的指纹、这个位置是不是已经知道连不上。
    pub fn photo_target(&self, photo: &str) -> Option<PhotoTarget> {
        self.with_state(|st| {
            let p = st.photo(photo)?;
            let offline = matches!(
                st.status.get(photo),
                Some((PhotoStatus::Offline, Some(ErrorKind::Offline | ErrorKind::Timeout)))
            );
            Some(PhotoTarget { src: SourcePath::new(&p.path), fingerprint: p.fingerprint.clone(), offline })
        })
    }

    /// 几张照片给界面的信息。不认识的编号跳过。会按需读入这些照片的编辑文件（读不了时照片照常列出）。
    pub fn describe(&self, ids: &[String]) -> Vec<PhotoView> {
        for id in ids {
            let _ = edits::ensure_loaded(&self.shared, id);
        }
        self.with_state(|st| ids.iter().filter_map(|id| self.view_of(st, id)).collect())
    }

    pub(crate) fn view_of(&self, st: &State, id: &str) -> Option<PhotoView> {
        let p = st.photo(id)?;
        let path = Path::new(&p.path);
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_uppercase()).unwrap_or_default();
        let kind = match classify_name(&file_name, false) {
            Some(EntryKind::Photo { raw: true }) => PhotoKind::Raw,
            _ => PhotoKind::Raster,
        };
        let (status, reason) = st.status.get(id).copied().unwrap_or((PhotoStatus::Ok, None));
        let v = edits::variants_of(&self.shared, st, id);
        Some(PhotoView {
            id: p.id.clone(),
            file_name,
            kind,
            format: ext,
            capture_time: p.fingerprint.capture_time.clone(),
            width: p.fingerprint.width,
            height: p.fingerprint.height,
            size_bytes: p.fingerprint.size,
            rating: p.rating,
            flag: p.flag.clone(),
            status,
            status_reason: reason,
            companion_id: st.companion_id(id).map(str::to_owned),
            edited: v.edited,
            active_variant: v.active,
            variants: v.variants,
            edits_read_only: v.read_only,
        })
    }

    fn photo_mut<'a>(st: &'a mut State, id: &str) -> Result<&'a mut PhotoEntry, ProjectError> {
        st.photo_mut(id).ok_or_else(|| ProjectError::unknown_photo(id))
    }

    fn check_project_writable(&self) -> Result<(), ProjectError> {
        match &self.shared.read_only {
            Some(r) => Err(ProjectError::new(ProjectErrorCode::ReadOnly, r.message.clone())),
            None => Ok(()),
        }
    }

    /// 改项目描述：只读或已经关闭时拒绝。关没关和改动在同一把锁里判断，所以改成功的一定赶得上关闭时的那次写盘。
    fn change_project<R>(&self, f: impl FnOnce(&mut State) -> Result<R, ProjectError>) -> Result<R, ProjectError> {
        self.check_project_writable()?;
        self.with_state(|st| {
            if self.shared.closing() {
                return Err(ProjectError::new(ProjectErrorCode::ReadOnly, CLOSED_MESSAGE));
            }
            f(st)
        })
    }

    /// 星级 0～5。配成一对的 RAW 和 JPEG 共用。
    pub fn set_rating(&self, photo: &str, rating: u8) -> Result<(), ProjectError> {
        if rating > 5 {
            return Err(ProjectError::new(ProjectErrorCode::InvalidValue, "星级应为 0～5"));
        }
        self.change_project(|st| {
            for id in st.both(photo) {
                let p = Self::photo_mut(st, &id)?;
                if p.rating != rating {
                    p.rating = rating;
                    self.shared.mark_project(st);
                }
            }
            Ok(())
        })
    }

    /// 旗标。配成一对的 RAW 和 JPEG 共用。
    pub fn set_flag(&self, photo: &str, flag: PhotoFlag) -> Result<(), ProjectError> {
        self.change_project(|st| {
            for id in st.both(photo) {
                let p = Self::photo_mut(st, &id)?;
                if p.flag != flag {
                    p.flag = flag.clone();
                    self.shared.mark_project(st);
                }
            }
            Ok(())
        })
    }

    /// 同一路径上的文件换了内容、用户确认"还是这张"：把指纹换成现在的，状态恢复正常，编辑保留。
    pub fn accept_replacement(&self, photo: &str) -> Result<(), ProjectError> {
        self.check_project_writable()?;
        let src = self.photo_path(photo).ok_or_else(|| ProjectError::unknown_photo(photo))?;
        let fp =
            self.shared.lib.fs.quick_fingerprint(&src, Opts::default()).wait().map_err(|e| ProjectError::io(&e))?;
        self.change_project(|st| {
            let p = Self::photo_mut(st, photo)?;
            p.fingerprint = merge_fingerprint(&p.fingerprint, fp);
            self.shared.mark_project(st);
            self.shared.set_status(st, photo, PhotoStatus::Ok, None);
            Ok(())
        })
    }

    /// 照片被移走或改名后，用户指出新的位置：指纹认得出是同一张（相同或很可能相同）才改路径。
    /// 返回比较的结论；认不出时不改，返回 `Different`。
    pub fn relink(&self, photo: &str, new_path: &SourcePath) -> Result<Identity, ProjectError> {
        self.check_project_writable()?;
        let stored = self
            .with_state(|st| st.photo(photo).map(|p| p.fingerprint.clone()))
            .ok_or_else(|| ProjectError::unknown_photo(photo))?;
        let fs = &self.shared.lib.fs;
        let check = fs.check_photo(new_path, &stored, Opts::default()).wait().map_err(|e| ProjectError::io(&e))?;
        let identity = match check.state {
            PhotoState::Online { identity } => identity,
            PhotoState::Replaced => Identity::Different,
            PhotoState::Offline { reason } | PhotoState::Unreadable { reason } => {
                return Err(ProjectError::io(&IoError::new(
                    reason,
                    Op::Fingerprint,
                    Some(new_path.as_path().to_path_buf()),
                    "",
                )));
            }
        };
        if identity != Identity::Different {
            fs.protect_source(new_path);
            self.change_project(|st| {
                let new_key = path_key(new_path.as_path());
                if st.paths.get(&new_key).is_some_and(|other| other != photo) {
                    return Err(ProjectError::new(ProjectErrorCode::InvalidValue, "新位置上的照片已经在项目里"));
                }
                let p = Self::photo_mut(st, photo)?;
                let old_key = path_key(Path::new(&p.path));
                p.path = new_path.as_path().to_string_lossy().into_owned();
                if let Some(cur) = check.current {
                    p.fingerprint = merge_fingerprint(&p.fingerprint, cur);
                }
                st.paths.remove(&old_key);
                st.paths.insert(new_key, photo.to_owned());
                self.shared.mark_project(st);
                self.shared.set_status(st, photo, PhotoStatus::Ok, None);
                Ok(())
            })?;
        }
        Ok(identity)
    }

    /// 加入一张照片（同一路径已在项目里时返回 None）。`as_source` 为真时同时登记为照片来源（散图）。
    pub(crate) fn add_photo(
        &self,
        src: &SourcePath,
        fp: shimmer_contract::project::Fingerprint,
        as_source: bool,
    ) -> Option<String> {
        let key = path_key(src.as_path());
        self.with_state(|st| {
            if st.paths.contains_key(&key) {
                return None;
            }
            Some(insert_photo(&self.shared, st, src.as_path(), fp, as_source))
        })
    }
    // ---------- 修法 ----------

    /// 一张照片的全部修法。
    pub fn variants(&self, photo: &str) -> Result<PhotoVariants, ProjectError> {
        edits::ensure_loaded(&self.shared, photo)?;
        Ok(self.with_state(|st| edits::variants_of(&self.shared, st, photo)))
    }

    /// 新建一种修法。`from` 给出时复制那种修法的当前编辑，否则从空白开始；新修法成为当前修法。
    pub fn create_variant(
        &self,
        photo: &str,
        from: Option<&str>,
        name: Option<String>,
    ) -> Result<VariantView, ProjectError> {
        edits::create_variant(&self.shared, photo, from, name)
    }

    /// 删掉一种修法（不能删最后一种）。删的是当前修法时，切到剩下的第一种。
    pub fn delete_variant(&self, photo: &str, variant: &str) -> Result<(), ProjectError> {
        edits::delete_variant(&self.shared, photo, variant)
    }

    /// 切换当前修法。
    pub fn set_active_variant(&self, photo: &str, variant: &str) -> Result<(), ProjectError> {
        edits::set_active(&self.shared, photo, variant)
    }

    pub fn rename_variant(&self, photo: &str, variant: &str, name: &str) -> Result<(), ProjectError> {
        edits::rename_variant(&self.shared, photo, variant, name)
    }

    /// 对一张照片的一种修法执行一条通用接口命令（JSON，见 `docs/03-规范/契约/通用操作接口.md`），返回回复的 JSON。
    /// `variant` 为 None 时用当前修法。改动会自动保存。
    pub fn edit(&self, photo: &str, variant: Option<&str>, request: &str) -> Result<String, ProjectError> {
        edits::handle(&self.shared, photo, variant, request)
    }

    /// 一种修法的文档引擎，给应用外壳的通用操作接口（`edit_command`）共用；与 [`Project::edit`] 是同一个引擎。
    ///
    /// 用法：锁住引擎执行命令，文档变了（`changed`）之后调用 [`Project::mark_edited`]，由自动保存在后台写盘。
    /// 拿到引擎的一方直接执行命令，这里拦不住，所以要说明用途：`for_edit` 为真（修改、撤销、重做）而只读
    /// （项目被另一个实例占用、这张照片的编辑文件来自更新版本）时返回 `readOnly`；只看（`for_edit` 为假）时照样给，
    /// 调用方只能在上面执行"看"类命令。编辑文件读不懂时返回 `editsUnreadable`，项目已关闭时返回 `readOnly`。
    pub fn engine(&self, photo: &str, variant: &str, for_edit: bool) -> Result<edits::SharedEngine, ProjectError> {
        edits::shared_engine(&self.shared, photo, variant, for_edit)
    }

    /// 经 [`Project::engine`] 拿到的引擎改了文档之后调用：约 [`AUTOSAVE_DELAY`] 后由后台写盘。
    /// 不拿项目的锁、不写盘，可以在拿着引擎锁时调用。项目被另一个实例占用时什么都不做。
    pub fn mark_edited(&self, photo: &str) {
        self.shared.mark_photo_external(photo);
    }

    /// 项目里有没有这张照片。
    pub fn has_photo(&self, photo: &str) -> bool {
        self.with_state(|st| st.index.contains_key(photo))
    }

    /// 一种修法的编辑文档（副本）。
    pub fn document(&self, photo: &str, variant: Option<&str>) -> Result<shimmer_contract::EditDocument, ProjectError> {
        edits::document(&self.shared, photo, variant)
    }

    // ---------- 扫描、缩略图、保存 ----------

    /// 扫描照片来源，核对每张照片的状态；新照片加入项目。结果通过 `sink` 分批送出，见 [`ProjectScanEvent`]。
    /// 返回的控制柄可以暂停、继续、取消。
    pub fn scan(
        &self,
        opts: crate::ScanOptions,
        sink: impl FnMut(ProjectScanEvent) + Send + 'static,
    ) -> crate::ScanControl {
        sync::start(self.clone(), opts, Box::new(sink))
    }

    /// 缩略图（阻塞，在后台线程里调）。`variant` 现在不起作用：按修法渲染要等内核（N06），先给原图的缩略图。
    pub fn thumbnail(&self, photo: &str, _variant: Option<&str>, long_edge: u32) -> Result<Thumbnail, ProjectError> {
        let thumbs = self
            .shared
            .lib
            .thumbs
            .clone()
            .ok_or_else(|| ProjectError::new(ProjectErrorCode::Io, "缩略图缓存没有接上"))?;
        let decoder = thumbs
            .decoder
            .clone()
            .ok_or_else(|| ProjectError::new(ProjectErrorCode::Io, "缩略图解码器还没有接上（等内核 N06）"))?;
        if long_edge == 0 || long_edge > 4096 {
            return Err(ProjectError::new(ProjectErrorCode::InvalidValue, "缩略图长边应为 1～4096"));
        }
        let PhotoTarget { src, fingerprint: mut fp, offline } =
            self.photo_target(photo).ok_or_else(|| ProjectError::unknown_photo(photo))?;
        let fs = &self.shared.lib.fs;
        if offline {
            // 这个位置已经知道连不上：只看缓存，不去等
            let key = ThumbCache::key(&fp, long_edge, decoder.version());
            let kept = if crate::fingerprint::is_pending(&fp) {
                None
            } else {
                thumbs.cache.get(&key, Opts::default()).wait().map_err(|e| ProjectError::io(&e))?
            };
            let gone = || IoError::new(ErrorKind::Offline, Op::Thumbnail, Some(src.as_path().to_path_buf()), "");
            return kept.ok_or_else(|| ProjectError::io(&gone()));
        }
        if crate::fingerprint::is_pending(&fp) {
            // 还没算快速哈希：先算（缓存的键要用）
            let cur = fs.quick_fingerprint(&src, Opts::default()).wait().map_err(|e| ProjectError::io(&e))?;
            fp = self.with_state(|st| {
                let merged = merge_fingerprint(&fp, cur);
                if let Ok(p) = Self::photo_mut(st, photo)
                    && compare(&p.fingerprint, &merged) != Identity::Different
                {
                    p.fingerprint = merged.clone();
                    self.shared.mark_project(st);
                }
                merged
            });
        }
        thumbs
            .cache
            .get_or_make(&src, &fp, long_edge, decoder, Opts::default())
            .wait()
            .map_err(|e| ProjectError::io(&e))
    }

    /// 马上写完所有未保存的改动。正在写的那一次也会等它写完。返回 `Ok` 就是全都在磁盘上了；
    /// 已经关闭、还有没写进去的改动时返回错误。
    pub fn flush(&self) -> Result<(), IoError> {
        save::save_due(&self.shared, true).map(|_| ())
    }

    /// 有没有还没开始写盘的改动。**写盘一开始就变成 `false`**（写失败会变回来），
    /// 所以不能用它判断"已经写到磁盘上了"；要确定写完请用 [`Project::flush`] 或 [`Project::close`]。
    pub fn has_unsaved(&self) -> bool {
        self.with_state(|st| {
            self.shared.take_external_marks(st);
            st.dirty_project.is_some() || !st.dirty_photos.is_empty() || !st.rejected.is_empty()
        })
    }

    /// 关闭：写完未保存的改动、停掉自动保存、释放锁。之后这个项目（和它的克隆）不再写盘，修改都返回 `readOnly`。
    /// 别处正在关闭时等它结束再返回。不能在事件回调里调用（会死锁）。
    ///
    /// 有内容写不进去时返回错误，**项目还开着**：内容还在内存里、还能改、自动保存继续重试，可以过一会儿再关；
    /// 用户决定放弃这些内容时用 [`Project::close_anyway`]。
    pub fn close(&self) -> Result<(), CloseError> {
        self.owner.close(false)
    }

    /// 再写一次，然后不管写没写成都关掉。返回错误时，里面列出的内容丢了。
    /// 有一次改名卡在系统里时，项目锁等它结束才放（免得它晚到、盖掉下一个持有者写的内容）。
    pub fn close_anyway(&self) -> Result<(), CloseError> {
        self.owner.close(true)
    }

    /// 正在关闭：已经开始、还没关完。这时修改都返回 `readOnly`；关完后 [`Project::is_closed`] 变成真，
    /// 关不成（有内容写不进去）时两个都是假。要重新打开正在关闭的项目，直接用 [`Library`] 打开同一个项目包，它会等。
    /// 不拿任何锁，拿着引擎锁时也可以调。
    pub fn is_closing(&self) -> bool {
        self.shared.closing() && !self.shared.is_closed()
    }

    /// 已经关闭，不再写盘。不拿任何锁，拿着引擎锁时也可以调。
    pub fn is_closed(&self) -> bool {
        self.shared.is_closed()
    }
}

/// 新照片加入项目描述（调用方已确认路径不在项目里）。
pub(crate) fn insert_photo(
    sh: &Shared,
    st: &mut State,
    path: &Path,
    fp: shimmer_contract::project::Fingerprint,
    as_source: bool,
) -> String {
    let mut id = crate::ids::short_random_id();
    while st.index.contains_key(&id) {
        id = crate::ids::short_random_id();
    }
    let key = path_key(path);
    st.index.insert(id.clone(), st.file.photos.len());
    st.file.photos.push(PhotoEntry {
        id: id.clone(),
        path: path.to_string_lossy().into_owned(),
        fingerprint: fp,
        companion: None,
        rating: 0,
        flag: PhotoFlag::None,
        extra: Default::default(),
    });
    if as_source && !st.file.sources.iter().any(|s| path_key(Path::new(&s.path)) == key) {
        st.file.sources.push(loose_source(Some(path)));
    }
    st.paths.insert(key, id.clone());
    sh.mark_project(st);
    id
}

/// 用新算的指纹更新旧的：大小、时间、哈希取新的；拍摄信息新的没有时保留旧的；不认识的字段保留。
pub(crate) fn merge_fingerprint(
    old: &shimmer_contract::project::Fingerprint,
    new: shimmer_contract::project::Fingerprint,
) -> shimmer_contract::project::Fingerprint {
    let mut out = new;
    out.capture_time = out.capture_time.or_else(|| old.capture_time.clone());
    out.camera = out.camera.or_else(|| old.camera.clone());
    out.width = out.width.or(old.width);
    out.height = out.height.or(old.height);
    if out.full_hash.is_none()
        && out.size == old.size
        && out.quick_hash == old.quick_hash
        && out.modified_at == old.modified_at
    {
        out.full_hash = old.full_hash.clone();
    }
    let mut extra = old.extra.clone();
    extra.extend(out.extra);
    out.extra = extra;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 名字清理() {
        assert_eq!(sanitize_name("a:b*c?"), "a_b_c_");
        assert_eq!(sanitize_name("旅行. "), "旅行");
        assert_eq!(sanitize_name(""), "项目");
    }

    #[test]
    fn 路径键() {
        let a = path_key(Path::new("X:/照片/旅行/"));
        let b = path_key(Path::new("X:/照片/旅行"));
        assert_eq!(a, b);
    }
}
