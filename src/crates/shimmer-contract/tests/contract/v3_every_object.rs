//! V3 的"每一层"：按类型生成的 schema 自动造出包含**每一种对象**的文件，在每个对象里放一个不认识的字段，
//! 读入再写出后逐个核对还在。以后新加的类型会自动被查到，不用来这里登记。

use crate::common::{example, ok};
use crate::samples::{Maker, PROBE};
use schemars::JsonSchema;
use serde_json::{Value, json};
use shimmer_contract::document::MaskShapeKind;
use shimmer_contract::project::{
    ExportLogFile, PhotoEditsFile, ProjectFile, load_export_log, load_photo_edits, load_project, save_export_log,
    save_photo_edits, save_project,
};
use shimmer_contract::{Access, EditDocument, Engine, LayerKind, Registry, load_edit_document, save_edit_document};
use std::collections::BTreeSet;
use std::sync::Arc;

/// 走遍 `before` 里每个带探针的对象，核对 `after` 同一位置的对象里探针还在、内容不变。
fn compare(before: &Value, after: &Value, path: &str, seen: &mut Vec<String>, lost: &mut Vec<String>) {
    match before {
        Value::Object(map) => {
            if let Some(probe) = map.get(PROBE) {
                let name = probe["type"].as_str().unwrap_or("?").to_owned();
                if after.get(PROBE) != Some(probe) {
                    lost.push(format!("{name}（{path}）"));
                }
                seen.push(name);
            }
            for (k, v) in map.iter().filter(|(k, _)| *k != PROBE) {
                compare(v, after.get(k).unwrap_or(&Value::Null), &format!("{path}.{k}"), seen, lost);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                compare(v, after.get(i).unwrap_or(&Value::Null), &format!("{path}[{i}]"), seen, lost);
            }
        }
        _ => {}
    }
}

/// 一种文件：造样例、读入、写出，返回丢了字段的对象。
fn check_file<T: JsonSchema>(root: &str, round_trip: impl Fn(&str) -> String) -> Vec<String> {
    let maker = Maker::new::<T>(root);
    let samples = maker.samples(root);
    assert_eq!(samples.len(), 1, "{root}：根对象应只有一种样子");
    let before = &samples[0];
    let after: Value = serde_json::from_str(&round_trip(&before.to_string())).unwrap();
    let (mut seen, mut lost) = (Vec::new(), Vec::new());
    compare(before, &after, "$", &mut seen, &mut lost);
    // 样例真的包含了 schema 里的每一种对象，否则"没有丢"没有意义。
    assert_eq!(seen.iter().cloned().collect::<BTreeSet<_>>(), maker.object_types(), "{root}：样例没有覆盖全部对象类型");
    // 几选一的种类也都在。
    let text = before.to_string();
    if maker.defs.contains_key("LayerContent") {
        for kind in LayerKind::KNOWN.iter().chain(MaskShapeKind::KNOWN) {
            assert!(text.contains(&format!(r#""kind":"{kind}""#)), "{root}：样例里没有 {kind}");
        }
    }
    println!("{root}：{} 个对象，{} 种", seen.len(), maker.object_types().len());
    lost
}

#[test]
fn 每一种对象里不认识的字段都保留() {
    let mut lost = check_file::<EditDocument>("EditDocument", |t| {
        let loaded = load_edit_document(t).unwrap();
        assert_eq!(loaded.access, Access::Editable);
        save_edit_document(&loaded.value).unwrap()
    });
    lost.extend(check_file::<ProjectFile>("ProjectFile", |t| save_project(&load_project(t).unwrap().value).unwrap()));
    lost.extend(check_file::<PhotoEditsFile>("PhotoEditsFile", |t| {
        save_photo_edits(&load_photo_edits(t).unwrap().value).unwrap()
    }));
    lost.extend(check_file::<ExportLogFile>("ExportLogFile", |t| {
        save_export_log(&load_export_log(t).unwrap().value).unwrap()
    }));
    assert!(lost.is_empty(), "这些对象把不认识的字段悄悄丢掉了：{lost:#?}");
}

/// 给真实文档里的每个对象放探针。`params`、`controlPoints` 是"名字 → 值"的表，不放。
fn probe_all(v: &mut Value, path: &str) {
    match v {
        Value::Object(map) => {
            for (k, child) in map.iter_mut() {
                probe_all(child, &format!("{path}.{k}"));
            }
            if !path.ends_with(".params") && !path.ends_with(".controlPoints") {
                map.insert(PROBE.into(), json!({ "type": path }));
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter_mut().enumerate() {
                probe_all(child, &format!("{path}[{i}]"));
            }
        }
        _ => {}
    }
}

#[test]
fn 编辑撤销重做之后每一层不认识的字段都还在() {
    let mut before: Value = serde_json::from_str(&example("edit-document/portrait.json")).unwrap();
    probe_all(&mut before, "$");
    let mut e = Engine::open_json(Arc::new(Registry::builtin()), &before.to_string()).unwrap();
    assert_eq!(e.access(), &Access::Editable);
    let check = |e: &Engine, when: &str| {
        let after: Value = serde_json::from_str(&e.save_json().unwrap()).unwrap();
        let (mut seen, mut lost) = (Vec::new(), Vec::new());
        compare(&before, &after, "$", &mut seen, &mut lost);
        assert!(seen.len() > 30, "{when}：只有 {} 个对象", seen.len());
        assert!(lost.is_empty(), "{when}丢了不认识的字段：{lost:#?}");
    };
    check(&e, "打开后");
    let edits = [
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":2}}"#,
        r#"{"cmd":"setOperation","layerId":"L5","opId":"op7","type":"warp.face","params":{"chin":5}}"#,
        r#"{"cmd":"setLayer","layerId":"L3","name":"改名","opacity":0.4}"#,
        r#"{"cmd":"addLayer","layer":{"kind":"adjustment"}}"#,
    ];
    for c in edits {
        ok(&mut e, c);
        check(&e, "修改后");
    }
    for _ in edits {
        ok(&mut e, r#"{"cmd":"undo"}"#);
        check(&e, "撤销后");
    }
    for _ in edits {
        ok(&mut e, r#"{"cmd":"redo"}"#);
        check(&e, "重做后");
    }
}
