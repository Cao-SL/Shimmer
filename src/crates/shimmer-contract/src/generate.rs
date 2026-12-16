//! 生成契约目录里的 JSON Schema、登记表导出文件、示例的结果，以及界面用的 TypeScript 类型。
//!
//! 类型是唯一来源：Rust 类型 → JSON Schema → TypeScript。生成结果入库；`contract-gen --check`
//! （以及单元测试 `generated_files_are_current`）检查"重新生成后没有差异"，手改或忘了重新生成都会失败。
//!
//! 手写的示例也在这里检查：读入后按固定格式写出必须与文件逐字节相同（V2）。

use crate::command::{Command, Reply};
use crate::document::EditDocument;
use crate::engine::Engine;
use crate::json::{canonical_value_json, to_canonical_json};
use crate::project::{ExportLogFile, PhotoEditsFile, ProjectFile};
use crate::registry::{Registry, RegistryExport};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 契约目录（相对仓库根）。
pub const CONTRACT_DIR: &str = "docs/03-规范/契约";
/// 示例目录（相对仓库根）。
pub const EXAMPLES_DIR: &str = "docs/03-规范/契约/示例";
/// 生成的 TypeScript 类型（相对仓库根）。放在界面工程里，界面直接 import（Vite 开发服务器不读界面目录以外的文件）。
pub const TS_PATH: &str = "src/app/ui/src/contract/shimmer-contract.ts";
/// 通用操作接口示例：手写的命令序列。
pub const SESSION_COMMANDS: &str = "operation-interface/basic-session.commands.json";

/// 一个生成的文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedFile {
    /// 相对仓库根，`/` 分隔。
    pub path: String,
    pub contents: String,
}

/// 只用于生成 schema：通用操作接口的两种消息。
#[allow(dead_code)]
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum OperationInterface {
    Command(Command),
    Reply(Reply),
}

/// 只用于生成 schema：工程文件的三种文件。
#[allow(dead_code)]
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum ProjectFiles {
    Project(ProjectFile),
    PhotoEdits(PhotoEditsFile),
    ExportLog(ExportLogFile),
}

struct SchemaFile {
    file: &'static str,
    title: &'static str,
    /// 根类型在 TypeScript 里的名字；`None` 表示根只是几种消息的并集，不单独生成。
    root_name: Option<&'static str>,
    schema: Value,
}

fn schema_of<T: JsonSchema>() -> Value {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let schema = generator.into_root_schema_for::<T>();
    serde_json::to_value(&schema).expect("schema 可以转成 JSON")
}

fn schema_files() -> Vec<SchemaFile> {
    let mut files = vec![
        SchemaFile {
            file: "edit-document.v1.0.schema.json",
            title: "浮光 编辑文档 v1.0",
            root_name: Some("EditDocument"),
            schema: schema_of::<EditDocument>(),
        },
        SchemaFile {
            file: "operation-registry.v1.0.schema.json",
            title: "浮光 操作登记表导出文件 v1.0",
            root_name: Some("RegistryExport"),
            schema: schema_of::<RegistryExport>(),
        },
        SchemaFile {
            file: "operation-interface.v1.0.schema.json",
            title: "浮光 通用操作接口 v1.0（命令 Command 与回复 Reply）",
            root_name: None,
            schema: schema_of::<OperationInterface>(),
        },
        SchemaFile {
            file: "project-files.v1.0.schema.json",
            title: "浮光 工程文件 v1.0（project.json、photos/<编号>/edit.json、exports.json）",
            root_name: None,
            schema: schema_of::<ProjectFiles>(),
        },
    ];
    for f in &mut files {
        if let Value::Object(map) = &mut f.schema {
            map.insert("title".into(), Value::String(f.title.into()));
            map.insert(
                "$comment".into(),
                Value::String("由 shimmer-contract 的 contract-gen 从 Rust 类型生成，不要手改。".into()),
            );
        }
    }
    files
}

/// 生成全部文件。`root` 是仓库根（示例的结果要读手写的命令序列）。
pub fn generated_files(root: &Path) -> Result<Vec<GeneratedFile>, String> {
    let schemas = schema_files();
    let mut out: Vec<GeneratedFile> = schemas
        .iter()
        .map(|s| GeneratedFile {
            path: format!("{CONTRACT_DIR}/{}", s.file),
            contents: canonical_value_json(&s.schema),
        })
        .collect();

    out.push(GeneratedFile {
        path: format!("{EXAMPLES_DIR}/operation-registry.v1.0.json"),
        contents: to_canonical_json(&Registry::builtin().export()),
    });

    let (replies, document) = replay_session(root)?;
    out.push(GeneratedFile {
        path: format!("{EXAMPLES_DIR}/operation-interface/basic-session.replies.json"),
        contents: replies,
    });
    out.push(GeneratedFile {
        path: format!("{EXAMPLES_DIR}/operation-interface/basic-session.document.json"),
        contents: document,
    });

    out.push(GeneratedFile { path: TS_PATH.to_owned(), contents: typescript(&schemas)? });
    Ok(out)
}

