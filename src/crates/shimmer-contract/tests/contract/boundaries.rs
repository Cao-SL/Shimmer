//! 计划 3.4 列的边界：几百个图层；资产引用指向不存在的资产。

use crate::common::{engine, fails, ok};
use serde_json::{Value, json};
use shimmer_contract::validate::missing_assets;
use shimmer_contract::{Access, AssetRef, Engine, ErrorCode, Registry, load_edit_document};
use std::collections::BTreeSet;
use std::sync::Arc;

#[test]
fn 几百个图层照常编辑和读写() {
    const N: usize = 600;
    let mut e = engine();
    for i in 0..N {
        let kind = if i % 5 == 4 { "retouch" } else { "adjustment" };
        ok(&mut e, &format!(r#"{{"cmd":"addLayer","layer":{{"kind":"{kind}","name":"图层 {i}"}}}}"#));
        if kind == "adjustment" {
            let layer = e.document().layers.last().unwrap().id.clone();
            let exposure = i as f64 / 100.0;
            ok(
                &mut e,
                &format!(
                    r#"{{"cmd":"setOperation","layerId":"{layer}","type":"adjust.tone","params":{{"exposure":{exposure}}}}}"#
                ),
            );
        }
    }
    assert_eq!(e.document().layers.len(), N + 1);
    let ids: BTreeSet<&str> = e
        .document()
        .layers
        .iter()
        .flat_map(|l| std::iter::once(l.id.as_str()).chain(l.operations().iter().map(|o| o.id.as_str())))
        .collect();
    assert_eq!(ids.len(), N + 1 + N * 4 / 5, "编号有重复");

    // 读写往返，重新打开仍可编辑。
    let text = e.save_json().unwrap();
    assert_eq!(&load_edit_document(&text).unwrap().value, e.document());
    let mut e = Engine::open_json(Arc::new(Registry::builtin()), &text).unwrap();
    assert_eq!(e.access(), &Access::Editable, "{:?}", e.report());
    assert_eq!(e.save_json().unwrap(), text);

    // 在几百层中间移动、修改、删除，再全部撤销，回到原样；重做又回到改后的样子。
    let names = |e: &Engine| e.document().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let top = e.document().layers.last().unwrap().clone();
    ok(&mut e, &format!(r#"{{"cmd":"moveLayer","layerId":"{}","index":1}}"#, top.id));
    assert_eq!(names(&e)[1], top.name);
    let middle = e.document().layers[N / 2].id.clone();
    ok(&mut e, &format!(r#"{{"cmd":"setLayer","layerId":"{middle}","opacity":0.5}}"#));
    ok(&mut e, &format!(r#"{{"cmd":"removeLayer","layerId":"{middle}"}}"#));
    assert_eq!(e.document().layers.len(), N);
    fails(&mut e, &format!(r#"{{"cmd":"moveLayer","layerId":"{}","index":{N}}}"#, top.id), ErrorCode::InvalidIndex);
    let edited = e.save_json().unwrap();
    for _ in 0..3 {
        ok(&mut e, r#"{"cmd":"undo"}"#);
    }
    assert_eq!(e.save_json().unwrap(), text);
    for _ in 0..3 {
        ok(&mut e, r#"{"cmd":"redo"}"#);
    }
    assert_eq!(e.save_json().unwrap(), edited);
}

/// 第 `n` 个资产的内容散列。
fn hash(n: u8) -> String {
    format!("sha256:{}", format!("{n:02x}").repeat(32))
}

#[test]
fn 资产不存在时文档照常读入并能列出() {
    let asset = |n: u8, media: &str| json!({ "hash": hash(n), "mediaType": media });
    // 文档里能放资产的四个地方各一份（1～4），像素图层再引用一次 1。
    let doc = json!({
        "format": "shimmer.edit", "formatVersion": "1.0", "nextId": 9,
        "layers": [
            { "id": "base", "content": { "kind": "adjustment" } },
            { "id": "L1", "content": { "kind": "adjustment" }, "mask": { "parts": [
                { "shape": { "kind": "bitmap", "asset": asset(1, "image/png") } }
            ] } },
            { "id": "L2", "content": { "kind": "pixel", "asset": asset(2, "image/png") } },
            { "id": "L3", "content": { "kind": "retouch", "operations": [{
                "id": "op4", "type": "warp.brush",
                "params": { "strokes": asset(3, "application/json") },
                "target": { "snapshot": { "asset": asset(4, "application/json") } }
            }] } },
            { "id": "L5", "content": { "kind": "pixel", "asset": asset(1, "image/png") } }
        ]
    });
    let mut e = Engine::open_json(Arc::new(Registry::builtin()), &doc.to_string()).unwrap();
    assert_eq!(e.access(), &Access::Editable, "资产在不在不影响读入：{:?}", e.report());
    let hashes = |found: Vec<&AssetRef>| found.into_iter().map(|a| a.hash.clone()).collect::<Vec<_>>();

    // 都不存在：每份只列一次，按出现顺序。
    assert_eq!(hashes(missing_assets(e.document(), |_| false)), [hash(1), hash(2), hash(3), hash(4)]);
    // 都存在：没有。
    assert!(missing_assets(e.document(), |_| true).is_empty());
    // 只有一部分存在。
    let have = [hash(1), hash(4)];
    assert_eq!(hashes(missing_assets(e.document(), |a| have.contains(&a.hash))), [hash(2), hash(3)]);

    // 照常编辑和写出，引用原样还在；删掉引用它的图层后不再列出。
    ok(&mut e, r#"{"cmd":"setLayer","layerId":"L2","opacity":0.5}"#);
    let saved: Value = serde_json::from_str(&e.save_json().unwrap()).unwrap();
    assert_eq!(saved["layers"][2]["content"]["asset"]["hash"], hash(2));
    ok(&mut e, r#"{"cmd":"removeLayer","layerId":"L2"}"#);
    assert_eq!(hashes(missing_assets(e.document(), |_| false)), [hash(1), hash(3), hash(4)]);
}
