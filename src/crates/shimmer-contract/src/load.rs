//! 带版本的文件在内存里的读写：检查种类和版本、必要时升级、按固定格式写出。
//!
//! 本包不碰磁盘（磁盘读写、自动保存在 N07）；这里只处理文本。

use crate::document::{EDIT_FORMAT, EDIT_VERSION, EditDocument};
use crate::error::{CommandError, ErrorCode};
use crate::json::{from_value, parse_value, to_canonical_json};
use crate::version::{Access, Compat, FormatVersion, MIGRATIONS, Migration, ReadOnlyReason, prepare};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// 读入的结果。
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded<T> {
    pub value: T,
    /// 能不能改。来自更新版本的文件是只读的。
    pub access: Access,
    /// 升级前的版本；没有升级时为 `None`。
    pub upgraded_from: Option<FormatVersion>,
}

/// 读一份带 `format` 和 `formatVersion` 的文件。
///
/// `nested` 在类型化之前处理文件里嵌套的其他带版本的对象（例如照片编辑文件里的编辑文档），
/// 返回其中最严格的访问权限。
pub(crate) fn load_versioned<T: DeserializeOwned>(
    text: &str,
    format: &str,
    current: FormatVersion,
    migrations: &[Migration],
    nested: impl FnOnce(&mut Map<String, Value>, &[Migration]) -> Result<Access, CommandError>,
) -> Result<Loaded<T>, CommandError> {
    let value = parse_value(text)?;
    let Value::Object(map) = value else {
        return Err(CommandError::new(ErrorCode::InvalidDocument, "文件的最外层应是对象"));
    };
    let newer_major = map
        .get("formatVersion")
        .and_then(Value::as_str)
        .and_then(FormatVersion::parse)
        .is_some_and(|v| v.compat(current) == Compat::NewerMajor);
    let mut prepared = prepare(map, format, current, migrations)?;
    let nested_access = nested(&mut prepared.map, migrations)?;
    let value = from_value::<T>(Value::Object(prepared.map), ErrorCode::InvalidDocument)
        .map_err(|e| if newer_major { CommandError { code: ErrorCode::UnsupportedVersion, ..e } } else { e })?;
    let access = if prepared.access.is_read_only() { prepared.access } else { nested_access };
    Ok(Loaded { value, access, upgraded_from: prepared.upgraded_from })
}

/// 读编辑文档（用本程序登记的升级步骤）。
pub fn load_edit_document(text: &str) -> Result<Loaded<EditDocument>, CommandError> {
    load_edit_document_with(text, MIGRATIONS)
}

/// 读编辑文档，用给定的升级步骤（测试用"旧版本"时用它）。
pub fn load_edit_document_with(text: &str, migrations: &[Migration]) -> Result<Loaded<EditDocument>, CommandError> {
    load_versioned(text, EDIT_FORMAT, EDIT_VERSION, migrations, |_, _| Ok(Access::Editable))
}

/// 处理嵌套在别的文件里的一份编辑文档（JSON 对象）：检查版本、必要时升级。返回它的访问权限。
pub(crate) fn prepare_nested_document(value: &mut Value, migrations: &[Migration]) -> Result<Access, CommandError> {
    let Value::Object(map) = std::mem::take(value) else {
        return Err(CommandError::new(ErrorCode::InvalidDocument, "编辑文档应是对象"));
    };
    let prepared = prepare(map, EDIT_FORMAT, EDIT_VERSION, migrations)?;
    *value = Value::Object(prepared.map);
    Ok(prepared.access)
}

/// 按固定格式写出编辑文档。来自更新版本的文档不能写回，返回 `readOnly`。
pub fn save_edit_document(doc: &EditDocument) -> Result<String, CommandError> {
    save_versioned(doc, doc.format_version, EDIT_VERSION)
}

/// 写出带版本的文件；版本比程序新时拒绝。
pub(crate) fn save_versioned<T: Serialize>(
    value: &T,
    version: FormatVersion,
    current: FormatVersion,
) -> Result<String, CommandError> {
    match version.compat(current) {
        Compat::Current => Ok(to_canonical_json(value)),
        Compat::NewerMinor | Compat::NewerMajor => Err(read_only_error(ReadOnlyReason::NewerVersion)),
        Compat::Older => Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            format!("内存里的对象是旧版本 {version}，应先升级到 {current} 再写出"),
        )),
    }
}

pub(crate) fn read_only_error(reason: ReadOnlyReason) -> CommandError {
    let message = match reason {
        ReadOnlyReason::NewerVersion => "文档来自更新版本的浮光，只能查看，不能修改和保存",
        ReadOnlyReason::InvalidDocument => "文档内容不符合契约，只能查看，不能修改和保存",
        ReadOnlyReason::ProjectLocked => "项目正在另一个窗口中打开，这里只能查看，不能修改和保存",
    };
    CommandError::new(ErrorCode::ReadOnly, message)
        .with_arg("reason", serde_json::to_value(reason).unwrap_or(Value::Null))
}