/// 在新文档上依次执行示例命令，得到每条命令的回复和最后的文档。
pub fn replay_session(root: &Path) -> Result<(String, String), String> {
    let path = root.join(EXAMPLES_DIR).join(SESSION_COMMANDS);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读不了 {}：{e}", path.display()))?;
    let commands: Vec<Command> =
        serde_json::from_str(&text).map_err(|e| format!("{} 不是命令列表：{e}", path.display()))?;
    let mut engine = Engine::new(Arc::new(Registry::builtin()));
    let replies: Vec<Reply> = commands.iter().map(|c| Reply::from_result(engine.execute(c))).collect();
    let document = engine.save_json().map_err(|e| e.to_string())?;
    Ok((to_canonical_json(&replies), document))
}

/// 手写的示例：相对示例目录的路径，以及按固定格式重写后的内容。
pub fn canonical_examples(root: &Path) -> Result<Vec<GeneratedFile>, String> {
    let dir = root.join(EXAMPLES_DIR);
    let mut files = Vec::new();
    collect_json(&dir, &mut files).map_err(|e| format!("列不出 {}：{e}", dir.display()))?;
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&dir).expect("在示例目录下").to_string_lossy().replace('\\', "/");
        let name = rel.rsplit('/').next().unwrap_or_default();
        let text = std::fs::read_to_string(&path).map_err(|e| format!("读不了 {rel}：{e}"))?;
        let err = |e: String| format!("示例 {rel} 不符合契约：{e}");
        let contents = if rel.starts_with("edit-document/") {
            to_canonical_json(&crate::load::load_edit_document(&text).map_err(|e| err(e.to_string()))?.value)
        } else if rel == SESSION_COMMANDS {
            to_canonical_json(&serde_json::from_str::<Vec<Command>>(&text).map_err(|e| err(e.to_string()))?)
        } else if rel.starts_with("project/") && name == "project.json" {
            to_canonical_json(&crate::project::load_project(&text).map_err(|e| err(e.to_string()))?.value)
        } else if rel.starts_with("project/") && name == "edit.json" {
            to_canonical_json(&crate::project::load_photo_edits(&text).map_err(|e| err(e.to_string()))?.value)
        } else if rel.starts_with("project/") && name == "exports.json" {
            to_canonical_json(&crate::project::load_export_log(&text).map_err(|e| err(e.to_string()))?.value)
        } else {
            // 其余是生成的文件，由 generated_files 检查。
            continue;
        };
        out.push(GeneratedFile { path: format!("{EXAMPLES_DIR}/{rel}"), contents });
    }
    Ok(out)
}

fn collect_json(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_json(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "json") {
            out.push(path);
        }
    }
    Ok(())
}

/// 检查：返回与磁盘内容不同的文件（相对仓库根）。比较时忽略 `\r`。
pub fn check(root: &Path) -> Result<Vec<String>, String> {
    let mut stale = Vec::new();
    for f in canonical_examples(root)?.into_iter().chain(generated_files(root)?) {
        let on_disk = std::fs::read_to_string(root.join(&f.path)).unwrap_or_default().replace('\r', "");
        if on_disk != f.contents {
            stale.push(f.path);
        }
    }
    Ok(stale)
}

/// 写出：先把手写示例改成固定格式（重放要读命令序列），再写生成的文件。返回写了哪些文件。
pub fn write(root: &Path) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    let mut put = |f: &GeneratedFile| -> Result<(), String> {
        let path = root.join(&f.path);
        let old = std::fs::read_to_string(&path).unwrap_or_default().replace('\r', "");
        if old != f.contents {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("建不了目录 {}：{e}", parent.display()))?;
            }
            std::fs::write(&path, &f.contents).map_err(|e| format!("写不了 {}：{e}", path.display()))?;
            written.push(f.path.clone());
        }
        Ok(())
    };
    for f in canonical_examples(root)? {
        put(&f)?;
    }
    for f in generated_files(root)? {
        put(&f)?;
    }
    Ok(written)
}

// ---------------------------------------------------------------- TypeScript

