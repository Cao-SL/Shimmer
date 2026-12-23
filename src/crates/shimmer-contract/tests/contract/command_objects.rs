//! 命令里多出来的字段只有两种结局：命令自己的对象里，整条命令被拒绝（《通用操作接口》第 1 节）；
//! 命令带着的文档对象（蒙版、来源、目标等）里，原样保留（《编辑文档》第 8 节）。不许悄悄丢掉。

use crate::common::{engine, fails, ok};
use crate::samples::{Maker, PROBE};
use serde_json::{Value, json};
use shimmer_contract::{Command, EditDocument, ErrorCode};
use std::collections::{BTreeMap, BTreeSet};

/// 拿掉全部探针，记下每个对象的位置（JSON 指针）和类型名。
fn take_probes(v: &mut Value, path: &str, found: &mut Vec<(String, String)>) {
    match v {
        Value::Object(map) => {
            if let Some(probe) = map.remove(PROBE) {
                found.push((path.to_owned(), probe["type"].as_str().unwrap().to_owned()));
            }
            for (k, child) in map.iter_mut() {
                take_probes(child, &format!("{path}/{k}"), found);
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter_mut().enumerate() {
                take_probes(child, &format!("{path}/{i}"), found);
            }
        }
        _ => {}
    }
}

#[test]
fn 命令里每个对象多出来的字段要么被拒绝要么保留() {
    let maker = Maker::new::<Command>("Command");
    let (mut rejected, mut kept) = (BTreeSet::new(), BTreeSet::new());
    let mut lost = BTreeMap::new();
    let mut tried = 0;
    let mut names = BTreeSet::new();
    for mut sample in maker.samples("Command") {
        let mut positions = Vec::new();
        take_probes(&mut sample, "", &mut positions);
        // 没放探针时命令是对的，才说明拒绝是探针引起的。
        let cmd = Command::from_json_value(sample.clone()).unwrap_or_else(|e| panic!("样例命令不对：{e}\n{sample}"));
        names.insert(cmd.name());
        for (at, ty) in positions {
            let mut v = sample.clone();
            v.pointer_mut(&at).unwrap()[PROBE] = json!({ "a": [1, null] });
            match Command::from_json_value(v.clone()) {
                Err(e) => {
                    assert_eq!(e.code, ErrorCode::InvalidCommand, "{} {at}（{ty}）：{e}", cmd.name());
                    rejected.insert(ty);
                }
                Ok(parsed) => {
                    let back = serde_json::to_value(&parsed).unwrap();
                    if back.pointer(&at).and_then(|o| o.get(PROBE)) == v.pointer(&at).unwrap().get(PROBE) {
                        kept.insert(ty);
                    } else {
                        lost.entry(ty).or_insert_with(BTreeSet::new).insert(format!("{} {at}", cmd.name()));
                    }
                }
            }
            tried += 1;
        }
    }
    println!("{} 种命令，{tried} 处\n拒绝：{rejected:?}\n保留：{kept:?}", names.len());
    assert!(lost.is_empty(), "这些对象里多出来的字段既没被拒绝也没保留：{lost:#?}");

    // 每种命令、命令里能出现的每种对象都试过。
    let options = maker.defs["Command"]["oneOf"].as_array().unwrap().len();
    assert_eq!(names.len(), options);
    let all: BTreeSet<String> = rejected.union(&kept).cloned().collect();
    assert_eq!(all, maker.object_types());
    // 保留的正好是文档里也有的对象，拒绝的正好是只在命令里有的：两边不共用类型，规则才不会打架。
    let in_document = Maker::new::<EditDocument>("EditDocument").object_types();
    assert!(kept.is_subset(&in_document), "不是文档对象却保留：{:?}", kept.difference(&in_document));
    assert!(rejected.is_disjoint(&in_document), "文档对象却拒绝：{:?}", rejected.intersection(&in_document));
}

#[test]
fn 区域里多写或拼错字段时命令被拒绝() {
    let mut e = engine();
    let good = r#""region":{"x":0,"y":0,"width":1,"height":1}"#;
    for (cmd, rest) in
        [("renderPreview", r#""width":8,"height":8"#), ("measure", r#""metrics":[{"metric":"meanColor"}]"#)]
    {
        let text = |region: &str| format!(r#"{{"cmd":"{cmd}",{region},{rest}}}"#);
        // 写对时走到"内核没接入"，说明命令本身被接受了。
        assert_eq!(e.handle(&text(good)).error.map(|e| e.code), Some(ErrorCode::NotImplemented), "{cmd}");
        for bad in [
            r#""region":{"x":0,"y":0,"width":1,"height":1,"angle":10}"#,
            r#""region":{"x":0,"y":0,"width":1,"height":1,"Width":2}"#,
            r#""region":{"x":0,"y":0,"width":1,"height":1,"extra":{}}"#,
            r#""region":{"x":0,"y":0,"width":1,"heigth":1}"#,
        ] {
            assert_eq!(e.handle(&text(bad)).error.map(|e| e.code), Some(ErrorCode::InvalidCommand), "{cmd} {bad}");
        }
    }
    assert_eq!(e.revision(), 0);
}

#[test]
fn 命令带的文档对象里不认识的字段执行后进入文档() {
    let png = format!(r#"{{"hash":"sha256:{}","mediaType":"image/png","p":"P1"}}"#, "ab".repeat(32));
    let stroke = format!(r#"{{"hash":"sha256:{}","mediaType":"application/json","p":"P2"}}"#, "cd".repeat(32));
    let commands = [
        r#"{"cmd":"setDevelop","develop":{"decode":{"p":"P3"},"color":{"whiteBalance":{"p":"P4"},"p":"P5"},"lens":{"p":"P6"},"p":"P7"}}"#.to_owned(),
        r#"{"cmd":"setGeometry","geometry":{"crop":{"center":[0.5,0.5],"width":1,"height":1,"p":"P8"},"p":"P9"}}"#.to_owned(),
        format!(
            r#"{{"cmd":"addLayer","layer":{{"kind":"pixel","id":"px","source":{{"by":"ai","p":"P10"}},"pixel":{{"asset":{png},"p":"P11"}},
                "mask":{{"p":"P12","parts":[{{"p":"P13","shape":{{"kind":"brush","p":"P14","strokes":[{{"points":[[0,0]],"radius":0.1,"p":"P15"}}]}}}}]}}}}}}"#
        ),
        r#"{"cmd":"setMask","layerId":"px","mask":{"p":"P16","parts":[{"p":"P17","shape":{"kind":"linearGradient","start":[0,0],"end":[0,1],"p":"P18"}}]}}"#.to_owned(),
        format!(r#"{{"cmd":"setLayer","layerId":"px","pixel":{{"asset":{png},"p":"P19"}}}}"#),
        r#"{"cmd":"addLayer","layer":{"kind":"retouch","id":"r"}}"#.to_owned(),
        format!(
            r#"{{"cmd":"setOperation","layerId":"r","type":"warp.brush","params":{{"strokes":{stroke}}},"source":{{"by":"ai","p":"P20"}},
                "target":{{"p":"P21","semantic":{{"entity":"F1","p":"P22"}},"snapshot":{{"p":"P23",
                "points":[{{"center":[0,0],"radius":0.1,"p":"P24"}}],"contours":[{{"points":[[0,0]],"p":"P25"}}]}}}}}}"#
        ),
    ];
    let mut e = engine();
    for c in &commands {
        // 每条执行后，这条带的探针都在写出的文档里。
        ok(&mut e, c);
        let saved = e.save_json().unwrap();
        for (at, _) in c.match_indices(r#""p":"#) {
            let probe: String = c[at + 4..].chars().take_while(|ch| !matches!(ch, ',' | '}')).collect();
            assert!(saved.contains(&format!(r#""p": {probe}"#)), "{probe} 丢了：{c}");
        }
    }
    // 对照：命令自己的对象里同样的字段被拒绝，文档不变。
    let v: Value =
        serde_json::from_str(&e.handle_json(r#"{"cmd":"addLayer","layer":{"kind":"retouch","p":1}}"#)).unwrap();
    assert_eq!(v["error"]["code"], "invalidCommand");
    fails(&mut e, r#"{"cmd":"removeLayer","layerId":"none"}"#, ErrorCode::UnknownLayer);
}
