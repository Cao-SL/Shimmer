//! V8：测试里登记一种假操作，不改其他代码，它就出现在列表里、可以设置、会被校验、能导出。

use crate::common::{fails, ok};
use shimmer_contract::document::LayerKind;
use shimmer_contract::registry::{ParamKind, TargetRule, Text, Unit};
use shimmer_contract::{Engine, ErrorCode, OperationSpec, Outcome, ParamSpec, Registry};
use std::sync::Arc;

fn glow() -> OperationSpec {
    OperationSpec {
        op_type: "adjust.testGlow".into(),
        op_version: 1,
        layer_kinds: vec![LayerKind::Adjustment],
        order: 25,
        localizable: true,
        target: TargetRule::None,
        name: Text::new("测试辉光", "Test glow"),
        description: Text::new("只在测试里登记的假操作", "A fake operation registered only in tests"),
        params: vec![
            ParamSpec {
                name: "strength".into(),
                label: Text::new("强度", "Strength"),
                description: Text::new("0 不处理", "0 applies none"),
                value: ParamKind::Number {
                    unit: Unit::None,
                    min: 0.0,
                    max: 100.0,
                    soft_min: 0.0,
                    soft_max: 60.0,
                    default: 0.0,
                    step: 1.0,
                },
            },
            ParamSpec {
                name: "warm".into(),
                label: Text::new("暖色", "Warm"),
                description: Text::new("辉光偏暖", "Warm-tinted glow"),
                value: ParamKind::Bool { default: false },
            },
        ],
        implemented: false,
    }
}

#[test]
fn 新登记的操作无需改代码即可使用() {
    let mut reg = Registry::builtin();
    reg.register(glow()).unwrap();
    let reg = Arc::new(reg);
    let mut e = Engine::new(reg.clone());

    // 出现在列表里，排在影调（20）和曲线（30）之间。
    let Outcome::Operations { registry } = ok(&mut e, r#"{"cmd":"listOperations"}"#) else { panic!() };
    let types: Vec<&str> = registry.operations.iter().map(|o| o.op_type.as_str()).collect();
    let i = types.iter().position(|t| *t == "adjust.testGlow").expect("在列表里");
    assert_eq!(types[i - 1], "adjust.tone");
    assert_eq!(types[i + 1], "adjust.curve");

    // 可以设置，按登记校验。
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1}}"#);
    ok(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.testGlow","params":{"strength":40,"warm":true}}"#,
    );
    let Outcome::Edited(r) =
        ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.testGlow","params":{"strength":80}}"#)
    else {
        panic!()
    };
    assert_eq!(r.warnings.len(), 1, "超出建议范围 60");
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.testGlow","params":{"strength":101}}"#,
        ErrorCode::ParamOutOfRange,
    );
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.testGlow","params":{"warm":"yes"}}"#,
        ErrorCode::ParamTypeMismatch,
    );
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.testGlow","params":{"radius":3}}"#,
        ErrorCode::UnknownParam,
    );
    // 放进带蒙版的图层（登记为可局部）。
    ok(
        &mut e,
        r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"m","mask":{"parts":[{"shape":{"kind":"luminanceRange","low":0.6,"high":1}}]}}}"#,
    );
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"m","type":"adjust.testGlow","params":{"strength":10}}"#);

    // 写进文件、读回来。
    let text = e.save_json().unwrap();
    assert!(text.contains("adjust.testGlow"));
    let e2 = Engine::open_json(reg.clone(), &text).unwrap();
    assert_eq!(e2.document(), e.document());
    assert!(e2.report().unknown.is_empty());
    let ops: Vec<&str> = e2.document().layers[0].operations().iter().map(|o| o.op_type.as_str()).collect();
    assert_eq!(ops, ["adjust.tone", "adjust.testGlow"]);

    // 导出的登记表里有它。
    let export = serde_json::to_string(&reg.export()).unwrap();
    assert!(export.contains("\"adjust.testGlow\"") && export.contains("测试辉光") && export.contains("Test glow"));

    // 用不认识它的程序（内置登记表）打开：保留、标出、可以继续编辑其他内容。
    let mut old = Engine::open_json(Arc::new(Registry::builtin()), &text).unwrap();
    assert!(!old.access().is_read_only());
    assert_eq!(old.report().unknown.iter().filter(|u| u.name == "adjust.testGlow").count(), 2);
    ok(&mut old, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":2}}"#);
    let back = Engine::open_json(reg, &old.save_json().unwrap()).unwrap();
    let glow_op = back.document().layers[0].operations().iter().find(|o| o.op_type == "adjust.testGlow").unwrap();
    assert_eq!(glow_op.params["strength"].as_f64(), Some(80.0));
}

#[test]
fn 内核报告哪些操作有算法() {
    let mut reg = Registry::builtin();
    assert!(reg.operations().iter().all(|o| !o.implemented));
    reg.set_implemented(["adjust.tone", "adjust.whiteBalance"]);
    let done: Vec<&str> = reg.operations().iter().filter(|o| o.implemented).map(|o| o.op_type.as_str()).collect();
    assert_eq!(done, ["adjust.whiteBalance", "adjust.tone"]);
}
