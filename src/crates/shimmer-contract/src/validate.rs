//! 校验：所有规则只写在这里（契约 2.4 第 13 条"校验只有一处"）。
//!
//! - 命令执行时，引擎改完一份副本后调用 [`check_document`]，有任何问题就整条命令失败、文档不变。
//! - 读入文档时也调用它：有问题的文档只读打开；不认识的内容（操作类型、图层种类等）不算问题，
//!   原样保留并列进 [`DocumentReport::unknown`]，渲染时跳过并提示用户。

use crate::document::{
    AssetRef, BASE_LAYER_ID, BlendMode, Crop, DevelopSettings, EditDocument, Layer, LayerContent, Mask, MaskShape,
    Operation, OutputGeometry, PixelContent, Point, Rect, WhiteBalanceMode,
};
use crate::error::{CommandError, ErrorCode, Warning};
use crate::registry::{Registry, TargetRule};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 读入或修改后对整份文档的检查结果。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentReport {
    /// 违反规则的地方。非空时文档只读打开；命令执行后非空时命令失败。
    pub problems: Vec<CommandError>,
    /// 不认识的内容（来自更新的版本），原样保留，渲染时跳过。
    pub unknown: Vec<UnknownContent>,
}

impl DocumentReport {
    pub fn is_valid(&self) -> bool {
        self.problems.is_empty()
    }
}

/// 一处不认识的内容。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnknownContent {
    /// 不认识的是什么。
    pub what: UnknownWhat,
    /// 所在图层。
    pub layer_id: String,
    /// 所在操作（如果是操作）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<String>,
    /// 文件里写的名字，如操作类型名。
    pub name: String,
}

/// 不认识的内容的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum UnknownWhat {
    /// 操作类型没有登记。
    OperationType,
    /// 操作版本比登记表新。
    OperationVersion,
    LayerKind,
    BlendMode,
    MaskShape,
}

/// 编号：1～64 个字母、数字、`_`、`-`、`.`。
pub fn check_id(id: &str) -> Result<(), CommandError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c == b'.');
    if ok {
        Ok(())
    } else {
        Err(CommandError::new(ErrorCode::InvalidId, format!("编号 {id:?} 应为 1～64 个字母、数字、_、-、.")))
    }
}

/// 资产引用：哈希写法正确，格式在 `allowed` 里。
pub fn check_asset<S: AsRef<str>>(asset: &AssetRef, allowed: &[S]) -> Result<(), CommandError> {
    if asset.hex().is_none() {
        return Err(
            CommandError::new(ErrorCode::InvalidAsset, "资产哈希应为 sha256: 加 64 位小写十六进制").with_field("hash")
        );
    }
    if !allowed.iter().any(|m| m.as_ref() == asset.media_type) {
        return Err(CommandError::new(
            ErrorCode::InvalidAsset,
            format!("资产格式 {} 不允许用在这里", asset.media_type),
        )
        .with_field("mediaType")
        .with_arg("allowed", allowed.iter().map(|m| m.as_ref().to_owned()).collect::<Vec<_>>()));
    }
    if asset.width == Some(0) || asset.height == Some(0) {
        return Err(CommandError::new(ErrorCode::InvalidAsset, "资产的宽高不能为 0"));
    }
    Ok(())
}

fn finite(v: f64, field: &str) -> Result<(), CommandError> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(CommandError::new(ErrorCode::NotFinite, format!("{field} 不是有限的数")).with_field(field))
    }
}

fn in_range(v: f64, min: f64, max: f64, field: &str, code: ErrorCode) -> Result<(), CommandError> {
    finite(v, field)?;
    if v < min || v > max {
        return Err(CommandError::new(code, format!("{field} 的值 {v} 超出范围 {min}～{max}"))
            .with_field(field)
            .with_arg("value", v)
            .with_arg("min", min)
            .with_arg("max", max));
    }
    Ok(())
}

fn point(p: &Point, field: &str) -> Result<(), CommandError> {
    finite(p[0], field)?;
    finite(p[1], field)
}

/// 原图坐标里的矩形：有限、宽高大于 0。
pub fn check_rect(r: &Rect, field: &str) -> Result<(), CommandError> {
    for (v, name) in [(r.x, "x"), (r.y, "y"), (r.width, "width"), (r.height, "height")] {
        finite(v, &format!("{field}.{name}"))?;
    }
    if r.width <= 0.0 || r.height <= 0.0 {
        return Err(CommandError::new(ErrorCode::InvalidValue, "矩形的宽高应大于 0").with_field(field));
    }
    Ok(())
}

