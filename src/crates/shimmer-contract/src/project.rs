//! 工程文件（契约"工程文件" v1.0，计划 2.4 第 15、16 条）。
//!
//! 沿用 `IO-20261216-01` 5.2 的项目包结构：
//!
//! ```text
//! <名称>.shimmer/
//! ├── project.json               项目描述      ProjectFile
//! ├── exports.json               导出记录      ExportLogFile
//! └── photos/<照片编号>/
//!     ├── edit.json              编辑文件      PhotoEditsFile（当前修法和其他修法，各是一份编辑文档）
//!     ├── intents.json           对话与意图记录（文件名保留，格式到 N15 再定）
//!     └── assets/<sha256>.<扩展名>  资产：位图蒙版、像素图层的图像、液化笔画等
//! ```
//!
//! 每个文件各带格式版本。版本比程序新的文件只读、不写回；其余文件照常工作。
//! 磁盘读写、自动保存、照片指纹的计算在 N07；本模块只定格式和内存里的读写。
//! 项目包里有照片路径和编辑内容，只存在本机；日志不记录这些内容。

use crate::document::{AssetRef, EditDocument};
use crate::error::{CommandError, ErrorCode};
use crate::json::Extra;
use crate::load::{Loaded, load_versioned, prepare_nested_document, save_versioned};
use crate::open_str_enum;
use crate::version::{Access, FormatVersion, MIGRATIONS, Migration};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 项目包里的固定文件名和目录名。
pub mod layout {
    use crate::document::AssetRef;

    /// 项目包目录的扩展名。
    pub const PACKAGE_EXTENSION: &str = "shimmer";
    pub const PROJECT_FILE: &str = "project.json";
    pub const EXPORTS_FILE: &str = "exports.json";
    pub const PHOTOS_DIR: &str = "photos";
    pub const EDIT_FILE: &str = "edit.json";
    /// 对话与意图记录，格式到 N15 再定。
    pub const INTENTS_FILE: &str = "intents.json";
    pub const ASSETS_DIR: &str = "assets";

    /// 照片目录相对项目包的路径（`/` 分隔）。
    pub fn photo_dir(photo_id: &str) -> String {
        format!("{PHOTOS_DIR}/{photo_id}")
    }

    /// 资产相对项目包的路径（`/` 分隔）；资产引用写法不对时返回 `None`。
    pub fn asset_path(photo_id: &str, asset: &AssetRef) -> Option<String> {
        Some(format!("{PHOTOS_DIR}/{photo_id}/{ASSETS_DIR}/{}", asset.file_name()?))
    }
}

pub const PROJECT_FORMAT: &str = "shimmer.project";
pub const PROJECT_VERSION: FormatVersion = FormatVersion::new(1, 0);
pub const PHOTO_EDITS_FORMAT: &str = "shimmer.photoEdits";
pub const PHOTO_EDITS_VERSION: FormatVersion = FormatVersion::new(1, 0);
pub const EXPORT_LOG_FORMAT: &str = "shimmer.exports";
pub const EXPORT_LOG_VERSION: FormatVersion = FormatVersion::new(1, 0);

// ---------------------------------------------------------------- 项目描述

/// 项目描述 `project.json`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    /// 固定为 `"shimmer.project"`。
    pub format: String,
    pub format_version: FormatVersion,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upgraded_from: Vec<FormatVersion>,
    /// 项目编号（建立时随机生成，与路径无关）。
    pub id: String,
    pub name: String,
    /// 建立时间，RFC 3339（UTC），如 `2026-12-16T08:00:00Z`。
    pub created_at: String,
    /// 照片来源：打开的文件夹或单张照片。
    #[serde(default)]
    pub sources: Vec<PhotoSource>,
    #[serde(default)]
    pub photos: Vec<PhotoEntry>,
    /// 项目设置（各需求按需增加字段）。
    #[serde(default)]
    pub settings: ProjectSettings,
    #[serde(flatten)]
    pub extra: Extra,
}

open_str_enum! {
    /// 照片来源的种类：folder 文件夹，files 单张照片。
    PhotoSourceKind {
        Folder = "folder",
        Files = "files",
    }
}

/// 照片来源。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhotoSource {
    pub kind: PhotoSourceKind,
    /// 绝对路径（本机路径、映射盘符或 `\\` 网络路径）。
    pub path: String,
    #[serde(flatten)]
    pub extra: Extra,
}

