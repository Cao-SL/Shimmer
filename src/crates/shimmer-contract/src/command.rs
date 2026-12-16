//! 通用操作接口（契约"通用操作接口" v1.0，计划 2.4 第 12～14 条）。
//!
//! 对外只有一个入口：发一条命令（[`Command`]），得到一个结果（[`Reply`]）。命令分四类：
//!
//! - **查**：`listOperations`、`getDocument`、`getHistory`；
//! - **改**：`addLayer`、`removeLayer`、`moveLayer`、`setLayer`、`setMask`、`setOperation`、
//!   `removeOperation`、`setDevelop`、`setGeometry`、`batch`。要么整体成功、要么文档不变；
//!   成功且文档有变化时成为一步可撤销的历史；
//! - **撤销、重做**：`undo`、`redo`；
//! - **看**：`renderPreview`、`measure`。本包只定接口，由内核（N06）实现 [`Viewer`]。
//!
//! 界面、自动测试、远程调试（N12）和 AI（N15）都只用这一套；这里没有只给 AI 用的命令。
//! 命令里没有时间和随机数：编号由调用方给出，或由文档里的计数器按顺序生成，所以重放结果相同。

use crate::document::{
    BlendMode, DevelopSettings, EditDocument, LayerKind, Mask, OutputGeometry, ParamValue, PixelContent, Rect, Source,
    Target,
};
use crate::error::{CommandError, Warning};
use crate::registry::RegistryExport;
use crate::validate::UnknownContent;
use crate::version::{Access, FormatVersion};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 通用操作接口的版本。
pub const API_VERSION: FormatVersion = FormatVersion::new(1, 0);