/// 冲洗设置。
pub fn check_develop(d: &DevelopSettings) -> Result<(), CommandError> {
    let wb = &d.color.white_balance;
    let field = "develop.color.whiteBalance";
    if let Some(t) = wb.temperature {
        in_range(t, 2000.0, 50000.0, &format!("{field}.temperature"), ErrorCode::ParamOutOfRange)?;
    }
    if let Some(t) = wb.tint {
        in_range(t, -150.0, 150.0, &format!("{field}.tint"), ErrorCode::ParamOutOfRange)?;
    }
    if wb.mode == WhiteBalanceMode::Custom && (wb.temperature.is_none() || wb.tint.is_none()) {
        return Err(CommandError::new(ErrorCode::InvalidValue, "自定义白平衡需要同时给出色温和色调").with_field(field));
    }
    if !wb.mode.is_known() || !d.decode.highlights.is_known() {
        return Err(CommandError::new(ErrorCode::InvalidValue, "冲洗设置里有不认识的取值").with_field("develop"));
    }
    if d.color.profile.trim().is_empty() {
        return Err(CommandError::new(ErrorCode::InvalidValue, "相机色彩配置不能为空，自动选择写 \"auto\"")
            .with_field("develop.color.profile"));
    }
    Ok(())
}

/// 输出几何。
pub fn check_geometry(g: &OutputGeometry) -> Result<(), CommandError> {
    if g.quarter_turns > 3 {
        return Err(
            CommandError::new(ErrorCode::ParamOutOfRange, "quarterTurns 应为 0～3").with_field("geometry.quarterTurns")
        );
    }
    if let Some(Crop { center, width, height, angle, .. }) = &g.crop {
        point(center, "geometry.crop.center")?;
        in_range(*angle, -45.0, 45.0, "geometry.crop.angle", ErrorCode::ParamOutOfRange)?;
        for (v, name) in [(*width, "width"), (*height, "height")] {
            finite(v, &format!("geometry.crop.{name}"))?;
            if v <= 0.0 {
                return Err(CommandError::new(ErrorCode::InvalidValue, "裁剪框的宽高应大于 0")
                    .with_field(format!("geometry.crop.{name}")));
            }
        }
    }
    Ok(())
}

/// 蒙版。
pub fn check_mask(registry: &Registry, mask: &Mask) -> Result<(), CommandError> {
    for (i, part) in mask.parts.iter().enumerate() {
        let field = format!("mask.parts[{i}]");
        let err = |e: CommandError| e.in_field(&field);
        if !part.mode.is_known() {
            return Err(err(CommandError::new(ErrorCode::InvalidValue, format!("蒙版组合方式 {} 不认识", part.mode))
                .with_field("mode")));
        }
        in_range(part.feather, 0.0, 0.5, "feather", ErrorCode::InvalidValue).map_err(err)?;
        let Some(shape) = part.shape.known() else {
            return Err(err(CommandError::new(
                ErrorCode::InvalidValue,
                format!("蒙版种类 {} 没有登记", part.shape.tag()),
            )
            .with_field("shape.kind")));
        };
        if !registry.mask_shape_allowed(part.shape.tag()) {
            return Err(err(CommandError::new(
                ErrorCode::InvalidValue,
                format!("蒙版种类 {} 没有登记", part.shape.tag()),
            )
            .with_field("shape.kind")));
        }
        check_shape(shape).map_err(|e| err(e.in_field("shape")))?;
    }
    Ok(())
}

