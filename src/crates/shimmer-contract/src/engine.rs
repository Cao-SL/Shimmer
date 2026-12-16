//! 文档引擎：按登记表校验、执行命令、撤销重做。不含图像处理，不依赖内核和平台，不做输入输出。
//!
//! 内核（N06）以后只需要实现 [`Viewer`]（把文档画出来、量数字）。
//!
//! 撤销重做按"每步保存一份文档快照"实现，但快照之间共享没有变化的部分：图层按编号比较，
//! 没变的图层只存一个共享指针。拖一个滑块产生的一步只多存一个图层，所以一万步之内内存可控
//! （见测试 `history_memory`）。历史超过 [`HISTORY_LIMIT`] 步时丢掉最早的。

use crate::command::{Command, EditResult, HistoryEntry, HistoryView, Metric, NewLayer, Outcome, Reply, Viewer};
use crate::document::EDIT_VERSION;
use crate::document::{
    BASE_LAYER_ID, EditDocument, Layer, LayerContent, LayerKind, Operation, OperationList, ParamValue, Rect, SourceKind,
};
use crate::error::{CommandError, ErrorCode, Warning, WarningCode};
use crate::json::{Extra, parse_value};
use crate::load::{load_edit_document_with, read_only_error, save_edit_document};
use crate::registry::Registry;
use crate::validate::{
    DocumentReport, check_develop, check_document, check_geometry, check_id, check_mask, check_operation, check_rect,
};
use crate::version::{Access, Compat, MIGRATIONS, Migration, ReadOnlyReason};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

/// 历史最多保留的步数。
pub const HISTORY_LIMIT: usize = 10_000;
/// 合并键的最大长度（字符）。
pub const MAX_COALESCE_LEN: usize = 128;
/// 预览图的最大边长。
pub const MAX_PREVIEW_EDGE: u32 = 16_384;
/// 直方图最多的格数。
pub const MAX_HISTOGRAM_BINS: u32 = 4_096;

/// 文档引擎：一份打开的编辑文档，加上它的修改历史。
pub struct Engine {
    registry: Arc<Registry>,
    doc: EditDocument,
    access: Access,
    report: DocumentReport,
    history: History,
    revision: u64,
    viewer: Option<Box<dyn Viewer>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("revision", &self.revision)
            .field("access", &self.access)
            .field("layers", &self.doc.layers.len())
            .field("history", &self.history.labels.len())
            .finish()
    }
}

impl Engine {
    /// 新文档。
    pub fn new(registry: Arc<Registry>) -> Self {
        Self::from_document(registry, EditDocument::new())
    }

    /// 打开内存里的一份文档。版本比程序新或内容违反规则时只读打开。
    pub fn from_document(registry: Arc<Registry>, doc: EditDocument) -> Self {
        let report = check_document(&registry, &doc);
        let access = if matches!(doc.format_version.compat(EDIT_VERSION), Compat::NewerMinor | Compat::NewerMajor) {
            Access::ReadOnly {
                reason: ReadOnlyReason::NewerVersion,
                message: format!(
                    "这份文档来自更新版本的浮光（格式 {}，本程序支持到 {EDIT_VERSION}），只能查看，不能修改和保存",
                    doc.format_version
                ),
            }
        } else if !report.is_valid() {
            Access::ReadOnly {
                reason: ReadOnlyReason::InvalidDocument,
                message: format!("文档内容不符合契约（{}），只能查看，不能修改和保存", report.problems[0]),
            }
        } else {
            Access::Editable
        };
        let history = History::new(&doc, HISTORY_LIMIT);
        Self { registry, doc, access, report, history, revision: 0, viewer: None }
    }

    /// 从 JSON 文本打开（用本程序登记的升级步骤）。
    pub fn open_json(registry: Arc<Registry>, text: &str) -> Result<Self, CommandError> {
        Self::open_json_with(registry, text, MIGRATIONS)
    }

    /// 从 JSON 文本打开，用给定的升级步骤。
    pub fn open_json_with(registry: Arc<Registry>, text: &str, migrations: &[Migration]) -> Result<Self, CommandError> {
        let loaded = load_edit_document_with(text, migrations)?;
        let mut engine = Self::from_document(registry, loaded.value);
        if loaded.access.is_read_only() {
            engine.access = loaded.access;
        }
        Ok(engine)
    }

