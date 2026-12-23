//! 照片的编辑文件和多种修法（虚拟副本）。
//!
//! 一张照片的编辑文件 `photos/<编号>/edit.json` 第一次用到时才读入；每种修法一个文档引擎。
//! 编辑文件来自更新版本时整张照片的编辑只读（契约：任何一份文档来自更新版本，整个文件只读），
//! 读不懂（损坏、读不懂的更新版本）时也只读且不覆盖；其他照片照常。
//!
//! 引擎放在 `Arc<Mutex<_>>` 里，应用外壳的通用操作接口（`edit_command` 的 `DocumentStore`）直接拿去用。
//! 锁的顺序：项目状态（`Shared::state`）→ 引擎。拿着引擎锁时不得再拿项目状态的锁，
//! 所以外部改完文档后用 `Shared::mark_photo_external` 记一笔（只碰一个不再拿别的锁的小锁）。
use super::{CLOSED_MESSAGE, MAX_JSON_BYTES, ProjectError, ProjectErrorCode, Shared, State, confirm_missing, lock};
use crate::{ErrorKind, Opts};
use serde::Serialize;
use shimmer_contract::{
    Access, Command, CommandError, EditDocument, Engine, ErrorCode, Reply,
    project::{self as pf, PhotoEditsFile, Variant, layout},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// 修法名称的最大长度（字符）。
pub const MAX_VARIANT_NAME: usize = 100;

pub(crate) enum EditsSlot {
    Loaded(PhotoEdits),
    /// 编辑文件读不懂：不覆盖，给出原因
    Broken(String),
}

pub(crate) struct PhotoEdits {
    /// 名称、不认识的字段等以它为准；文档以引擎里的为准（写盘时合起来）
    file: PhotoEditsFile,
    /// 文件整体能不能改
    access: Access,
    engines: BTreeMap<String, SharedEngine>,
}

/// 一种修法的文档引擎；可以交给应用外壳的通用操作接口共用。
pub type SharedEngine = Arc<Mutex<Engine>>;

fn new_engine(sh: &Shared, doc: EditDocument) -> SharedEngine {
    Arc::new(Mutex::new(Engine::from_document(sh.lib.cfg.registry.clone(), doc)))
}

impl PhotoEdits {
    fn new(sh: &Shared, file: PhotoEditsFile, access: Access) -> Self {
        let engines = file.variants.iter().map(|v| (v.id.clone(), new_engine(sh, v.document.clone()))).collect();
        Self { file, access, engines }
    }

    /// 这张照片的编辑文件能不能写（不是来自更新版本这类只读）。
    pub(crate) fn editable(&self) -> bool {
        matches!(self.access, Access::Editable)
    }

    /// 写盘用的完整内容。
    pub(crate) fn to_file(&self) -> Result<PhotoEditsFile, CommandError> {
        let mut f = self.file.clone();
        for v in &mut f.variants {
            if let Some(e) = self.engines.get(&v.id) {
                v.document = lock(e).document().clone();
            }
        }
        Ok(f)
    }

    fn is_edited(&self, id: &str) -> bool {
        self.engines.get(id).is_some_and(|e| *lock(e).document() != EditDocument::new())
    }
}

/// 一种修法。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VariantView {
    pub id: String,
    pub name: String,
    /// 不是空文档
    pub edited: bool,
}

/// 一张照片的修法。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoVariants {
    pub active: String,
    pub variants: Vec<VariantView>,
    pub edited: bool,
    /// 编辑只读时的原因
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only: Option<String>,
}

fn locked_message(sh: &Shared) -> Option<String> {
    sh.read_only.as_ref().filter(|_| sh.locked_out()).map(|r| r.message.clone())
}