/// 一条命令。JSON 里用 `cmd` 字段区分，多余的字段会被拒绝（防止拼错的字段被悄悄忽略）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "cmd", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Command {
    // ---------------------------------------------------------- 查
    /// 列出操作登记表（含每种操作有没有算法）。
    ListOperations,
    /// 读当前文档。
    GetDocument,
    /// 读修改历史。
    GetHistory,

    // ---------------------------------------------------------- 改
    /// 加一个图层。
    AddLayer {
        layer: NewLayer,
        /// 放在第几层（从下往上数，0 是基础调整，所以最小是 1）；省略表示放在最上面。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 删除一个图层。基础调整图层不能删。
    RemoveLayer {
        layer_id: String,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 把图层移到第几层（从下往上数，最小是 1）。基础调整图层不能移动。
    MoveLayer {
        layer_id: String,
        index: usize,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 改图层属性。省略的字段不变。
    SetLayer {
        layer_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opacity: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blend_mode: Option<BlendMode>,
        /// 只用于像素图层：替换图像和位置。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pixel: Option<PixelContent>,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 设置蒙版；`mask` 为 null 表示去掉蒙版。
    SetMask {
        layer_id: String,
        mask: Option<Mask>,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 设置一步操作。
    ///
    /// - 给了 `opId`：修改这一步（类型必须一致）。
    /// - 没给 `opId`、在调整图层里：这种调整已有就修改，没有就新建（同一种调整只有一份）。
    /// - 没给 `opId`、在修复图层里：新建一步。
    ///
    /// `params` 只写要改的参数，其余保持原值；新建时从默认值（不改变画面）开始。
    /// `source` 省略表示用户。非用户来源修改用户手动改过的步骤时，结果里有提示。
    SetOperation {
        layer_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        op_id: Option<String>,
        #[serde(rename = "type")]
        op_type: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        params: BTreeMap<String, ParamValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<Source>,
        /// 目标；给出时整体替换原来的目标。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 删除一步操作：给 `opId`，或者（调整图层里）给 `type`。
    RemoveOperation {
        layer_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        op_id: Option<String>,
        #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
        op_type: Option<String>,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 整体替换冲洗设置。
    SetDevelop {
        develop: DevelopSettings,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 整体替换输出几何。
    SetGeometry {
        geometry: OutputGeometry,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    /// 把几条修改命令合成一步：全部成功才生效，历史里只占一步。
    Batch {
        /// 历史里显示的名字；省略时用默认名字。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// 至少一条；只能是修改命令，不能再放 batch。
        #[schemars(length(min = 1))]
        commands: Vec<Command>,
        /// 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },

    // ---------------------------------------------------------- 撤销、重做
    Undo,
    Redo,

    // ---------------------------------------------------------- 看（由内核实现）
    /// 取一块预览图。
    RenderPreview {
        /// 画面上的一块区域（原图坐标）。
        region: Rect,
        /// 目标像素宽高，1～16384。
        width: u32,
        height: u32,
        /// 看哪一步的画面；省略表示修图结果（全部图层和输出几何）。
        #[serde(default, skip_serializing_if = "Stage::is_full")]
        stage: Stage,
    },
    /// 取量出来的数字。
    Measure {
        /// 区域（原图坐标）；省略表示整个画布。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<Rect>,
        /// 要量什么，至少一项。
        metrics: Vec<Metric>,
        /// 看哪一步的画面；省略表示修图结果（全部图层和输出几何）。
        #[serde(default, skip_serializing_if = "Stage::is_full")]
        stage: Stage,
    },
}

impl Command {
    /// 命令名，即 JSON 里的 `cmd`。日志只记这个和操作类型名。
    pub fn name(&self) -> &'static str {
        match self {
            Command::ListOperations => "listOperations",
            Command::GetDocument => "getDocument",
            Command::GetHistory => "getHistory",
            Command::AddLayer { .. } => "addLayer",
            Command::RemoveLayer { .. } => "removeLayer",
            Command::MoveLayer { .. } => "moveLayer",
            Command::SetLayer { .. } => "setLayer",
            Command::SetMask { .. } => "setMask",
            Command::SetOperation { .. } => "setOperation",
            Command::RemoveOperation { .. } => "removeOperation",
            Command::SetDevelop { .. } => "setDevelop",
            Command::SetGeometry { .. } => "setGeometry",
            Command::Batch { .. } => "batch",
            Command::Undo => "undo",
            Command::Redo => "redo",
            Command::RenderPreview { .. } => "renderPreview",
            Command::Measure { .. } => "measure",
        }
    }

    /// 修改命令的合并键。
    ///
    /// 拖动滑块时，界面每动一下都发一条带同一个键的修改，让文档跟着变；历史里只算一步。规则：
    /// 历史最上面一步带着相同的键，而且这之后没有成功执行过别的修改命令、撤销或重做时，
    /// 这次修改并进那一步（那一步的"之前"不变，"之后"换成新状态，修订号照常加一）；
    /// 键不同或没有键就新开一步。合并后等于那一步之前的状态时，把那一步从历史里拿掉。
    /// 键由调用方生成（例如一次拖动一个随机值），引擎不解释内容。`batch` 里的命令不能带键。
    pub fn coalesce(&self) -> Option<&str> {
        match self {
            Command::AddLayer { coalesce, .. }
            | Command::RemoveLayer { coalesce, .. }
            | Command::MoveLayer { coalesce, .. }
            | Command::SetLayer { coalesce, .. }
            | Command::SetMask { coalesce, .. }
            | Command::SetOperation { coalesce, .. }
            | Command::RemoveOperation { coalesce, .. }
            | Command::SetDevelop { coalesce, .. }
            | Command::SetGeometry { coalesce, .. }
            | Command::Batch { coalesce, .. } => coalesce.as_deref(),
            _ => None,
        }
    }

    /// 是否是"改"类命令。
    pub fn is_edit(&self) -> bool {
        matches!(
            self,
            Command::AddLayer { .. }
                | Command::RemoveLayer { .. }
                | Command::MoveLayer { .. }
                | Command::SetLayer { .. }
                | Command::SetMask { .. }
                | Command::SetOperation { .. }
                | Command::RemoveOperation { .. }
                | Command::SetDevelop { .. }
                | Command::SetGeometry { .. }
                | Command::Batch { .. }
        )
    }

    /// 从 JSON 值得到命令，多余或拼错的字段一律拒绝（`invalidCommand`）。
    ///
    /// serde 对"用 `cmd` 区分、本身没有字段"的命令（如 `undo`）和量值（如 `meanColor`）不检查多余字段，
    /// 这里先补上这一步，与 schema 的 `additionalProperties: false` 一致。
    /// 直接用 serde 反序列化 [`Command`] 时没有这一步，所以外部输入一律走这里或 [`crate::Engine::handle`]。
    pub fn from_json_value(value: serde_json::Value) -> Result<Command, CommandError> {
        reject_extra_fields(&value, "cmd", UNIT_COMMANDS)?;
        crate::json::from_value(value, crate::error::ErrorCode::InvalidCommand)
    }
}

/// 没有字段的命令。
const UNIT_COMMANDS: &[&str] = &["listOperations", "getDocument", "getHistory", "undo", "redo"];
/// 没有字段的量值。
const UNIT_METRICS: &[&str] = &["meanColor", "clipping"];
/// 没有字段的画面阶段。
const UNIT_STAGES: &[&str] = &["full", "original"];

fn reject_extra_fields(value: &serde_json::Value, tag: &str, units: &[&str]) -> Result<(), CommandError> {
    use crate::error::ErrorCode;
    use serde_json::Value;
    let Value::Object(map) = value else { return Ok(()) };
    if let Some(Value::String(name)) = map.get(tag)
        && units.contains(&name.as_str())
        && let Some(extra) = map.keys().find(|k| *k != tag)
    {
        return Err(CommandError::new(ErrorCode::InvalidCommand, format!("{name} 没有字段 {extra}")).with_field(extra));
    }
    if tag == "cmd" {
        for (key, inner_tag, inner_units) in [("commands", "cmd", UNIT_COMMANDS), ("metrics", "metric", UNIT_METRICS)] {
            if let Some(Value::Array(items)) = map.get(key) {
                for (i, item) in items.iter().enumerate() {
                    reject_extra_fields(item, inner_tag, inner_units)
                        .map_err(|e| e.in_field(&format!("{key}[{i}]")))?;
                }
            }
        }
        if let Some(stage) = map.get("stage") {
            reject_extra_fields(stage, "kind", UNIT_STAGES).map_err(|e| e.in_field("stage"))?;
        }
    }
    Ok(())
}

/// 新图层。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewLayer {
    pub kind: LayerKind,
    /// 编号；省略时自动生成 `L<n>`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 名称；省略时用图层种类的名称。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<BlendMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
    /// 像素图层必填：图像资产和位置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel: Option<PixelContent>,
    /// 省略表示用户。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

impl NewLayer {
    /// 最简单的新图层：只给种类。
    pub fn of(kind: LayerKind) -> Self {
        Self {
            kind,
            id: None,
            name: None,
            enabled: None,
            opacity: None,
            blend_mode: None,
            mask: None,
            pixel: None,
            source: None,
        }
    }
}

/// "看"类命令看哪一步的画面（契约《通用操作接口》"看"一节）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Stage {
    /// 修图结果：冲洗设置按文档，全部图层（关闭的跳过），输出几何生效。
    #[default]
    Full,
    /// 原图：冲洗设置取默认值，一个图层都不处理（含基础调整图层），输出几何照常生效，
    /// 所以和修图结果的取景、尺寸相同，可以并排比较。用于按住看原图、左右对比、AI 做前后比较。
    Original,
    /// 冲洗设置按文档，处理到这个图层为止（含），不做输出几何。
    UpToLayer { layer_id: String },
}

impl Stage {
    pub fn is_full(&self) -> bool {
        matches!(self, Stage::Full)
    }
}

/// 要量的一项。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "metric", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Metric {
    /// 直方图：R、G、B 和亮度各一组，按显示编码（sRGB）分 `bins` 格（1～4096，默认 256）。
    Histogram {
        #[serde(default = "default_bins")]
        bins: u32,
    },
    /// 区域平均颜色。
    MeanColor,
    /// 过曝和欠曝的像素比例。
    Clipping,
}

fn default_bins() -> u32 {
    256
}

/// 命令的结果，按 `kind` 区分。
// 每条命令只产生一个结果，不成批存放，变体大小不同不影响内存。
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Outcome {
    /// `listOperations` 的结果。
    Operations { registry: RegistryExport },
    /// `getDocument` 的结果。
    Document {
        document: EditDocument,
        revision: u64,
        access: Access,
        /// 文档里不认识的内容（原样保留，渲染时跳过）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unknown: Vec<UnknownContent>,
    },
    /// `getHistory` 的结果。
    History { history: HistoryView },
    /// "改"类命令和撤销、重做的结果。
    Edited(EditResult),
    /// `renderPreview` 的结果。
    Preview { image: PreviewImage },
    /// `measure` 的结果。
    Measurements { measurements: Measurements },
}

/// 修改、撤销、重做的结果。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EditResult {
    /// 文档的修订号：每次文档变化（含撤销、重做）加 1。
    pub revision: u64,
    /// 文档有没有变化。设成和原来一样的值时为 false，也不进历史。
    pub changed: bool,
    /// 这次修改并进了历史最上面那一步（见命令的 `coalesce`），没有新开一步。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub coalesced: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    /// 能不能修改。修改成功时总是可修改；放在这里是为了让界面每次都拿到同一组状态。
    /// 只读时修改、撤销、重做都会失败，错误码 `readOnly`，`args.reason` 是原因。
    pub access: Access,
    /// 这条命令新建的图层和操作的编号，按建立顺序。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_ids: Vec<String>,
    /// 执行后文档里不认识的内容（原样保留，渲染时跳过），与 `getDocument` 的 `unknown` 相同。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<UnknownContent>,
    /// 提示（例如超出建议范围）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Warning>,
}

/// 修改历史。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryView {
    /// 全部步骤，从旧到新。
    pub entries: Vec<HistoryEntry>,
    /// 当前处在第几步之后（0 表示全部撤销）。`entries[..position]` 已生效，其余可重做。
    pub position: usize,
    pub can_undo: bool,
    pub can_redo: bool,
}

/// 历史里的一步。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// 产生这一步的命令名。
    pub command: String,
    /// 显示用的名字：`batch` 的 `label`，或命令名加对象（如 `setOperation adjust.tone`）。
    pub label: String,
}

/// 预览图。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviewImage {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    /// 像素数据，按行从上到下，Base64。
    #[serde(with = "crate::json::base64")]
    #[schemars(with = "String")]
    pub data: Vec<u8>,
}

/// 像素格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PixelFormat {
    /// 每像素 4 字节 R、G、B、A，sRGB 编码。
    Rgba8Srgb,
}

/// 量出来的数字；只有请求了的项才有。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Measurements {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub histogram: Option<Histogram>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_color: Option<MeanColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipping: Option<Clipping>,
}

