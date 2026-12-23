//! V3：不认识的字段在每一层都保留；不认识的操作类型保留并标出；更新版本的文档只读、给出明确错误码、不能写回。

use crate::common::{example, fails, ok};
use serde_json::{Value, json};
use shimmer_contract::project::{load_photo_edits, save_photo_edits};
use shimmer_contract::validate::UnknownWhat;
use shimmer_contract::version::ReadOnlyReason;
use shimmer_contract::{Access, Engine, ErrorCode, Registry, load_edit_document, save_edit_document};
use std::sync::Arc;

/// `inner` 里的每个字段都在 `outer` 里、值相同（数字按数值比较）。返回第一个不满足的路径。
fn missing(inner: &Value, outer: &Value, path: &str) -> Option<String> {
    match (inner, outer) {
        (Value::Object(a), Value::Object(b)) => a.iter().find_map(|(k, v)| match b.get(k) {
            None => Some(format!("{path}.{k}")),
            Some(w) => missing(v, w, &format!("{path}.{k}")),
        }),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).enumerate().find_map(|(i, (v, w))| missing(v, w, &format!("{path}[{i}]")))
        }
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => None,
        (a, b) if a == b => None,
        _ => Some(path.to_owned()),
    }
}

#[test]
fn 不认识的字段每一层都保留() {
    let text = example("edit-document/unknown-content.json");
    let original: Value = serde_json::from_str(&text).unwrap();
    let loaded = load_edit_document(&text).unwrap();
    assert_eq!(loaded.access, Access::Editable);
    let saved: Value = serde_json::from_str(&save_edit_document(&loaded.value).unwrap()).unwrap();
    assert_eq!(missing(&original, &saved, "$"), None);

    // 逐项确认几个代表性的位置真的在。
    assert_eq!(saved["futureTopLevel"]["note"], original["futureTopLevel"]["note"]);
    assert_eq!(saved["canvas"]["futureCanvasField"], "keep");
    assert_eq!(saved["develop"]["futureDevelopField"], true);
    assert_eq!(saved["develop"]["color"]["futureColorField"], 1.0);
    assert_eq!(saved["layers"][0]["futureLayerField"], "keep me");
    assert_eq!(
        saved["layers"][0]["content"]["futureContentField"],
        original["layers"][0]["content"]["futureContentField"]
    );
    assert_eq!(saved["layers"][0]["content"]["operations"][0]["futureOpField"]["x"], 1.0);
    assert_eq!(saved["layers"][1]["mask"]["parts"][1]["futurePartField"], 2.0);
    assert_eq!(saved["layers"][1]["mask"]["parts"][1]["shape"]["futureShapeField"], "keep");
}

