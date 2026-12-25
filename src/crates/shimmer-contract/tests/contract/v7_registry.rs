//! V7：每种操作有中英文名称和说明，每个参数有范围和默认值；默认值等于不改变画面；
//! 超出硬范围被拒绝，超出建议范围给出提示但允许。

use crate::common::{engine, fails, ok};
use shimmer_contract::registry::ParamKind;
use shimmer_contract::{ErrorCode, Outcome, Registry, WarningCode};

#[test]
fn 名称说明范围默认值齐全() {
    let reg = Registry::builtin();
    let ex = reg.export();
    assert!(ex.operations.len() >= 12, "{}", ex.operations.len());
    let params = ex.layer_kinds.iter().flat_map(|k| k.properties.iter()).chain(ex.layer_properties.iter());
    let op_params = ex.operations.iter().flat_map(|o| o.params.iter());
    for p in params.chain(op_params) {
        for text in [&p.label.zh, &p.label.en, &p.description.zh, &p.description.en] {
            assert!(!text.trim().is_empty(), "参数 {} 缺名称或说明", p.name);
        }
        if let ParamKind::Number { min, max, soft_min, soft_max, default, step, .. } = p.value {
            assert!(
                min <= soft_min && soft_min <= default && default <= soft_max && soft_max <= max && min < max,
                "{}",
                p.name
            );
            assert!(step > 0.0, "{}", p.name);
        }
    }
    for o in &ex.operations {
        for text in [&o.name.zh, &o.name.en, &o.description.zh, &o.description.en] {
            assert!(!text.trim().is_empty(), "{} 缺名称或说明", o.op_type);
        }
        // 中文名称里应有中文字。
        assert!(o.name.zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)), "{}", o.op_type);
    }
}

/// 默认值不为 0 的数字参数，以及"它们不起作用"的前提：这些参数的默认值都是 0。
/// 例如锐化半径默认 1，但锐化数量默认 0 时不锐化，所以整步不改变画面。
const GATED: &[(&str, &str, &[&str])] = &[
    ("adjust.detail", "sharpenRadius", &["sharpenAmount"]),
    ("adjust.detail", "sharpenDetail", &["sharpenAmount"]),
    ("adjust.skinSmooth", "texture", &["amount"]),
    ("adjust.grain", "size", &["amount"]),
    ("adjust.grain", "roughness", &["amount"]),
    (
        "adjust.colorGrading",
        "blending",
        &[
            "shadowsSaturation",
            "midtonesSaturation",
            "highlightsSaturation",
            "globalSaturation",
            "shadowsLuminance",
            "midtonesLuminance",
            "highlightsLuminance",
            "globalLuminance",
        ],
    ),
];

