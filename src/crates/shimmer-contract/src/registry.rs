//! 操作登记表（契约"操作登记表" v1.1，计划 2.4 第 9～11 条）。
//!
//! 每种操作在这里登记一次：类型名、版本、能放在哪种图层、图层内的处理顺序、中英文名称和说明、
//! 每个参数的类型、单位、硬范围、建议范围、默认值、步长。校验、界面滑块、命令接口、导出给大模型的
//! 工具定义都从这里取，新增一种操作不用另写接入代码（V8）。
//!
//! 默认值必须等于"不改变画面"。有没有算法由内核在运行时报告（[`Registry::set_implemented`]）。

use crate::document::{ASSET_MEDIA_TYPES, BlendMode, LayerKind, MaskShapeKind, ParamValue, Point};
use crate::error::{CommandError, ErrorCode, Warning, WarningCode};
use crate::version::FormatVersion;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// 登记表导出文件的 `format` 字段。
pub const REGISTRY_FORMAT: &str = "shimmer.registry";
/// 登记表导出文件的格式版本。
///
/// - 1.0：首批登记。
/// - 1.1（CORE-20261225-02）：新增 `adjust.calibration`、`adjust.blackWhite`、`adjust.grain`，只增不改。
pub const REGISTRY_VERSION: FormatVersion = FormatVersion::new(1, 1);

/// 中英文两种文字。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Text {
    pub zh: String,
    pub en: String,
}

impl Text {
    pub fn new(zh: &str, en: &str) -> Self {
        Self { zh: zh.to_owned(), en: en.to_owned() }
    }

    fn is_complete(&self) -> bool {
        !self.zh.trim().is_empty() && !self.en.trim().is_empty()
    }
}

/// 参数的单位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Unit {
    /// 无单位的强度，通常是 −100～100 或 0～100。
    None,
    /// 曝光档（EV）。
    Ev,
    /// 开尔文。
    Kelvin,
    /// 角度（度）。
    Degrees,
    /// 像素（按原图）。
    Pixels,
}

/// 操作是否需要目标（几何快照）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TargetRule {
    /// 不需要目标。
    None,
    /// 可以带目标。
    Optional,
    /// 必须带目标。
    Required,
}

/// 一个选项。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChoiceOption {
    pub value: String,
    pub label: Text,
}

impl ChoiceOption {
    pub fn new(value: &str, zh: &str, en: &str) -> Self {
        Self { value: value.to_owned(), label: Text::new(zh, en) }
    }
}

/// 参数的取值规则，按 `type` 区分。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ParamKind {
    /// 数字。超出硬范围 `min`～`max` 被拒绝；超出建议范围 `softMin`～`softMax` 给出提示但允许。
    Number { unit: Unit, min: f64, max: f64, soft_min: f64, soft_max: f64, default: f64, step: f64 },
    /// 开关。
    Bool { default: bool },
    /// 选项之一。
    Choice { options: Vec<ChoiceOption>, default: String },
    /// 曲线：2～`maxPoints` 个控制点，x、y 都在 0～1，x 严格递增。
    Curve { default: Vec<Point>, max_points: u32 },
    /// 一个点（原图坐标）。
    Point { default: Point },
    /// 资产引用；默认未设置（null）。
    Asset { media_types: Vec<String> },
}

impl ParamKind {
    /// 默认值。
    pub fn default_value(&self) -> ParamValue {
        match self {
            ParamKind::Number { default, .. } => ParamValue::Number(*default),
            ParamKind::Bool { default } => ParamValue::Bool(*default),
            ParamKind::Choice { default, .. } => ParamValue::Text(default.clone()),
            ParamKind::Curve { default, .. } => ParamValue::Points(default.clone()),
            ParamKind::Point { default } => ParamValue::Point(*default),
            ParamKind::Asset { .. } => ParamValue::Null,
        }
    }
}

/// 一个参数的登记。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParamSpec {
    /// 参数名（文档里的键），camelCase。
    pub name: String,
    pub label: Text,
    pub description: Text,
    /// 取值规则。
    pub value: ParamKind,
}