fn typescript(schemas: &[SchemaFile]) -> Result<String, String> {
    let mut defs: BTreeMap<String, Value> = BTreeMap::new();
    let mut add = |name: &str, schema: &Value| -> Result<(), String> {
        let schema = sorted_clone(schema);
        match defs.get(name) {
            Some(existing) if *existing != schema => Err(format!("类型 {name} 在两份 schema 里不一样")),
            _ => {
                defs.insert(name.to_owned(), schema);
                Ok(())
            }
        }
    };
    for s in schemas {
        let Value::Object(root) = &s.schema else { return Err(format!("{} 的根不是对象", s.file)) };
        if let Some(Value::Object(d)) = root.get("$defs") {
            for (name, schema) in d {
                add(name, schema)?;
            }
        }
        if let Some(name) = s.root_name {
            let mut body = root.clone();
            for key in ["$defs", "$schema", "title", "$comment"] {
                body.remove(key);
            }
            add(name, &Value::Object(body))?;
        }
    }

    let mut out = String::new();
    out.push_str("// 由 shimmer-contract 的 contract-gen 从 JSON Schema 生成，不要手改。\n");
    out.push_str("// 来源：docs/03-规范/契约/*.schema.json；重新生成：cargo run -p shimmer-contract --bin contract-gen -- --write\n");
    out.push_str("/* eslint-disable */\n");
    for (name, schema) in &defs {
        out.push('\n');
        if let Some(d) = schema.get("description").and_then(Value::as_str) {
            out.push_str(&jsdoc(d, 0));
        }
        if is_plain_object(schema) {
            out.push_str(&format!("export interface {name} {}\n", object_body(schema, 0)?));
        } else {
            out.push_str(&format!("export type {name} = {};\n", ts(schema, 0)?));
        }
    }
    Ok(out)
}

fn sorted_clone(v: &Value) -> Value {
    serde_json::from_str(&canonical_value_json(v)).expect("自己写出的 JSON 可以读回")
}

fn jsdoc(text: &str, indent: usize) -> String {
    let pad = " ".repeat(indent);
    let text = text.replace("*/", "*\\/");
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 1 {
        format!("{pad}/** {} */\n", text.trim())
    } else {
        let mut s = format!("{pad}/**\n");
        for l in lines {
            s.push_str(&format!("{pad} * {}\n", l.trim_end()).replace(" * \n", " *\n"));
        }
        s.push_str(&format!("{pad} */\n"));
        s
    }
}

const ANNOTATIONS: &[&str] = &[
    "description",
    "title",
    "default",
    "examples",
    "$comment",
    "format",
    "pattern",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "contentEncoding",
];

fn is_plain_object(s: &Value) -> bool {
    let Value::Object(m) = s else { return false };
    m.get("type").and_then(Value::as_str) == Some("object")
        && m.contains_key("properties")
        && !m.keys().any(|k| matches!(k.as_str(), "oneOf" | "anyOf" | "allOf" | "$ref"))
}

