//! 通用操作接口在外壳里的入口（CORE-20261216-01）：界面发一条 JSON 命令，得到一条 JSON 回复。
//!
//! 命令和回复的形状见 docs/03-规范/契约/通用操作接口.md，界面用的类型由 contract-gen 生成
//! （src/app/ui/src/contract/shimmer-contract.ts）。这里只转发，不解释命令。
//! 现在只有测试图的一份文档，放在内存里；工程文件和每张照片的文档由 N07 接上。
use shimmer_contract::{Engine, Registry};
use std::sync::{Arc, Mutex};
use tauri::State;

/// 通用操作接口：一条 JSON 命令进，一条 JSON 回复出。
/// 界面改文档只走这一个命令；撤销重做也是命令（`undo`、`redo`）。
#[tauri::command]
pub fn edit_command(session: State<EditSession>, request: String) -> String {
    session.handle_json(&request)
}

pub struct EditSession(Mutex<Engine>);

impl EditSession {
    pub fn new() -> Self {
        Self(Mutex::new(Engine::new(Arc::new(Registry::builtin()))))
    }

    /// 处理一条 JSON 命令。任何输入都返回一条合法的 JSON 回复，不会让程序退出。
    pub fn handle_json(&self, request: &str) -> String {
        let reply = self.0.lock().unwrap_or_else(|e| e.into_inner()).handle(request);
        if let Some(e) = &reply.error {
            // 只记错误码，不记命令内容（铁律 7）
            log::debug!("编辑命令失败：{}", e.code.as_str());
        }
        serde_json::to_string(&reply).expect("回复的序列化不会失败")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn call(s: &EditSession, cmd: Value) -> Value {
        serde_json::from_str(&s.handle_json(&cmd.to_string())).unwrap()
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

    #[test]
    fn 坏输入返回错误回复() {
        let s = EditSession::new();
        for bad in ["", "{", "[]", r#"{"cmd":"undo","x":1}"#, "\u{0}"] {
            let r: Value = serde_json::from_str(&s.handle_json(bad)).unwrap();
            assert_eq!(r["ok"], false, "{bad:?}");
            assert!(r["error"]["code"].is_string());
        }
    }
}