fn check_shape(shape: &MaskShape) -> Result<(), CommandError> {
    let unit = |v: f64, f: &str| in_range(v, 0.0, 1.0, f, ErrorCode::InvalidValue);
    match shape {
        MaskShape::Brush(b) => {
            for (i, s) in b.strokes.iter().enumerate() {
                let f = format!("strokes[{i}]");
                if s.points.is_empty() {
                    return Err(CommandError::new(ErrorCode::InvalidValue, "笔画至少要有一个点").with_field(f));
                }
                for p in &s.points {
                    point(p, &format!("{f}.points"))?;
                }
                in_range(s.radius, 0.0, 1.0, &format!("{f}.radius"), ErrorCode::InvalidValue)?;
                if s.radius <= 0.0 {
                    return Err(CommandError::new(ErrorCode::InvalidValue, "笔刷半径应大于 0")
                        .with_field(format!("{f}.radius")));
                }
                unit(s.hardness, &format!("{f}.hardness"))?;
                unit(s.flow, &format!("{f}.flow"))?;
            }
        }
        MaskShape::LinearGradient(g) => {
            point(&g.start, "start")?;
            point(&g.end, "end")?;
            if g.start == g.end {
                return Err(
                    CommandError::new(ErrorCode::InvalidValue, "线性渐变的起点和终点不能相同").with_field("end")
                );
            }
        }
        MaskShape::RadialGradient(g) => {
            point(&g.center, "center")?;
            finite(g.angle, "angle")?;
            for (v, f) in [(g.radius_x, "radiusX"), (g.radius_y, "radiusY")] {
                finite(v, f)?;
                if v <= 0.0 {
                    return Err(CommandError::new(ErrorCode::InvalidValue, "径向渐变的半径应大于 0").with_field(f));
                }
            }
        }
        MaskShape::LuminanceRange(r) => {
            unit(r.low, "low")?;
            unit(r.high, "high")?;
            unit(r.softness, "softness")?;
            if r.low > r.high {
                return Err(CommandError::new(ErrorCode::InvalidValue, "亮度范围的下限不能大于上限").with_field("low"));
            }
        }
        MaskShape::ColorRange(r) => {
            in_range(r.hue, 0.0, 360.0, "hue", ErrorCode::InvalidValue)?;
            in_range(r.hue_width, 0.0, 180.0, "hueWidth", ErrorCode::InvalidValue)?;
            unit(r.min_saturation, "minSaturation")?;
            unit(r.softness, "softness")?;
        }
        MaskShape::Bitmap(b) => check_asset(&b.asset, &["image/png"]).map_err(|e| e.in_field("asset"))?,
    }
    Ok(())
}

/// 像素图层的内容。
pub fn check_pixel(registry: &Registry, p: &PixelContent) -> Result<(), CommandError> {
    check_asset(&p.asset, &["image/png"]).map_err(|e| {
        let e = e.in_field("pixel.asset");
        if e.code == ErrorCode::InvalidAsset { CommandError { code: ErrorCode::PixelAssetRequired, ..e } } else { e }
    })?;
    point(&p.center, "pixel.center")?;
    let spec = registry.layer_kind(&crate::document::LayerKind::Pixel);
    for (name, v) in [("scale", p.scale), ("rotation", p.rotation)] {
        let field = format!("pixel.{name}");
        match spec.and_then(|s| s.properties.iter().find(|p| p.name == name)) {
            Some(prop) => {
                prop.check(&v.into(), &field)?;
            }
            None => finite(v, &field)?,
        }
    }
    Ok(())
}

/// 图层共有属性和种类相关内容（不含操作）。
pub fn check_layer_shell(registry: &Registry, layer: &Layer) -> Result<(), CommandError> {
    let field = |f: &str| format!("layers[{}].{f}", layer.id);
    check_id(&layer.id).map_err(|e| e.with_field(field("id")))?;
    if let Some(spec) = registry.layer_property("opacity") {
        spec.check(&layer.opacity.into(), &field("opacity"))?;
    }
    if layer.blend_mode.is_known() && !registry.blend_mode_allowed(&layer.blend_mode) {
        return Err(CommandError::new(ErrorCode::InvalidValue, format!("混合模式 {} 没有登记", layer.blend_mode))
            .with_field(field("blendMode")));
    }
    if let Some(mask) = &layer.mask {
        check_mask(registry, mask).map_err(|e| e.in_field(&format!("layers[{}]", layer.id)))?;
    }
    if let Some(LayerContent::Pixel(p)) = layer.content.known() {
        check_pixel(registry, p).map_err(|e| e.in_field(&format!("layers[{}]", layer.id)))?;
    }
    Ok(())
}

