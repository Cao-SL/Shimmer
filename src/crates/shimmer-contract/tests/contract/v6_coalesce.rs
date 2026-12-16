//! V6 补充：修改命令的合并键 `coalesce`（拖动滑块时历史里只算一步），以及修改回复里带齐的状态。

use crate::common::{engine, example, fails, ok, run};
use shimmer_contract::version::ReadOnlyReason;
use shimmer_contract::{Access, Engine, ErrorCode, Outcome};

fn exposure(e: &Engine) -> Option<f64> {
    e.document().layers[0]
        .operations()
        .iter()
        .find(|o| o.op_type == "adjust.tone")
        .map(|o| o.params["exposure"].as_f64().unwrap())
}

fn set(e: &mut Engine, v: f64, key: Option<&str>) -> shimmer_contract::EditResult {
    let key = key.map(|k| format!(r#","coalesce":"{k}""#)).unwrap_or_default();
    let json =
        format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}{key}}}"#);
    match ok(e, &json) {
        Outcome::Edited(r) => r,
        other => panic!("{other:?}"),
    }
}

fn steps(e: &mut Engine) -> usize {
    match ok(e, r#"{"cmd":"getHistory"}"#) {
        Outcome::History { history } => history.entries.len(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn 同键连续修改只算一步_撤销一次回到拖动前() {
    let mut e = engine();
    set(&mut e, 0.5, None);
    let r1 = set(&mut e, 1.0, Some("drag-1"));
    assert!(!r1.coalesced, "第一下新开一步");
    let r2 = set(&mut e, 1.5, Some("drag-1"));
    let r3 = set(&mut e, 2.0, Some("drag-1"));
    assert!(r2.coalesced && r3.coalesced);
    assert_eq!((r1.revision + 1, r1.revision + 2), (r2.revision, r3.revision), "修订号照常加一");
    assert_eq!(steps(&mut e), 2, "拖动前一步 + 拖动一步");
    assert_eq!(exposure(&e), Some(2.0));

    ok(&mut e, r#"{"cmd":"undo"}"#);
    assert_eq!(exposure(&e), Some(0.5), "撤销一次回到拖动前");
    ok(&mut e, r#"{"cmd":"redo"}"#);
    assert_eq!(exposure(&e), Some(2.0), "重做回到拖动的最终值");
}

#[test]
fn 中间有别的修改后同键不再合并() {
    let mut e = engine();
    set(&mut e, 1.0, Some("k"));
    ok(&mut e, r#"{"cmd":"setLayer","layerId":"base","name":"调整"}"#);
    assert!(!set(&mut e, 1.5, Some("k")).coalesced);
    assert_eq!(steps(&mut e), 3);

    // 没有改变文档的别的修改也算"中间有别的命令"。
    let mut e = engine();
    set(&mut e, 1.0, Some("k"));
    ok(&mut e, r#"{"cmd":"setLayer","layerId":"base","enabled":true}"#);
    assert!(!set(&mut e, 1.5, Some("k")).coalesced);
    assert_eq!(steps(&mut e), 2);

    // 键不同、没有键都新开一步。
    let mut e = engine();
    set(&mut e, 1.0, Some("a"));
    assert!(!set(&mut e, 1.5, Some("b")).coalesced);
    assert!(!set(&mut e, 2.0, None).coalesced);
    assert_eq!(steps(&mut e), 3);
}

#[test]
fn 读取和失败的命令不打断合并() {
    let mut e = engine();
    set(&mut e, 1.0, Some("k"));
    ok(&mut e, r#"{"cmd":"getDocument"}"#);
    ok(&mut e, r#"{"cmd":"getHistory"}"#);
    ok(&mut e, r#"{"cmd":"listOperations"}"#);
    let _ = run(&mut e, r#"{"cmd":"measure","metrics":[{"metric":"meanColor"}]}"#);
    fails(
        &mut e,
        r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":99}}"#,
        ErrorCode::ParamOutOfRange,
    );
    assert!(set(&mut e, 1.5, Some("k")).coalesced);
    assert_eq!(steps(&mut e), 1);
}

#[test]
fn 撤销或重做之后同键不合并() {
    let mut e = engine();
    set(&mut e, 1.0, None);
    set(&mut e, 1.5, Some("k"));
    ok(&mut e, r#"{"cmd":"undo"}"#);
    let r = set(&mut e, 2.0, Some("k"));
    assert!(!r.coalesced, "撤销后新开一步");
    assert!(!r.can_redo, "新开一步丢掉了可重做的步骤");
    assert_eq!(steps(&mut e), 2);

    let mut e = engine();
    set(&mut e, 1.0, Some("k"));
    ok(&mut e, r#"{"cmd":"undo"}"#);
    ok(&mut e, r#"{"cmd":"redo"}"#);
    assert!(!set(&mut e, 1.5, Some("k")).coalesced, "重做后新开一步");
    assert_eq!(steps(&mut e), 2);
}

#[test]
fn 合并回起点时这一步从历史里拿掉() {
    let mut e = engine();
    set(&mut e, 0.5, None);
    set(&mut e, 1.0, Some("k"));
    let r = set(&mut e, 0.5, Some("k"));
    assert!(r.changed && r.coalesced);
    assert_eq!(steps(&mut e), 1, "拖回原值，拖动这一步没有了");
    assert!(r.can_undo, "拖动前的那一步还在");
    // 同一次拖动继续拖：重新开一步，仍然只有一步。
    assert!(!set(&mut e, 0.8, Some("k")).coalesced);
    assert!(set(&mut e, 0.9, Some("k")).coalesced);
    assert_eq!(steps(&mut e), 2);
    ok(&mut e, r#"{"cmd":"undo"}"#);
    assert_eq!(exposure(&e), Some(0.5));
}

#[test]
fn batch_可以带键_里面的命令不能带() {
    let mut e = engine();
    let batch = |v: f64| {
        format!(
            r#"{{"cmd":"batch","coalesce":"b","commands":[{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}]}}"#
        )
    };
    ok(&mut e, &batch(1.0));
    ok(&mut e, &batch(2.0));
    assert_eq!(steps(&mut e), 1);
    let err = fails(
        &mut e,
        r#"{"cmd":"batch","commands":[{"cmd":"setLayer","layerId":"base","name":"x","coalesce":"k"}]}"#,
        ErrorCode::InvalidCommand,
    );
    assert_eq!(err.field.as_deref(), Some("commands[0].coalesce"));
    for bad in [String::new(), "x".repeat(129)] {
        let json = format!(r#"{{"cmd":"setLayer","layerId":"base","name":"x","coalesce":"{bad}"}}"#);
        assert_eq!(fails(&mut e, &json, ErrorCode::InvalidValue).field.as_deref(), Some("coalesce"));
    }
}

#[test]
fn 修改撤销重做的回复带齐状态() {
    let mut e = engine();
    let r = set(&mut e, 1.0, None);
    assert_eq!(r.access, Access::Editable);
    assert!(r.can_undo && !r.can_redo && r.unknown.is_empty());
    let json = serde_json::to_value(shimmer_contract::Reply::from_result(Ok(Outcome::Edited(r)))).unwrap();
    for field in ["revision", "changed", "canUndo", "canRedo", "access"] {
        assert!(json["result"].get(field).is_some(), "回复里缺 {field}：{json}");
    }
    match ok(&mut e, r#"{"cmd":"undo"}"#) {
        Outcome::Edited(u) => assert!(!u.can_undo && u.can_redo && u.access == Access::Editable),
        other => panic!("{other:?}"),
    }
}

#[test]
fn 项目被占用时只读_解除后可以修改() {
    let mut e = engine();
    e.set_read_only(ReadOnlyReason::ProjectLocked, "项目在另一个窗口中打开");
    let err = fails(&mut e, r#"{"cmd":"setLayer","layerId":"base","name":"x"}"#, ErrorCode::ReadOnly);
    assert_eq!(err.args["reason"], "projectLocked");
    fails(&mut e, r#"{"cmd":"undo"}"#, ErrorCode::ReadOnly);
    match ok(&mut e, r#"{"cmd":"getDocument"}"#) {
        Outcome::Document { access, .. } => {
            assert!(matches!(access, Access::ReadOnly { reason: ReadOnlyReason::ProjectLocked, .. }))
        }
        other => panic!("{other:?}"),
    }
    assert!(e.release_project_lock());
    set(&mut e, 1.0, None);

    // 版本更新导致的只读不能被解除。
    let newer = example("edit-document/newer-version.json");
    let mut e = Engine::open_json(std::sync::Arc::new(shimmer_contract::Registry::builtin()), &newer).unwrap();
    assert!(e.access().is_read_only());
    assert!(!e.release_project_lock());
    e.set_read_only(ReadOnlyReason::ProjectLocked, "x");
    assert!(matches!(e.access(), Access::ReadOnly { reason: ReadOnlyReason::NewerVersion, .. }), "保持原来的原因");
}
