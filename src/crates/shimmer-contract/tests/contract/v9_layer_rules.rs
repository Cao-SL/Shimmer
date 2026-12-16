//! V9：图层规则，每条一个通过、一个不通过的例子。

use crate::common::{engine, fails, ok};
use serde_json::Value;
use shimmer_contract::{Engine, ErrorCode, Registry};
use std::sync::Arc;

const PNG: &str = r#"{"hash":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","mediaType":"image/png","width":10,"height":10}"#;
const JSON_ASSET: &str = r#"{"hash":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","mediaType":"application/json"}"#;

#[test]
fn 基础调整图层不能删除移动加蒙版() {
    let mut e = engine();
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"a"}}"#);
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"b"}}"#);
    fails(&mut e, r#"{"cmd":"removeLayer","layerId":"base"}"#, ErrorCode::BaseLayerLocked);
    fails(&mut e, r#"{"cmd":"moveLayer","layerId":"base","index":2}"#, ErrorCode::BaseLayerLocked);
    fails(&mut e, r#"{"cmd":"moveLayer","layerId":"a","index":0}"#, ErrorCode::InvalidIndex);
    fails(&mut e, r#"{"cmd":"setMask","layerId":"base","mask":{"parts":[]}}"#, ErrorCode::BaseLayerLocked);
    fails(&mut e, r#"{"cmd":"setLayer","layerId":"base","opacity":0.5}"#, ErrorCode::BaseLayerLocked);
    fails(&mut e, r#"{"cmd":"setLayer","layerId":"base","blendMode":"multiply"}"#, ErrorCode::BaseLayerLocked);
    fails(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"base"}}"#, ErrorCode::DuplicateId);
    // 通过：其他图层可以删、移；基础调整图层可以改名、关闭。
    ok(&mut e, r#"{"cmd":"moveLayer","layerId":"b","index":1}"#);
    assert_eq!(e.document().layers[1].id, "b");
    ok(&mut e, r#"{"cmd":"removeLayer","layerId":"a"}"#);
    ok(&mut e, r#"{"cmd":"setLayer","layerId":"base","name":"基础","enabled":false}"#);
    assert_eq!(e.document().layers[0].id, "base");
    // 文件里基础调整图层不在最底层：只读打开。
    let mut v: Value = serde_json::from_str(&e.save_json().unwrap()).unwrap();
    v["layers"].as_array_mut().unwrap().reverse();
    let bad = Engine::open_json(Arc::new(Registry::builtin()), &v.to_string()).unwrap();
    assert!(bad.access().is_read_only());
}

#[test]
fn 一个调整图层里同一种调整只有一份() {
    let mut e = engine();
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1}}"#);
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"contrast":20}}"#);
    let ops = e.document().layers[0].operations();
    assert_eq!(ops.len(), 1, "第二次设置修改原来那一步，不新建");
    assert_eq!(ops[0].params["exposure"].as_f64(), Some(1.0));
    assert_eq!(ops[0].params["contrast"].as_f64(), Some(20.0));
    // 不同的调整图层各有一份：通过。
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"a"}}"#);
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"a","type":"adjust.tone","params":{"exposure":-1}}"#);
    // 修复图层里同一种操作可以有多步：通过。
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"retouch","id":"r"}}"#);
    let heal = r#"{"cmd":"setOperation","layerId":"r","type":"retouch.heal","target":{"snapshot":{"points":[{"center":[0.2,0.2],"radius":0.01}]}}}"#;
    ok(&mut e, heal);
    ok(&mut e, heal);
    assert_eq!(e.document().layer("r").unwrap().operations().len(), 2);
    // 文件里同一调整图层有两份：不通过（只读打开并报出 duplicateOperation）。
    let mut v: Value = serde_json::from_str(&e.save_json().unwrap()).unwrap();
    let mut dup = v["layers"][0]["content"]["operations"][0].clone();
    dup["id"] = "opX".into();
    v["layers"][0]["content"]["operations"].as_array_mut().unwrap().push(dup);
    let bad = Engine::open_json(Arc::new(Registry::builtin()), &v.to_string()).unwrap();
    assert!(bad.access().is_read_only());
    assert!(bad.report().problems.iter().any(|p| p.code == ErrorCode::DuplicateOperation));
}

