//! V4：截断、类型错、超大数、非数字、深层嵌套等坏输入都返回错误，不崩溃。

use crate::common::{Rng, engine, example, fails};
use serde_json::{Value, json};
use shimmer_contract::project::{load_export_log, load_photo_edits, load_project};
use shimmer_contract::{Command, CommandError, ErrorCode, load_edit_document};
use std::collections::BTreeMap;

/// 四种读入函数都试一遍：只要不崩溃就行，结果是什么不重要。
fn load_all(text: &str) {
    let _ = load_edit_document(text);
    let _ = load_project(text);
    let _ = load_photo_edits(text);
    let _ = load_export_log(text);
    let mut e = engine();
    let _ = e.handle_json(text);
    let _ = shimmer_contract::Engine::open_json(std::sync::Arc::new(shimmer_contract::Registry::builtin()), text);
}

/// 用一种读取函数读，只看成败。
type Load = fn(&str) -> Result<(), CommandError>;

#[test]
fn 截断在任何位置都返回错误() {
    // 每种文件用它自己的读取函数：完整的读得进来，截断的读不进来，才说明失败是截断造成的。
    let files: [(&str, Load, usize); 4] = [
        ("edit-document/portrait.json", |t| load_edit_document(t).map(drop), 1000),
        ("project/trip.shimmer/photos/p1/edit.json", |t| load_photo_edits(t).map(drop), 1000),
        ("project/trip.shimmer/project.json", |t| load_project(t).map(drop), 800),
        ("project/trip.shimmer/exports.json", |t| load_export_log(t).map(drop), 400),
    ];
    for (rel, load, at_least) in files {
        let text = example(rel);
        load(&text).unwrap_or_else(|e| panic!("{rel} 完整时应能读入：{e}"));
        let mut checked = 0;
        // 只截掉末尾换行的不算截断（内容完整），所以截到最后一个非空白字符之前为止。
        for cut in 0..text.trim_end().len() {
            let Some(part) = text.get(..cut) else { continue };
            if part.trim().is_empty() {
                continue;
            }
            load_all(part);
            let err = load(part).expect_err("截断的文件不应读入成功");
            assert!(matches!(err.code, ErrorCode::TruncatedJson | ErrorCode::InvalidJson), "{rel} 截在 {cut}：{err}");
            checked += 1;
        }
        assert!(checked > at_least, "{rel} 只检查了 {checked} 处");
    }
}

#[test]
fn 截断的命令返回结构化错误() {
    let mut e = engine();
    let cmd = r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":0.5}}"#;
    for cut in 1..cmd.len() {
        let reply: Value = serde_json::from_str(&e.handle_json(&cmd[..cut])).unwrap();
        assert_eq!(reply["ok"], false);
        assert!(reply["error"]["code"].is_string());
    }
    assert_eq!(e.revision(), 0);
}

#[test]
fn 深层嵌套返回错误() {
    for depth in [200, 10_000, 100_000] {
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(load_edit_document(&text).unwrap_err().code, ErrorCode::TooDeep);
        let text = format!(
            r#"{{"format":"shimmer.edit","formatVersion":"1.0","layers":[],"x":{}0{}}}"#,
            "{\"a\":".repeat(depth),
            "}".repeat(depth)
        );
        assert_eq!(load_edit_document(&text).unwrap_err().code, ErrorCode::TooDeep);
        load_all(&text);
        let mut e = engine();
        let reply: Value = serde_json::from_str(&e.handle_json(&format!(
            r#"{{"cmd":"batch","commands":[{}]}}"#,
            r#"{"cmd":"batch","commands":["#.repeat(depth / 30 + 5) + &"]}".repeat(depth / 30 + 5)
        )))
        .unwrap();
        assert_eq!(reply["ok"], false);
    }
}

