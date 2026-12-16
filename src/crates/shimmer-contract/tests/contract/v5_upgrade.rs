//! V5：用测试专用的"旧版本"验证单向升级，升级后记录"从哪个版本升上来"。

use crate::common::example;
use serde_json::{Map, Value};
use shimmer_contract::load::load_edit_document_with;
use shimmer_contract::project::load_photo_edits_with;
use shimmer_contract::{Access, Engine, ErrorCode, FormatVersion, Migration, Registry, save_edit_document};
use std::sync::Arc;

/// 假想的 0.8 → 0.9：图层列表叫 `stack`。
fn rename_stack(map: &mut Map<String, Value>) -> Result<(), String> {
    let stack = map.remove("stack").ok_or("缺少 stack")?;
    map.insert("layers".into(), stack);
    Ok(())
}

/// 假想的 0.9 → 1.0：操作类型叫 `tone`，曝光参数叫 `ev`。
fn rename_tone(map: &mut Map<String, Value>) -> Result<(), String> {
    let layers = map.get_mut("layers").and_then(Value::as_array_mut).ok_or("缺少 layers")?;
    for layer in layers {
        let Some(ops) = layer.pointer_mut("/content/operations").and_then(Value::as_array_mut) else { continue };
        for op in ops {
            if op["type"] == "tone" {
                op["type"] = "adjust.tone".into();
                if let Some(params) = op.get_mut("params").and_then(Value::as_object_mut)
                    && let Some(ev) = params.remove("ev")
                {
                    params.insert("exposure".into(), ev);
                }
            }
        }
    }
    Ok(())
}

fn fail(_: &mut Map<String, Value>) -> Result<(), String> {
    Err("测试用：故意失败".into())
}

const V08: FormatVersion = FormatVersion::new(0, 8);
const V09: FormatVersion = FormatVersion::new(0, 9);
const V10: FormatVersion = FormatVersion::new(1, 0);

fn migrations() -> Vec<Migration> {
    vec![
        Migration { format: "shimmer.edit", from: V08, to: V09, apply: rename_stack },
        Migration { format: "shimmer.edit", from: V09, to: V10, apply: rename_tone },
    ]
}

const OLD_09: &str = r#"{
  "format": "shimmer.edit", "formatVersion": "0.9", "keepMe": {"a": 1},
  "layers": [{"id": "base", "content": {"kind": "adjustment",
    "operations": [{"id": "op1", "type": "tone", "params": {"ev": 1.5}}]}}],
  "nextId": 2
}"#;

#[test]
fn 旧版升级到新版并记录来源() {
    let loaded = load_edit_document_with(OLD_09, &migrations()).unwrap();
    assert_eq!(loaded.upgraded_from, Some(V09));
    assert_eq!(loaded.access, Access::Editable);
    let doc = &loaded.value;
    assert_eq!(doc.format_version, V10);
    assert_eq!(doc.upgraded_from, vec![V09]);
    let op = &doc.layers[0].operations()[0];
    assert_eq!(op.op_type, "adjust.tone");
    assert_eq!(op.params["exposure"].as_f64(), Some(1.5));
    assert_eq!(doc.extra["keepMe"]["a"], 1);

    // 写出后是新版本，带升级记录；再读入不再升级，记录不变。
    let text = save_edit_document(doc).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["formatVersion"], "1.0");
    assert_eq!(v["upgradedFrom"], serde_json::json!(["0.9"]));
    let again = load_edit_document_with(&text, &migrations()).unwrap();
    assert_eq!(again.upgraded_from, None);
    assert_eq!(&again.value, doc);
}

#[test]
fn 多步升级() {
    let old = OLD_09.replace("\"0.9\"", "\"0.8\"").replace("\"layers\"", "\"stack\"");
    let loaded = load_edit_document_with(&old, &migrations()).unwrap();
    assert_eq!(loaded.upgraded_from, Some(V08));
    assert_eq!(loaded.value.upgraded_from, vec![V08]);
    assert_eq!(loaded.value.layers[0].operations()[0].op_type, "adjust.tone");

    // 引擎打开旧文档后可以正常编辑。
    let mut e = Engine::open_json_with(Arc::new(Registry::builtin()), &old, &migrations()).unwrap();
    assert_eq!(e.access(), &Access::Editable);
    crate::common::ok(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":2}}"#,
    );
}

#[test]
fn 没有升级路径或升级失败时报错() {
    // 本程序没有登记任何升级步骤（草案期），旧版本读不了。
    let err = shimmer_contract::load_edit_document(OLD_09).unwrap_err();
    assert_eq!(err.code, ErrorCode::UnsupportedVersion);
    // 缺一步。
    let only_last = [migrations()[1]];
    let old = OLD_09.replace("\"0.9\"", "\"0.8\"");
    assert_eq!(load_edit_document_with(&old, &only_last).unwrap_err().code, ErrorCode::UnsupportedVersion);
    // 升级函数失败。
    let bad = [Migration { format: "shimmer.edit", from: V09, to: V10, apply: fail }];
    let err = load_edit_document_with(OLD_09, &bad).unwrap_err();
    assert_eq!(err.code, ErrorCode::UnsupportedVersion);
    assert!(err.message.contains("故意失败"));
    // 登记错误的步骤（不前进）不会死循环。
    let stuck = [Migration { format: "shimmer.edit", from: V09, to: V09, apply: rename_tone }];
    assert_eq!(load_edit_document_with(OLD_09, &stuck).unwrap_err().code, ErrorCode::UnsupportedVersion);
    // 别的文件种类的升级步骤不会被用上。
    let other = [Migration { format: "shimmer.project", from: V09, to: V10, apply: rename_tone }];
    assert_eq!(load_edit_document_with(OLD_09, &other).unwrap_err().code, ErrorCode::UnsupportedVersion);
}

#[test]
fn 照片编辑文件里的旧文档逐份升级() {
    let text = example("project/trip.shimmer/photos/p1/edit.json");
    let mut v: Value = serde_json::from_str(&text).unwrap();
    v["variants"][0]["document"] = serde_json::from_str(OLD_09).unwrap();
    let loaded = load_photo_edits_with(&v.to_string(), &migrations()).unwrap();
    assert_eq!(loaded.access, Access::Editable);
    let doc = &loaded.value.variants[0].document;
    assert_eq!(doc.upgraded_from, vec![V09]);
    assert_eq!(doc.layers[0].operations()[0].op_type, "adjust.tone");
    // 另一份文档没有升级。
    assert!(loaded.value.variants[1].document.upgraded_from.is_empty());
}