impl ParamSpec {
    /// 按登记检查一个取值。成功时可能带一条"超出建议范围"的提示。`field` 是写进错误的字段名。
    pub fn check(&self, value: &ParamValue, field: &str) -> Result<Option<Warning>, CommandError> {
        let mismatch = |want: &str| {
            CommandError::new(
                ErrorCode::ParamTypeMismatch,
                format!("参数 {} 应为 {want}，实际是 {}", self.name, value.shape_name()),
            )
            .with_field(field)
            .with_arg("expected", want)
            .with_arg("actual", value.shape_name())
        };
        match &self.value {
            ParamKind::Number { min, max, soft_min, soft_max, .. } => {
                let ParamValue::Number(v) = value else { return Err(mismatch("number")) };
                let v = *v;
                if !v.is_finite() {
                    return Err(CommandError::new(ErrorCode::NotFinite, format!("参数 {} 不是有限的数", self.name))
                        .with_field(field));
                }
                if v < *min || v > *max {
                    return Err(CommandError::new(
                        ErrorCode::ParamOutOfRange,
                        format!("参数 {} 的值 {v} 超出范围 {min}～{max}", self.name),
                    )
                    .with_field(field)
                    .with_arg("value", v)
                    .with_arg("min", *min)
                    .with_arg("max", *max));
                }
                if v < *soft_min || v > *soft_max {
                    return Ok(Some(
                        Warning::new(
                            WarningCode::OutsideSuggestedRange,
                            format!("参数 {} 的值 {v} 超出建议范围 {soft_min}～{soft_max}", self.name),
                        )
                        .with_field(field)
                        .with_arg("value", v)
                        .with_arg("softMin", *soft_min)
                        .with_arg("softMax", *soft_max),
                    ));
                }
                Ok(None)
            }
            ParamKind::Bool { .. } => match value {
                ParamValue::Bool(_) => Ok(None),
                _ => Err(mismatch("bool")),
            },
            ParamKind::Choice { options, .. } => {
                let ParamValue::Text(t) = value else { return Err(mismatch("string")) };
                if options.iter().any(|o| &o.value == t) {
                    Ok(None)
                } else {
                    Err(CommandError::new(ErrorCode::InvalidValue, format!("参数 {} 不接受取值 {t:?}", self.name))
                        .with_field(field)
                        .with_arg("value", t.as_str())
                        .with_arg("options", options.iter().map(|o| o.value.clone()).collect::<Vec<_>>()))
                }
            }
            ParamKind::Curve { max_points, .. } => {
                let ParamValue::Points(points) = value else { return Err(mismatch("points")) };
                check_curve(points, *max_points as usize).map(|()| None).map_err(|why| {
                    CommandError::new(ErrorCode::InvalidValue, format!("曲线 {} 不合法：{why}", self.name))
                        .with_field(field)
                })
            }
            ParamKind::Point { .. } => {
                let ParamValue::Point(p) = value else { return Err(mismatch("point")) };
                if p.iter().all(|v| v.is_finite()) {
                    Ok(None)
                } else {
                    Err(CommandError::new(ErrorCode::NotFinite, format!("参数 {} 不是有限的数", self.name))
                        .with_field(field))
                }
            }
            ParamKind::Asset { media_types } => match value {
                ParamValue::Null => Ok(None),
                ParamValue::Asset(a) => {
                    crate::validate::check_asset(a, media_types).map_err(|e| e.in_field(field))?;
                    Ok(None)
                }
                _ => Err(mismatch("asset")),
            },
        }
    }
}

fn check_curve(points: &[Point], max_points: usize) -> Result<(), String> {
    if points.len() < 2 || points.len() > max_points {
        return Err(format!("控制点应有 2～{max_points} 个，实际 {} 个", points.len()));
    }
    for p in points {
        if !p.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)) {
            return Err("控制点的 x、y 应在 0～1".to_owned());
        }
    }
    if points.windows(2).any(|w| w[1][0] <= w[0][0]) {
        return Err("控制点的 x 应严格递增".to_owned());
    }
    Ok(())
}

/// 一种操作的登记。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperationSpec {
    /// 类型名，"种类.名称"。
    #[serde(rename = "type")]
    pub op_type: String,
    /// 操作版本。
    pub op_version: u32,
    /// 能放在哪种图层里。
    pub layer_kinds: Vec<LayerKind>,
    /// 图层内的处理顺序，小的先做。
    pub order: u32,
    /// 能否只作用于蒙版选中的局部（放进带蒙版的图层）。
    pub localizable: bool,
    /// 是否需要目标（几何快照）。
    pub target: TargetRule,
    pub name: Text,
    pub description: Text,
    pub params: Vec<ParamSpec>,
    /// 内核是否已有算法（运行时由内核报告）。没有算法的操作界面上不出现。
    pub implemented: bool,
}

