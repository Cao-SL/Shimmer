//! 结构化的错误和提示（契约 2.4 第 13 条）：错误码、出错的字段、可翻译的参数，外加一句中文说明。
//!
//! 界面按 `code` + `args` 翻译成用户的语言；`message` 是给开发者和日志看的默认中文说明。
//! 日志只记错误码和操作类型名，不记文档内容（隐私，见契约说明）。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// 错误码。新增错误码属于向后兼容的新增（次版本）；调用方遇到不认识的错误码按"失败"处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// 不是合法的 JSON。
    InvalidJson,
    /// JSON 在中途结束（文件被截断）。
    TruncatedJson,
    /// 嵌套过深。
    TooDeep,
    /// 命令的形状不对：未知命令、缺字段、多字段、类型不对。
    InvalidCommand,
    /// 文件种类不对（`format` 字段）。
    WrongFormat,
    /// 版本不受支持：太新且读不了，或者太旧且没有升级步骤。
    UnsupportedVersion,
    /// 文档只读（来自更新的版本或内容不合规），不能修改和保存。
    ReadOnly,
    /// 文档的内容不符合契约。
    InvalidDocument,
    /// 找不到图层。
    UnknownLayer,
    /// 编号重复。
    DuplicateId,
    /// 编号的写法不对。
    InvalidId,
    /// 基础调整图层不能删除、移动、加蒙版或改不透明度和混合模式。
    BaseLayerLocked,
    /// 命令和图层的种类不匹配（例如给像素图层设置调整）。
    LayerKindMismatch,
    /// 操作类型没有登记。
    UnknownOperationType,
    /// 这种操作不能放在这种图层里，或不能放在带蒙版的图层里。
    OperationNotAllowed,
    /// 找不到操作。
    OperationNotFound,
    /// 同一个调整图层里同一种调整已经有一份。
    DuplicateOperation,
    /// 参数没有登记。
    UnknownParam,
    /// 参数的类型不对。
    ParamTypeMismatch,
    /// 参数超出硬范围。
    ParamOutOfRange,
    /// 数字不是有限值。
    NotFinite,
    /// 取值不在登记的取值里（混合模式、蒙版种类等）或不合法。
    InvalidValue,
    /// 像素图层必须引用一份图像资产。
    PixelAssetRequired,
    /// 资产引用不合法（哈希或格式）。
    InvalidAsset,
    /// 图层位置不合法。
    InvalidIndex,
    /// 合成一步的命令里只能放修改命令。
    NotEditCommand,
    /// 已经撤销到头。
    NothingToUndo,
    /// 没有可重做的步骤。
    NothingToRedo,
    /// 这条命令还没有实现（例如内核尚未接入时的"看"类命令）。
    NotImplemented,
    /// 内核在处理"看"类命令时出错。
    ViewerFailed,
    /// 找不到指定的文档（外壳按照片和版本编号找文档时）。
    UnknownDocument,
}

impl ErrorCode {
    /// 写进 JSON 的名字。
    pub fn as_str(self) -> &'static str {
        // 与 serde 的 camelCase 名字一致，由单元测试保证。
        match self {
            Self::InvalidJson => "invalidJson",
            Self::TruncatedJson => "truncatedJson",
            Self::TooDeep => "tooDeep",
            Self::InvalidCommand => "invalidCommand",
            Self::WrongFormat => "wrongFormat",
            Self::UnsupportedVersion => "unsupportedVersion",
            Self::ReadOnly => "readOnly",
            Self::InvalidDocument => "invalidDocument",
            Self::UnknownLayer => "unknownLayer",
            Self::DuplicateId => "duplicateId",
            Self::InvalidId => "invalidId",
            Self::BaseLayerLocked => "baseLayerLocked",
            Self::LayerKindMismatch => "layerKindMismatch",
            Self::UnknownOperationType => "unknownOperationType",
            Self::OperationNotAllowed => "operationNotAllowed",
            Self::OperationNotFound => "operationNotFound",
            Self::DuplicateOperation => "duplicateOperation",
            Self::UnknownParam => "unknownParam",
            Self::ParamTypeMismatch => "paramTypeMismatch",
            Self::ParamOutOfRange => "paramOutOfRange",
            Self::NotFinite => "notFinite",
            Self::InvalidValue => "invalidValue",
            Self::PixelAssetRequired => "pixelAssetRequired",
            Self::InvalidAsset => "invalidAsset",
            Self::InvalidIndex => "invalidIndex",
            Self::NotEditCommand => "notEditCommand",
            Self::NothingToUndo => "nothingToUndo",
            Self::NothingToRedo => "nothingToRedo",
            Self::NotImplemented => "notImplemented",
            Self::ViewerFailed => "viewerFailed",
            Self::UnknownDocument => "unknownDocument",
        }
    }
}