    /// 历史步数上限（测试用；默认 [`HISTORY_LIMIT`]）。
    pub fn set_history_limit(&mut self, limit: usize) {
        self.history.limit = limit.max(1);
        self.history.trim();
    }

    /// 接入"看"类命令的实现（内核）。
    pub fn set_viewer(&mut self, viewer: Box<dyn Viewer>) {
        self.viewer = Some(viewer);
    }

    pub fn document(&self) -> &EditDocument {
        &self.doc
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    pub fn access(&self) -> &Access {
        &self.access
    }

    /// 最近一次检查的结果：不认识的内容、（只读时）违反的规则。
    pub fn report(&self) -> &DocumentReport {
        &self.report
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 按固定格式写出当前文档。只读时返回 `readOnly`。
    pub fn save_json(&self) -> Result<String, CommandError> {
        if let Access::ReadOnly { reason, .. } = &self.access {
            return Err(read_only_error(*reason));
        }
        save_edit_document(&self.doc)
    }

    /// 处理一条 JSON 命令，返回 JSON 回复。任何输入都不会让程序崩溃。
    pub fn handle_json(&mut self, request: &str) -> String {
        let reply = self.handle(request);
        // 回复类型的序列化不会失败。
        serde_json::to_string(&reply).expect("回复的序列化不会失败")
    }

    /// 处理一条 JSON 命令。
    pub fn handle(&mut self, request: &str) -> Reply {
        let result = parse_value(request).and_then(Command::from_json_value).and_then(|cmd| self.execute(&cmd));
        Reply::from_result(result)
    }

    /// 执行一条命令。
    pub fn execute(&mut self, cmd: &Command) -> Result<Outcome, CommandError> {
        match cmd {
            Command::ListOperations => Ok(Outcome::Operations { registry: self.registry.export() }),
            Command::GetDocument => Ok(Outcome::Document {
                document: self.doc.clone(),
                revision: self.revision,
                access: self.access.clone(),
                unknown: self.report.unknown.clone(),
            }),
            Command::GetHistory => Ok(Outcome::History { history: self.history.view() }),
            Command::Undo => self.step_history(true),
            Command::Redo => self.step_history(false),
            Command::RenderPreview { region, width, height, up_to_layer } => {
                self.check_look(Some(region), up_to_layer.as_deref())?;
                for (v, f) in [(*width, "width"), (*height, "height")] {
                    if v == 0 || v > MAX_PREVIEW_EDGE {
                        return Err(CommandError::new(
                            ErrorCode::InvalidValue,
                            format!("预览的{f}应为 1～{MAX_PREVIEW_EDGE}"),
                        )
                        .with_field(f));
                    }
                }
                let viewer = self.viewer.as_mut().ok_or_else(not_implemented)?;
                let image = viewer.render_preview(&self.doc, region, (*width, *height), up_to_layer.as_deref())?;
                Ok(Outcome::Preview { image })
            }
            Command::Measure { region, metrics, up_to_layer } => {
                self.check_look(region.as_ref(), up_to_layer.as_deref())?;
                if metrics.is_empty() {
                    return Err(CommandError::new(ErrorCode::InvalidCommand, "至少要量一项").with_field("metrics"));
                }
                for (i, m) in metrics.iter().enumerate() {
                    if let Metric::Histogram { bins } = m
                        && (*bins == 0 || *bins > MAX_HISTOGRAM_BINS)
                    {
                        return Err(CommandError::new(
                            ErrorCode::InvalidValue,
                            format!("直方图格数应为 1～{MAX_HISTOGRAM_BINS}"),
                        )
                        .with_field(format!("metrics[{i}].bins")));
                    }
                }
                let region = region.unwrap_or(self.doc.canvas);
                let viewer = self.viewer.as_mut().ok_or_else(not_implemented)?;
                let measurements = viewer.measure(&self.doc, &region, metrics, up_to_layer.as_deref())?;
                Ok(Outcome::Measurements { measurements })
            }
            edit => self.edit(edit).map(Outcome::Edited),
        }
    }

    fn check_look(&self, region: Option<&Rect>, up_to_layer: Option<&str>) -> Result<(), CommandError> {
        if let Some(r) = region {
            check_rect(r, "region")?;
        }
        if let Some(id) = up_to_layer
            && self.doc.layer(id).is_none()
        {
            return Err(unknown_layer(id).with_field("upToLayer"));
        }
        Ok(())
    }

    fn ensure_editable(&self) -> Result<(), CommandError> {
        match &self.access {
            Access::Editable => Ok(()),
            Access::ReadOnly { reason, .. } => Err(read_only_error(*reason)),
        }
    }

    fn edit(&mut self, cmd: &Command) -> Result<EditResult, CommandError> {
        self.ensure_editable()?;
        let key = cmd.coalesce();
        if let Some(k) = key
            && (k.is_empty() || k.chars().count() > MAX_COALESCE_LEN)
        {
            return Err(CommandError::new(
                ErrorCode::InvalidValue,
                format!("coalesce 应为 1～{MAX_COALESCE_LEN} 个字符"),
            )
            .with_field("coalesce"));
        }
        let mut work = self.doc.clone();
        let mut ctx = EditCtx::default();
        apply(&self.registry, &mut work, cmd, &mut ctx)?;
        let report = check_document(&self.registry, &work);
        if let Some(problem) = report.problems.into_iter().next() {
            return Err(problem);
        }
        let changed = work != self.doc;
        let coalesced = changed && key.is_some() && self.history.open_key() == key;
        if changed {
            self.doc = work;
            self.report = DocumentReport { problems: Vec::new(), unknown: report.unknown };
            if coalesced {
                self.history.amend(&self.doc);
            } else {
                let entry = HistoryEntry { command: cmd.name().to_owned(), label: label_of(cmd) };
                self.history.push(&self.doc, entry, key);
            }
            self.revision += 1;
        } else if key.is_none() || self.history.open_key() != key {
            // 成功执行的别的修改（哪怕没有改变文档）也算"中间有别的命令"，之后同键不再合并。
            self.history.close();
        }
        Ok(EditResult { changed, coalesced, created_ids: ctx.created, warnings: ctx.warnings, ..self.state() })
    }

    /// 修改、撤销、重做之后的共同状态。
    fn state(&self) -> EditResult {
        EditResult {
            revision: self.revision,
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
            access: self.access.clone(),
            unknown: self.report.unknown.clone(),
            ..EditResult::default()
        }
    }

    fn step_history(&mut self, undo: bool) -> Result<Outcome, CommandError> {
        self.ensure_editable()?;
        let doc = if undo {
            self.history.undo().ok_or_else(|| CommandError::new(ErrorCode::NothingToUndo, "已经撤销到最早的一步"))?
        } else {
            self.history.redo().ok_or_else(|| CommandError::new(ErrorCode::NothingToRedo, "没有可以重做的步骤"))?
        };
        self.doc = doc;
        self.report = check_document(&self.registry, &self.doc);
        self.revision += 1;
        Ok(Outcome::Edited(EditResult { changed: true, ..self.state() }))
    }

    /// 设为只读。打开项目的一方（N07）发现项目被别的窗口占用时用 [`ReadOnlyReason::ProjectLocked`]；
    /// 之后修改、撤销、重做都返回 `readOnly`，`getDocument` 的 `access` 说明原因。
    /// 已经因为别的原因只读时保持原来的原因。
    pub fn set_read_only(&mut self, reason: ReadOnlyReason, message: impl Into<String>) {
        if !self.access.is_read_only() {
            self.access = Access::ReadOnly { reason, message: message.into() };
        }
    }

    /// 解除 [`ReadOnlyReason::ProjectLocked`]（占用的窗口关了）。别的原因的只读不能解除，返回 false。
    pub fn release_project_lock(&mut self) -> bool {
        match &self.access {
            Access::ReadOnly { reason: ReadOnlyReason::ProjectLocked, .. } => {
                self.access = Access::Editable;
                true
            }
            Access::ReadOnly { .. } => false,
            Access::Editable => true,
        }
    }

    /// 历史占用的统计（诊断和测试用）。
    pub fn history_stats(&self) -> HistoryStats {
        self.history.stats()
    }
}

fn not_implemented() -> CommandError {
    CommandError::new(ErrorCode::NotImplemented, "内核还没有接入，取不到预览和数字")
}

fn unknown_layer(id: &str) -> CommandError {
    CommandError::new(ErrorCode::UnknownLayer, format!("找不到图层 {id}")).with_arg("layerId", id)
}

fn label_of(cmd: &Command) -> String {
    match cmd {
        Command::Batch { label: Some(l), .. } => l.clone(),
        Command::SetOperation { op_type, .. } => format!("setOperation {op_type}"),
        Command::RemoveOperation { op_type: Some(t), .. } => format!("removeOperation {t}"),
        Command::AddLayer { layer, .. } => format!("addLayer {}", layer.kind),
        Command::RemoveLayer { layer_id, .. }
        | Command::MoveLayer { layer_id, .. }
        | Command::SetLayer { layer_id, .. }
        | Command::SetMask { layer_id, .. } => format!("{} {layer_id}", cmd.name()),
        other => other.name().to_owned(),
    }
}

#[derive(Default)]
struct EditCtx {
    created: Vec<String>,
    warnings: Vec<Warning>,
}

fn layer_mut<'a>(doc: &'a mut EditDocument, id: &str) -> Result<&'a mut Layer, CommandError> {
    doc.layers.iter_mut().find(|l| l.id == id).ok_or_else(|| unknown_layer(id).with_field("layerId"))
}

