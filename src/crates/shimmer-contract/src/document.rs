//! 编辑文档：一张照片的一种修法（契约"编辑文档" v1.0，计划 2.4 第 2～8 条）。
//!
//! 三段，按顺序处理：冲洗设置 → 图层列表（从下到上）→ 输出几何。
//!
//! 坐标：所有位置用**原图坐标**——解码并按拍摄方向摆正后、任何编辑之前的画面，x 按宽、y 按高
//! 归一化到 0～1，原点在左上角。扩图会让画布超出这个范围，所以坐标允许小于 0 或大于 1，画布范围
//! 记在 `canvas`。半径、笔刷大小、羽化这类**长度**按原图长边归一化。
//!
//! 隐私：文档里以后会有人脸位置和蒙版。文档只存在本机的项目包里；日志不记录文档内容。

use crate::json::{Extra, default_one, default_true, is_false, is_true};
use crate::open::{Open, TaggedKinds};
use crate::open_str_enum;
use crate::version::FormatVersion;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// 编辑文档的 `format` 字段。
pub const EDIT_FORMAT: &str = "shimmer.edit";
/// 本程序的编辑文档格式版本。
pub const EDIT_VERSION: FormatVersion = FormatVersion::new(1, 0);
/// 基础调整图层的固定编号。
pub const BASE_LAYER_ID: &str = "base";

/// 原图坐标里的一个点 `[x, y]`。
pub type Point = [f64; 2];

/// 编辑文档。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EditDocument {
    /// 固定为 `"shimmer.edit"`。
    pub format: String,
    /// 格式版本。
    pub format_version: FormatVersion,
    /// 升级记录：这份文档是从哪些旧版本升上来的，按升级顺序。没有升级过时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upgraded_from: Vec<FormatVersion>,
    /// 画布范围（原图坐标）。不扩图时是 `{x:0, y:0, width:1, height:1}`。
    #[serde(default = "CanvasRect::unit")]
    pub canvas: CanvasRect,
    /// 冲洗设置：最先做的事，一份文档只有一组。
    #[serde(default)]
    pub develop: DevelopSettings,
    /// 图层列表，从下到上。第一个固定是基础调整图层。
    pub layers: Vec<Layer>,
    /// 输出几何：最后做的事，一份文档只有一组。
    #[serde(default)]
    pub geometry: OutputGeometry,
    /// 下一个自动编号。命令没有给编号时，按这个计数器依次生成 `L<n>`（图层）、`op<n>`（操作），
    /// 保证同一段命令重放时编号相同。
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

fn default_next_id() -> u64 {
    1
}

impl EditDocument {
    /// 新文档：只有一个空的基础调整图层。
    pub fn new() -> Self {
        Self {
            format: EDIT_FORMAT.to_owned(),
            format_version: EDIT_VERSION,
            upgraded_from: Vec::new(),
            canvas: CanvasRect::unit(),
            develop: DevelopSettings::default(),
            layers: vec![Layer::base()],
            geometry: OutputGeometry::default(),
            next_id: 1,
            extra: Extra::new(),
        }
    }

    /// 按编号找图层。
    pub fn layer(&self, id: &str) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    /// 按编号找图层的位置（从下往上，0 是基础调整）。
    pub fn layer_index(&self, id: &str) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }

    /// 全部操作，带所在图层。
    pub fn operations(&self) -> impl Iterator<Item = (&Layer, &Operation)> {
        self.layers.iter().flat_map(|l| l.operations().iter().map(move |op| (l, op)))
    }

    /// 文档引用的全部资产（可能重复）。不认识的对象里的引用不在其中。
    pub fn asset_refs(&self) -> Vec<&AssetRef> {
        let mut out = Vec::new();
        for layer in &self.layers {
            if let Some(mask) = &layer.mask {
                for part in &mask.parts {
                    if let Some(MaskShape::Bitmap(b)) = part.shape.known() {
                        out.push(&b.asset);
                    }
                }
            }
            if let Some(LayerContent::Pixel(p)) = layer.content.known() {
                out.push(&p.asset);
            }
            for op in layer.operations() {
                for value in op.params.values() {
                    if let ParamValue::Asset(a) = value {
                        out.push(a);
                    }
                }
                if let Some(t) = &op.target
                    && let Some(a) = &t.snapshot.asset
                {
                    out.push(a);
                }
            }
        }
        out
    }
}