#[test]
fn 默认值等于不改变画面() {
    let reg = Registry::builtin();
    for o in reg.operations() {
        let defaults = o.default_params();
        for p in &o.params {
            match &p.value {
                ParamKind::Number { default, .. } if *default != 0.0 => {
                    let gate = GATED.iter().find(|(t, n, _)| *t == o.op_type && *n == p.name).unwrap_or_else(|| {
                        panic!("{}.{} 默认值 {default} 不为 0，需要说明它为什么不改变画面", o.op_type, p.name)
                    });
                    for g in gate.2 {
                        assert_eq!(defaults[*g].as_f64(), Some(0.0), "{}.{g}", o.op_type);
                    }
                }
                ParamKind::Curve { default, .. } => {
                    assert_eq!(default, &vec![[0.0, 0.0], [1.0, 1.0]], "{}.{} 默认应是直线", o.op_type, p.name)
                }
                _ => {}
            }
        }
        // 色相类参数（度）只在对应饱和度不为 0 时起作用。
        for p in o.params.iter().filter(|p| p.name.ends_with("Hue")) {
            let sat = p.name.replace("Hue", "Saturation");
            if let Some(v) = defaults.get(&sat) {
                assert_eq!(v.as_f64(), Some(0.0), "{}.{sat}", o.op_type);
            }
        }
    }
    // 新建的每一步操作（全部用默认值）都能通过校验。
    let mut e = engine();
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"a"}}"#);
    for o in reg.operations().iter().filter(|o| o.layer_kinds.iter().any(|k| k.as_str() == "adjustment")) {
        ok(&mut e, &format!(r#"{{"cmd":"setOperation","layerId":"a","type":"{}"}}"#, o.op_type));
    }
    // 图层属性：不透明度默认 1、混合模式默认正常。
    let layer = e.document().layer("a").unwrap();
    assert_eq!(layer.opacity, 1.0);
    assert_eq!(layer.blend_mode.as_str(), "normal");
}

#[test]
fn 硬范围拒绝建议范围提示() {
    let mut e = engine();
    let set = |v: &str| {
        format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}"#)
    };
    // 建议范围内：没有提示。
    for v in ["-5", "0", "4.99", "5"] {
        let Outcome::Edited(r) = ok(&mut e, &set(v)) else { panic!() };
        assert!(r.warnings.is_empty(), "{v}");
    }
    // 建议范围外、硬范围内：执行，并提示。
    for v in ["5.01", "-7", "10", "-10"] {
        let Outcome::Edited(r) = ok(&mut e, &set(v)) else { panic!() };
        assert_eq!(r.warnings.len(), 1, "{v}");
        let w = &r.warnings[0];
        assert_eq!(w.code, WarningCode::OutsideSuggestedRange);
        assert_eq!(w.field.as_deref(), Some("params.exposure"));
        assert_eq!(w.args["softMax"], 5.0);
        let got = e.document().layers[0].operations()[0].params["exposure"].as_f64().unwrap();
        assert_eq!(got, v.parse::<f64>().unwrap());
    }
    // 硬范围外：拒绝。
    for v in ["10.01", "-10.5", "100"] {
        let err = fails(&mut e, &set(v), ErrorCode::ParamOutOfRange);
        assert_eq!(err.args["min"], -10.0);
        assert_eq!(err.args["max"], 10.0);
    }
    // 其他种类的参数。
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.detail","params":{"sharpenAmount":-1}}"#,
        ErrorCode::ParamOutOfRange,
    );
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.curve","params":{"rgb":[[0,0]]}}"#,
        ErrorCode::InvalidValue,
    );
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.curve","params":{"rgb":[[0,0],[1,1.5]]}}"#,
        ErrorCode::InvalidValue,
    );
    ok(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.curve","params":{"rgb":[[0,0.1],[0.5,0.6],[1,0.9]]}}"#,
    );
    let too_many: Vec<String> = (0..=16).map(|i| format!("[{},{}]", i as f64 / 16.0, i as f64 / 16.0)).collect();
    fails(
        &mut e,
        &format!(
            r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.curve","params":{{"rgb":[{}]}}}}"#,
            too_many.join(",")
        ),
        ErrorCode::InvalidValue,
    );
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"retouch","id":"r"}}"#);
    let target = r#""target":{"snapshot":{"points":[{"center":[0.5,0.5],"radius":0.01}]}}"#;
    fails(
        &mut e,
        &format!(r#"{{"cmd":"setOperation","layerId":"r","type":"retouch.heal","params":{{"mode":"blur"}},{target}}}"#),
        ErrorCode::InvalidValue,
    );
    ok(
        &mut e,
        &format!(
            r#"{{"cmd":"setOperation","layerId":"r","type":"retouch.heal","params":{{"mode":"clone"}},{target}}}"#
        ),
    );
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"r","type":"warp.body","params":{"protectBackground":1},"target":{"snapshot":{}}}"#,
        ErrorCode::ParamTypeMismatch,
    );
}

#[test]
fn 登记不合法的操作被拒绝() {
    let mut reg = Registry::builtin();
    let good = reg.get("adjust.tone").unwrap().clone();
    let mut dup = good.clone();
    assert!(reg.register(dup.clone()).is_err(), "类型重复");
    dup.op_type = "Adjust.Tone2".into();
    assert!(reg.register(dup).is_err(), "类型名写法");
    let mut no_name = good.clone();
    no_name.op_type = "adjust.x".into();
    no_name.name.en = String::new();
    assert!(reg.register(no_name).is_err(), "缺英文名称");
    let mut bad_range = good.clone();
    bad_range.op_type = "adjust.y".into();
    if let ParamKind::Number { default, .. } = &mut bad_range.params[0].value {
        *default = 99.0;
    }
    assert!(reg.register(bad_range).is_err(), "默认值超出建议范围");
}