#[test]
fn 像素图层必须引用图像资产() {
    let mut e = engine();
    fails(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"pixel"}}"#, ErrorCode::PixelAssetRequired);
    fails(
        &mut e,
        &format!(r#"{{"cmd":"addLayer","layer":{{"kind":"pixel","pixel":{{"asset":{JSON_ASSET}}}}}}}"#),
        ErrorCode::PixelAssetRequired,
    );
    fails(
        &mut e,
        r#"{"cmd":"addLayer","layer":{"kind":"pixel","pixel":{"asset":{"hash":"md5:abc","mediaType":"image/png"}}}}"#,
        ErrorCode::PixelAssetRequired,
    );
    fails(
        &mut e,
        &format!(r#"{{"cmd":"addLayer","layer":{{"kind":"adjustment","pixel":{{"asset":{PNG}}}}}}}"#),
        ErrorCode::LayerKindMismatch,
    );
    // 通过。
    ok(
        &mut e,
        &format!(r#"{{"cmd":"addLayer","layer":{{"kind":"pixel","id":"p","pixel":{{"asset":{PNG},"scale":1.2}}}}}}"#),
    );
    // 像素图层不能放操作；位置、缩放按登记校验。
    fails(&mut e, r#"{"cmd":"setOperation","layerId":"p","type":"adjust.tone"}"#, ErrorCode::LayerKindMismatch);
    fails(
        &mut e,
        &format!(r#"{{"cmd":"setLayer","layerId":"p","pixel":{{"asset":{PNG},"scale":0}}}}"#),
        ErrorCode::ParamOutOfRange,
    );
    ok(&mut e, &format!(r#"{{"cmd":"setLayer","layerId":"p","pixel":{{"asset":{PNG},"scale":2,"rotation":-30}}}}"#));
    // 资产引用出现在列表里，文件名由哈希决定。
    let assets = e.document().asset_refs();
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].file_name().unwrap(), "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08.png");
}

#[test]
fn 不透明度和混合模式只取登记的值() {
    let mut e = engine();
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"a"}}"#);
    for v in ["-0.01", "1.01", "2"] {
        fails(&mut e, &format!(r#"{{"cmd":"setLayer","layerId":"a","opacity":{v}}}"#), ErrorCode::ParamOutOfRange);
    }
    for v in ["0", "0.5", "1"] {
        ok(&mut e, &format!(r#"{{"cmd":"setLayer","layerId":"a","opacity":{v}}}"#));
    }
    fails(&mut e, r#"{"cmd":"setLayer","layerId":"a","blendMode":"hardMix"}"#, ErrorCode::InvalidValue);
    fails(
        &mut e,
        r#"{"cmd":"addLayer","layer":{"kind":"adjustment","blendMode":"dissolve"}}"#,
        ErrorCode::InvalidValue,
    );
    for m in ["normal", "multiply", "screen", "overlay", "softLight", "darken", "lighten", "color", "luminosity"] {
        ok(&mut e, &format!(r#"{{"cmd":"setLayer","layerId":"a","blendMode":"{m}"}}"#));
    }
}

#[test]
fn 不能局部的操作不能放进带蒙版的图层() {
    let mut e = engine();
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"retouch","id":"r"}}"#);
    ok(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"r","type":"retouch.heal","target":{"snapshot":{"points":[{"center":[0.2,0.2],"radius":0.01}]}}}"#,
    );
    fails(
        &mut e,
        r#"{"cmd":"setMask","layerId":"r","mask":{"parts":[{"shape":{"kind":"linearGradient","start":[0,0],"end":[0,1]}}]}}"#,
        ErrorCode::OperationNotAllowed,
    );
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"a"}}"#);
    ok(
        &mut e,
        r#"{"cmd":"setMask","layerId":"a","mask":{"parts":[{"shape":{"kind":"linearGradient","start":[0,0],"end":[0,1]}}]}}"#,
    );
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"a","type":"adjust.skinSmooth","params":{"amount":30}}"#);
    ok(&mut e, r#"{"cmd":"setMask","layerId":"a","mask":null}"#);
    assert!(e.document().layer("a").unwrap().mask.is_none());
}