open_str_enum! {
    /// 旗标：none 无，pick 选用，reject 排除。
    PhotoFlag {
        None = "none",
        Pick = "pick",
        Reject = "reject",
    }
}

impl PhotoFlag {
    fn default_value() -> Self {
        Self::None
    }

    fn is_none_value(&self) -> bool {
        *self == Self::None
    }
}

/// 项目里的一张照片。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhotoEntry {
    /// 照片编号（加入项目时随机分配，与路径无关），也是 `photos/<编号>/` 的目录名。
    pub id: String,
    /// 原图的绝对路径（最后一次找到它的位置）。
    pub path: String,
    /// 指纹：找不到文件或文件被替换时靠它重新关联。
    pub fingerprint: Fingerprint,
    /// 同时拍出的配对文件（RAW + JPEG 中的另一个）的绝对路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion: Option<String>,
    /// 星级 0～5。
    #[serde(default)]
    pub rating: u8,
    #[serde(default = "PhotoFlag::default_value", skip_serializing_if = "PhotoFlag::is_none_value")]
    pub flag: PhotoFlag,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 照片指纹（`IO-20261216-01` 5.3）。各项的算法在 N07 定。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Fingerprint {
    /// 文件大小（字节）。
    pub size: u64,
    /// 文件修改时间，RFC 3339。
    pub modified_at: String,
    /// 快速哈希（文件头尾各取一段）。
    pub quick_hash: String,
    /// 完整哈希（后台计算，算完之前省略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_hash: Option<String>,
    /// 拍摄时间（照片元数据，原样）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_time: Option<String>,
    /// 机型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    /// 摆正后的像素宽高。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 项目设置。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSettings {
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------- 照片编辑文件

/// 一张照片的编辑文件 `photos/<编号>/edit.json`：当前修法和其他修法（虚拟副本）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhotoEditsFile {
    /// 固定为 `"shimmer.photoEdits"`。
    pub format: String,
    pub format_version: FormatVersion,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upgraded_from: Vec<FormatVersion>,
    pub photo_id: String,
    /// 当前显示的修法的编号。
    pub active_variant: String,
    /// 全部修法，至少一种。
    pub variants: Vec<Variant>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 一种修法。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Variant {
    pub id: String,
    pub name: String,
    /// 编辑文档（带自己的格式版本）。
    pub document: EditDocument,
    #[serde(flatten)]
    pub extra: Extra,
}

impl PhotoEditsFile {
    /// 新照片：一种修法，空的编辑文档。
    pub fn new(photo_id: &str) -> Self {
        Self {
            format: PHOTO_EDITS_FORMAT.to_owned(),
            format_version: PHOTO_EDITS_VERSION,
            upgraded_from: Vec::new(),
            photo_id: photo_id.to_owned(),
            active_variant: "v1".to_owned(),
            variants: vec![Variant {
                id: "v1".to_owned(),
                name: "修法 1".to_owned(),
                document: EditDocument::new(),
                extra: Extra::new(),
            }],
            extra: Extra::new(),
        }
    }

    /// 全部资产引用（去重前）。
    pub fn asset_refs(&self) -> Vec<&AssetRef> {
        self.variants.iter().flat_map(|v| v.document.asset_refs()).collect()
    }
}

// ---------------------------------------------------------------- 导出记录

/// 导出记录 `exports.json`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportLogFile {
    /// 固定为 `"shimmer.exports"`。
    pub format: String,
    pub format_version: FormatVersion,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upgraded_from: Vec<FormatVersion>,
    #[serde(default)]
    pub records: Vec<ExportRecord>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_str_enum! {
    /// 导出的文件格式。
    ExportFileFormat {
        Jpeg = "jpeg",
        Png = "png",
        Tiff = "tiff",
        Webp = "webp",
    }
}

open_str_enum! {
    /// 导出时怎么定成片尺寸：original 原尺寸，longEdge 按长边，shortEdge 按短边，percent 按百分比。
    ExportSizeMode {
        Original = "original",
        LongEdge = "longEdge",
        ShortEdge = "shortEdge",
        Percent = "percent",
    }
}

open_str_enum! {
    /// 输出锐化的强度：off 关闭，low 低，medium 中，high 高。
    ExportSharpenLevel {
        Off = "off",
        Low = "low",
        Medium = "medium",
        High = "high",
    }
}

open_str_enum! {
    /// 输出锐化针对的用途：screen 屏幕，print 打印。
    ExportSharpenMedium {
        Screen = "screen",
        Print = "print",
    }
}

open_str_enum! {
    /// 成片里保留哪些拍摄信息：all 全部，shooting 只留拍摄参数，none 不保留。
    ExportMetadata {
        All = "all",
        Shooting = "shooting",
        None = "none",
    }
}

open_str_enum! {
    /// TIFF 的压缩方式：none 不压缩，deflate 无损压缩。
    ExportCompression {
        None = "none",
        Deflate = "deflate",
    }
}

/// 一次导出。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportRecord {
    pub id: String,
    pub photo_id: String,
    pub variant_id: String,
    /// 导出时间，RFC 3339（UTC）。
    pub exported_at: String,
    /// 导出文件的绝对路径。
    pub path: String,
    pub file_format: ExportFileFormat,
    /// 成片的像素宽（≥1）；省略表示旧记录，不知道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// 成片的像素高（≥1）；省略表示旧记录，不知道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// 缩放方式；省略时有 `longEdge` 按长边，否则原尺寸。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_mode: Option<ExportSizeMode>,
    /// 像素数或百分比，看 `sizeMode`；原尺寸时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_value: Option<u32>,
    /// 长边像素；省略表示原尺寸。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_edge: Option<u32>,
    /// 是否允许放大；省略表示 `false`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enlarge: Option<bool>,
    /// 有损格式的质量 1～100。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u8>,
    /// 是否无损，只对 WebP 有意义；省略时有 `quality` 为有损，否则无损。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lossless: Option<bool>,
    /// 压缩方式，只对 TIFF 有意义；省略表示旧记录，不知道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<ExportCompression>,
    /// 输出色彩空间名称，如 `sRGB`。
    pub color_space: String,
    /// 每通道位数：8 或 16。
    pub bit_depth: u8,
    /// 输出锐化的强度；省略表示旧记录，不知道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpen_level: Option<ExportSharpenLevel>,
    /// 输出锐化针对的用途；省略表示锐化关闭，或旧记录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpen_medium: Option<ExportSharpenMedium>,
    /// 拍摄信息保留哪一档；省略表示旧记录，不知道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ExportMetadata>,
    /// 内核的渲染版本号（N06）：算法改动让结果变化时升级。
    pub render_version: String,
    /// 导出时编辑文档的 SHA-256（`sha256:` 加十六进制），用来判断导出之后有没有再改过。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_hash: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl ExportLogFile {
    pub fn new() -> Self {
        Self {
            format: EXPORT_LOG_FORMAT.to_owned(),
            format_version: EXPORT_LOG_VERSION,
            upgraded_from: Vec::new(),
            records: Vec::new(),
            extra: Extra::new(),
        }
    }
}