/// 直方图：每组 `bins` 个计数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Histogram {
    pub bins: u32,
    pub red: Vec<u64>,
    pub green: Vec<u64>,
    pub blue: Vec<u64>,
    pub luminance: Vec<u64>,
}

/// 平均颜色。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeanColor {
    /// 工作空间里的线性值。
    pub linear: [f64; 3],
    /// 换成 sRGB 8 位后的值。
    pub srgb8: [u8; 3],
}

/// 过曝和欠曝比例（0～1）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Clipping {
    pub over: f64,
    pub under: f64,
}

/// 接口的回复：成功时有 `result`，失败时有 `error`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub api_version: FormatVersion,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CommandError>,
}

impl Reply {
    pub fn from_result(r: Result<Outcome, CommandError>) -> Self {
        match r {
            Ok(outcome) => Self { api_version: API_VERSION, ok: true, result: Some(outcome), error: None },
            Err(error) => Self { api_version: API_VERSION, ok: false, result: None, error: Some(error) },
        }
    }
}

/// "看"类命令的实现者（内核，N06）。
///
/// 引擎在调用前已检查过请求本身（区域、尺寸、图层编号）；实现者只负责按文档画图和量数字。
/// 失败时返回 `viewerFailed` 等错误，不得崩溃。
pub trait Viewer: Send {
    fn render_preview(
        &mut self,
        document: &EditDocument,
        region: &Rect,
        size: (u32, u32),
        stage: &Stage,
    ) -> Result<PreviewImage, CommandError>;

    fn measure(
        &mut self,
        document: &EditDocument,
        region: &Rect,
        metrics: &[Metric],
        stage: &Stage,
    ) -> Result<Measurements, CommandError>;
}