fn id_taken(doc: &EditDocument, id: &str) -> bool {
    doc.layers.iter().any(|l| l.id == id) || doc.operations().any(|(_, op)| op.id == id)
}

/// 按计数器生成下一个没被占用的编号。
fn alloc_id(doc: &mut EditDocument, prefix: &str) -> String {
    loop {
        let id = format!("{prefix}{}", doc.next_id);
        // 到上限后不再增加；check_document 会拒绝超过上限的 nextId。
        doc.next_id = doc.next_id.saturating_add(1);
        if !id_taken(doc, &id) || doc.next_id == u64::MAX {
            return id;
        }
    }
}

fn base_locked(what: &str) -> CommandError {
    CommandError::new(ErrorCode::BaseLayerLocked, format!("基础调整图层不能{what}")).with_field("layerId")
}

/// 在 `doc` 上执行一条修改命令。失败时 `doc` 可能改了一半，由调用方丢弃。
fn apply(reg: &Registry, doc: &mut EditDocument, cmd: &Command, ctx: &mut EditCtx) -> Result<(), CommandError> {
    match cmd {
        Command::AddLayer { layer, index, .. } => add_layer(reg, doc, layer, *index, ctx),
        Command::RemoveLayer { layer_id, .. } => {
            if layer_id == BASE_LAYER_ID {
                return Err(base_locked("删除"));
            }
            let i = doc.layer_index(layer_id).ok_or_else(|| unknown_layer(layer_id).with_field("layerId"))?;
            doc.layers.remove(i);
            Ok(())
        }
        Command::MoveLayer { layer_id, index, .. } => {
            if layer_id == BASE_LAYER_ID {
                return Err(base_locked("移动"));
            }
            let from = doc.layer_index(layer_id).ok_or_else(|| unknown_layer(layer_id).with_field("layerId"))?;
            let last = doc.layers.len() - 1;
            if *index == 0 || *index > last {
                return Err(CommandError::new(ErrorCode::InvalidIndex, format!("位置应为 1～{last}"))
                    .with_field("index")
                    .with_arg("min", 1)
                    .with_arg("max", last));
            }
            let layer = doc.layers.remove(from);
            doc.layers.insert(*index, layer);
            Ok(())
        }
        Command::SetLayer { layer_id, name, enabled, opacity, blend_mode, pixel, .. } => {
            let is_base = layer_id == BASE_LAYER_ID;
            if is_base && (opacity.is_some() || blend_mode.is_some()) {
                return Err(base_locked("改不透明度和混合模式"));
            }
            let layer = layer_mut(doc, layer_id)?;
            if let Some(n) = name {
                layer.name = n.clone();
            }
            if let Some(e) = enabled {
                layer.enabled = *e;
            }
            if let Some(o) = opacity {
                layer.opacity = *o;
            }
            if let Some(b) = blend_mode {
                if !reg.blend_mode_allowed(b) {
                    return Err(CommandError::new(ErrorCode::InvalidValue, format!("混合模式 {b} 没有登记"))
                        .with_field("blendMode"));
                }
                layer.blend_mode = b.clone();
            }
            if let Some(p) = pixel {
                match layer.content.known_mut() {
                    Some(LayerContent::Pixel(content)) => *content = p.clone(),
                    _ => {
                        return Err(
                            CommandError::new(ErrorCode::LayerKindMismatch, "只有像素图层有 pixel").with_field("pixel")
                        );
                    }
                }
            }
            Ok(())
        }
        Command::SetMask { layer_id, mask, .. } => {
            if layer_id == BASE_LAYER_ID {
                return Err(base_locked("加蒙版"));
            }
            // 新给的蒙版只能用已登记的形状；文档里读入的不认识的形状只保留，不能新加。
            if let Some(m) = mask {
                check_mask(reg, m)?;
            }
            let layer = layer_mut(doc, layer_id)?;
            layer.mask = mask.clone();
            Ok(())
        }
        Command::SetOperation { layer_id, op_id, op_type, params, enabled, source, target, .. } => set_operation(
            reg,
            doc,
            SetOp { layer_id, op_id: op_id.as_deref(), op_type, params, enabled: *enabled, source, target },
            ctx,
        ),
        Command::RemoveOperation { layer_id, op_id, op_type, .. } => {
            let layer = layer_mut(doc, layer_id)?;
            let is_adjustment = matches!(layer.content.known(), Some(LayerContent::Adjustment(_)));
            let ops = layer.operations_mut().ok_or_else(|| {
                CommandError::new(ErrorCode::LayerKindMismatch, "这种图层没有操作").with_field("layerId")
            })?;
            let pos = match (op_id, op_type) {
                (Some(id), _) => {
                    ops.iter().position(|o| &o.id == id && op_type.as_ref().is_none_or(|t| &o.op_type == t))
                }
                (None, Some(t)) if is_adjustment => ops.iter().position(|o| &o.op_type == t),
                (None, Some(_)) => {
                    return Err(
                        CommandError::new(ErrorCode::InvalidCommand, "修复图层里删除操作要给 opId").with_field("opId")
                    );
                }
                (None, None) => {
                    return Err(CommandError::new(ErrorCode::InvalidCommand, "要给 opId 或 type").with_field("opId"));
                }
            };
            let pos = pos.ok_or_else(|| {
                CommandError::new(ErrorCode::OperationNotFound, "找不到这一步操作").with_field("opId")
            })?;
            ops.remove(pos);
            Ok(())
        }
        Command::SetDevelop { develop, .. } => {
            check_develop(develop)?;
            doc.develop = develop.clone();
            Ok(())
        }
        Command::SetGeometry { geometry, .. } => {
            check_geometry(geometry)?;
            doc.geometry = geometry.clone();
            Ok(())
        }
        Command::Batch { commands, .. } => {
            if commands.is_empty() {
                return Err(
                    CommandError::new(ErrorCode::InvalidCommand, "batch 至少要有一条命令").with_field("commands")
                );
            }
            for (i, sub) in commands.iter().enumerate() {
                let field = format!("commands[{i}]");
                // batch 不能嵌套：一层就能表达"合成一步"，嵌套只会让历史和错误位置更难懂。
                if matches!(sub, Command::Batch { .. }) {
                    return Err(
                        CommandError::new(ErrorCode::NotEditCommand, "batch 里不能再放 batch").with_field(field)
                    );
                }
                if !sub.is_edit() {
                    return Err(CommandError::new(ErrorCode::NotEditCommand, format!("{} 不能放进 batch", sub.name()))
                        .with_field(field));
                }
                // 合并只看整条命令；batch 里的单条命令带键没有意义，拒绝以免调用方以为它起了作用。
                if sub.coalesce().is_some() {
                    return Err(CommandError::new(
                        ErrorCode::InvalidCommand,
                        "batch 里的命令不能带 coalesce，写在 batch 上",
                    )
                    .with_field(format!("{field}.coalesce")));
                }
                let mut sub_ctx = EditCtx::default();
                apply(reg, doc, sub, &mut sub_ctx).map_err(|e| e.in_field(&field))?;
                ctx.created.extend(sub_ctx.created);
                ctx.warnings.extend(sub_ctx.warnings.into_iter().map(|w| w.in_field(&field)));
            }
            Ok(())
        }
        Command::ListOperations
        | Command::GetDocument
        | Command::GetHistory
        | Command::Undo
        | Command::Redo
        | Command::RenderPreview { .. }
        | Command::Measure { .. } => {
            Err(CommandError::new(ErrorCode::NotEditCommand, format!("{} 不是修改命令", cmd.name())))
        }
    }
}