/// 一个已登记类型的操作在它所在图层里是否合规；返回"超出建议范围"一类的提示。
pub fn check_operation(registry: &Registry, layer: &Layer, op: &Operation) -> Result<Vec<Warning>, CommandError> {
    let Some(spec) = registry.get(&op.op_type) else {
        return Err(CommandError::new(ErrorCode::UnknownOperationType, format!("操作类型 {} 没有登记", op.op_type))
            .with_field("type")
            .with_arg("type", op.op_type.as_str()));
    };
    check_id(&op.id).map_err(|e| e.with_field("id"))?;
    let kind = layer.kind();
    if !spec.layer_kinds.contains(&kind) {
        return Err(CommandError::new(
            ErrorCode::OperationNotAllowed,
            format!("{} 不能放在{}图层里", op.op_type, kind),
        )
        .with_field("type")
        .with_arg("type", op.op_type.as_str())
        .with_arg("layerKind", kind.as_str()));
    }
    if layer.mask.is_some() && !spec.localizable {
        return Err(CommandError::new(
            ErrorCode::OperationNotAllowed,
            format!("{} 不能放在带蒙版的图层里", op.op_type),
        )
        .with_field("type")
        .with_arg("type", op.op_type.as_str()));
    }
    match (spec.target, &op.target) {
        (TargetRule::Required, None) => {
            return Err(CommandError::new(ErrorCode::InvalidValue, format!("{} 需要目标（几何快照）", op.op_type))
                .with_field("target"));
        }
        (TargetRule::None, Some(_)) => {
            return Err(
                CommandError::new(ErrorCode::InvalidValue, format!("{} 不接受目标", op.op_type)).with_field("target")
            );
        }
        _ => {}
    }
    if let Some(target) = &op.target {
        let s = &target.snapshot;
        for (i, p) in s.points.iter().enumerate() {
            point(&p.center, &format!("target.snapshot.points[{i}].center"))?;
            in_range(p.radius, 0.0, 1.0, &format!("target.snapshot.points[{i}].radius"), ErrorCode::InvalidValue)?;
            if let Some(sample) = &p.sample {
                point(sample, &format!("target.snapshot.points[{i}].sample"))?;
            }
        }
        for (i, c) in s.contours.iter().enumerate() {
            for p in &c.points {
                point(p, &format!("target.snapshot.contours[{i}].points"))?;
            }
        }
        for (name, p) in &s.control_points {
            point(p, &format!("target.snapshot.controlPoints.{name}"))?;
        }
        if let Some(a) = &s.asset {
            check_asset(a, crate::document::ASSET_MEDIA_TYPES).map_err(|e| e.in_field("target.snapshot.asset"))?;
        }
    }
    let mut warnings = Vec::new();
    for (name, value) in &op.params {
        let field = format!("params.{name}");
        let Some(param) = spec.param(name) else {
            return Err(CommandError::new(ErrorCode::UnknownParam, format!("{} 没有参数 {name}", op.op_type))
                .with_field(field)
                .with_arg("param", name.as_str()));
        };
        if let Some(w) = param.check(value, &field)? {
            warnings.push(w);
        }
    }
    Ok(warnings)
}

/// `nextId` 的上限：JavaScript 能精确表示的最大整数（界面要读这个数）。
pub const MAX_NEXT_ID: u64 = (1 << 53) - 1;