/// 命令或读入失败时返回的错误。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub code: ErrorCode,
    /// 出错的字段，如 `params.exposure`、`commands[2].layerId`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// 翻译用的参数，如 `{"min": -5, "max": 5, "value": 9}`。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Value>,
    /// 默认的中文说明。
    pub message: String,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, field: None, args: BTreeMap::new(), message: message.into() }
    }

    /// 设置出错的字段。
    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    /// 加一个翻译参数。
    pub fn with_arg(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.args.insert(key.to_owned(), value.into());
        self
    }

    /// 在字段前面加上外层的路径，如 `commands[2]`。
    pub fn in_field(mut self, prefix: &str) -> Self {
        self.field = Some(join_field(prefix, self.field.as_deref()));
        self
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{}（{}）：{}", self.code.as_str(), field, self.message),
            None => write!(f, "{}：{}", self.code.as_str(), self.message),
        }
    }
}

impl std::error::Error for CommandError {}

/// 提示码：命令成功了，但有需要让用户知道的事。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum WarningCode {
    /// 参数在硬范围内，但超出了建议范围（例如瘦脸力度过大）。允许继续。
    OutsideSuggestedRange,
    /// 这一步之前被用户手动改过，现在由非用户来源（预设、同步、AI）覆盖。
    OverridesUserChange,
}

/// 命令成功时附带的提示。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    pub code: WarningCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Value>,
    pub message: String,
}

impl Warning {
    pub fn new(code: WarningCode, message: impl Into<String>) -> Self {
        Self { code, field: None, args: BTreeMap::new(), message: message.into() }
    }

    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    pub fn with_arg(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.args.insert(key.to_owned(), value.into());
        self
    }

    pub fn in_field(mut self, prefix: &str) -> Self {
        self.field = Some(join_field(prefix, self.field.as_deref()));
        self
    }
}

fn join_field(prefix: &str, rest: Option<&str>) -> String {
    match rest {
        None | Some("") => prefix.to_owned(),
        Some(r) if r.starts_with('[') => format!("{prefix}{r}"),
        Some(r) => format!("{prefix}.{r}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 错误码名字与序列化一致() {
        let all = [
            ErrorCode::InvalidJson,
            ErrorCode::TruncatedJson,
            ErrorCode::TooDeep,
            ErrorCode::InvalidCommand,
            ErrorCode::WrongFormat,
            ErrorCode::UnsupportedVersion,
            ErrorCode::ReadOnly,
            ErrorCode::InvalidDocument,
            ErrorCode::UnknownLayer,
            ErrorCode::DuplicateId,
            ErrorCode::InvalidId,
            ErrorCode::BaseLayerLocked,
            ErrorCode::LayerKindMismatch,
            ErrorCode::UnknownOperationType,
            ErrorCode::OperationNotAllowed,
            ErrorCode::OperationNotFound,
            ErrorCode::DuplicateOperation,
            ErrorCode::UnknownParam,
            ErrorCode::ParamTypeMismatch,
            ErrorCode::ParamOutOfRange,
            ErrorCode::NotFinite,
            ErrorCode::InvalidValue,
            ErrorCode::PixelAssetRequired,
            ErrorCode::InvalidAsset,
            ErrorCode::InvalidIndex,
            ErrorCode::NotEditCommand,
            ErrorCode::NothingToUndo,
            ErrorCode::NothingToRedo,
            ErrorCode::NotImplemented,
            ErrorCode::ViewerFailed,
            ErrorCode::UnknownDocument,
        ];
        for code in all {
            assert_eq!(serde_json::to_value(code).unwrap(), Value::String(code.as_str().into()));
        }
    }

    #[test]
    fn 字段路径拼接() {
        let e =
            CommandError::new(ErrorCode::ParamOutOfRange, "x").with_field("params.exposure").in_field("commands[2]");
        assert_eq!(e.field.as_deref(), Some("commands[2].params.exposure"));
        let e = CommandError::new(ErrorCode::InvalidCommand, "x").with_field("[3]").in_field("commands");
        assert_eq!(e.field.as_deref(), Some("commands[3]"));
    }
}