pub(crate) fn variants_of(sh: &Shared, st: &State, photo: &str) -> PhotoVariants {
    match st.edits.get(photo) {
        Some(EditsSlot::Loaded(pe)) => {
            let variants: Vec<VariantView> = pe
                .file
                .variants
                .iter()
                .map(|v| VariantView { id: v.id.clone(), name: v.name.clone(), edited: pe.is_edited(&v.id) })
                .collect();
            let read_only = locked_message(sh).or_else(|| match &pe.access {
                Access::ReadOnly { message, .. } => Some(message.clone()),
                Access::Editable => None,
            });
            PhotoVariants {
                active: pe.file.active_variant.clone(),
                edited: variants.iter().any(|v| v.edited),
                variants,
                read_only,
            }
        }
        Some(EditsSlot::Broken(why)) => {
            PhotoVariants { active: String::new(), variants: Vec::new(), edited: true, read_only: Some(why.clone()) }
        }
        None => {
            // 还没读入。没有自己目录的照片一定是新的（只有默认的一种修法）
            let fresh = PhotoEditsFile::new(photo);
            let edited = st.has_dir.contains(photo);
            PhotoVariants {
                active: fresh.active_variant.clone(),
                variants: fresh
                    .variants
                    .iter()
                    .map(|v| VariantView { id: v.id.clone(), name: v.name.clone(), edited })
                    .collect(),
                edited,
                read_only: locked_message(sh),
            }
        }
    }
}

/// 读入一张照片的编辑文件（已经读过就什么都不做）。读文件时不拿着项目的锁。
pub(crate) fn ensure_loaded(sh: &Shared, photo: &str) -> Result<(), ProjectError> {
    let has_dir = {
        let st = lock(&sh.state);
        if st.edits.contains_key(photo) {
            return Ok(());
        }
        if !st.file.photos.iter().any(|p| p.id == photo) {
            return Err(ProjectError::unknown_photo(photo));
        }
        st.has_dir.contains(photo)
    };
    let slot = if has_dir {
        let p = sh
            .root
            .join(format!("{}/{}", layout::photo_dir(photo), layout::EDIT_FILE))
            .map_err(|e| ProjectError::io(&e))?;
        match sh.lib.fs.read_all(&p, MAX_JSON_BYTES, Opts::default()).wait() {
            Ok(bytes) => parse(sh, photo, bytes),
            // 核实是真的没有，不是整个项目包暂时不见了：当成空白来改，项目包回来后会把原来的编辑盖掉
            Err(e) if e.kind() == ErrorKind::NotFound => {
                confirm_missing(&sh.lib.fs, &p).map_err(|e| ProjectError::io(&e))?;
                EditsSlot::Loaded(PhotoEdits::new(sh, PhotoEditsFile::new(photo), Access::Editable))
            }
            // 读不了：不记下来，下次用到时再读；在读到之前这张照片改不了
            Err(e) => return Err(ProjectError::io(&e)),
        }
    } else {
        EditsSlot::Loaded(PhotoEdits::new(sh, PhotoEditsFile::new(photo), Access::Editable))
    };
    lock(&sh.state).edits.entry(photo.to_owned()).or_insert(slot);
    Ok(())
}

fn parse(sh: &Shared, photo: &str, bytes: Vec<u8>) -> EditsSlot {
    let Ok(text) = String::from_utf8(bytes) else {
        return EditsSlot::Broken("这张照片的编辑文件不是 UTF-8 文本，只能查看照片，编辑没有改动".to_owned());
    };
    match pf::load_photo_edits(&text) {
        Ok(loaded) => {
            if loaded.value.photo_id != photo {
                log::warn!("编辑文件里的照片编号与目录名不一致，按目录名处理");
            }
            EditsSlot::Loaded(PhotoEdits::new(sh, loaded.value, loaded.access))
        }
        Err(e) if e.code == ErrorCode::UnsupportedVersion => {
            EditsSlot::Broken(format!("这张照片的编辑来自更新版本的浮光，本程序读不懂，没有改动它（{}）", e.message))
        }
        Err(e) => EditsSlot::Broken(format!("这张照片的编辑文件损坏或不符合格式，没有改动它（{}）", e.message)),
    }
}

