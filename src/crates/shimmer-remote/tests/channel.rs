//! 正常使用：配对、重连、每条命令、两个客户端、中途断开、关闭和重新打开、端口。
mod support;

use serde_json::{Value, json};
use shimmer_remote::{
    audit::{Event, Outcome},
    client::{ClientError, Session},
    proto::*,
};
use std::{
    net::TcpListener,
    sync::{Arc, atomic::Ordering},
};
use support::*;

#[test]
fn 配对_重连_逐条调用全部命令() {
    let rig = Rig::new(Level::Test, |_| {});
    let p = rig.pair();
    assert_eq!(p.level, Level::Test);
    for _ in 0..2 {
        let mut s = rig.connect(&p);
        let st: StatusInfo = s.call("status", Value::Null).unwrap();
        assert_eq!((st.protocol, st.level, st.sessions, st.paired_clients), (VERSION, Level::Test, 1, 1));
        assert!(st.session_seconds_left > 8 * 3600 - 60);
        s.call::<LogsInfo>("logs", json!({"lines": 5})).unwrap();
        s.call::<RendererInfo>("rendererInfo", Value::Null).unwrap();
        let run: RunInfo = s.call("testStart", json!({"suite": "golden"})).unwrap();
        s.call::<Value>("testStatus", json!({"run": run.run})).unwrap();
        s.call::<Value>("testResult", json!({"run": run.run})).unwrap();
        use sha2::Digest;
        let sha256 = sha2::Sha256::digest(ARTIFACT).iter().map(|b| format!("{b:02x}")).collect();
        let info = ArtifactInfo { name: "a.png".into(), bytes: ARTIFACT.len() as u64, sha256 };
        assert_eq!(s.artifact(&run.run, &info).unwrap(), ARTIFACT, "分两段取回，内容和校验值一致");
        s.call::<Value>("testCancel", json!({"run": run.run})).unwrap();
        drop(s);
        rig.eventually("断开", |r| r.s().view().connected.is_empty());
    }
    assert!(rig.device.calls.lock().unwrap().contains(&Call::Logs(LogsArgs { lines: 5 })));
}

#[test]
fn 设备出错或崩溃_如实返回_连接还能用() {
    let rig = Rig::new(Level::Test, |_| {});
    let p = rig.pair();
    let mut s = rig.connect(&p);
    for cmd in ["deviceInfo", "appInfo"] {
        let ClientError::Device(e) = s.call::<Value>(cmd, Value::Null).unwrap_err() else { panic!() };
        assert_eq!(e.code, ErrorCode::Internal);
    }
    s.call::<StatusInfo>("status", Value::Null).unwrap();
    assert_eq!(rig.count(Event::Request, Outcome::Failed), 2);
}

/// V7：每条请求都有记录，记录里没有配对码、密钥、地址和参数。
#[test]
fn 审计日志() {
    let rig = Rig::new(Level::Test, |_| {});
    let code = rig.code();
    let p = rig.pair();
    let mut s = rig.connect(&p);
    s.call::<Value>("status", Value::Null).unwrap();
    s.call::<Value>("testStart", json!({"suite": "golden", "filter": "tone/"})).unwrap();
    drop(s);
    rig.eventually("断开", |r| r.count(Event::Disconnected, Outcome::Ok) == 1);
    let seen: Vec<_> =
        rig.audit().iter().rev().map(|e| (e.event, e.outcome, e.cmd.clone().unwrap_or_default())).collect();
    let ok = |e| (e, Outcome::Ok, String::new());
    assert_eq!(
        seen,
        [
            ok(Event::ServiceStarted),
            ok(Event::CodeIssued),
            ok(Event::Paired),
            ok(Event::Connected),
            (Event::Request, Outcome::Ok, "status".into()),
            (Event::Request, Outcome::Ok, "testStart golden".into()),
            ok(Event::Disconnected),
        ]
    );
    let text = std::fs::read_to_string(rig.dir.0.join("remote/audit.jsonl")).unwrap();
    use base64::{Engine, prelude::BASE64_STANDARD};
    let key = BASE64_STANDARD.encode(p.key.as_bytes());
    for secret in [code.as_str(), &key, "127.0.0.1", "tone/"] {
        assert!(!text.contains(secret));
    }
    let clients = std::fs::read_to_string(rig.dir.0.join("remote/clients.json")).unwrap();
    assert!(!clients.contains(&code));
    if cfg!(windows) {
        assert!(!clients.contains(&key), "密钥不明文存盘");
    }
}

/// Windows 之外密钥不加密存，文件只能本人读写。每次连接都会重写这个文件，重写后也一样。
#[cfg(unix)]
#[test]
fn 密钥文件只有本人能读写() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new(Level::Observe, |_| {});
    let mode = || std::fs::metadata(rig.dir.0.join("remote/clients.json")).unwrap().permissions().mode() & 0o777;
    let p = rig.pair();
    assert_eq!(mode(), 0o600);
    rig.connect(&p).call::<StatusInfo>("status", Value::Null).unwrap();
    assert_eq!(mode(), 0o600);
}

