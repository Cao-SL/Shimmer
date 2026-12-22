//! 通用操作接口在外壳里的入口（CORE-20261216-01）：界面发一条 JSON 命令，得到一条 JSON 回复。
//!
//! 命令和回复的形状见 docs/03-规范/契约/通用操作接口.md，界面用的类型由 contract-gen 生成
//! （src/app/ui/src/contract/shimmer-contract.ts）。这里只转发，不解释命令。
//!
//! 哪份文档：命令可以带 `doc`（照片编号 + 版本编号）。按编号找到文档、打开时读入、修改后自动保存
//! 都由项目模块（N07）实现 [`DocumentStore`] 并用 [`EditSession::set_store`] 装上；本文件不写查找逻辑。
//! 取文档时告诉项目模块这条命令是"看"还是"改"（[`Purpose`]），只读的项目（例如被另一个窗口占用）可以只给看、不给改。
//! 不带 `doc` 时用启动时新建的一份内存文档（预览测试页的测试图、测速）。
use crate::view_cmd::Views;
use serde::Deserialize;
use shimmer_contract::{
    Command, CommandError, EditDocument, Engine, ErrorCode, Outcome, Registry, Reply, json::parse_value,
};
use std::sync::{Arc, Mutex, RwLock};
use tauri::{AppHandle, Manager};

/// 通用操作接口：一条 JSON 命令进，一条 JSON 回复出。
/// 界面改文档只走这一个命令；撤销重做也是命令（`undo`、`redo`）。
/// 界面调用：`invoke("edit_command", { request, doc? })`，`doc` 形如 `{ photoId, variantId }`。
///
/// UI-20261216-02 起在后台线程执行：测量要渲染，不能占着主线程。先后次序由界面保证：上一条有了回复才发下一条。
#[tauri::command]
pub async fn edit_command(app: AppHandle, request: String, doc: Option<DocRef>) -> Result<String, String> {
    let work = move || {
        let session = app.state::<EditSession>();
        // 要看照片画面的命令由"看"的模块在文档的副本上做，不占着文档的锁
        if let Some(doc) = &doc
            && let Some(views) = app.try_state::<Views>()
            && let Some(reply) = views.view_command(&session, doc, &request)
        {
            return reply_json(&reply);
        }
        session.handle_json(doc.as_ref(), &request)
    };
    tauri::async_runtime::spawn_blocking(work).await.map_err(|_| "内部错误".to_owned())
}

fn reply_json(reply: &Reply) -> String {
    if let Some(e) = &reply.error {
        // 只记错误码，不记命令内容和文档编号（铁律 7）
        log::debug!("编辑命令失败：{}", e.code.as_str());
    }
    serde_json::to_string(reply).expect("回复的序列化不会失败")
}

/// 指明哪份编辑文档：哪张照片的哪个版本（虚拟副本）。编号的格式由项目模块（N07）定。
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocRef {
    pub photo_id: String,
    pub variant_id: String,
}

/// 一条命令要拿文档做什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// 只看：读文档、历史、登记表，出预览、测量；以及解析不了的命令（交给引擎照常返回解析错误）。
    View,
    /// 会改文档：修改命令（含 `batch`）、撤销、重做。
    Edit,
}

impl Purpose {
    /// 按命令文本判断。解析不了的算 [`Purpose::View`]：引擎随后返回同样的解析错误，不会改文档。
    pub fn of_request(request: &str) -> Self {
        match parse_value(request).and_then(Command::from_json_value) {
            Ok(c) if c.is_edit() || matches!(c, Command::Undo | Command::Redo) => Purpose::Edit,
            _ => Purpose::View,
        }
    }
}

/// 按编号取文档引擎。由项目模块（N07）实现：找到或打开这份文档，修改后自动保存。
pub trait DocumentStore: Send + Sync {
    /// 这份文档的引擎。找不到时返回 `unknownDocument`（或别的结构化错误），回复里原样给界面。
    /// `purpose` 为 [`Purpose::Edit`] 而文档不能改（例如项目被另一个窗口占用）时返回 `readOnly`；
    /// 为 [`Purpose::View`] 时照样给引擎，拿到的一方只执行"看"类命令。
    fn engine(&self, doc: &DocRef, purpose: Purpose) -> Result<Arc<Mutex<Engine>>, CommandError>;

    /// 一条命令让文档变了（修改、撤销、重做成功且 `changed`）之后调用，用于自动保存。
    /// 调用时还持有这份文档的锁，耗时的写盘应交给后台。
    fn changed(&self, _doc: &DocRef, _engine: &Engine) {}
}