impl OperationSpec {
    /// 按名字找参数。
    pub fn param(&self, name: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.name == name)
    }

    /// 全部参数的默认值（等于"不改变画面"）。
    pub fn default_params(&self) -> BTreeMap<String, ParamValue> {
        self.params.iter().map(|p| (p.name.clone(), p.value.default_value())).collect()
    }

    fn check_spec(&self) -> Result<(), String> {
        let t = &self.op_type;
        let ok_type = t.split_once('.').is_some_and(|(a, b)| {
            !a.is_empty()
                && a.bytes().all(|c| c.is_ascii_lowercase())
                && !b.is_empty()
                && b.bytes().next().is_some_and(|c| c.is_ascii_lowercase())
                && b.bytes().all(|c| c.is_ascii_alphanumeric())
        });
        if !ok_type {
            return Err(format!("类型名 {t:?} 应为\"种类.名称\"，如 adjust.tone"));
        }
        if self.op_version == 0 {
            return Err(format!("{t}：操作版本从 1 开始"));
        }
        if !self.name.is_complete() || !self.description.is_complete() {
            return Err(format!("{t}：缺少中文或英文的名称、说明"));
        }
        if self.layer_kinds.is_empty() || self.layer_kinds.iter().any(|k| !k.is_known()) {
            return Err(format!("{t}：图层种类为空或不认识"));
        }
        let mut names = BTreeSet::new();
        for p in &self.params {
            if !names.insert(p.name.as_str()) {
                return Err(format!("{t}：参数 {} 重复", p.name));
            }
            check_param_spec(p).map_err(|why| format!("{t}.{}：{why}", p.name))?;
        }
        Ok(())
    }
}

fn check_param_spec(p: &ParamSpec) -> Result<(), String> {
    if p.name.is_empty() || !p.name.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err("参数名只能由字母和数字组成".to_owned());
    }
    if !p.label.is_complete() || !p.description.is_complete() {
        return Err("缺少中文或英文的名称、说明".to_owned());
    }
    match &p.value {
        ParamKind::Number { min, max, soft_min, soft_max, default, step, .. } => {
            let all = [*min, *max, *soft_min, *soft_max, *default, *step];
            if !all.iter().all(|v| v.is_finite()) {
                return Err("范围、默认值、步长应为有限的数".to_owned());
            }
            if !(min <= soft_min && soft_min <= default && default <= soft_max && soft_max <= max && min < max) {
                return Err("应满足 min ≤ softMin ≤ default ≤ softMax ≤ max".to_owned());
            }
            if *step <= 0.0 {
                return Err("步长应大于 0".to_owned());
            }
        }
        ParamKind::Bool { .. } => {}
        ParamKind::Choice { options, default } => {
            if options.is_empty() || !options.iter().any(|o| &o.value == default) {
                return Err("默认值不在选项里".to_owned());
            }
            if options.iter().any(|o| !o.label.is_complete()) {
                return Err("选项缺少中文或英文名称".to_owned());
            }
        }
        ParamKind::Curve { default, max_points } => check_curve(default, *max_points as usize)?,
        ParamKind::Point { default } => {
            if !default.iter().all(|v| v.is_finite()) {
                return Err("默认值应为有限的数".to_owned());
            }
        }
        ParamKind::Asset { media_types } => {
            if media_types.is_empty() || media_types.iter().any(|m| !ASSET_MEDIA_TYPES.contains(&m.as_str())) {
                return Err("资产格式应取自 ASSET_MEDIA_TYPES".to_owned());
            }
        }
    }
    Ok(())
}

/// 一种图层的说明和它特有的属性。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LayerKindSpec {
    pub kind: LayerKind,
    pub name: Text,
    pub description: Text,
    /// 这种图层特有的属性（如像素图层的位置、缩放、旋转）。
    pub properties: Vec<ParamSpec>,
}