fn add_layer(
    reg: &Registry,
    doc: &mut EditDocument,
    new: &NewLayer,
    index: Option<usize>,
    ctx: &mut EditCtx,
) -> Result<(), CommandError> {
    let content = match (&new.kind, &new.pixel) {
        (LayerKind::Adjustment, None) => LayerContent::Adjustment(OperationList::default()),
        (LayerKind::Retouch, None) => LayerContent::Retouch(OperationList::default()),
        (LayerKind::Pixel, Some(p)) => LayerContent::Pixel(p.clone()),
        (LayerKind::Pixel, None) => {
            return Err(CommandError::new(ErrorCode::PixelAssetRequired, "像素图层必须引用一份图像资产")
                .with_field("layer.pixel"));
        }
        (LayerKind::Unknown(k), _) => {
            return Err(CommandError::new(ErrorCode::InvalidValue, format!("图层种类 {k} 不认识"))
                .with_field("layer.kind")
                .with_arg("options", LayerKind::KNOWN.to_vec()));
        }
        (_, Some(_)) => {
            return Err(
                CommandError::new(ErrorCode::LayerKindMismatch, "只有像素图层有 pixel").with_field("layer.pixel")
            );
        }
    };
    let id = match &new.id {
        Some(id) => {
            check_id(id).map_err(|e| e.with_field("layer.id"))?;
            if id == BASE_LAYER_ID || id_taken(doc, id) {
                return Err(
                    CommandError::new(ErrorCode::DuplicateId, format!("编号 {id} 已被占用")).with_field("layer.id")
                );
            }
            id.clone()
        }
        None => alloc_id(doc, "L"),
    };
    let len = doc.layers.len();
    let at = index.unwrap_or(len);
    if at == 0 || at > len {
        return Err(CommandError::new(ErrorCode::InvalidIndex, format!("位置应为 1～{len}"))
            .with_field("index")
            .with_arg("min", 1)
            .with_arg("max", len));
    }
    if let Some(b) = &new.blend_mode
        && !reg.blend_mode_allowed(b)
    {
        return Err(
            CommandError::new(ErrorCode::InvalidValue, format!("混合模式 {b} 没有登记")).with_field("layer.blendMode")
        );
    }
    // 新给的蒙版只能用已登记的形状；文档里读入的不认识的形状只保留，不能新加。
    if let Some(m) = &new.mask {
        check_mask(reg, m).map_err(|e| e.in_field("layer"))?;
    }
    let name =
        new.name.clone().unwrap_or_else(|| reg.layer_kind(&new.kind).map(|k| k.name.zh.clone()).unwrap_or_default());
    let layer = Layer {
        id: id.clone(),
        name,
        enabled: new.enabled.unwrap_or(true),
        opacity: new.opacity.unwrap_or(1.0),
        blend_mode: new.blend_mode.clone().unwrap_or(crate::document::BlendMode::Normal),
        mask: new.mask.clone(),
        source: new.source.clone().unwrap_or_default(),
        content: content.into(),
        extra: Extra::new(),
    };
    doc.layers.insert(at, layer);
    ctx.created.push(id);
    Ok(())
}

