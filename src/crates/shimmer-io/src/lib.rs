//! 文件访问层与项目包（N07，`IO-20261216-02`）。设计说明见 `docs/02-设计/IO-文件访问与项目包.md`。
//!
//! 铁律 1：任何代码路径都不得写入、覆盖、移动或删除用户的原始照片。这里的做法是
//! **只有一个地方能碰文件**（[`Fs`]），而它对照片只开放"读"：
//! - 照片和照片文件夹是 [`SourcePath`]，写类操作不接受它，写错地方编译不过；
//! - 程序自己能写的只有项目包和缓存（[`WritableRoot`]），以及只能新建、不覆盖的导出位置（[`ExportDir`]）；
//! - 登记过的照片文件夹里，任何写入在运行时也会被拒绝（防止有人把可写目录建在照片文件夹里）。
//!
//! 共享目录的防崩溃规则（`IO-20261216-01` 5.4）：所有访问都在后台、有超时、可取消；不做内存映射；
//! 错误分类（[`ErrorKind`]）；任何文件错误都不会让程序退出。
//!
//! 项目包（[project]）：文件夹 → 项目、自动保存、多种修法、版本；文件格式来自契约（shimmer-contract）。
//!
//! 平台无关：平台的系统错误码表由 `shimmer-platform` 提供，应用启动时通过 [`FsConfig::os_error_classifier`] 装上；
//! 判断"隐藏"属性的办法也一样（[`FsConfig::hidden_attribute`]）。
pub mod backend;
mod commit;
mod error;
mod export;
pub mod fingerprint;
mod fs;
mod ids;
mod location;
pub mod lock;
mod pathtag;
mod pool;
pub mod project;
pub mod scan;
mod task;
pub mod thumbcache;
pub mod time;

pub use error::{ErrorKind, IoError, IoErrorView, Op, OsErrorClassifier, classify_io_kind};
pub use export::{EXPORT_TEMP_PREFIX, ExportFile, ExportHooks, FreeSpace, RenameNoReplace};
pub use fingerprint::{Fingerprint, Identity, PhotoCheck, PhotoState};
pub use fs::{DirItem, FileKind, FileMeta, Fs, FsConfig, Opts, TEMP_SUFFIX};
pub use ids::random_id;
pub use location::{ExportDir, ExportPath, Readable, RootKind, SourcePath, WritablePath, WritableRoot};
pub use lock::{LockInfo, LockOutcome, ProjectLock};
pub use pathtag::PathTag;
pub use project::{
    CloseError, Library, LibraryConfig, PhotoStatus, PhotoView, Project, ProjectEvent, ProjectScanEvent, ProjectSummary,
};
pub use scan::{EntryKind, Scan, ScanControl, ScanEntry, ScanEvent, ScanOptions};
pub use task::{CancelToken, Ctx, IoTask};
pub use thumbcache::{SourceReader, ThumbCache, ThumbFormat, Thumbnail, ThumbnailDecoder};