/// 审计日志写不了就不执行。
#[test]
fn 审计日志写不进去_请求不执行() {
    let rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    let mut s = rig.connect(&p);
    // "连接"那一条可能在客户端连上之后才写，先等它写完，免得刚删掉的文件又被建出来
    rig.eventually("记下连接", |r| r.count(Event::Connected, Outcome::Ok) == 1);
    let log = rig.dir.0.join("remote/audit.jsonl");
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    let ClientError::Device(e) = s.call::<Value>("logs", Value::Null).unwrap_err() else { panic!() };
    assert_eq!(e.code, ErrorCode::AuditUnavailable);
    assert!(rig.device.calls.lock().unwrap().is_empty());
}

#[test]
fn 两个客户端同时用_一个断开不影响另一个() {
    let rig = Rig::new(Level::Observe, |_| {});
    let a = rig.pair();
    rig.s().new_code().unwrap();
    let b = rig.pair();
    assert_ne!(a.client_id, b.client_id);
    assert!(!a.key.same(&b.key));
    let (mut sa, mut sb) = (rig.connect(&a), rig.connect(&b));
    let st: StatusInfo = sa.call("status", Value::Null).unwrap();
    assert_eq!((st.sessions, st.paired_clients), (2, 2));
    // a 的编号配 b 的密钥连不上
    assert!(Session::connect(&rig.addr(), &a.client_id, &b.key).is_err());
    rig.s().revoke(&a.client_id).unwrap();
    assert!(sa.call::<Value>("status", Value::Null).is_err());
    sb.call::<StatusInfo>("status", Value::Null).unwrap();
}

/// 撤销一个客户端，它启动的测试也停下；别人启动的不动。
#[test]
fn 撤销时取消它启动的测试() {
    let rig = Rig::new(Level::Test, |_| {});
    let a = rig.pair();
    rig.s().new_code().unwrap();
    let b = rig.pair();
    let cancelled = |r: &Rig| {
        let run = Call::TestCancel(RunArgs { run: "r1".into() });
        r.device.calls.lock().unwrap().iter().filter(|c| **c == run).count()
    };
    let mut sa = rig.connect(&a);
    sa.call::<RunInfo>("testStart", json!({"suite": "golden"})).unwrap();
    rig.s().revoke(&b.client_id).unwrap();
    assert_eq!(cancelled(&rig), 0, "撤销没有启动测试的客户端，测试照跑");
    // 启动它的客户端已经断开也一样要停
    drop(sa);
    rig.eventually("断开", |r| r.s().view().connected.is_empty());
    rig.s().revoke(&a.client_id).unwrap();
    assert_eq!(cancelled(&rig), 1);
}

/// 关闭以后端口马上放开、连着的断开；重新打开后配对过的不用再配对。
#[test]
fn 关闭和重新打开() {
    let mut rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    let mut s = rig.connect(&p);
    let port = rig.s().port();
    rig.server.take().unwrap().stop();
    assert!(s.call::<Value>("status", Value::Null).is_err());
    assert_eq!(rig.device.stopped.load(Ordering::SeqCst), 1);
    assert!(Session::connect(&format!("127.0.0.1:{port}"), &p.client_id, &p.key).is_err());

    rig.server = Some(start(&rig.dir, &rig.device, port, Level::Observe, |_| {}).unwrap());
    assert_eq!(rig.s().port(), port);
    rig.connect(&p).call::<StatusInfo>("status", Value::Null).unwrap();
}

#[test]
fn 端口被占用_说明原因_换一个就好() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let (dir, device) = (Dir::new(), Arc::new(Fake::default()));
    let e = start(&dir, &device, port, Level::Observe, |_| {}).err().unwrap();
    assert!(e.message.contains("端口"), "{e}");
    start(&dir, &device, 0, Level::Observe, |_| {}).unwrap();
}

/// 本地文件是别的版本写的：不打开服务，也不改动文件。
#[test]
fn 本地文件不认识时不打开服务() {
    let (dir, device) = (Dir::new(), Arc::new(Fake::default()));
    let remote = dir.0.join("remote");
    std::fs::create_dir_all(&remote).unwrap();
    let body = r#"{"format":"shimmer-paired-clients","version":2,"clients":[]}"#;
    std::fs::write(remote.join("clients.json"), body).unwrap();
    let e = start(&dir, &device, 0, Level::Observe, |_| {}).err().unwrap();
    assert_eq!(e.code, ErrorCode::Storage);
    assert_eq!(std::fs::read_to_string(remote.join("clients.json")).unwrap(), body);
}