struct SetOp<'a> {
    layer_id: &'a str,
    op_id: Option<&'a str>,
    op_type: &'a str,
    params: &'a BTreeMap<String, ParamValue>,
    enabled: Option<bool>,
    source: &'a Option<crate::document::Source>,
    target: &'a Option<crate::document::Target>,
}

fn set_operation(
    reg: &Registry,
    doc: &mut EditDocument,
    cmd: SetOp<'_>,
    ctx: &mut EditCtx,
) -> Result<(), CommandError> {
    let spec = reg.get(cmd.op_type).ok_or_else(|| {
        CommandError::new(ErrorCode::UnknownOperationType, format!("操作类型 {} 没有登记", cmd.op_type))
            .with_field("type")
            .with_arg("type", cmd.op_type)
    })?;
    let layer_index = doc.layer_index(cmd.layer_id).ok_or_else(|| unknown_layer(cmd.layer_id).with_field("layerId"))?;
    let layer = &doc.layers[layer_index];
    let is_adjustment = match layer.content.known() {
        Some(LayerContent::Adjustment(_)) => true,
        Some(LayerContent::Retouch(_)) => false,
        _ => {
            return Err(CommandError::new(ErrorCode::LayerKindMismatch, "这种图层不能放操作").with_field("layerId"));
        }
    };
    let ops = layer.operations();
    let existing = match cmd.op_id {
        Some(id) => {
            let i = ops.iter().position(|o| o.id == id).ok_or_else(|| {
                CommandError::new(ErrorCode::OperationNotFound, format!("图层里没有操作 {id}")).with_field("opId")
            })?;
            if ops[i].op_type != cmd.op_type {
                return Err(CommandError::new(
                    ErrorCode::InvalidValue,
                    format!("操作 {id} 的类型是 {}", ops[i].op_type),
                )
                .with_field("type"));
            }
            Some(i)
        }
        None if is_adjustment => ops.iter().position(|o| o.op_type == cmd.op_type),
        None => None,
    };
    // 只有新建时才占用计数器，修改已有的一步不改变 nextId。
    let new_id = existing.is_none().then(|| alloc_id(doc, "op"));
    let ops = doc.layers[layer_index].operations_mut().expect("上面已确认是有操作的图层");
    let by = cmd.source.as_ref().map_or(SourceKind::User, |s| s.by.clone());
    let index = match existing {
        Some(i) => {
            let op = &mut ops[i];
            if op.op_version > spec.op_version {
                return Err(CommandError::new(ErrorCode::OperationNotAllowed, "这一步来自更新版本，不能修改")
                    .with_field("opId"));
            }
            if by == SourceKind::User && op.source.by != SourceKind::User {
                op.user_modified = true;
            } else if by != SourceKind::User && op.user_modified {
                ctx.warnings.push(
                    Warning::new(WarningCode::OverridesUserChange, "这一步被用户手动改过，现在被覆盖")
                        .with_arg("opId", op.id.as_str())
                        .with_arg("by", by.as_str()),
                );
            }
            op.op_version = spec.op_version;
            i
        }
        None => {
            // 新建：从默认值（不改变画面）开始。
            let id = new_id.expect("没有 opId 时已分配编号");
            let op = Operation {
                id: id.clone(),
                op_type: spec.op_type.clone(),
                op_version: spec.op_version,
                enabled: true,
                params: spec.default_params(),
                source: cmd.source.clone().unwrap_or_default(),
                user_modified: false,
                target: None,
                extra: Extra::new(),
            };
            // 按登记表的处理顺序插入；不认识的操作排在最后。
            let order_of = |o: &Operation| reg.get(&o.op_type).map_or(u32::MAX, |s| s.order);
            let at = ops.iter().position(|o| order_of(o) > spec.order).unwrap_or(ops.len());
            ops.insert(at, op);
            ctx.created.push(id);
            at
        }
    };
    let op = &mut ops[index];
    for (name, value) in cmd.params {
        op.params.insert(name.clone(), value.clone());
    }
    if let Some(e) = cmd.enabled {
        op.enabled = e;
    }
    if let Some(t) = cmd.target {
        op.target = Some(t.clone());
    }
    let op = op.clone();
    let warnings = check_operation(reg, &doc.layers[layer_index], &op)?;
    ctx.warnings.extend(warnings);
    Ok(())
}