#[test]
fn 不认识的操作图层蒙版混合模式保留并标出() {
    let text = example("edit-document/unknown-content.json");
    let mut e = Engine::open_json(Arc::new(Registry::builtin()), &text).unwrap();
    assert_eq!(e.access(), &Access::Editable, "只含不认识的内容时仍可编辑");
    let unknown: Vec<(UnknownWhat, &str)> = e.report().unknown.iter().map(|u| (u.what, u.name.as_str())).collect();
    for want in [
        (UnknownWhat::OperationType, "adjust.futureGlow"),
        (UnknownWhat::MaskShape, "subjectSelect"),
        (UnknownWhat::LayerKind, "text"),
        (UnknownWhat::BlendMode, "hardMix"),
    ] {
        assert!(unknown.contains(&want), "没有标出 {want:?}：{unknown:?}");
    }
    let glow = e.report().unknown.iter().find(|u| u.name == "adjust.futureGlow").unwrap();
    assert_eq!(glow.layer_id, "base");
    assert_eq!(glow.op_id.as_deref(), Some("op2"));

    // 编辑其他内容后，不认识的内容仍原样保留。
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":2}}"#);
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment"}}"#);
    ok(&mut e, r#"{"cmd":"moveLayer","layerId":"L4","index":1}"#);
    let original: Value = serde_json::from_str(&text).unwrap();
    let saved: Value = serde_json::from_str(&e.save_json().unwrap()).unwrap();
    let find = |v: &Value, id: &str| v["layers"].as_array().unwrap().iter().find(|l| l["id"] == id).cloned().unwrap();
    assert_eq!(missing(&find(&original, "L4"), &find(&saved, "L4"), "L4"), None);
    assert_eq!(missing(&find(&original, "L3"), &find(&saved, "L3"), "L3"), None);
    assert_eq!(saved["layers"][0]["content"]["operations"][1], original["layers"][0]["content"]["operations"][1]);

    // 不认识的操作不能改，也不能往不认识的图层里加操作。
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","opId":"op2","type":"adjust.futureGlow"}"#,
        ErrorCode::UnknownOperationType,
    );
    fails(&mut e, r#"{"cmd":"setOperation","layerId":"L4","type":"adjust.tone"}"#, ErrorCode::LayerKindMismatch);
    // 但可以删除（用户决定不要它）。
    ok(&mut e, r#"{"cmd":"removeOperation","layerId":"base","opId":"op2"}"#);
    assert!(!e.report().unknown.iter().any(|u| u.name == "adjust.futureGlow"));
}

/// 一份文档，基础调整图层里有一步 `adjust.tone`，版本号由参数给，带一个不认识的字段。
fn tone_version(version: u32) -> Value {
    json!({
        "format": "shimmer.edit", "formatVersion": "1.0", "nextId": 5,
        "layers": [{ "id": "base", "content": { "kind": "adjustment", "operations": [
            { "id": "op1", "type": "adjust.tone", "opVersion": version, "params": { "exposure": 1.0, "futureParam": 7.0 } },
            { "id": "op2", "type": "adjust.color", "params": { "vibrance": 5.0 } }
        ] } }]
    })
}

#[test]
fn 操作版本比登记表新时保留并标出() {
    let registry = Arc::new(Registry::builtin());
    let newer = registry.get("adjust.tone").unwrap().op_version + 1;
    let original = tone_version(newer);
    let mut e = Engine::open_json(Arc::clone(&registry), &original.to_string()).unwrap();
    assert_eq!(e.access(), &Access::Editable, "只含更新版本的操作时仍可编辑：{:?}", e.report());
    let marked: Vec<_> =
        e.report().unknown.iter().map(|u| (u.what, u.layer_id.as_str(), u.op_id.as_deref(), u.name.as_str())).collect();
    let name = format!("adjust.tone@{newer}");
    assert_eq!(marked, [(UnknownWhat::OperationVersion, "base", Some("op1"), name.as_str())]);
    // 界面收到的取值。
    let reply: Value = serde_json::from_str(&e.handle_json(r#"{"cmd":"getDocument"}"#)).unwrap();
    assert_eq!(reply["result"]["unknown"][0]["what"], "operationVersion");
    assert_eq!(reply["result"]["unknown"][0]["opId"], "op1");

    // 不能改（给不给 opId 都一样），别的照常可以改；改完它原样还在，仍被标出。
    for id in [r#""opId":"op1","#, ""] {
        let c =
            format!(r#"{{"cmd":"setOperation","layerId":"base",{id}"type":"adjust.tone","params":{{"exposure":2}}}}"#);
        assert_eq!(fails(&mut e, &c, ErrorCode::OperationNotAllowed).field.as_deref(), Some("opId"));
    }
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.color","params":{"vibrance":9}}"#);
    let saved: Value = serde_json::from_str(&e.save_json().unwrap()).unwrap();
    let find = |v: &Value| {
        let ops = v["layers"][0]["content"]["operations"].as_array().unwrap();
        ops.iter().find(|o| o["id"] == "op1").cloned().unwrap()
    };
    assert_eq!(missing(&find(&original), &find(&saved), "op1"), None);
    assert_eq!(e.report().unknown.len(), 1);

    // 可以删除，删掉后不再标出；撤销后又回来。
    ok(&mut e, r#"{"cmd":"removeOperation","layerId":"base","opId":"op1"}"#);
    assert!(e.report().unknown.is_empty());
    ok(&mut e, r#"{"cmd":"undo"}"#);
    assert_eq!(e.report().unknown.len(), 1);

    // 反例：版本与登记表一样时不标出，里面不认识的参数按违规处理。
    let e = Engine::open_json(Arc::clone(&registry), &tone_version(newer - 1).to_string()).unwrap();
    assert!(e.report().unknown.is_empty(), "{:?}", e.report());
    assert!(e.report().problems.iter().any(|p| p.code == ErrorCode::UnknownParam), "{:?}", e.report());
}

#[test]
fn 更新版本的文档只读() {
    let text = example("edit-document/newer-version.json");
    let loaded = load_edit_document(&text).unwrap();
    assert!(matches!(loaded.access, Access::ReadOnly { reason: ReadOnlyReason::NewerVersion, .. }));
    assert_eq!(save_edit_document(&loaded.value).unwrap_err().code, ErrorCode::ReadOnly);

    let mut e = Engine::open_json(Arc::new(Registry::builtin()), &text).unwrap();
    assert!(e.access().is_read_only());
    let err = fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1}}"#,
        ErrorCode::ReadOnly,
    );
    assert_eq!(err.args["reason"], "newerVersion");
    fails(&mut e, r#"{"cmd":"undo"}"#, ErrorCode::ReadOnly);
    assert_eq!(e.save_json().unwrap_err().code, ErrorCode::ReadOnly);
    // 查看类命令照常可用，并带上只读原因。
    let reply: Value = serde_json::from_str(&e.handle_json(r#"{"cmd":"getDocument"}"#)).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["result"]["access"]["mode"], "readOnly");
    assert_eq!(reply["result"]["access"]["reason"], "newerVersion");
    assert_eq!(reply["result"]["document"]["colorSpaceHint"], "displayP3");
}

#[test]
fn 主版本更新且读不懂时给出明确错误码() {
    let text = r#"{"format":"shimmer.edit","formatVersion":"2.0","layers":{"tree":[]}}"#;
    assert_eq!(load_edit_document(text).unwrap_err().code, ErrorCode::UnsupportedVersion);
    // 主版本更新但形状还能读：只读打开。
    let text = example("edit-document/minimal.json").replace("\"1.0\"", "\"2.0\"");
    let loaded = load_edit_document(&text).unwrap();
    assert!(loaded.access.is_read_only());
}

#[test]
fn 种类不对或缺版本号() {
    let e = load_edit_document(r#"{"format":"shimmer.project","formatVersion":"1.0"}"#).unwrap_err();
    assert_eq!(e.code, ErrorCode::WrongFormat);
    let e = load_edit_document(r#"{"formatVersion":"1.0","layers":[]}"#).unwrap_err();
    assert_eq!(e.code, ErrorCode::WrongFormat);
    let e = load_edit_document(r#"{"format":"shimmer.edit","formatVersion":"one"}"#).unwrap_err();
    assert_eq!((e.code, e.field.as_deref()), (ErrorCode::InvalidDocument, Some("formatVersion")));
}

#[test]
fn 照片编辑文件里有更新版本的文档时整个文件只读() {
    let text = example("project/trip.shimmer/photos/p1/edit.json");
    let loaded = load_photo_edits(&text).unwrap();
    assert_eq!(loaded.access, Access::Editable);
    let v: Value = serde_json::from_str(&text).unwrap();
    let mut v2 = v.clone();
    v2["variants"][1]["document"]["formatVersion"] = "1.7".into();
    let loaded = load_photo_edits(&v2.to_string()).unwrap();
    assert!(loaded.access.is_read_only());
    assert_eq!(save_photo_edits(&loaded.value).unwrap_err().code, ErrorCode::ReadOnly);
}

#[test]
fn 违反规则的文档只读打开() {
    // 缺基础调整图层：能打开查看，不能改。
    let text = r#"{"format":"shimmer.edit","formatVersion":"1.0","layers":[]}"#;
    let mut e = Engine::open_json(Arc::new(Registry::builtin()), text).unwrap();
    assert!(matches!(e.access(), Access::ReadOnly { reason: ReadOnlyReason::InvalidDocument, .. }));
    assert!(!e.report().problems.is_empty());
    let err = fails(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment"}}"#, ErrorCode::ReadOnly);
    assert_eq!(err.args["reason"], "invalidDocument");
}