/// 拿到可改的编辑；只读、已经关闭时返回原因。
fn writable<'a>(sh: &Shared, st: &'a mut State, photo: &str) -> Result<&'a mut PhotoEdits, ProjectError> {
    if sh.closing() {
        return Err(ProjectError::new(ProjectErrorCode::ReadOnly, CLOSED_MESSAGE));
    }
    if let Some(m) = locked_message(sh) {
        return Err(ProjectError::new(ProjectErrorCode::ReadOnly, m));
    }
    match st.edits.get_mut(photo) {
        None => Err(ProjectError::unknown_photo(photo)),
        Some(EditsSlot::Broken(m)) => Err(ProjectError::new(ProjectErrorCode::EditsUnreadable, m.clone())),
        Some(EditsSlot::Loaded(pe)) => match &pe.access {
            Access::ReadOnly { message, .. } => Err(ProjectError::new(ProjectErrorCode::ReadOnly, message.clone())),
            Access::Editable => Ok(pe),
        },
    }
}

fn unknown_variant(v: &str) -> ProjectError {
    ProjectError::new(ProjectErrorCode::UnknownVariant, format!("没有修法 {v}"))
}

fn check_name(name: &str) -> Result<String, ProjectError> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > MAX_VARIANT_NAME || n.chars().any(char::is_control) {
        return Err(ProjectError::new(
            ProjectErrorCode::InvalidValue,
            format!("修法名称应为 1～{MAX_VARIANT_NAME} 个字符，不含控制字符"),
        ));
    }
    Ok(n.to_owned())
}

pub(crate) fn create_variant(
    sh: &Shared,
    photo: &str,
    from: Option<&str>,
    name: Option<String>,
) -> Result<VariantView, ProjectError> {
    ensure_loaded(sh, photo)?;
    let name = name.map(|n| check_name(&n)).transpose()?;
    let mut st = lock(&sh.state);
    let pe = writable(sh, &mut st, photo)?;
    let doc = match from {
        Some(f) => lock(pe.engines.get(f).ok_or_else(|| unknown_variant(f))?).document().clone(),
        None => EditDocument::new(),
    };
    let n = (1..).find(|n| !pe.engines.contains_key(&format!("v{n}"))).unwrap_or(1);
    let id = format!("v{n}");
    let name = name.unwrap_or_else(|| format!("修法 {n}"));
    pe.file.variants.push(Variant {
        id: id.clone(),
        name: name.clone(),
        document: doc.clone(),
        extra: Default::default(),
    });
    pe.engines.insert(id.clone(), new_engine(sh, doc));
    pe.file.active_variant = id.clone();
    let edited = pe.is_edited(&id);
    sh.mark_photo(&mut st, photo);
    Ok(VariantView { id, name, edited })
}

pub(crate) fn delete_variant(sh: &Shared, photo: &str, variant: &str) -> Result<(), ProjectError> {
    ensure_loaded(sh, photo)?;
    let mut st = lock(&sh.state);
    let pe = writable(sh, &mut st, photo)?;
    if !pe.engines.contains_key(variant) {
        return Err(unknown_variant(variant));
    }
    if pe.file.variants.len() <= 1 {
        return Err(ProjectError::new(ProjectErrorCode::LastVariant, "至少要留一种修法"));
    }
    pe.file.variants.retain(|v| v.id != variant);
    pe.engines.remove(variant);
    if pe.file.active_variant == variant {
        pe.file.active_variant = pe.file.variants[0].id.clone();
    }
    sh.mark_photo(&mut st, photo);
    Ok(())
}

pub(crate) fn set_active(sh: &Shared, photo: &str, variant: &str) -> Result<(), ProjectError> {
    ensure_loaded(sh, photo)?;
    let mut st = lock(&sh.state);
    let pe = writable(sh, &mut st, photo)?;
    if !pe.engines.contains_key(variant) {
        return Err(unknown_variant(variant));
    }
    if pe.file.active_variant != variant {
        pe.file.active_variant = variant.to_owned();
        sh.mark_photo(&mut st, photo);
    }
    Ok(())
}

pub(crate) fn rename_variant(sh: &Shared, photo: &str, variant: &str, name: &str) -> Result<(), ProjectError> {
    let name = check_name(name)?;
    ensure_loaded(sh, photo)?;
    let mut st = lock(&sh.state);
    let pe = writable(sh, &mut st, photo)?;
    let v = pe.file.variants.iter_mut().find(|v| v.id == variant).ok_or_else(|| unknown_variant(variant))?;
    if v.name != name {
        v.name = name;
        sh.mark_photo(&mut st, photo);
    }
    Ok(())
}