// ---------------------------------------------------------------- 历史

/// 一份快照：文档头（不含图层）和各图层，没有变化的部分与上一份共享。
struct Snap {
    head: Arc<EditDocument>,
    layers: Vec<Arc<Layer>>,
}

impl Snap {
    fn capture(doc: &EditDocument, prev: Option<&Snap>) -> Snap {
        let head = EditDocument {
            format: doc.format.clone(),
            format_version: doc.format_version,
            upgraded_from: doc.upgraded_from.clone(),
            canvas: doc.canvas,
            develop: doc.develop.clone(),
            layers: Vec::new(),
            geometry: doc.geometry.clone(),
            next_id: doc.next_id,
            extra: doc.extra.clone(),
        };
        let head = match prev {
            Some(p) if *p.head == head => p.head.clone(),
            _ => Arc::new(head),
        };
        let previous: BTreeMap<&str, &Arc<Layer>> =
            prev.map(|p| p.layers.iter().map(|l| (l.id.as_str(), l)).collect()).unwrap_or_default();
        let layers = doc
            .layers
            .iter()
            .map(|l| match previous.get(l.id.as_str()) {
                Some(old) if ***old == *l => Arc::clone(old),
                _ => Arc::new(l.clone()),
            })
            .collect();
        Snap { head, layers }
    }