impl Default for EditDocument {
    fn default() -> Self {
        Self::new()
    }
}

/// 原图坐标里的矩形（左上角 + 宽高），只用作命令的参数，和命令一样拒绝多余的字段。
/// 存进文档的画布范围用 [`CanvasRect`]，那里不认识的字段要保留。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    /// 整张原图。
    pub const fn unit() -> Self {
        Self { x: 0.0, y: 0.0, width: 1.0, height: 1.0 }
    }
}

/// 画布范围：原图坐标里的矩形（左上角 + 宽高）。存在文档里，所以和其他对象一样保留不认识的字段。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CanvasRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl CanvasRect {
    /// 整张原图。
    pub const fn unit() -> Self {
        Self { x: 0.0, y: 0.0, width: 1.0, height: 1.0, extra: Extra::new() }
    }

    /// 只取范围。
    pub fn rect(&self) -> Rect {
        Rect { x: self.x, y: self.y, width: self.width, height: self.height }
    }
}

// ---------------------------------------------------------------- 冲洗设置

/// 冲洗设置：解码选项、相机色彩、镜头校正。默认值等于"按相机拍摄时的设置，不做额外校正"。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DevelopSettings {
    #[serde(default)]
    pub decode: DecodeSettings,
    #[serde(default)]
    pub color: ColorSettings,
    #[serde(default)]
    pub lens: LensSettings,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 解码选项。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecodeSettings {
    /// RAW 高光的处理方式。
    #[serde(default = "HighlightMode::default_value")]
    pub highlights: HighlightMode,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for DecodeSettings {
    fn default() -> Self {
        Self { highlights: HighlightMode::Clip, extra: Extra::new() }
    }
}

open_str_enum! {
    /// RAW 高光的处理方式：clip 截断，blend 混合，reconstruct 重建。
    HighlightMode {
        Clip = "clip",
        Blend = "blend",
        Reconstruct = "reconstruct",
    }
}

impl HighlightMode {
    fn default_value() -> Self {
        Self::Clip
    }
}

/// 相机色彩。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ColorSettings {
    /// 相机色彩配置的名称；`"auto"` 表示按文件自动选择。
    #[serde(default = "default_auto")]
    pub profile: String,
    /// RAW 的白平衡（绝对值）。已经成像的图（JPEG 等）忽略这一项，用调整图层里的相对白平衡。
    #[serde(default)]
    pub white_balance: WhiteBalanceSetting,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for ColorSettings {
    fn default() -> Self {
        Self { profile: default_auto(), white_balance: WhiteBalanceSetting::default(), extra: Extra::new() }
    }
}

fn default_auto() -> String {
    "auto".to_owned()
}

/// RAW 白平衡。`asShot` 是拍摄时的设置（默认，不改变画面）；`custom` 时用 `temperature`（K，
/// 2000～50000）和 `tint`（−150～150）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhiteBalanceSetting {
    #[serde(default = "WhiteBalanceMode::default_value")]
    pub mode: WhiteBalanceMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<f64>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for WhiteBalanceSetting {
    fn default() -> Self {
        Self { mode: WhiteBalanceMode::AsShot, temperature: None, tint: None, extra: Extra::new() }
    }
}

open_str_enum! {
    /// RAW 白平衡模式：asShot 拍摄时，auto 自动，custom 自定义。
    WhiteBalanceMode {
        AsShot = "asShot",
        Auto = "auto",
        Custom = "custom",
    }
}

impl WhiteBalanceMode {
    fn default_value() -> Self {
        Self::AsShot
    }
}

/// 镜头校正。默认关闭。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LensSettings {
    #[serde(default)]
    pub enabled: bool,
    /// 镜头配置名称；省略表示按文件自动识别。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default = "default_true")]
    pub distortion: bool,
    #[serde(default = "default_true")]
    pub vignetting: bool,
    #[serde(default = "default_true")]
    pub chromatic_aberration: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for LensSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            profile: None,
            distortion: true,
            vignetting: true,
            chromatic_aberration: true,
            extra: Extra::new(),
        }
    }
}