pub struct EditSession {
    /// 不带 `doc` 时用的内存文档。
    scratch: Mutex<Engine>,
    /// 内存文档用的登记表（CORE-20261216-02：应用里是内核标好"有算法"的那份）
    registry: Arc<Registry>,
    store: RwLock<Option<Arc<dyn DocumentStore>>>,
}

impl EditSession {
    #[cfg_attr(not(test), allow(dead_code))] // 应用里用 with_registry；测试用契约内置的登记表
    pub fn new() -> Self {
        Self::with_registry(Arc::new(Registry::builtin()))
    }

    /// CORE-20261216-02：内存文档用给定的登记表（应用传 `shimmer_core::viewer::registry()`，界面据此只列出有算法的调整）。
    pub fn with_registry(registry: Arc<Registry>) -> Self {
        Self { scratch: Mutex::new(Engine::new(Arc::clone(&registry))), registry, store: RwLock::new(None) }
    }

    /// CORE-20261216-02：内存文档的当前内容（渲染线程按它出图）。
    pub fn document(&self) -> EditDocument {
        self.scratch.lock().unwrap_or_else(|e| e.into_inner()).document().clone()
    }

    /// CORE-20261216-02：换了一张照片，内存文档和撤销历史从头开始（不能把上一张的修改和历史带到下一张）。
    #[cfg_attr(not(test), allow(dead_code))] // 正式界面里每张照片有自己的文档（UI-20261216-02），内存文档只给预览测试页用
    pub fn reset(&self) {
        *self.scratch.lock().unwrap_or_else(|e| e.into_inner()) = Engine::new(Arc::clone(&self.registry));
    }

    /// 装上按编号取文档的实现（N07）。
    pub fn set_store(&self, store: Arc<dyn DocumentStore>) {
        *self.store.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
    }

    /// 处理一条 JSON 命令。任何输入都返回一条合法的 JSON 回复，不会让程序退出。
    pub fn handle_json(&self, doc: Option<&DocRef>, request: &str) -> String {
        let reply = match doc {
            None => self.scratch.lock().unwrap_or_else(|e| e.into_inner()).handle(request),
            Some(doc) => self.handle_in_store(doc, request),
        };
        reply_json(&reply)
    }

    /// 一份文档现在的样子（副本），给渲染和测量用。
    pub fn document_of(&self, doc: &DocRef) -> Result<EditDocument, CommandError> {
        let engine = self.store()?.engine(doc, Purpose::View)?;
        let document = engine.lock().unwrap_or_else(|e| e.into_inner()).document().clone();
        Ok(document)
    }

    fn store(&self) -> Result<Arc<dyn DocumentStore>, CommandError> {
        self.store.read().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(|| {
            CommandError::new(ErrorCode::UnknownDocument, "还没有打开项目，找不到这份文档").with_field("doc")
        })
    }