/// 检查整份文档。
pub fn check_document(registry: &Registry, doc: &EditDocument) -> DocumentReport {
    let mut report = DocumentReport::default();
    let mut problem = |e: CommandError| report.problems.push(e);

    match doc.layers.first() {
        None => problem(
            CommandError::new(ErrorCode::InvalidDocument, "图层列表为空，应至少有基础调整图层").with_field("layers"),
        ),
        Some(base) => {
            let base_kind = base.content.known().map(|c| matches!(c, LayerContent::Adjustment(_)));
            if !base.is_base() || base_kind != Some(true) || base.mask.is_some() {
                problem(
                    CommandError::new(ErrorCode::InvalidDocument, "最底层应是没有蒙版的基础调整图层（编号 base）")
                        .with_field("layers[0]"),
                );
            }
            // 契约"编辑文档"第 3 节规则 1。不认识的混合模式也不是 normal，同样违反。
            for (wrong, what, field) in [
                (base.opacity != 1.0, "不透明度", "opacity"),
                (base.blend_mode != BlendMode::Normal, "混合模式", "blendMode"),
            ] {
                if wrong {
                    problem(
                        CommandError::new(ErrorCode::InvalidDocument, format!("基础调整图层不能改{what}"))
                            .with_field(format!("layers[0].{field}")),
                    );
                }
            }
        }
    }
    if let Err(e) = check_rect(&doc.canvas.rect(), "canvas") {
        problem(e);
    }
    if let Err(e) = check_develop(&doc.develop) {
        problem(e);
    }
    if let Err(e) = check_geometry(&doc.geometry) {
        problem(e);
    }
    if doc.next_id > MAX_NEXT_ID {
        problem(
            CommandError::new(ErrorCode::InvalidDocument, format!("nextId 超过上限 {MAX_NEXT_ID}"))
                .with_field("nextId")
                .with_arg("max", MAX_NEXT_ID),
        );
    }

    // 图层和操作共用一个编号空间：操作也不能用任何图层的编号。
    let all_layer_ids: BTreeSet<&str> = doc.layers.iter().map(|l| l.id.as_str()).collect();
    let mut layer_ids = BTreeSet::new();
    let mut op_ids = BTreeSet::new();
    let mut unknown = Vec::new();
    for (index, layer) in doc.layers.iter().enumerate() {
        if !layer_ids.insert(layer.id.as_str()) {
            problem(
                CommandError::new(ErrorCode::DuplicateId, format!("图层编号 {} 重复", layer.id))
                    .with_field(format!("layers[{index}].id")),
            );
        }
        if index > 0 && layer.id == BASE_LAYER_ID {
            problem(
                CommandError::new(ErrorCode::InvalidDocument, "只有最底层可以用编号 base")
                    .with_field(format!("layers[{index}].id")),
            );
        }
        if !layer.kind().is_known() {
            unknown.push(UnknownContent {
                what: UnknownWhat::LayerKind,
                layer_id: layer.id.clone(),
                op_id: None,
                name: layer.kind().to_string(),
            });
        }
        if !layer.blend_mode.is_known() {
            unknown.push(UnknownContent {
                what: UnknownWhat::BlendMode,
                layer_id: layer.id.clone(),
                op_id: None,
                name: layer.blend_mode.to_string(),
            });
        }
        if let Some(mask) = &layer.mask {
            for part in &mask.parts {
                if part.shape.known().is_none() {
                    unknown.push(UnknownContent {
                        what: UnknownWhat::MaskShape,
                        layer_id: layer.id.clone(),
                        op_id: None,
                        name: part.shape.tag().to_owned(),
                    });
                }
            }
        }
        // 共有属性里不认识的取值不算违规（已列入 unknown），其余照常检查。
        let mut shell = layer.clone();
        if !shell.blend_mode.is_known() {
            shell.blend_mode = BlendMode::Normal;
        }
        if let Some(mask) = &mut shell.mask {
            mask.parts.retain(|p| p.shape.known().is_some());
        }
        if let Err(e) = check_layer_shell(registry, &shell) {
            problem(e);
        }

        let mut types = BTreeSet::new();
        let is_adjustment = matches!(layer.content.known(), Some(LayerContent::Adjustment(_)));
        for op in layer.operations() {
            let field = format!("layers[{}].operations[{}]", layer.id, op.id);
            if !op_ids.insert(op.id.as_str()) {
                problem(
                    CommandError::new(ErrorCode::DuplicateId, format!("操作编号 {} 重复", op.id))
                        .with_field(field.clone()),
                );
            } else if all_layer_ids.contains(op.id.as_str()) {
                problem(
                    CommandError::new(ErrorCode::DuplicateId, format!("操作编号 {} 与图层编号相同", op.id))
                        .with_field(field.clone()),
                );
            }
            if is_adjustment && !types.insert(op.op_type.as_str()) {
                problem(
                    CommandError::new(
                        ErrorCode::DuplicateOperation,
                        format!("同一个调整图层里 {} 有不止一份", op.op_type),
                    )
                    .with_field(field.clone()),
                );
            }
            match registry.get(&op.op_type) {
                None => unknown.push(UnknownContent {
                    what: UnknownWhat::OperationType,
                    layer_id: layer.id.clone(),
                    op_id: Some(op.id.clone()),
                    name: op.op_type.clone(),
                }),
                Some(spec) if op.op_version > spec.op_version => unknown.push(UnknownContent {
                    what: UnknownWhat::OperationVersion,
                    layer_id: layer.id.clone(),
                    op_id: Some(op.id.clone()),
                    name: format!("{}@{}", op.op_type, op.op_version),
                }),
                Some(_) => {
                    if let Err(e) = check_operation(registry, layer, op) {
                        problem(e.in_field(&field));
                    }
                }
            }
        }
    }
    report.unknown = unknown;
    report
}

/// 找出不存在的资产引用（是否存在由调用方判断，本包不做输入输出）。文档照常读入，界面据此提示。
pub fn missing_assets(doc: &EditDocument, exists: impl Fn(&AssetRef) -> bool) -> Vec<&AssetRef> {
    let mut seen = BTreeSet::new();
    doc.asset_refs().into_iter().filter(|a| seen.insert(a.hash.as_str())).filter(|a| !exists(a)).collect()
}