// ---------------------------------------------------------------- 输出几何

/// 输出几何：裁剪（含拉直角度）→ 90° 旋转 → 翻转，按这个顺序。默认不改变画面。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutputGeometry {
    /// 裁剪；省略表示不裁剪。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    /// 顺时针转几个 90°，0～3。
    #[serde(default)]
    pub quarter_turns: u8,
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip_horizontal: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip_vertical: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 裁剪框：中心点（原图坐标）、宽高（分别占原图宽、高的比例，沿裁剪框自己的方向量）、
/// 拉直角度（度，顺时针为正，−45～45）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Crop {
    pub center: Point,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub angle: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------- 图层

open_str_enum! {
    /// 图层种类：adjustment 调整图层，retouch 修复图层，pixel 像素图层。
    LayerKind {
        Adjustment = "adjustment",
        Retouch = "retouch",
        Pixel = "pixel",
    }
}

open_str_enum! {
    /// 混合模式。公式和计算所用的编码在内核设计（N06）里定，由金样固定。
    BlendMode {
        Normal = "normal",
        Multiply = "multiply",
        Screen = "screen",
        Overlay = "overlay",
        SoftLight = "softLight",
        Darken = "darken",
        Lighten = "lighten",
        Color = "color",
        Luminosity = "luminosity",
    }
}

impl BlendMode {
    fn default_value() -> Self {
        Self::Normal
    }
}

/// 一个图层。种类相关的内容在 `content` 里。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    /// 文档内唯一的编号。基础调整图层固定为 `"base"`。
    pub id: String,
    /// 显示名称。
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 不透明度 0～1。
    #[serde(default = "default_one")]
    pub opacity: f64,
    #[serde(default = "BlendMode::default_value")]
    pub blend_mode: BlendMode,
    /// 蒙版；省略表示整张图都受影响。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
    /// 这个图层是谁加的。
    #[serde(default)]
    pub source: Source,
    /// 种类相关的内容。
    pub content: Open<LayerContent>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Layer {
    /// 空的基础调整图层。
    pub fn base() -> Self {
        Self {
            id: BASE_LAYER_ID.to_owned(),
            name: "基础调整".to_owned(),
            enabled: true,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            mask: None,
            source: Source::default(),
            content: Open::Known(LayerContent::Adjustment(OperationList::default())),
            extra: Extra::new(),
        }
    }

    /// 是否是基础调整图层。
    pub fn is_base(&self) -> bool {
        self.id == BASE_LAYER_ID
    }

    /// 图层种类。
    pub fn kind(&self) -> LayerKind {
        LayerKind::parse(self.content.tag())
    }

    /// 图层里的操作（调整图层、修复图层）；其他种类为空。
    pub fn operations(&self) -> &[Operation] {
        match self.content.known() {
            Some(LayerContent::Adjustment(l) | LayerContent::Retouch(l)) => &l.operations,
            _ => &[],
        }
    }

    /// 图层里的操作列表（可改）；不含操作的种类返回 `None`。
    pub fn operations_mut(&mut self) -> Option<&mut Vec<Operation>> {
        match self.content.known_mut() {
            Some(LayerContent::Adjustment(l) | LayerContent::Retouch(l)) => Some(&mut l.operations),
            _ => None,
        }
    }
}