    fn handle_in_store(&self, doc: &DocRef, request: &str) -> Reply {
        let found = self.store().and_then(|s| Ok((s.engine(doc, Purpose::of_request(request))?, s)));
        let (engine, store) = match found {
            Ok(found) => found,
            Err(e) => return Reply::from_result(Err(e)),
        };
        let mut engine = engine.lock().unwrap_or_else(|e| e.into_inner());
        let reply = engine.handle(request);
        if matches!(&reply.result, Some(Outcome::Edited(r)) if r.changed) {
            store.changed(doc, &engine);
        }
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn call(s: &EditSession, cmd: Value) -> Value {
        serde_json::from_str(&s.handle_json(None, &cmd.to_string())).unwrap()
    }

    fn exposure(s: &EditSession) -> Option<f64> {
        let doc = call(s, json!({"cmd": "getDocument"}));
        let ops = doc["result"]["document"]["layers"][0]["content"]["operations"].as_array()?.clone();
        ops.iter().find(|o| o["type"] == "adjust.tone")?["params"]["exposure"].as_f64()
    }

    #[test]
    fn 曝光可以设置撤销重做() {
        let s = EditSession::new();
        let set = |v: f64| {
            call(
                &s,
                json!({"cmd": "setOperation", "layerId": "base", "type": "adjust.tone", "params": {"exposure": v}}),
            )
        };
        assert_eq!(set(1.5)["ok"], true);
        assert_eq!(set(-0.25)["ok"], true);
        assert_eq!(exposure(&s), Some(-0.25));
        assert_eq!(call(&s, json!({"cmd": "undo"}))["ok"], true);
        assert_eq!(exposure(&s), Some(1.5));
        assert_eq!(call(&s, json!({"cmd": "undo"}))["ok"], true);
        assert_eq!(exposure(&s), None);
        assert_eq!(call(&s, json!({"cmd": "undo"}))["error"]["code"], "nothingToUndo");
        assert_eq!(call(&s, json!({"cmd": "redo"}))["ok"], true);
        assert_eq!(exposure(&s), Some(1.5));
    }

    #[test]
    fn 曝光的名称和范围来自登记表() {
        let s = EditSession::new();
        let r = call(&s, json!({"cmd": "listOperations"}));
        let ops = r["result"]["registry"]["operations"].as_array().unwrap();
        let tone = ops.iter().find(|o| o["type"] == "adjust.tone").unwrap();
        let p = tone["params"].as_array().unwrap().iter().find(|p| p["name"] == "exposure").unwrap();
        assert_eq!(p["label"]["zh"], "曝光");
        assert_eq!(p["value"]["type"], "number");
        assert_eq!(p["value"]["default"], 0.0);
        let soft = (p["value"]["softMin"].as_f64().unwrap(), p["value"]["softMax"].as_f64().unwrap());
        // 内核把曝光收在 ±MAX_EV 之内，登记表的硬范围不能比它宽
        let hard = (p["value"]["min"].as_f64().unwrap(), p["value"]["max"].as_f64().unwrap());
        let max_ev = f64::from(shimmer_core::Params::MAX_EV);
        assert!(hard.0 >= -max_ev && hard.1 <= max_ev && soft.0 >= hard.0 && soft.1 <= hard.1);
    }

    /// CORE-20261216-02：应用里的内存文档用内核标好"有算法"的登记表；换照片时文档和历史从头开始
    #[test]
    fn 换照片时文档和历史从头开始() {
        let s = EditSession::with_registry(Arc::new(shimmer_core::viewer::registry()));
        let r = call(&s, json!({"cmd": "listOperations"}));
        let ops = r["result"]["registry"]["operations"].as_array().unwrap().clone();
        for t in shimmer_core::doc::IMPLEMENTED {
            assert_eq!(ops.iter().find(|o| o["type"] == t).unwrap()["implemented"], true, "{t}");
        }
        let set = json!({"cmd": "setOperation", "layerId": "base", "type": "adjust.tone", "params": {"exposure": 1.0}});
        assert_eq!(call(&s, set)["ok"], true);
        assert_eq!(exposure(&s), Some(1.0));
        s.reset();
        assert_eq!(exposure(&s), None);
        assert_eq!(call(&s, json!({"cmd": "undo"}))["error"]["code"], "nothingToUndo");
        let r = call(&s, json!({"cmd": "listOperations"}));
        assert_eq!(r["result"]["registry"]["operations"].as_array().unwrap().clone(), ops, "重置后登记表不变");
    }

    #[test]
    fn 坏输入返回错误回复() {
        let s = EditSession::new();
        for bad in ["", "{", "[]", r#"{"cmd":"undo","x":1}"#, "\u{0}"] {
            let r: Value = serde_json::from_str(&s.handle_json(None, bad)).unwrap();
            assert_eq!(r["ok"], false, "{bad:?}");
            assert!(r["error"]["code"].is_string());
        }
    }

    /// 测试用的文档表：只有 p1/v1 一份，记录"文档变了"的次数和每次取文档的用途。
    /// `read_only` 为真时像被另一个窗口占用的项目：看可以，改返回 `readOnly`。
    #[derive(Default)]
    struct FakeStore {
        doc: Mutex<Option<Arc<Mutex<Engine>>>>,
        changed: Mutex<u32>,
        read_only: bool,
        purposes: Mutex<Vec<Purpose>>,
    }

    impl DocumentStore for FakeStore {
        fn engine(&self, doc: &DocRef, purpose: Purpose) -> Result<Arc<Mutex<Engine>>, CommandError> {
            self.purposes.lock().unwrap().push(purpose);
            if (doc.photo_id.as_str(), doc.variant_id.as_str()) != ("p1", "v1") {
                return Err(CommandError::new(ErrorCode::UnknownDocument, "没有这份文档").with_field("doc"));
            }
            if self.read_only && purpose == Purpose::Edit {
                return Err(CommandError::new(ErrorCode::ReadOnly, "项目正在另一个窗口中打开").with_field("doc"));
            }
            let mut slot = self.doc.lock().unwrap();
            Ok(slot.get_or_insert_with(|| Arc::new(Mutex::new(Engine::new(Arc::new(Registry::builtin()))))).clone())
        }

        fn changed(&self, _doc: &DocRef, _engine: &Engine) {
            *self.changed.lock().unwrap() += 1;
        }
    }

    #[test]
    fn 按编号找文档_修改后通知保存() {
        let s = EditSession::new();
        let p1 = DocRef { photo_id: "p1".into(), variant_id: "v1".into() };
        let set = json!({"cmd": "setOperation", "layerId": "base", "type": "adjust.tone", "params": {"exposure": 1.0}});
        let call_in = |doc: &DocRef, cmd: &Value| -> Value {
            serde_json::from_str(&s.handle_json(Some(doc), &cmd.to_string())).unwrap()
        };

        // 没有装上项目模块时，带 doc 的命令返回 unknownDocument。
        let r = call_in(&p1, &set);
        assert_eq!(
            (r["ok"].clone(), r["error"]["code"].clone(), r["error"]["field"].clone()),
            (json!(false), json!("unknownDocument"), json!("doc"))
        );

        let store = Arc::new(FakeStore::default());
        s.set_store(store.clone());
        assert_eq!(call_in(&p1, &set)["ok"], true);
        assert_eq!(call_in(&p1, &set)["result"]["changed"], false, "同样的值不算变化");
        assert_eq!(call_in(&p1, &json!({"cmd": "undo"}))["ok"], true);
        assert_eq!(call_in(&p1, &json!({"cmd": "getDocument"}))["ok"], true);
        assert_eq!(*store.changed.lock().unwrap(), 2, "设置一次、撤销一次；没有变化和读取不通知");

        let other = DocRef { photo_id: "p2".into(), variant_id: "v1".into() };
        assert_eq!(call_in(&other, &set)["error"]["code"], "unknownDocument");
        // 带 doc 的修改不影响不带 doc 的内存文档。
        assert_eq!(call_in(&p1, &set)["ok"], true);
        assert_eq!(exposure(&s), None);
    }

    #[test]
    fn 只读文档_看能拿到引擎_改被拒绝且不通知保存() {
        let s = EditSession::new();
        let store = Arc::new(FakeStore { read_only: true, ..FakeStore::default() });
        s.set_store(store.clone());
        let p1 = DocRef { photo_id: "p1".into(), variant_id: "v1".into() };
        let call_in = |cmd: &str| -> Value { serde_json::from_str(&s.handle_json(Some(&p1), cmd)).unwrap() };

        for view in [r#"{"cmd":"getDocument"}"#, r#"{"cmd":"getHistory"}"#, r#"{"cmd":"listOperations"}"#] {
            assert_eq!(call_in(view)["ok"], true, "{view}");
        }
        let set = r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1.0}}"#;
        let batch = format!(r#"{{"cmd":"batch","commands":[{set}]}}"#);
        for edit in [set, batch.as_str(), r#"{"cmd":"undo"}"#, r#"{"cmd":"redo"}"#] {
            let r = call_in(edit);
            assert_eq!((r["ok"].clone(), r["error"]["code"].clone()), (json!(false), json!("readOnly")), "{edit}");
        }
        // 解析不了的命令算"看"，由引擎照常返回解析错误
        assert_eq!(call_in("{")["error"]["code"], "truncatedJson");
        assert_eq!(call_in(r#"{"cmd":"undo","x":1}"#)["error"]["code"], "invalidCommand");
        assert_eq!(*store.changed.lock().unwrap(), 0, "只读时一次也不通知保存");
        use Purpose::{Edit, View};
        assert_eq!(*store.purposes.lock().unwrap(), [View, View, View, Edit, Edit, Edit, Edit, View, View]);
        assert_eq!(exposure(&s), None);
    }

    #[test]
    fn 文档编号的形状() {
        let d: DocRef = serde_json::from_value(json!({"photoId": "p", "variantId": "v"})).unwrap();
        assert_eq!(d, DocRef { photo_id: "p".into(), variant_id: "v".into() });
        assert!(serde_json::from_value::<DocRef>(json!({"photoId": "p"})).is_err());
        assert!(serde_json::from_value::<DocRef>(json!({"photoId": "p", "variantId": "v", "x": 1})).is_err());
    }
}