impl Default for ExportLogFile {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- 读写

/// 读项目描述。
pub fn load_project(text: &str) -> Result<Loaded<ProjectFile>, CommandError> {
    load_project_with(text, MIGRATIONS)
}

pub fn load_project_with(text: &str, migrations: &[Migration]) -> Result<Loaded<ProjectFile>, CommandError> {
    let loaded: Loaded<ProjectFile> =
        load_versioned(text, PROJECT_FORMAT, PROJECT_VERSION, migrations, |_, _| Ok(Access::Editable))?;
    check_project(&loaded.value)?;
    Ok(loaded)
}

/// 写项目描述。来自更新版本时拒绝。
pub fn save_project(p: &ProjectFile) -> Result<String, CommandError> {
    check_project(p)?;
    save_versioned(p, p.format_version, PROJECT_VERSION)
}

fn check_project(p: &ProjectFile) -> Result<(), CommandError> {
    let mut ids = std::collections::BTreeSet::new();
    for (i, photo) in p.photos.iter().enumerate() {
        crate::validate::check_id(&photo.id).map_err(|e| e.with_field(format!("photos[{i}].id")))?;
        if !ids.insert(photo.id.as_str()) {
            return Err(CommandError::new(ErrorCode::DuplicateId, format!("照片编号 {} 重复", photo.id))
                .with_field(format!("photos[{i}].id")));
        }
        if photo.rating > 5 {
            return Err(
                CommandError::new(ErrorCode::InvalidValue, "星级应为 0～5").with_field(format!("photos[{i}].rating"))
            );
        }
    }
    Ok(())
}

/// 读照片编辑文件。里面的每份编辑文档也各自检查版本、必要时升级；任何一份来自更新版本，整个文件只读。
pub fn load_photo_edits(text: &str) -> Result<Loaded<PhotoEditsFile>, CommandError> {
    load_photo_edits_with(text, MIGRATIONS)
}

pub fn load_photo_edits_with(text: &str, migrations: &[Migration]) -> Result<Loaded<PhotoEditsFile>, CommandError> {
    let loaded: Loaded<PhotoEditsFile> =
        load_versioned(text, PHOTO_EDITS_FORMAT, PHOTO_EDITS_VERSION, migrations, |map, migrations| {
            let mut access = Access::Editable;
            if let Some(Value::Array(variants)) = map.get_mut("variants") {
                for (i, variant) in variants.iter_mut().enumerate() {
                    if let Some(doc) = variant.get_mut("document") {
                        let a = prepare_nested_document(doc, migrations)
                            .map_err(|e| e.in_field(&format!("variants[{i}].document")))?;
                        if a.is_read_only() && !access.is_read_only() {
                            access = a;
                        }
                    }
                }
            }
            Ok(access)
        })?;
    check_photo_edits(&loaded.value)?;
    Ok(loaded)
}

/// 写照片编辑文件。文件或其中任何一份编辑文档来自更新版本时拒绝。
pub fn save_photo_edits(f: &PhotoEditsFile) -> Result<String, CommandError> {
    check_photo_edits(f)?;
    for v in &f.variants {
        crate::load::save_edit_document(&v.document)?;
    }
    save_versioned(f, f.format_version, PHOTO_EDITS_VERSION)
}

fn check_photo_edits(f: &PhotoEditsFile) -> Result<(), CommandError> {
    if f.variants.is_empty() {
        return Err(CommandError::new(ErrorCode::InvalidDocument, "至少要有一种修法").with_field("variants"));
    }
    let mut ids = std::collections::BTreeSet::new();
    for (i, v) in f.variants.iter().enumerate() {
        if !ids.insert(v.id.as_str()) {
            return Err(CommandError::new(ErrorCode::DuplicateId, format!("修法编号 {} 重复", v.id))
                .with_field(format!("variants[{i}].id")));
        }
    }
    if !ids.contains(f.active_variant.as_str()) {
        return Err(CommandError::new(ErrorCode::InvalidDocument, "activeVariant 不是任何一种修法的编号")
            .with_field("activeVariant"));
    }
    Ok(())
}

/// 读导出记录。
pub fn load_export_log(text: &str) -> Result<Loaded<ExportLogFile>, CommandError> {
    load_export_log_with(text, MIGRATIONS)
}

pub fn load_export_log_with(text: &str, migrations: &[Migration]) -> Result<Loaded<ExportLogFile>, CommandError> {
    let loaded: Loaded<ExportLogFile> =
        load_versioned(text, EXPORT_LOG_FORMAT, EXPORT_LOG_VERSION, migrations, |_, _| Ok(Access::Editable))?;
    check_export_log(&loaded.value)?;
    Ok(loaded)
}

/// 写导出记录。来自更新版本时拒绝。
pub fn save_export_log(f: &ExportLogFile) -> Result<String, CommandError> {
    check_export_log(f)?;
    save_versioned(f, f.format_version, EXPORT_LOG_VERSION)
}

fn check_export_log(f: &ExportLogFile) -> Result<(), CommandError> {
    for (i, r) in f.records.iter().enumerate() {
        let bad = |field: &str, why: &str| {
            CommandError::new(ErrorCode::InvalidValue, why.to_owned()).with_field(format!("records[{i}].{field}"))
        };
        if r.quality.is_some_and(|q| !(1..=100).contains(&q)) {
            return Err(bad("quality", "有损格式的质量应为 1～100"));
        }
        if r.width == Some(0) {
            return Err(bad("width", "成片的宽应大于 0"));
        }
        if r.height == Some(0) {
            return Err(bad("height", "成片的高应大于 0"));
        }
        if r.long_edge == Some(0) {
            return Err(bad("longEdge", "长边应大于 0"));
        }
        if r.bit_depth != 8 && r.bit_depth != 16 {
            return Err(bad("bitDepth", "每通道位数应为 8 或 16"));
        }
    }
    Ok(())
}
