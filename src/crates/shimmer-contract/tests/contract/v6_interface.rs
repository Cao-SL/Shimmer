//! V6：固定命令序列得到预期文档；在新文档上重放结果逐字节相同；无效命令返回结构化错误且文档不变。

use crate::common::{cmd, doc_json, engine, example, fails, ok, run};
use serde_json::Value;
use shimmer_contract::command::{Histogram, Measurements, PreviewImage};
use shimmer_contract::document::Rect;
use shimmer_contract::{
    Command, CommandError, EditDocument, ErrorCode, Metric, Outcome, Reply, Stage, Viewer, WarningCode,
};

fn session() -> Vec<Command> {
    serde_json::from_str(&example("operation-interface/basic-session.commands.json")).unwrap()
}

fn replay(commands: &[Command]) -> (Vec<Reply>, String) {
    let mut e = engine();
    let replies = commands.iter().map(|c| Reply::from_result(e.execute(c))).collect();
    (replies, e.save_json().unwrap())
}

#[test]
fn 固定命令序列得到预期文档() {
    let (replies, doc) = replay(&session());
    assert_eq!(doc, example("operation-interface/basic-session.document.json"));
    assert_eq!(
        shimmer_contract::json::to_canonical_json(&replies),
        example("operation-interface/basic-session.replies.json")
    );

    // 逐项核对结果文档，不只依赖生成的文件。
    let d = shimmer_contract::load_edit_document(&doc).unwrap().value;
    let ids: Vec<&str> = d.layers.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["base", "L3", "sky", "fix"]);
    let base_types: Vec<&str> = d.layers[0].operations().iter().map(|o| o.op_type.as_str()).collect();
    assert_eq!(base_types, ["adjust.whiteBalance", "adjust.tone", "adjust.color"], "按登记表顺序排列");
    let tone = &d.layers[0].operations()[1];
    assert_eq!(tone.params["exposure"].as_f64(), Some(7.0));
    assert_eq!(tone.params["contrast"].as_f64(), Some(10.0));
    assert_eq!(tone.params["highlights"].as_f64(), Some(0.0), "未给的参数取默认值");
    let sky = d.layer("sky").unwrap();
    assert_eq!(sky.opacity, 0.75);
    assert_eq!(sky.blend_mode.as_str(), "multiply");
    assert!(sky.mask.is_some());
    let l3 = d.layer("L3").unwrap();
    assert!(!l3.enabled);
    assert!(l3.operations().is_empty(), "removeOperation 删掉了色彩");
    // 失败的两条命令没有留下痕迹。
    assert_eq!(replies.iter().filter(|r| !r.ok).count(), 2);
}

#[test]
fn 重放结果逐字节相同() {
    let commands = session();
    let (r1, d1) = replay(&commands);
    let (r2, d2) = replay(&commands);
    assert_eq!(d1, d2);
    assert_eq!(r1, r2);
    // 命令经过 JSON 往返后再重放也相同。
    let text = serde_json::to_string(&commands).unwrap();
    let again: Vec<Command> = serde_json::from_str(&text).unwrap();
    assert_eq!(again, commands);
    assert_eq!(replay(&again).1, d1);
}

