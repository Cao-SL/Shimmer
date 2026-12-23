//! V3 的"每一层"：按类型生成的 schema 自动造出包含**每一种对象**的文件，在每个对象里放一个不认识的字段，
//! 读入再写出后逐个核对还在。以后新加的类型会自动被查到，不用来这里登记。

use crate::common::{example, ok};
use schemars::{JsonSchema, schema_for};
use serde_json::{Map, Value, json};
use shimmer_contract::document::MaskShapeKind;
use shimmer_contract::project::{
    EXPORT_LOG_FORMAT, ExportLogFile, PHOTO_EDITS_FORMAT, PROJECT_FORMAT, PhotoEditsFile, ProjectFile, load_export_log,
    load_photo_edits, load_project, save_export_log, save_photo_edits, save_project,
};
use shimmer_contract::{
    Access, EDIT_FORMAT, EditDocument, Engine, LayerKind, Registry, load_edit_document, save_edit_document,
};
use std::collections::BTreeSet;
use std::sync::Arc;

/// 放进每个对象的不认识的字段名。
const PROBE: &str = "futureField";

/// 按 schema 造样例。
struct Maker {
    defs: Map<String, Value>,
}

impl Maker {
    /// 根类型的 schema，连同它引用的全部类型。
    fn new<T: JsonSchema>(root: &str) -> Self {
        let mut schema = schema_for!(T).to_value();
        let map = schema.as_object_mut().expect("schema 是对象");
        let mut defs = match map.remove("$defs") {
            Some(Value::Object(d)) => d,
            _ => Map::new(),
        };
        defs.insert(root.to_owned(), schema);
        Self { defs }
    }

    /// 全部对象类型的名字（有固定字段的对象，不含"名字 → 值"的表）。
    fn object_types(&self) -> BTreeSet<String> {
        self.defs.iter().filter(|(_, s)| s["type"] == "object").map(|(n, _)| n.clone()).collect()
    }

    /// 类型 `name` 的样例。"几选一"的地方各出一份，合起来覆盖全部可能。
    fn samples(&self, name: &str) -> Vec<Value> {
        self.values(&json!({ "$ref": format!("#/$defs/{name}") }), name)
    }

    /// `label`：没有类型名时用的名字（字段名）。
    fn values(&self, schema: &Value, label: &str) -> Vec<Value> {
        let s = schema.as_object().unwrap_or_else(|| panic!("{label}：不认识的 schema {schema}"));
        if let Some(target) = s.get("$ref").and_then(Value::as_str) {
            let name = target.rsplit('/').next().unwrap();
            let mut out = self.values(&self.defs[name], name);
            // `$ref` 旁边另写的字段，即区分种类的 `kind`。
            for (key, sub) in s.get("properties").and_then(Value::as_object).into_iter().flatten() {
                let v = self.values(sub, key).remove(0);
                for o in &mut out {
                    o[key] = v.clone();
                }
            }
            return out;
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(options) = s.get(key).and_then(Value::as_array) {
                return options.iter().filter(|o| o["type"] != "null").flat_map(|o| self.values(o, label)).collect();
            }
        }
        if let Some(v) = s.get("const") {
            return vec![v.clone()];
        }
        if let Some(options) = s.get("enum").and_then(Value::as_array) {
            return vec![options[0].clone()];
        }
        let ty = match &s["type"] {
            Value::Array(types) => types.iter().find(|t| **t != "null").unwrap(),
            t => t,
        };
        match ty.as_str().unwrap_or_else(|| panic!("{label}：没有 type：{schema}")) {
            "object" => self.objects(s, label),
            "array" => {
                let items = self.values(&s["items"], label);
                match s.get("minItems").and_then(Value::as_u64) {
                    Some(n) if s.get("maxItems") == s.get("minItems") => {
                        vec![vec![items[0].clone(); n as usize].into()]
                    }
                    _ => vec![items.into()],
                }
            }
            "boolean" => vec![json!(true)],
            // 只有 8 和 16 两种取值，schema 里没有写。
            "integer" if label == "bitDepth" => vec![json!(8)],
            "integer" => vec![json!(1)],
            "number" => vec![json!(0.5)],
            "string" if s.contains_key("pattern") => vec![json!("1.0")],
            "string" => vec![json!("x")],
            other => panic!("{label}：不认识的类型 {other}"),
        }
    }

    fn objects(&self, s: &Map<String, Value>, label: &str) -> Vec<Value> {
        // "名字 → 值"的表（操作参数、命名控制点）：键是数据，不是字段。每种值各放一项。
        if let Some(value) = s.get("additionalProperties").filter(|a| a.is_object()) {
            let items = self.values(value, label);
            return vec![
                items.into_iter().enumerate().map(|(i, v)| (format!("k{i}"), v)).collect::<Map<_, _>>().into(),
            ];
        }
        let fields: Vec<(&String, Vec<Value>)> = s
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, sub)| (k, self.values(sub, k)))
            .collect();
        // 某个字段有几种可能时，造几个对象，各取一种。
        let count = fields.iter().map(|(_, v)| v.len()).max().unwrap_or(1);
        (0..count)
            .map(|i| {
                let mut o: Map<String, Value> =
                    fields.iter().map(|(k, v)| ((*k).clone(), v[i % v.len()].clone())).collect();
                if let Some(format) = format_of(label) {
                    o.insert("format".into(), format.into());
                }
                o.insert(PROBE.into(), json!({ "type": label, "sample": i, "nested": [1, { "a": null }] }));
                o.into()
            })
            .collect()
    }
}

/// 带格式标识的类型各自的标识。
fn format_of(type_name: &str) -> Option<&'static str> {
    Some(match type_name {
        "EditDocument" => EDIT_FORMAT,
        "ProjectFile" => PROJECT_FORMAT,
        "PhotoEditsFile" => PHOTO_EDITS_FORMAT,
        "ExportLogFile" => EXPORT_LOG_FORMAT,
        _ => return None,
    })
}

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