    fn restore(&self) -> EditDocument {
        let mut doc = (*self.head).clone();
        doc.layers = self.layers.iter().map(|l| (**l).clone()).collect();
        doc
    }
}

struct History {
    /// `snaps[0]` 是最早还能回到的状态。
    snaps: VecDeque<Snap>,
    /// `labels[i]` 是从 `snaps[i]` 到 `snaps[i + 1]` 的那一步。
    labels: VecDeque<HistoryEntry>,
    /// 当前状态是 `snaps[pos]`。
    pos: usize,
    limit: usize,
    /// 最上面一步的合并键；有值时它就是当前状态的上一步，之后同键的修改并进这一步。
    /// 新开一步、撤销、重做、别的修改都会清掉它。
    open: Option<String>,
}

impl History {
    fn new(doc: &EditDocument, limit: usize) -> Self {
        Self { snaps: VecDeque::from([Snap::capture(doc, None)]), labels: VecDeque::new(), pos: 0, limit, open: None }
    }

    fn push(&mut self, doc: &EditDocument, entry: HistoryEntry, key: Option<&str>) {
        self.snaps.truncate(self.pos + 1);
        self.labels.truncate(self.pos);
        let snap = Snap::capture(doc, self.snaps.back());
        self.snaps.push_back(snap);
        self.labels.push_back(entry);
        self.pos += 1;
        self.open = key.map(str::to_owned);
        self.trim();
    }

