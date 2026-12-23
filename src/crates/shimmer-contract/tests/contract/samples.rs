//! 按类型生成的 schema 自动造样例：包含每一种对象，每个对象里放一个不认识的字段（探针）。

use schemars::{JsonSchema, schema_for};
use serde_json::{Map, Value, json};
use shimmer_contract::EDIT_FORMAT;
use shimmer_contract::project::{EXPORT_LOG_FORMAT, PHOTO_EDITS_FORMAT, PROJECT_FORMAT};
use std::cell::RefCell;
use std::collections::BTreeSet;

/// 放进每个对象的不认识的字段名。
pub const PROBE: &str = "futureField";

/// 按 schema 造样例。
pub struct Maker {
    pub defs: Map<String, Value>,
    root: String,
    /// 正在展开的类型。命令类型引用自己（batch 里还是命令），展开两层就停。
    open: RefCell<Vec<String>>,
}

impl Maker {
    /// 根类型的 schema，连同它引用的全部类型。
    pub fn new<T: JsonSchema>(root: &str) -> Self {
        let mut schema = schema_for!(T).to_value();
        let map = schema.as_object_mut().expect("schema 是对象");
        let mut defs = match map.remove("$defs") {
            Some(Value::Object(d)) => d,
            _ => Map::new(),
        };
        defs.insert(root.to_owned(), schema);
        Self { defs, root: root.to_owned(), open: RefCell::default() }
    }

    /// 全部对象类型的名字（有固定字段的对象，不含"名字 → 值"的表），包括几种样子直接写在一起的（如命令）。
    pub fn object_types(&self) -> BTreeSet<String> {
        let inline = |s: &Value| {
            let options = s["oneOf"].as_array().map(Vec::as_slice).unwrap_or_default();
            options.iter().any(|o| o["type"] == "object" && o.get("$ref").is_none())
        };
        self.defs.iter().filter(|(_, s)| s["type"] == "object" || inline(s)).map(|(n, _)| n.clone()).collect()
    }

    /// 类型 `name` 的样例。"几选一"的地方各出一份，合起来覆盖全部可能。
    pub fn samples(&self, name: &str) -> Vec<Value> {
        self.values(&json!({ "$ref": format!("#/$defs/{name}") }), name)
    }

    /// `label`：没有类型名时用的名字（字段名）。
    fn values(&self, schema: &Value, label: &str) -> Vec<Value> {
        let s = schema.as_object().unwrap_or_else(|| panic!("{label}：不认识的 schema {schema}"));
        if let Some(target) = s.get("$ref").and_then(Value::as_str) {
            // `#` 是根类型引用自己。
            let name = if target == "#" { self.root.as_str() } else { target.rsplit('/').next().unwrap() };
            if self.open.borrow().iter().filter(|n| *n == name).count() >= 2 {
                return Vec::new();
            }
            self.open.borrow_mut().push(name.to_owned());
            let mut out = self.values(&self.defs[name], name);
            self.open.borrow_mut().pop();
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
                if items.is_empty() {
                    return items;
                }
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
        // 有字段造不出来（自己套自己套到头了）：这种样子不造。
        if fields.iter().any(|(_, v)| v.is_empty()) {
            return Vec::new();
        }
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