pub(crate) fn document(sh: &Shared, photo: &str, variant: Option<&str>) -> Result<EditDocument, ProjectError> {
    ensure_loaded(sh, photo)?;
    let st = lock(&sh.state);
    match st.edits.get(photo) {
        Some(EditsSlot::Loaded(pe)) => {
            let v = variant.unwrap_or(&pe.file.active_variant);
            pe.engines.get(v).map(|e| lock(e).document().clone()).ok_or_else(|| unknown_variant(v))
        }
        Some(EditsSlot::Broken(m)) => Err(ProjectError::new(ProjectErrorCode::EditsUnreadable, m.clone())),
        None => Err(ProjectError::unknown_photo(photo)),
    }
}

/// 会改文档的命令（含撤销、重做）。
fn is_mutating(request: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(request)
        .ok()
        .and_then(|v| Command::from_json_value(v).ok())
        .is_some_and(|c| c.is_edit() || matches!(c, Command::Undo | Command::Redo))
}

fn read_only_reply(message: String) -> String {
    let reply = Reply::from_result(Err(CommandError::new(ErrorCode::ReadOnly, message)));
    serde_json::to_string(&reply).unwrap_or_default()
}

pub(crate) fn handle(sh: &Shared, photo: &str, variant: Option<&str>, request: &str) -> Result<String, ProjectError> {
    ensure_loaded(sh, photo)?;
    let mut st = lock(&sh.state);
    let locked = if sh.closing() { Some(CLOSED_MESSAGE.to_owned()) } else { locked_message(sh) };
    let changed;
    let reply = {
        let pe = match st.edits.get_mut(photo) {
            Some(EditsSlot::Loaded(pe)) => pe,
            Some(EditsSlot::Broken(m)) => {
                return Err(ProjectError::new(ProjectErrorCode::EditsUnreadable, m.clone()));
            }
            None => return Err(ProjectError::unknown_photo(photo)),
        };
        let v = variant.map(str::to_owned).unwrap_or_else(|| pe.file.active_variant.clone());
        let file_ro = match &pe.access {
            Access::ReadOnly { message, .. } => Some(message.clone()),
            Access::Editable => None,
        };
        let mut engine = lock(pe.engines.get(&v).ok_or_else(|| unknown_variant(&v))?);
        if let Some(m) = locked.or(file_ro)
            && is_mutating(request)
        {
            return Ok(read_only_reply(m));
        }
        let before = engine.revision();
        let reply = engine.handle_json(request);
        changed = engine.revision() != before;
        reply
    };
    if changed {
        sh.mark_photo(&mut st, photo);
    }
    Ok(reply)
}

/// 给外部（应用外壳的通用操作接口）用的引擎。拿到引擎的一方直接执行命令，不再经过这里，
/// 所以由调用方说明要做什么：`for_edit` 为真（修改、撤销、重做）时，只读（项目被另一个实例占用、编辑文件只读）返回
/// `readOnly`；只看时照样给。编辑文件读不懂时没有引擎（`editsUnreadable`），项目已关闭时都不给。
pub(crate) fn shared_engine(
    sh: &Shared,
    photo: &str,
    variant: &str,
    for_edit: bool,
) -> Result<SharedEngine, ProjectError> {
    ensure_loaded(sh, photo)?;
    let mut st = lock(&sh.state);
    if sh.closing() {
        return Err(ProjectError::new(ProjectErrorCode::ReadOnly, CLOSED_MESSAGE));
    }
    if for_edit {
        let pe = writable(sh, &mut st, photo)?;
        return pe.engines.get(variant).cloned().ok_or_else(|| unknown_variant(variant));
    }
    match st.edits.get(photo) {
        Some(EditsSlot::Loaded(pe)) => pe.engines.get(variant).cloned().ok_or_else(|| unknown_variant(variant)),
        Some(EditsSlot::Broken(m)) => Err(ProjectError::new(ProjectErrorCode::EditsUnreadable, m.clone())),
        None => Err(ProjectError::unknown_photo(photo)),
    }
}