    fn open_key(&self) -> Option<&str> {
        self.open.as_deref()
    }

    fn close(&mut self) {
        self.open = None;
    }

    /// 把 `doc` 并进最上面一步：那一步的"之前"不变，"之后"换成 `doc`。
    /// 结果等于"之前"时把这一步拿掉。只在 `open` 有值时调用（此时当前状态就是最上面一步）。
    fn amend(&mut self, doc: &EditDocument) {
        debug_assert!(self.open.is_some() && self.pos > 0 && self.pos == self.labels.len());
        let before = &self.snaps[self.pos - 1];
        if before.restore() == *doc {
            self.snaps.pop_back();
            self.labels.pop_back();
            self.pos -= 1;
            self.open = None;
        } else {
            let snap = Snap::capture(doc, Some(before));
            self.snaps[self.pos] = snap;
        }
    }

    fn trim(&mut self) {
        while self.labels.len() > self.limit {
            self.snaps.pop_front();
            self.labels.pop_front();
            self.pos = self.pos.saturating_sub(1);
        }
    }

    fn can_undo(&self) -> bool {
        self.pos > 0
    }

    fn can_redo(&self) -> bool {
        self.pos < self.labels.len()
    }

    fn undo(&mut self) -> Option<EditDocument> {
        if !self.can_undo() {
            return None;
        }
        self.open = None;
        self.pos -= 1;
        Some(self.snaps[self.pos].restore())
    }

    fn redo(&mut self) -> Option<EditDocument> {
        if !self.can_redo() {
            return None;
        }
        self.open = None;
        self.pos += 1;
        Some(self.snaps[self.pos].restore())
    }

    fn view(&self) -> HistoryView {
        HistoryView {
            entries: self.labels.iter().cloned().collect(),
            position: self.pos,
            can_undo: self.can_undo(),
            can_redo: self.can_redo(),
        }
    }

    fn stats(&self) -> HistoryStats {
        let mut layers = std::collections::BTreeSet::new();
        let mut heads = std::collections::BTreeSet::new();
        for s in &self.snaps {
            heads.insert(Arc::as_ptr(&s.head) as usize);
            for l in &s.layers {
                layers.insert(Arc::as_ptr(l) as usize);
            }
        }
        HistoryStats {
            steps: self.labels.len(),
            stored_layers: layers.len(),
            stored_heads: heads.len(),
            layer_pointers: self.snaps.iter().map(|s| s.layers.len()).sum(),
        }
    }
}

/// 历史占用的统计。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryStats {
    /// 步数。
    pub steps: usize,
    /// 实际保存的不同图层副本数。
    pub stored_layers: usize,
    /// 实际保存的不同文档头副本数。
    pub stored_heads: usize,
    /// 所有快照里的图层指针总数。
    pub layer_pointers: usize,
}