/// 图层的内容，按 `kind` 区分。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LayerContent {
    /// 调整图层：一组调整。同一种调整只有一份，处理顺序由登记表规定。
    Adjustment(OperationList),
    /// 修复图层：修复画笔、液化等。
    Retouch(OperationList),
    /// 像素图层：引用一份图像资产。
    Pixel(PixelContent),
}

impl TaggedKinds for LayerContent {
    const TAG: &'static str = "kind";
    const KNOWN: &'static [&'static str] = LayerKind::KNOWN;
    fn tag(&self) -> &'static str {
        match self {
            LayerContent::Adjustment(_) => "adjustment",
            LayerContent::Retouch(_) => "retouch",
            LayerContent::Pixel(_) => "pixel",
        }
    }
}

/// 调整图层和修复图层的操作列表。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperationList {
    #[serde(default)]
    pub operations: Vec<Operation>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 像素图层的内容：一份图像资产，以及它放在哪里。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PixelContent {
    /// 图像资产（无损格式）。
    pub asset: AssetRef,
    /// 图像中心在原图坐标里的位置。
    #[serde(default = "default_center")]
    pub center: Point,
    /// 缩放：1 表示图像的长边等于原图的长边。
    #[serde(default = "default_one")]
    pub scale: f64,
    /// 旋转角度（度，顺时针为正）。
    #[serde(default)]
    pub rotation: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

fn default_center() -> Point {
    [0.5, 0.5]
}

// ---------------------------------------------------------------- 操作

/// 一步编辑操作。类型和参数由操作登记表规定。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    /// 文档内唯一的编号。
    pub id: String,
    /// 操作类型，"种类.名称"，如 `adjust.tone`。
    #[serde(rename = "type")]
    pub op_type: String,
    /// 操作版本：算法或参数含义改变时由登记表升级。
    #[serde(default = "default_op_version")]
    pub op_version: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 参数。键是登记表里的参数名。
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    /// 这一步是谁做的。
    #[serde(default)]
    pub source: Source,
    /// 由别的来源（预设、同步、AI）建立之后，用户手动改过。之后非用户来源的修改会得到提示。
    #[serde(default, skip_serializing_if = "is_false")]
    pub user_modified: bool,
    /// 需要定位的操作的目标（修复画笔的点、液化的关键点等）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    #[serde(flatten)]
    pub extra: Extra,
}

fn default_op_version() -> u32 {
    1
}

/// 参数取值。登记表规定每个参数用哪一种。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    /// 未设置（例如还没有画液化笔画时的资产参数）。
    Null,
    Bool(bool),
    Number(f64),
    /// 选项。
    Text(String),
    /// 点列表，如曲线的控制点 `[[0,0],[1,1]]`。
    Points(Vec<Point>),
    /// 一个点 `[x, y]`。
    Point(Point),
    /// 资产引用。
    Asset(AssetRef),
    /// 本版本不认识的形状（来自更新的版本），原样保留。
    Other(Value),
}

impl ParamValue {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ParamValue::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// 参数值的形状名称，用于错误提示。
    pub fn shape_name(&self) -> &'static str {
        match self {
            ParamValue::Null => "null",
            ParamValue::Bool(_) => "bool",
            ParamValue::Number(_) => "number",
            ParamValue::Text(_) => "string",
            ParamValue::Points(_) => "points",
            ParamValue::Point(_) => "point",
            ParamValue::Asset(_) => "asset",
            ParamValue::Other(_) => "other",
        }
    }
}

impl From<f64> for ParamValue {
    fn from(v: f64) -> Self {
        ParamValue::Number(v)
    }
}

impl From<bool> for ParamValue {
    fn from(v: bool) -> Self {
        ParamValue::Bool(v)
    }
}

impl From<&str> for ParamValue {
    fn from(v: &str) -> Self {
        ParamValue::Text(v.to_owned())
    }
}