/// 登记表导出的机器可读文件：界面、测试和以后生成大模型工具定义都读它。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegistryExport {
    /// 固定为 `"shimmer.registry"`。
    pub format: String,
    pub format_version: FormatVersion,
    /// 全部操作，按"图层种类、处理顺序、类型名"排列。
    pub operations: Vec<OperationSpec>,
    /// 图层种类。
    pub layer_kinds: Vec<LayerKindSpec>,
    /// 所有图层共有的属性：不透明度、混合模式。
    pub layer_properties: Vec<ParamSpec>,
    /// 蒙版形状的种类。
    pub mask_shapes: Vec<ChoiceOption>,
}

/// 操作登记表。
#[derive(Clone, Debug)]
pub struct Registry {
    operations: Vec<OperationSpec>,
    layer_kinds: Vec<LayerKindSpec>,
    layer_properties: Vec<ParamSpec>,
    mask_shapes: Vec<ChoiceOption>,
}

impl Registry {
    /// 本程序内置的登记表。
    pub fn builtin() -> Self {
        let mut registry = Self {
            operations: Vec::new(),
            layer_kinds: crate::builtin::layer_kinds(),
            layer_properties: crate::builtin::layer_properties(),
            mask_shapes: crate::builtin::mask_shapes(),
        };
        for spec in crate::builtin::operations() {
            // 内置登记有错是程序缺陷，由单元测试保证不会发生。
            registry.register(spec).expect("内置登记表应当合法");
        }
        registry
    }

    /// 去掉一种操作，返回原来有没有。用来模拟"还不认识它"的旧版本登记表。
    pub fn unregister(&mut self, op_type: &str) -> bool {
        let before = self.operations.len();
        self.operations.retain(|o| o.op_type != op_type);
        self.operations.len() != before
    }

    /// 登记一种操作。登记本身不合法（缺名称、范围不对、类型名重复等）时返回原因。
    pub fn register(&mut self, spec: OperationSpec) -> Result<(), String> {
        spec.check_spec()?;
        if self.get(&spec.op_type).is_some() {
            return Err(format!("类型 {} 重复登记", spec.op_type));
        }
        self.operations.push(spec);
        self.operations.sort_by(|a, b| {
            (a.layer_kinds[0].as_str(), a.order, &a.op_type).cmp(&(b.layer_kinds[0].as_str(), b.order, &b.op_type))
        });
        Ok(())
    }

    /// 内核报告哪些操作有算法。不在列表里的标为没有算法。
    pub fn set_implemented<'a>(&mut self, types: impl IntoIterator<Item = &'a str>) {
        let set: BTreeSet<&str> = types.into_iter().collect();
        for op in &mut self.operations {
            op.implemented = set.contains(op.op_type.as_str());
        }
    }

    /// 按类型名找。
    pub fn get(&self, op_type: &str) -> Option<&OperationSpec> {
        self.operations.iter().find(|o| o.op_type == op_type)
    }

    /// 全部操作。
    pub fn operations(&self) -> &[OperationSpec] {
        &self.operations
    }

    /// 图层共有属性中按名字找（`opacity`、`blendMode`）。
    pub fn layer_property(&self, name: &str) -> Option<&ParamSpec> {
        self.layer_properties.iter().find(|p| p.name == name)
    }

    /// 某种图层特有的属性。
    pub fn layer_kind(&self, kind: &LayerKind) -> Option<&LayerKindSpec> {
        self.layer_kinds.iter().find(|k| &k.kind == kind)
    }

    /// 导出成机器可读的文件内容。
    pub fn export(&self) -> RegistryExport {
        RegistryExport {
            format: REGISTRY_FORMAT.to_owned(),
            format_version: REGISTRY_VERSION,
            operations: self.operations.clone(),
            layer_kinds: self.layer_kinds.clone(),
            layer_properties: self.layer_properties.clone(),
            mask_shapes: self.mask_shapes.clone(),
        }
    }

    /// 混合模式是否是登记的取值。
    pub fn blend_mode_allowed(&self, mode: &BlendMode) -> bool {
        match self.layer_property("blendMode").map(|p| &p.value) {
            Some(ParamKind::Choice { options, .. }) => options.iter().any(|o| o.value == mode.as_str()),
            _ => false,
        }
    }

    /// 蒙版形状是否是登记的种类。
    pub fn mask_shape_allowed(&self, kind: &str) -> bool {
        MaskShapeKind::parse(kind).is_known() && self.mask_shapes.iter().any(|o| o.value == kind)
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::builtin()
    }
}