#[test]
fn 全部撤销回到新文档全部重做回到结果() {
    let mut e = engine();
    let fresh = doc_json(&e);
    let mut states = vec![fresh.clone()];
    for c in session() {
        if matches!(c, Command::Undo | Command::Redo | Command::GetHistory) {
            continue;
        }
        if let Ok(Outcome::Edited(r)) = e.execute(&c)
            && r.changed
        {
            states.push(doc_json(&e));
        }
    }
    let end = doc_json(&e);
    for want in states.iter().rev().skip(1) {
        ok(&mut e, r#"{"cmd":"undo"}"#);
        assert_eq!(&doc_json(&e), want);
    }
    assert_eq!(doc_json(&e), fresh);
    fails(&mut e, r#"{"cmd":"undo"}"#, ErrorCode::NothingToUndo);
    for want in states.iter().skip(1) {
        ok(&mut e, r#"{"cmd":"redo"}"#);
        assert_eq!(&doc_json(&e), want);
    }
    assert_eq!(doc_json(&e), end);
    fails(&mut e, r#"{"cmd":"redo"}"#, ErrorCode::NothingToRedo);
    // 撤销后做新的修改，重做记录被丢弃。
    ok(&mut e, r#"{"cmd":"undo"}"#);
    ok(&mut e, r#"{"cmd":"setLayer","layerId":"base","name":"新名字"}"#);
    fails(&mut e, r#"{"cmd":"redo"}"#, ErrorCode::NothingToRedo);
}

#[test]
fn 无效命令返回结构化错误且文档不变() {
    let mut e = engine();
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"a"}}"#);
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"retouch","id":"r"}}"#);
    let cases: &[(&str, ErrorCode, Option<&str>)] = &[
        (r#"{"cmd":"setOperation","layerId":"nope","type":"adjust.tone"}"#, ErrorCode::UnknownLayer, Some("layerId")),
        (
            r#"{"cmd":"setOperation","layerId":"base","type":"adjust.nope"}"#,
            ErrorCode::UnknownOperationType,
            Some("type"),
        ),
        (
            r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":11}}"#,
            ErrorCode::ParamOutOfRange,
            Some("params.exposure"),
        ),
        (
            r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":"1"}}"#,
            ErrorCode::ParamTypeMismatch,
            Some("params.exposure"),
        ),
        (
            r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposur":1}}"#,
            ErrorCode::UnknownParam,
            Some("params.exposur"),
        ),
        (
            r#"{"cmd":"setOperation","layerId":"base","type":"adjust.curve","params":{"rgb":[[0,0],[0.5,0.2],[0.4,0.6],[1,1]]}}"#,
            ErrorCode::InvalidValue,
            Some("params.rgb"),
        ),
        (
            r#"{"cmd":"setOperation","layerId":"base","type":"retouch.heal"}"#,
            ErrorCode::OperationNotAllowed,
            Some("type"),
        ),
        (r#"{"cmd":"setOperation","layerId":"r","type":"adjust.tone"}"#, ErrorCode::OperationNotAllowed, Some("type")),
        (
            r#"{"cmd":"setOperation","layerId":"r","type":"warp.face","params":{"chin":10}}"#,
            ErrorCode::InvalidValue,
            Some("target"),
        ),
        (
            r#"{"cmd":"setOperation","layerId":"base","opId":"op99","type":"adjust.tone"}"#,
            ErrorCode::OperationNotFound,
            Some("opId"),
        ),
        (r#"{"cmd":"removeOperation","layerId":"base","type":"adjust.tone"}"#, ErrorCode::OperationNotFound, None),
        (r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"a"}}"#, ErrorCode::DuplicateId, Some("layer.id")),
        (r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"has space"}}"#, ErrorCode::InvalidId, None),
        (r#"{"cmd":"addLayer","layer":{"kind":"adjustment"},"index":0}"#, ErrorCode::InvalidIndex, None),
        (r#"{"cmd":"addLayer","layer":{"kind":"adjustment"},"index":9}"#, ErrorCode::InvalidIndex, None),
        (r#"{"cmd":"moveLayer","layerId":"a","index":3}"#, ErrorCode::InvalidIndex, None),
        (r#"{"cmd":"setLayer","layerId":"a","opacity":-0.1}"#, ErrorCode::ParamOutOfRange, None),
        (
            r#"{"cmd":"setMask","layerId":"a","mask":{"parts":[{"feather":0.9,"shape":{"kind":"linearGradient","start":[0,0],"end":[1,1]}}]}}"#,
            ErrorCode::InvalidValue,
            None,
        ),
        (
            r#"{"cmd":"setMask","layerId":"a","mask":{"parts":[{"shape":{"kind":"subjectSelect"}}]}}"#,
            ErrorCode::InvalidValue,
            None,
        ),
        (
            r#"{"cmd":"setDevelop","develop":{"color":{"whiteBalance":{"mode":"custom","temperature":100,"tint":0}}}}"#,
            ErrorCode::ParamOutOfRange,
            Some("develop.color.whiteBalance.temperature"),
        ),
        (
            r#"{"cmd":"setGeometry","geometry":{"quarterTurns":4}}"#,
            ErrorCode::ParamOutOfRange,
            Some("geometry.quarterTurns"),
        ),
        (
            r#"{"cmd":"batch","commands":[{"cmd":"setLayer","layerId":"a","name":"x"},{"cmd":"removeLayer","layerId":"zz"}]}"#,
            ErrorCode::UnknownLayer,
            Some("commands[1].layerId"),
        ),
        (
            r#"{"cmd":"addLayer","layer":{"kind":"adjustment","mask":{"parts":[{"shape":{"kind":"subjectSelect"}}]}}}"#,
            ErrorCode::InvalidValue,
            Some("layer.mask.parts[0].shape.kind"),
        ),
        (r#"{"cmd":"batch","commands":[]}"#, ErrorCode::InvalidCommand, Some("commands")),
        (
            r#"{"cmd":"batch","commands":[{"cmd":"batch","commands":[{"cmd":"setLayer","layerId":"a","name":"x"}]}]}"#,
            ErrorCode::NotEditCommand,
            Some("commands[0]"),
        ),
        (r#"{"cmd":"batch","commands":[{"cmd":"undo"}]}"#, ErrorCode::NotEditCommand, None),
        (r#"{"cmd":"batch","commands":[{"cmd":"getDocument"}]}"#, ErrorCode::NotEditCommand, None),
    ];
    for (json, code, field) in cases {
        let err = fails(&mut e, json, *code);
        if let Some(f) = field {
            assert_eq!(err.field.as_deref(), Some(*f), "{json}");
        }
        assert!(!err.message.is_empty());
        // JSON 回复里有同样的错误码。
        let before = doc_json(&e);
        let reply: Value = serde_json::from_str(&e.handle_json(json)).unwrap();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["apiVersion"], "1.0");
        assert_eq!(reply["error"]["code"], serde_json::to_value(code).unwrap());
        assert_eq!(doc_json(&e), before);
    }
    // 失败的命令不进历史。
    let Outcome::History { history } = ok(&mut e, r#"{"cmd":"getHistory"}"#) else { panic!() };
    assert_eq!(history.entries.len(), 2);
}

#[test]
fn 设成相同的值不算修改() {
    let mut e = engine();
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1}}"#);
    let rev = e.revision();
    let Outcome::Edited(r) =
        ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1}}"#)
    else {
        panic!()
    };
    assert!(!r.changed);
    assert_eq!(r.revision, rev);
    let Outcome::History { history } = ok(&mut e, r#"{"cmd":"getHistory"}"#) else { panic!() };
    assert_eq!(history.entries.len(), 1);
}

#[test]
fn 编号由计数器决定() {
    let mut e = engine();
    let Outcome::Edited(r) = ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment"}}"#) else { panic!() };
    assert_eq!(r.created_ids, ["L1"]);
    let Outcome::Edited(r) = ok(&mut e, r#"{"cmd":"setOperation","layerId":"L1","type":"adjust.tone"}"#) else {
        panic!()
    };
    assert_eq!(r.created_ids, ["op2"]);
    // 修改已有的一步不占编号。
    let Outcome::Edited(r) =
        ok(&mut e, r#"{"cmd":"setOperation","layerId":"L1","type":"adjust.tone","params":{"contrast":5}}"#)
    else {
        panic!()
    };
    assert!(r.created_ids.is_empty());
    assert_eq!(e.document().next_id, 3);
    // 撤销后重新执行，得到同样的编号。
    ok(&mut e, r#"{"cmd":"undo"}"#);
    ok(&mut e, r#"{"cmd":"undo"}"#);
    let Outcome::Edited(r) = ok(&mut e, r#"{"cmd":"setOperation","layerId":"L1","type":"adjust.color"}"#) else {
        panic!()
    };
    assert_eq!(r.created_ids, ["op2"]);
}

#[test]
fn 来源和用户改动标记() {
    let mut e = engine();
    ok(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":1},"source":{"by":"ai","ref":"i1"}}"#,
    );
    let op = &e.document().layers[0].operations()[0];
    assert_eq!(op.source.by.as_str(), "ai");
    assert!(!op.user_modified);
    // 用户改了 AI 做的一步：标记用户改过。
    ok(&mut e, r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":0.5}}"#);
    assert!(e.document().layers[0].operations()[0].user_modified);
    // AI 再改这一步：照做，但给出提示。
    let Outcome::Edited(r) = ok(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":2},"source":{"by":"ai"}}"#,
    ) else {
        panic!()
    };
    assert_eq!(r.warnings.len(), 1);
    assert_eq!(r.warnings[0].code, WarningCode::OverridesUserChange);
}

#[test]
fn 历史一万步且未改动的图层共享内存() {
    let mut e = engine();
    for i in 0..5 {
        ok(&mut e, &format!(r#"{{"cmd":"addLayer","layer":{{"kind":"adjustment","id":"l{i}"}}}}"#));
        ok(&mut e, &format!(r#"{{"cmd":"setOperation","layerId":"l{i}","type":"adjust.curve"}}"#));
    }
    let n = 10_050;
    for i in 0..n {
        let v = -5.0 + (i % 1000) as f64 / 100.0 + 0.001;
        ok(
            &mut e,
            &format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}"#),
        );
    }
    let s = e.history_stats();
    assert_eq!(s.steps, shimmer_contract::engine::HISTORY_LIMIT, "{s:?}");
    // 每步只新存改动的那一层；其余 5 层在各步之间共享。
    assert!(s.stored_layers <= s.steps + 1 + 6, "{s:?}");
    assert!(s.layer_pointers >= s.steps * 6, "{s:?}");
    // 能一直撤销到上限。
    let mut undone = 0;
    while e.execute(&cmd(r#"{"cmd":"undo"}"#)).is_ok() {
        undone += 1;
    }
    assert_eq!(undone, shimmer_contract::engine::HISTORY_LIMIT);
}

struct FakeViewer;

impl Viewer for FakeViewer {
    fn render_preview(
        &mut self,
        _doc: &EditDocument,
        _region: &Rect,
        size: (u32, u32),
        _stage: &Stage,
    ) -> Result<PreviewImage, CommandError> {
        Ok(PreviewImage {
            width: size.0,
            height: size.1,
            pixel_format: shimmer_contract::command::PixelFormat::Rgba8Srgb,
            data: vec![0; (size.0 * size.1 * 4) as usize],
        })
    }

    fn measure(
        &mut self,
        doc: &EditDocument,
        _region: &Rect,
        metrics: &[Metric],
        stage: &Stage,
    ) -> Result<Measurements, CommandError> {
        let bins = match metrics[0] {
            Metric::Histogram { bins } => bins as usize,
            _ => 1,
        };
        // 用计数表示内核收到的是哪一步：全部 = 图层数，原图 = 0，到某层为止 = 处理的层数。
        let n = match stage {
            Stage::Full => doc.layers.len(),
            Stage::Original => 0,
            Stage::UpToLayer { layer_id } => doc.layer_index(layer_id).unwrap() + 1,
        };
        let h = vec![n as u64; bins];
        Ok(Measurements {
            histogram: Some(Histogram {
                bins: bins as u32,
                red: h.clone(),
                green: h.clone(),
                blue: h.clone(),
                luminance: h,
            }),
            ..Default::default()
        })
    }
}

#[test]
fn 看类命令() {
    let mut e = engine();
    let look = r#"{"cmd":"renderPreview","region":{"x":0,"y":0,"width":1,"height":1},"width":4,"height":2}"#;
    fails(&mut e, look, ErrorCode::NotImplemented);
    e.set_viewer(Box::new(FakeViewer));
    let Outcome::Preview { image } = ok(&mut e, look) else { panic!() };
    assert_eq!((image.width, image.height, image.data.len()), (4, 2, 32));
    let reply: Value = serde_json::from_str(&e.handle_json(look)).unwrap();
    assert_eq!(reply["result"]["image"]["data"], "A".repeat(43) + "=", "数据用 base64");
    fails(
        &mut e,
        r#"{"cmd":"renderPreview","region":{"x":0,"y":0,"width":0,"height":1},"width":4,"height":2}"#,
        ErrorCode::InvalidValue,
    );
    fails(
        &mut e,
        r#"{"cmd":"renderPreview","region":{"x":0,"y":0,"width":1,"height":1},"width":0,"height":2}"#,
        ErrorCode::InvalidValue,
    );
    fails(
        &mut e,
        r#"{"cmd":"renderPreview","region":{"x":0,"y":0,"width":1,"height":1},"width":99999,"height":2}"#,
        ErrorCode::InvalidValue,
    );
    fails(
        &mut e,
        r#"{"cmd":"renderPreview","region":{"x":0,"y":0,"width":1,"height":1},"width":4,"height":2,"stage":{"kind":"upToLayer","layerId":"x"}}"#,
        ErrorCode::UnknownLayer,
    );
    let Outcome::Measurements { measurements } =
        ok(&mut e, r#"{"cmd":"measure","metrics":[{"metric":"histogram","bins":8}]}"#)
    else {
        panic!()
    };
    assert_eq!(measurements.histogram.unwrap().red, vec![1; 8]);
    // 原图、到某层为止：内核收到对应的阶段。
    ok(&mut e, r#"{"cmd":"addLayer","layer":{"kind":"adjustment","id":"top"}}"#);
    let red = |e: &mut shimmer_contract::Engine, stage: &str| {
        let json = format!(r#"{{"cmd":"measure","metrics":[{{"metric":"histogram","bins":2}}]{stage}}}"#);
        let Outcome::Measurements { measurements } = ok(e, &json) else { panic!() };
        measurements.histogram.unwrap().red
    };
    assert_eq!(red(&mut e, ""), vec![2; 2]);
    assert_eq!(red(&mut e, r#","stage":{"kind":"full"}"#), vec![2; 2]);
    assert_eq!(red(&mut e, r#","stage":{"kind":"original"}"#), vec![0; 2]);
    assert_eq!(red(&mut e, r#","stage":{"kind":"upToLayer","layerId":"base"}"#), vec![1; 2]);
    let err = fails(
        &mut e,
        r#"{"cmd":"measure","metrics":[{"metric":"meanColor"}],"stage":{"kind":"upToLayer","layerId":"nope"}}"#,
        ErrorCode::UnknownLayer,
    );
    assert_eq!(err.field.as_deref(), Some("stage.layerId"));
    // 形状不对的 stage 走 JSON 入口，返回 invalidCommand。
    let bad_stage = |e: &mut shimmer_contract::Engine, stage: &str| {
        let json = format!(r#"{{"cmd":"measure","metrics":[{{"metric":"meanColor"}}]{stage}}}"#);
        let err = e.handle(&json).error.unwrap_or_else(|| panic!("应失败：{json}"));
        assert_eq!(err.code, ErrorCode::InvalidCommand, "{json}");
        err.field
    };
    assert_eq!(
        bad_stage(&mut e, r#","stage":{"kind":"original","layerId":"base"}"#).as_deref(),
        Some("stage.layerId"),
        "没有字段的阶段带多余字段时拒绝"
    );
    for stage in [r#","stage":{"kind":"before"}"#, r#","stage":"original""#, r#","stage":{"kind":"upToLayer"}"#] {
        bad_stage(&mut e, stage);
    }
    // 旧的 upToLayer 字段已经换成 stage。
    bad_stage(&mut e, r#","upToLayer":"base""#);
    fails(&mut e, r#"{"cmd":"measure","metrics":[]}"#, ErrorCode::InvalidCommand);
    fails(&mut e, r#"{"cmd":"measure","metrics":[{"metric":"histogram","bins":0}]}"#, ErrorCode::InvalidValue);
    // 看类命令不改文档、不进历史（只有上面的 addLayer 一步）。
    assert_eq!(e.revision(), 1);
    ok(&mut e, r#"{"cmd":"undo"}"#);
    assert!(run(&mut e, r#"{"cmd":"undo"}"#).is_err());
}

#[test]
fn 列出操作与登记表导出相同() {
    let mut e = engine();
    let Outcome::Operations { registry } = ok(&mut e, r#"{"cmd":"listOperations"}"#) else { panic!() };
    assert_eq!(registry, shimmer_contract::Registry::builtin().export());
}
