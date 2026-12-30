//! CORE-20261225-02 的 V6：登记表 1.1 只增加了三种操作。原来的文档照常打开；还不认识新操作的程序打开带新操作的
//! 文档时，新操作原样保留并标出，其他内容照常能改，存回去一个字段都不丢。

use crate::common::{example, fails, ok};
use serde_json::Value;
use shimmer_contract::validate::UnknownWhat;
use shimmer_contract::{Access, Engine, ErrorCode, Registry};
use std::sync::Arc;

const NEW: [&str; 3] = ["adjust.calibration", "adjust.blackWhite", "adjust.grain"];

/// 1.0 时的登记表：没有这三种操作
fn registry_1_0() -> Registry {
    let mut r = Registry::builtin();
    for t in NEW {
        assert!(r.unregister(t), "{t}");
    }
    r
}

#[test]
fn 处理顺序() {
    let r = Registry::builtin();
    let mut order: Vec<(u32, &str)> = r
        .operations()
        .iter()
        .filter(|o| o.op_type.starts_with("adjust."))
        .map(|o| (o.order, o.op_type.as_str()))
        .collect();
    order.sort_unstable();
    let types: Vec<&str> = order.iter().map(|o| o.1).collect();
    assert_eq!(
        types,
        [
            "adjust.whiteBalance",
            "adjust.calibration",
            "adjust.tone",
            "adjust.curve",
            "adjust.color",
            "adjust.hsl",
            "adjust.blackWhite",
            "adjust.colorGrading",
            "adjust.detail",
            "adjust.skinSmooth",
            "adjust.grain",
        ]
    );
    assert!(order.windows(2).all(|w| w[0].0 < w[1].0), "顺序号不能相同：{order:?}");
}

#[test]
fn 原来的文档照常打开_存回去不变() {
    for name in ["minimal.json", "portrait.json", "unknown-content.json"] {
        let text = example(&format!("edit-document/{name}"));
        let e = Engine::open_json(Arc::new(Registry::builtin()), &text).unwrap();
        assert_eq!(e.access(), &Access::Editable, "{name}");
        let old = Engine::open_json(Arc::new(registry_1_0()), &text).unwrap();
        assert_eq!(e.save_json().unwrap(), old.save_json().unwrap(), "{name}");
        assert_eq!(e.report(), old.report(), "{name}");
    }
}

#[test]
fn 不认识新操作的程序原样保留() {
    let mut e = Engine::new(Arc::new(Registry::builtin()));
    for (op, params) in [
        ("adjust.tone", r#"{"exposure":0.5}"#),
        ("adjust.calibration", r#"{"shadowTint":-12,"redHue":30,"blueSaturation":45}"#),
        ("adjust.blackWhite", r#"{"amount":80,"orange":25}"#),
        ("adjust.grain", r#"{"amount":40,"size":60}"#),
    ] {
        ok(&mut e, &format!(r#"{{"cmd":"setOperation","layerId":"base","type":"{op}","params":{params}}}"#));
    }
    let text = e.save_json().unwrap();

    let mut old = Engine::open_json(Arc::new(registry_1_0()), &text).unwrap();
    // 现有规则（编辑文档契约第 8 节）：只含不认识的操作时文档仍可编辑，不认识的那几步不能改
    assert_eq!(old.access(), &Access::Editable);
    let marked: Vec<&str> = old
        .report()
        .unknown
        .iter()
        .inspect(|u| assert_eq!(u.what, UnknownWhat::OperationType))
        .map(|u| u.name.as_str())
        .collect();
    assert_eq!(marked.len(), NEW.len());
    assert!(NEW.iter().all(|n| marked.contains(n)), "{marked:?}");
    fails(
        &mut old,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.grain","params":{"amount":1}}"#,
        ErrorCode::UnknownOperationType,
    );
    // 什么都不改就存回去：逐字相同
    assert_eq!(old.save_json().unwrap(), text);

    // 改别的：新操作一个字段都不丢，换回新程序照常能用
    ok(&mut old, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1}}"#);
    let saved = old.save_json().unwrap();
    let ops = |t: &str| -> Vec<Value> {
        let v: Value = serde_json::from_str(t).unwrap();
        let all = v["layers"][0]["content"]["operations"].as_array().unwrap().clone();
        all.into_iter().filter(|o| NEW.contains(&o["type"].as_str().unwrap())).collect()
    };
    assert_eq!(ops(&saved).len(), NEW.len());
    assert_eq!(ops(&saved), ops(&text));
    let back = Engine::open_json(Arc::new(Registry::builtin()), &saved).unwrap();
    assert!(back.report().unknown.is_empty());
}