fn ts(s: &Value, indent: usize) -> Result<String, String> {
    let m = match s {
        Value::Bool(true) => return Ok("unknown".into()),
        Value::Bool(false) => return Ok("never".into()),
        Value::Object(m) => m,
        other => return Err(format!("不认识的 schema：{other}")),
    };
    if let Some(r) = m.get("$ref").and_then(Value::as_str) {
        let name = r.rsplit('/').next().unwrap_or(r).to_owned();
        let rest: Map<String, Value> = m
            .iter()
            .filter(|(k, _)| *k != "$ref" && !ANNOTATIONS.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        return if rest.is_empty() {
            Ok(name)
        } else {
            Ok(format!("{name} & {}", paren(&ts(&Value::Object(rest), indent)?)))
        };
    }
    if let Some(c) = m.get("const") {
        return Ok(serde_json::to_string(c).expect("常量可写出"));
    }
    if let Some(Value::Array(items)) = m.get("enum") {
        return Ok(items.iter().map(|v| serde_json::to_string(v).expect("常量可写出")).collect::<Vec<_>>().join(" | "));
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(Value::Array(items)) = m.get(key) {
            let parts = items.iter().map(|i| ts(i, indent)).collect::<Result<Vec<_>, _>>()?;
            let union = parts.join(" | ");
            let base: Map<String, Value> = m
                .iter()
                .filter(|(k, _)| *k != key && !ANNOTATIONS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            return if base.is_empty() {
                Ok(union)
            } else {
                Ok(format!("{} & ({union})", paren(&ts(&Value::Object(base), indent)?)))
            };
        }
    }
    if let Some(Value::Array(items)) = m.get("allOf") {
        let parts = items.iter().map(|i| ts(i, indent).map(|t| paren(&t))).collect::<Result<Vec<_>, _>>()?;
        return Ok(parts.join(" & "));
    }
    match m.get("type") {
        None => Ok("unknown".into()),
        Some(Value::Array(types)) => {
            let mut parts = Vec::new();
            for t in types {
                let mut one = m.clone();
                one.insert("type".into(), t.clone());
                parts.push(ts(&Value::Object(one), indent)?);
            }
            Ok(parts.join(" | "))
        }
        Some(Value::String(t)) => match t.as_str() {
            "string" => Ok("string".into()),
            "number" | "integer" => Ok("number".into()),
            "boolean" => Ok("boolean".into()),
            "null" => Ok("null".into()),
            "object" => object_body(s, indent),
            "array" => {
                if let Some(Value::Array(prefix)) = m.get("prefixItems") {
                    let parts = prefix.iter().map(|p| ts(p, indent)).collect::<Result<Vec<_>, _>>()?;
                    return Ok(format!("[{}]", parts.join(", ")));
                }
                let item = m.get("items").map_or(Ok("unknown".to_owned()), |i| ts(i, indent))?;
                let min = m.get("minItems").and_then(Value::as_u64);
                let max = m.get("maxItems").and_then(Value::as_u64);
                match (min, max) {
                    (Some(a), Some(b)) if a == b && a > 0 && a <= 4 => {
                        Ok(format!("[{}]", vec![item; a as usize].join(", ")))
                    }
                    _ => Ok(format!("{}[]", paren(&item))),
                }
            }
            other => Err(format!("不认识的类型 {other}")),
        },
        Some(other) => Err(format!("不认识的 type：{other}")),
    }
}

fn object_body(s: &Value, indent: usize) -> Result<String, String> {
    let m = s.as_object().ok_or("对象 schema 应是对象")?;
    let pad = " ".repeat(indent + 2);
    let required: Vec<&str> = m
        .get("required")
        .and_then(Value::as_array)
        .map_or(Vec::new(), |r| r.iter().filter_map(Value::as_str).collect());
    let mut lines = Vec::new();
    if let Some(Value::Object(props)) = m.get("properties") {
        for (name, p) in props {
            let mut line = String::new();
            if let Some(d) = p.get("description").and_then(Value::as_str) {
                line.push_str(&jsdoc(d, indent + 2));
            }
            let key = if is_ident(name) { name.clone() } else { serde_json::to_string(name).expect("键可写出") };
            let opt = if required.contains(&name.as_str()) { "" } else { "?" };
            line.push_str(&format!("{pad}{key}{opt}: {};\n", ts(p, indent + 2)?));
            lines.push(line);
        }
    }
    match m.get("additionalProperties") {
        None | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => lines.push(format!("{pad}[key: string]: unknown;\n")),
        Some(schema) => {
            let t = ts(schema, indent + 2)?;
            // 有具名属性时，索引签名必须兼容它们，只能写 unknown。
            let t = if m.contains_key("properties") { "unknown".to_owned() } else { t };
            lines.push(format!("{pad}[key: string]: {t};\n"));
        }
    }
    if lines.is_empty() {
        return Ok("Record<string, never>".into());
    }
    Ok(format!("{{\n{}{}}}", lines.concat(), " ".repeat(indent)))
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_' || f == '$')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_' || x == '$')
}

/// 放进数组或交叉类型时，并集要加括号。
fn paren(t: &str) -> String {
    if needs_paren(t, '|') || needs_paren(t, '&') { format!("({t})") } else { t.to_owned() }
}

/// 最外层（不在括号、方括号、花括号、字符串里）有没有这个运算符。
fn needs_paren(t: &str, op: char) -> bool {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut prev = ' ';
    for ch in t.chars() {
        if in_str {
            if ch == '"' && prev != '\\' {
                in_str = false;
            }
        } else {
            match ch {
                '"' => in_str = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                c if c == op && depth == 0 => return true,
                _ => {}
            }
        }
        prev = ch;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ts_基本形状() {
        assert_eq!(ts(&json!({"type": "string"}), 0).unwrap(), "string");
        assert_eq!(ts(&json!({"type": ["string", "null"]}), 0).unwrap(), "string | null");
        assert_eq!(ts(&json!({"enum": ["a", "b"]}), 0).unwrap(), "\"a\" | \"b\"");
        assert_eq!(
            ts(&json!({"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}), 0).unwrap(),
            "[number, number]"
        );
        assert_eq!(
            ts(&json!({"type": "array", "items": {"anyOf": [{"type": "number"}, {"type": "null"}]}}), 0).unwrap(),
            "(number | null)[]"
        );
        assert_eq!(ts(&json!({"$ref": "#/$defs/Foo"}), 0).unwrap(), "Foo");
        assert_eq!(
            ts(&json!({"type": "object", "properties": {"a": {"type": "number"}, "b-c": {"type": "string"}}, "required": ["a"]}), 0).unwrap(),
            "{\n  a: number;\n  \"b-c\"?: string;\n}"
        );
        assert_eq!(
            ts(&json!({"type": "object", "additionalProperties": {"type": "number"}}), 0).unwrap(),
            "{\n  [key: string]: number;\n}"
        );
        assert_eq!(ts(&json!(true), 0).unwrap(), "unknown");
    }
}