impl JsonSchema for ParamValue {
    fn schema_name() -> Cow<'static, str> {
        "ParamValue".into()
    }
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let point = generator.subschema_for::<Point>();
        let asset = generator.subschema_for::<AssetRef>();
        json_schema!({
            "description": "参数取值：null、布尔、数字、选项字符串、点列表、点或资产引用，由登记表规定用哪一种。",
            "anyOf": [
                { "type": "null" },
                { "type": "boolean" },
                { "type": "number" },
                { "type": "string" },
                { "type": "array", "items": point.clone() },
                point,
                asset,
            ]
        })
    }
}

open_str_enum! {
    /// 来源：user 用户，preset 预设，sync 从别的照片同步，ai 大模型。
    SourceKind {
        User = "user",
        Preset = "preset",
        Sync = "sync",
        Ai = "ai",
    }
}

/// 来源：谁做的这一步，可带一个引用（预设编号、同步来源照片、对话意图编号等，不解释）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub by: SourceKind,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Source {
    pub fn user() -> Self {
        Self { by: SourceKind::User, reference: None, extra: Extra::new() }
    }

    pub fn new(by: SourceKind, reference: Option<&str>) -> Self {
        Self { by, reference: reference.map(str::to_owned), extra: Extra::new() }
    }
}

impl Default for Source {
    fn default() -> Self {
        Self::user()
    }
}

/// 需要定位的操作的目标：几何快照必有，语义引用可选。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    /// 渲染真正使用的几何数据。
    pub snapshot: GeometrySnapshot,
    /// 语义引用（留给图像理解 N16），只保存、不解释。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticRef>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 几何快照：点、轮廓、控制点，全部是原图坐标。大的数据放资产。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GeometrySnapshot {
    /// 生成这份快照时所用的分析结果的版本（不解释）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<String>,
    /// 点，如修复画笔的斑点。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<SnapshotPoint>,
    /// 轮廓，如身体的边缘。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contours: Vec<Contour>,
    /// 命名的控制点，如脸部关键点 `jawLeft`。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub control_points: BTreeMap<String, Point>,
    /// 放不进文档的大数据（如液化的笔画）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetRef>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 快照里的一个点。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotPoint {
    /// 点的编号（如分析结果里的斑点编号），可省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub center: Point,
    /// 半径，按原图长边归一化。
    pub radius: f64,
    /// 每个点可以单独开关。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// 修复时取样的位置；省略表示由内核自动选。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<Point>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 快照里的一条轮廓。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Contour {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub points: Vec<Point>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 语义引用：一个不解释的实体编号和部位名（留给 N16）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SemanticRef {
    pub entity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------- 蒙版

/// 蒙版：若干部分按顺序加减组合。没有任何部分时等于"什么都不选"。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Mask {
    pub parts: Vec<MaskPart>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_str_enum! {
    /// 蒙版部分的组合方式：add 加上，subtract 减去。
    MaskMode {
        Add = "add",
        Subtract = "subtract",
    }
}

impl MaskMode {
    fn default_value() -> Self {
        Self::Add
    }
}

/// 蒙版的一部分。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MaskPart {
    #[serde(default = "MaskMode::default_value")]
    pub mode: MaskMode,
    /// 羽化半径，按原图长边归一化，0～0.5。
    #[serde(default)]
    pub feather: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
    /// 形状，按 `kind` 区分。
    pub shape: Open<MaskShape>,
    #[serde(flatten)]
    pub extra: Extra,
}

open_str_enum! {
    /// 蒙版形状的种类。
    MaskShapeKind {
        Brush = "brush",
        LinearGradient = "linearGradient",
        RadialGradient = "radialGradient",
        LuminanceRange = "luminanceRange",
        ColorRange = "colorRange",
        Bitmap = "bitmap",
    }
}