#[test]
fn 超大数和非数字() {
    let mut e = engine();
    // JSON 里写不出 NaN、Infinity；超出 f64 范围的数在解析时就被拒绝。
    for v in ["1e400", "-1e400", "NaN", "Infinity", "0x10", "+1", ".5", "1.", "--1"] {
        let cmd =
            format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}"#);
        let reply: Value = serde_json::from_str(&e.handle_json(&cmd)).unwrap();
        assert_eq!(reply["ok"], false, "{v}");
        assert_eq!(reply["error"]["code"], "invalidJson", "{v}");
    }
    // 能表示但超出范围的数。
    for v in ["1e308", "-1e308", "10.000001", "1e-400"] {
        let cmd =
            format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}"#);
        let r = e.handle(&cmd);
        if v == "1e-400" {
            assert!(r.ok, "1e-400 读作 0，合法");
        } else {
            assert_eq!(r.error.unwrap().code, ErrorCode::ParamOutOfRange, "{v}");
        }
    }
    // 在 Rust 里直接给出非有限的数。
    for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let cmd = Command::SetOperation {
            layer_id: "base".into(),
            op_id: None,
            op_type: "adjust.tone".into(),
            params: BTreeMap::from([("exposure".to_owned(), v.into())]),
            enabled: None,
            source: None,
            target: None,
            coalesce: None,
        };
        let before = e.document().clone();
        assert_eq!(e.execute(&cmd).unwrap_err().code, ErrorCode::NotFinite);
        assert_eq!(e.document(), &before);
        let cmd = Command::SetLayer {
            layer_id: "base".into(),
            name: None,
            enabled: None,
            opacity: Some(v),
            blend_mode: None,
            pixel: None,
            coalesce: None,
        };
        assert!(e.execute(&cmd).is_err());
    }
    // 整数字段给超大的数、负数、小数。
    for v in ["18446744073709551616", "-1", "1.5", "1e3"] {
        let reply = e.handle(&format!(r#"{{"cmd":"addLayer","layer":{{"kind":"adjustment"}},"index":{v}}}"#));
        assert!(!reply.ok, "{v}");
        let doc = format!(r#"{{"format":"shimmer.edit","formatVersion":"1.0","layers":[],"nextId":{v}}}"#);
        assert!(load_edit_document(&doc).is_err(), "{v}");
    }
    // nextId 达到上限：不会溢出，新建被拒绝。
    let doc = json!({"format":"shimmer.edit","formatVersion":"1.0","nextId": (1u64 << 53) - 1,
        "layers":[{"id":"base","content":{"kind":"adjustment"}}]});
    let mut e = shimmer_contract::Engine::open_json(
        std::sync::Arc::new(shimmer_contract::Registry::builtin()),
        &doc.to_string(),
    )
    .unwrap();
    assert!(!e.access().is_read_only());
    fails(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment"}}"#, ErrorCode::InvalidDocument);
    let doc = json!({"format":"shimmer.edit","formatVersion":"1.0","nextId": u64::MAX,
        "layers":[{"id":"base","content":{"kind":"adjustment"}}]});
    let e = shimmer_contract::Engine::open_json(
        std::sync::Arc::new(shimmer_contract::Registry::builtin()),
        &doc.to_string(),
    )
    .unwrap();
    assert!(e.access().is_read_only());
}

/// 把 `v` 里第 `n` 个位置（按深度优先数）换成 `with`。
fn replace_nth(v: &mut Value, n: &mut usize, with: &Value) -> bool {
    if *n == 0 {
        *v = with.clone();
        return true;
    }
    *n -= 1;
    match v {
        Value::Object(m) => m.values_mut().any(|c| replace_nth(c, n, with)),
        Value::Array(a) => a.iter_mut().any(|c| replace_nth(c, n, with)),
        _ => false,
    }
}

fn count(v: &Value) -> usize {
    1 + match v {
        Value::Object(m) => m.values().map(count).sum(),
        Value::Array(a) => a.iter().map(count).sum(),
        _ => 0,
    }
}

#[test]
fn 任意位置换成错误类型都不崩溃() {
    let wrong = [
        json!(null),
        json!(true),
        json!(-1),
        json!(1e308),
        json!(18446744073709551615u64),
        json!(""),
        json!("sha256:zz"),
        json!([]),
        json!([1, 2, 3]),
        json!({}),
        json!({"kind": "brush"}),
    ];
    let mut tried = 0;
    let mut rejected = 0;
    for rel in [
        "edit-document/portrait.json",
        "project/trip.shimmer/project.json",
        "project/trip.shimmer/photos/p1/edit.json",
        "project/trip.shimmer/exports.json",
    ] {
        let original: Value = serde_json::from_str(&example(rel)).unwrap();
        let total = count(&original);
        for pos in 1..total {
            for w in &wrong {
                let mut v = original.clone();
                let mut n = pos;
                replace_nth(&mut v, &mut n, w);
                let text = v.to_string();
                load_all(&text);
                tried += 1;
                let errs = [
                    load_edit_document(&text).is_err(),
                    load_project(&text).is_err(),
                    load_photo_edits(&text).is_err(),
                    load_export_log(&text).is_err(),
                ];
                if errs.iter().all(|e| *e) {
                    rejected += 1;
                }
                // 能读入的文档，用引擎打开后写出再读入仍然一致（或者被标为只读）。
                if let Ok(loaded) = load_edit_document(&text) {
                    let e = shimmer_contract::Engine::from_document(
                        std::sync::Arc::new(shimmer_contract::Registry::builtin()),
                        loaded.value,
                    );
                    if let Ok(saved) = e.save_json() {
                        assert_eq!(&load_edit_document(&saved).unwrap().value, e.document());
                    }
                }
            }
        }
    }
    assert!(tried > 3000, "只试了 {tried} 种");
    assert!(rejected > tried / 4, "被拒绝的太少：{rejected}/{tried}");
}

#[test]
fn 随机字节和随机命令不崩溃() {
    let mut rng = Rng::new(99);
    let pieces = [
        "{",
        "}",
        "[",
        "]",
        ",",
        ":",
        "\"cmd\"",
        "\"setOperation\"",
        "\"layerId\"",
        "\"base\"",
        "\"type\"",
        "\"adjust.tone\"",
        "\"params\"",
        "\"exposure\"",
        "1",
        "-5.5",
        "null",
        "true",
        "\"\u{0}\"",
        "\"\\u0000\"",
        "\"batch\"",
        "\"commands\"",
        "\"undo\"",
        "\"addLayer\"",
        "\"layer\"",
        "\"kind\"",
        "\"pixel\"",
        "\u{feff}",
    ];
    let mut e = engine();
    for _ in 0..20_000 {
        let n = rng.below(30);
        let text: String = (0..n).map(|_| pieces[rng.below(pieces.len())]).collect();
        let reply: Value = serde_json::from_str(&e.handle_json(&text)).expect("回复总是合法 JSON");
        assert!(reply["ok"].is_boolean());
        if reply["ok"] == false {
            assert!(reply["error"]["code"].is_string());
            assert!(reply["error"]["message"].is_string());
        }
    }
    let bytes: Vec<u8> = (0..4096).map(|_| rng.next_u64() as u8).collect();
    load_all(&String::from_utf8_lossy(&bytes));
}

#[test]
fn 命令里多余或拼错的字段被拒绝() {
    let mut e = engine();
    for cmd in [
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","param":{"exposure":1}}"#,
        r#"{"cmd":"undo","steps":2}"#,
        r#"{"cmd":"getDocument","withHistory":true}"#,
        r#"{"cmd":"batch","commands":[{"cmd":"redo","x":1}]}"#,
        r#"{"cmd":"measure","metrics":[{"metric":"clipping","threshold":0.9}]}"#,
        r#"{"cmd":"addLayer","layer":{"kind":"adjustment","opacty":0.5}}"#,
        r#"{"cmd":"noSuchCommand"}"#,
        r#"{"layerId":"base"}"#,
        r#"[]"#,
        r#""undo""#,
    ] {
        let r = e.handle(cmd);
        assert_eq!(r.error.map(|e| e.code), Some(ErrorCode::InvalidCommand), "{cmd}");
    }
    let r = e.handle("not json");
    assert_eq!(r.error.map(|e| e.code), Some(ErrorCode::InvalidJson));
    let r = e.handle(r#"{"cmd":"undo""#);
    assert_eq!(r.error.map(|e| e.code), Some(ErrorCode::TruncatedJson));
    assert_eq!(e.revision(), 0);
}