/// 蒙版形状。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MaskShape {
    /// 画笔笔画。
    Brush(BrushShape),
    /// 线性渐变：从 `start`（完全选中）到 `end`（完全不选）。
    LinearGradient(LinearGradient),
    /// 径向渐变：椭圆内完全选中，向外过渡。
    RadialGradient(RadialGradient),
    /// 亮度范围。
    LuminanceRange(LuminanceRange),
    /// 颜色范围。
    ColorRange(ColorRange),
    /// 位图：引用一份灰度图像资产。
    Bitmap(BitmapShape),
}

impl TaggedKinds for MaskShape {
    const TAG: &'static str = "kind";
    const KNOWN: &'static [&'static str] = MaskShapeKind::KNOWN;
    fn tag(&self) -> &'static str {
        match self {
            MaskShape::Brush(_) => "brush",
            MaskShape::LinearGradient(_) => "linearGradient",
            MaskShape::RadialGradient(_) => "radialGradient",
            MaskShape::LuminanceRange(_) => "luminanceRange",
            MaskShape::ColorRange(_) => "colorRange",
            MaskShape::Bitmap(_) => "bitmap",
        }
    }
}

/// 画笔笔画的集合。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrushShape {
    pub strokes: Vec<BrushStroke>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 一笔。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrushStroke {
    pub points: Vec<Point>,
    /// 笔刷半径，按原图长边归一化。
    pub radius: f64,
    /// 硬度 0～1。
    #[serde(default = "default_one")]
    pub hardness: f64,
    /// 流量 0～1。
    #[serde(default = "default_one")]
    pub flow: f64,
    /// 擦除笔画。
    #[serde(default, skip_serializing_if = "is_false")]
    pub erase: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinearGradient {
    pub start: Point,
    pub end: Point,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RadialGradient {
    pub center: Point,
    /// 水平半径，按原图长边归一化。
    pub radius_x: f64,
    /// 垂直半径，按原图长边归一化。
    pub radius_y: f64,
    /// 旋转角度（度）。
    #[serde(default)]
    pub angle: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 亮度范围：`low`～`high` 之间完全选中，向外 `softness` 内过渡。取值都在 0～1。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LuminanceRange {
    pub low: f64,
    pub high: f64,
    #[serde(default)]
    pub softness: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 颜色范围：色相 `hue`（度，0～360）前后 `hueWidth`（度，0～180）内、饱和度不低于
/// `minSaturation`（0～1）的颜色，`softness`（0～1）控制过渡。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ColorRange {
    pub hue: f64,
    pub hue_width: f64,
    #[serde(default)]
    pub min_saturation: f64,
    #[serde(default)]
    pub softness: f64,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BitmapShape {
    /// 灰度图像资产（PNG）。按画布范围铺满。
    pub asset: AssetRef,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------- 资产

/// 资产允许的格式：无损的标准格式。
pub const ASSET_MEDIA_TYPES: &[&str] = &["image/png", "application/json"];

/// 资产引用。资产用内容的 SHA-256 命名，单独存放（见工程文件契约），文档里只放引用。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AssetRef {
    /// `sha256:` 加 64 位小写十六进制。
    pub hash: String,
    /// `image/png` 或 `application/json`。
    pub media_type: String,
    /// 图像资产的像素尺寸。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl AssetRef {
    /// 哈希的十六进制部分；写法不对时返回 `None`。
    pub fn hex(&self) -> Option<&str> {
        let hex = self.hash.strip_prefix("sha256:")?;
        (hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))).then_some(hex)
    }

    /// 资产在资产目录里的文件名 `<十六进制>.<扩展名>`；写法不对或格式不认识时返回 `None`。
    pub fn file_name(&self) -> Option<String> {
        let ext = match self.media_type.as_str() {
            "image/png" => "png",
            "application/json" => "json",
            _ => return None,
        };
        Some(format!("{}.{ext}", self.hex()?))
    }
}
