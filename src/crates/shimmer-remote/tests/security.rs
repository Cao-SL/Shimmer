//! V2～V4：站在攻击者一边试。每个测试开一台只监听回环地址的假设备。
mod support;

use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use shimmer_remote::{
    audit::{Entry, Event, Outcome},
    client::{ClientError, Session, pair},
    crypto::{Key, PairingClient, random},
    proto::*,
    server::{PairingClosed, PairingView},
    wire,
};
use std::{io::ErrorKind, net::TcpStream, time::Duration};
use support::*;

fn device_code(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Device(e) => e.code,
        e => panic!("应该是设备给出的错误，得到 {e:?}"),
    }
}

fn raw(rig: &Rig) -> TcpStream {
    TcpStream::connect(rig.addr()).unwrap()
}

fn hello_pair(opaque: &[u8]) -> Vec<u8> {
    let open = Open::Pair { opaque: BASE64_STANDARD.encode(opaque) };
    serde_json::to_vec(&Hello { magic: MAGIC.into(), version: VERSION, open }).unwrap()
}

fn reply(s: &mut TcpStream) -> HelloReply {
    serde_json::from_slice(&read(s).unwrap()).unwrap()
}

// ---------------------------------------------------------------- V2 配对

#[test]
fn 配对码不对被拒绝_连错五次作废_对的码也不能再用() {
    let rig = Rig::new(Level::Observe, |_| {});
    let real = rig.code();
    for n in 0..5 {
        let e = pair(&rig.addr(), &rig.wrong(n), "x").err().unwrap();
        assert!(matches!(e, ClientError::NotVerified(_)), "{e:?}");
        if n < 4 {
            rig.eventually(
                "扣掉一次",
                |r| matches!(r.s().view().pairing, PairingView::Open { attempts_left, .. } if attempts_left == 4 - n),
            );
        }
    }
    rig.eventually("作废", |r| r.s().view().pairing == PairingView::Closed { reason: PairingClosed::Voided });
    assert_eq!(device_code(pair(&rig.addr(), &real, "x").err().unwrap()), ErrorCode::CodeVoided);
    assert!(rig.s().view().clients.is_empty());
    rig.eventually("记进审计", |r| r.count(Event::PairFailed, Outcome::Denied) >= 5);
    assert_eq!(rig.count(Event::CodeVoided, Outcome::Ok), 1);

    // 主人重新生成之后恢复正常，新码和旧码不同
    rig.s().new_code().unwrap();
    assert_ne!(rig.code(), real);
    rig.pair();
}

/// 攻击者从第二条报文就能知道猜得对不对，所以拿到第二条就断开、同时开很多连接，都不能多试。
#[test]
fn 同时开很多连接_拿到第二条就跑_一共也只能试五次() {
    let rig = Rig::new(Level::Observe, |l| l.connections = 64);
    let guess = rig.wrong(7);
    let addr = rig.addr();
    let answers: Vec<bool> = std::thread::scope(|s| {
        let tasks: Vec<_> = (0..24)
            .map(|_| {
                s.spawn(|| {
                    let mut c = TcpStream::connect(&addr).unwrap();
                    write(&mut c, &hello_pair(&PairingClient::start(&guess).unwrap().0));
                    matches!(reply(&mut c), HelloReply::Pair { .. })
                })
            })
            .collect();
        tasks.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(answers.iter().filter(|a| **a).count(), 5, "24 个连接里只有 5 个能拿到第二条");
    rig.eventually("作废", |r| matches!(r.s().view().pairing, PairingView::Closed { .. }));
}

#[test]
fn 第五次才输对_可以成功() {
    let rig = Rig::new(Level::Observe, |_| {});
    for n in 0..4 {
        assert!(pair(&rig.addr(), &rig.wrong(n), "x").is_err());
    }
    rig.pair();
}

#[test]
fn 过期的配对码被拒绝() {
    let rig = Rig::new(Level::Observe, |l| l.code_lifetime = Duration::from_millis(300));
    let code = rig.code();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(device_code(pair(&rig.addr(), &code, "x").err().unwrap()), ErrorCode::CodeExpired);
    assert_eq!(rig.s().view().pairing, PairingView::Closed { reason: PairingClosed::Expired });
}

#[test]
fn 配对码只能用一次() {
    let rig = Rig::new(Level::Observe, |_| {});
    let code = rig.code();
    pair(&rig.addr(), &code, "x").unwrap();
    assert_eq!(device_code(pair(&rig.addr(), &code, "y").err().unwrap()), ErrorCode::PairingClosed);
    assert_eq!(rig.s().view().clients.len(), 1);
}

/// 两个人都拿着对的码，都走到了第三条：只有先到的算数。
#[test]
fn 同一个码两边同时配对_只成一个() {
    let rig = Rig::new(Level::Observe, |_| {});
    let code = rig.code();
    let step = |c: &mut TcpStream| {
        let (m1, state) = PairingClient::start(&code).unwrap();
        write(c, &hello_pair(&m1));
        let HelloReply::Pair { opaque, .. } = reply(c) else { panic!() };
        state.finish(&BASE64_STANDARD.decode(opaque).unwrap(), VERSION).unwrap()
    };
    let (mut a, mut b) = (raw(&rig), raw(&rig));
    let (ma, mut ra) = step(&mut a);
    let (mb, mut rb) = step(&mut b);
    let finish = |c: &mut TcpStream, m3: Vec<u8>, r: &mut shimmer_remote::crypto::PairingResult| {
        write(c, &serde_json::to_vec(&Finish::Pair { opaque: BASE64_STANDARD.encode(m3) }).unwrap());
        let info = serde_json::to_vec(&PairInfo { name: "x".into() }).unwrap();
        let sealed = r.channel.seal(&info).unwrap();
        let _ = wire::write_frame(c, &sealed, Duration::from_secs(5));
        read(c).is_ok()
    };
    assert!(finish(&mut a, ma, &mut ra));
    assert!(!finish(&mut b, mb, &mut rb));
    assert_eq!(rig.s().view().clients.len(), 1);
}

/// 旁听者拿到整段配对的报文：里面没有配对码，也没有长期密钥；用录音去重放接不上。
/// "事后知道配对码也算不出密钥"在 `crypto.rs` 的单元测试里。
#[test]
fn 旁听配对全过程得不到东西_重放接不上() {
    let rig = Rig::new(Level::Observe, |_| {});
    let code = rig.code();
    let m = mitm(rig.addr(), |_, _, b| vec![b]);
    let p = pair(&m.addr, &code, "测试客户端").unwrap();
    let seen = m.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 5, "三条握手，加密的名字和结果各一条");
    for (_, b) in &seen {
        for secret in [code.as_bytes(), p.key.as_bytes(), BASE64_STANDARD.encode(p.key.as_bytes()).as_bytes()] {
            assert!(!b.windows(secret.len()).any(|w| w == secret));
        }
        // 名字和编号是加密之后才传的
        assert!(!String::from_utf8_lossy(b).contains("测试客户端"));
        assert!(!String::from_utf8_lossy(b).contains(&p.client_id));
    }

    rig.s().new_code().unwrap();
    let mut s = raw(&rig);
    write(&mut s, &seen[0].1);
    assert!(matches!(reply(&mut s), HelloReply::Pair { .. }));
    write(&mut s, &seen[2].1);
    write(&mut s, &seen[3].1);
    assert!(read(&mut s).is_err());
    assert_eq!(rig.s().view().clients.len(), 1);
}

#[test]
fn 冒充的设备骗不到客户端() {
    let (real, fake) = (Rig::new(Level::Observe, |_| {}), Rig::new(Level::Observe, |_| {}));
    let e = pair(&fake.addr(), &real.code(), "x").err().unwrap();
    assert!(matches!(e, ClientError::NotVerified(_)));
    // 已配对的客户端连到冒充的设备上：对方不认识它的编号；就算冒充者照抄了编号，也拿不出长期密钥
    let p = real.pair();
    let e = Session::connect(&fake.addr(), &p.client_id, &p.key).err().unwrap();
    assert_eq!(device_code(e), ErrorCode::NotPaired);
    let forged = mitm(real.addr(), |way, n, b| {
        if way == Way::ToClient && n == 0 {
            let r = HelloReply::Connect {
                version: VERSION,
                ephemeral: BASE64_STANDARD.encode(random::<32>()),
                nonce: BASE64_STANDARD.encode(random::<32>()),
                confirm: BASE64_STANDARD.encode(random::<32>()),
            };
            return vec![serde_json::to_vec(&r).unwrap()];
        }
        vec![b]
    });
    let e = Session::connect(&forged.addr, &p.client_id, &p.key).err().unwrap();
    assert!(matches!(e, ClientError::NotVerified(_)), "{e:?}");
    assert_eq!(
        forged.seen.lock().unwrap().iter().filter(|(w, _)| *w == Way::ToDevice).count(),
        1,
        "客户端没有给出证明"
    );
}

// ---------------------------------------------------------------- V3 连接

#[test]
fn 没配对的_密钥不对的_撤销的都连不上() {
    let rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    let other = Key::from_bytes(&random::<32>()).unwrap();
    let e = Session::connect(&rig.addr(), "0123456789abcdef0123456789abcdef", &p.key).err().unwrap();
    assert_eq!(device_code(e), ErrorCode::NotPaired);
    // 编号对、密钥不对：客户端先发现设备的证明对不上
    let e = Session::connect(&rig.addr(), &p.client_id, &other).err().unwrap();
    assert!(matches!(e, ClientError::NotVerified(_)));
    // 不守规矩的客户端硬发一个确认值，设备也不认
    let mut s = raw(&rig);
    let open = Open::Connect {
        client_id: p.client_id.clone(),
        ephemeral: BASE64_STANDARD.encode(shimmer_remote::crypto::Ephemeral::new().share.ephemeral),
        nonce: BASE64_STANDARD.encode(random::<32>()),
    };
    write(&mut s, &serde_json::to_vec(&Hello { magic: MAGIC.into(), version: VERSION, open }).unwrap());
    let HelloReply::Connect { confirm, .. } = reply(&mut s) else { panic!() };
    // 把设备自己的确认值原样发回去
    write(&mut s, &serde_json::to_vec(&Finish::Connect { confirm }).unwrap());
    assert!(read(&mut s).is_err());
    rig.eventually("记进审计", |r| {
        r.audit().iter().any(|e| e.event == Event::ConnectRejected && e.code == Some(ErrorCode::AuthFailed))
    });

    // 撤销：正连着的马上断，之后再也连不上
    let mut live = rig.connect(&p);
    live.call::<Value>("status", Value::Null).unwrap();
    assert!(rig.s().revoke(&p.client_id).unwrap());
    assert!(live.call::<Value>("status", Value::Null).is_err());
    let e = Session::connect(&rig.addr(), &p.client_id, &p.key).err().unwrap();
    assert_eq!(device_code(e), ErrorCode::NotPaired);
    assert_eq!(rig.count(Event::Revoked, Outcome::Ok), 1);
    assert!(!rig.s().revoke(&p.client_id).unwrap());
}

/// 改一位、重放、乱序：设备断开连接并记入审计日志，被动过手脚的请求没有执行。
#[test]
fn 报文被改_重放_乱序_连接断开并记审计() {
    type Tweak = fn(Way, usize, Vec<u8>) -> Vec<Vec<u8>>;
    // 客户端发出的第 0、1 条是握手，第 2 条起是请求
    let cases: [(&str, Tweak, usize); 3] = [
        (
            "改一个字节",
            |w, n, mut b| {
                if w == Way::ToDevice && n == 3 {
                    b[5] ^= 1;
                }
                vec![b]
            },
            1,
        ),
        ("重放", |w, n, b| if w == Way::ToDevice && n == 3 { vec![b.clone(), b] } else { vec![b] }, 2),
        ("掉了一条", |w, n, b| if w == Way::ToDevice && n == 3 { vec![] } else { vec![b] }, 1),
    ];
    for (name, tweak, executed) in cases {
        let rig = Rig::new(Level::Observe, |_| {});
        let p = rig.pair();
        let m = mitm(rig.addr(), tweak);
        let mut s = Session::connect(&m.addr, &p.client_id, &p.key).unwrap();
        s.call::<Value>("logs", Value::Null).unwrap();
        if name == "掉了一条" {
            // 第二条被吞掉，客户端再发第三条（不等应答）
            let id = std::thread::spawn(move || s.call::<Value>("logs", Value::Null).is_err());
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(rig.device.calls.lock().unwrap().len(), executed);
            rig.s().revoke(&p.client_id).unwrap();
            assert!(id.join().unwrap());
            continue;
        }
        let _ = s.call::<Value>("logs", Value::Null);
        rig.eventually(name, |r| r.count(Event::Tampered, Outcome::Denied) == 1);
        assert!(s.call::<Value>("logs", Value::Null).is_err(), "{name}");
        assert_eq!(rig.device.calls.lock().unwrap().len(), executed, "{name}");
    }
}

/// 把上一次连接的请求录下来，在新的连接里放：解不开。
#[test]
fn 每次连接密钥不同_录音不能在别的连接里放() {
    let rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    let m = mitm(rig.addr(), |_, _, b| vec![b]);
    for _ in 0..2 {
        let mut s = Session::connect(&m.addr, &p.client_id, &p.key).unwrap();
        s.call::<Value>("logs", Value::Null).unwrap();
    }
    let sent: Vec<Vec<u8>> =
        m.seen.lock().unwrap().iter().filter(|(w, _)| *w == Way::ToDevice).map(|(_, b)| b.clone()).collect();
    assert_eq!(sent.len(), 6);
    assert_ne!(sent[2], sent[5], "同样的请求，两次连接里的密文不同");
    assert!(!String::from_utf8_lossy(&sent[2]).contains("logs"));

    // 整段重放第一次连接：设备每次用新的临时公钥，旧的证明对不上
    let mut s = raw(&rig);
    write(&mut s, &sent[0]);
    assert!(matches!(reply(&mut s), HelloReply::Connect { .. }));
    write(&mut s, &sent[1]);
    write(&mut s, &sent[2]);
    assert!(read(&mut s).is_err());
    assert_eq!(rig.device.calls.lock().unwrap().len(), 2);

    // 在活着的连接里插入旧连接的报文
    let old = sent[2].clone();
    let m = mitm(rig.addr(), move |w, n, b| if w == Way::ToDevice && n == 2 { vec![old.clone()] } else { vec![b] });
    let mut s = Session::connect(&m.addr, &p.client_id, &p.key).unwrap();
    assert!(s.call::<Value>("logs", Value::Null).is_err());
    rig.eventually("记进审计", |r| r.count(Event::Tampered, Outcome::Denied) == 1);
}

#[test]
fn 应答被改_客户端也会发现() {
    let rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    let m = mitm(rig.addr(), |w, n, mut b| {
        if w == Way::ToClient && n == 1 {
            b[0] ^= 1;
        }
        vec![b]
    });
    let mut s = Session::connect(&m.addr, &p.client_id, &p.key).unwrap();
    let e = s.call::<Value>("logs", Value::Null).unwrap_err();
    assert!(matches!(e, ClientError::NotVerified(_)));
}

#[test]
fn 握手里的明文被改_连不上() {
    let rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    // 次版本号是明文，改了以后两边算出的密钥不同
    let m = mitm(rig.addr(), |w, n, b| {
        if w == Way::ToDevice && n == 0 {
            let mut h: Hello = serde_json::from_slice(&b).unwrap();
            h.version.minor += 1;
            return vec![serde_json::to_vec(&h).unwrap()];
        }
        vec![b]
    });
    let e = Session::connect(&m.addr, &p.client_id, &p.key).err().unwrap();
    assert!(matches!(e, ClientError::NotVerified(_)));
}

#[test]
fn 会话到期后请求被拒绝_重新连接就好() {
    let rig = Rig::new(Level::Observe, |l| l.session = Duration::from_millis(400));
    let p = rig.pair();
    let mut s = rig.connect(&p);
    s.call::<Value>("logs", Value::Null).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(device_code(s.call::<Value>("logs", Value::Null).unwrap_err()), ErrorCode::SessionExpired);
    assert!(s.call::<Value>("logs", Value::Null).is_err(), "到期后连接也断开了");
    assert_eq!(rig.device.calls.lock().unwrap().len(), 1);
    rig.connect(&p).call::<Value>("logs", Value::Null).unwrap();
    assert!(rig.audit().iter().any(|e| e.code == Some(ErrorCode::SessionExpired)));
}

#[test]
fn 协议主版本不同_拒绝并说明() {
    let rig = Rig::new(Level::Observe, |_| {});
    let mut s = raw(&rig);
    // 以后的版本：有这个版本不认识的字段
    write(&mut s, br#"{"magic":"SHIMMER-REMOTE","version":{"major":2,"minor":0},"brandNew":true}"#);
    let r = reply(&mut s);
    assert!(matches!(r, HelloReply::Refused { version: VERSION, code: ErrorCode::UnsupportedVersion }), "{r:?}");
}

// ---------------------------------------------------------------- V4 白名单

#[test]
fn 没登记的和超出级别的命令被拒绝并记审计() {
    let rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    let mut s = rig.connect(&p);
    for cmd in ["exec", "readFile", "installUpdate", "C:/secret/photo.jpg"] {
        assert_eq!(device_code(s.call::<Value>(cmd, json!({})).unwrap_err()), ErrorCode::UnknownCommand);
    }
    for cmd in ["testStart", "testStatus", "testResult", "testArtifact", "testCancel"] {
        let e = s.call::<Value>(cmd, json!({"suite": "golden", "run": "r1"})).unwrap_err();
        assert_eq!(device_code(e), ErrorCode::LevelDenied);
    }
    assert!(rig.device.calls.lock().unwrap().is_empty(), "没有一条到达设备");
    let denied: Vec<_> = rig.audit().into_iter().filter(|e| e.outcome == Outcome::Denied).collect();
    assert_eq!(denied.len(), 9);
    assert!(denied.iter().all(|e| e.client.as_ref().unwrap().id == p.client_id));
    let text = std::fs::read_to_string(rig.dir.0.join("remote/audit.jsonl")).unwrap();
    assert!(!text.contains("photo.jpg") && !text.contains("exec"), "对方随便写的命令名不进审计日志");
    // 连接还在，正常的命令照样能用
    s.call::<StatusInfo>("status", Value::Null).unwrap();
}

#[test]
fn 带路径的参数到不了设备() {
    let rig = Rig::new(Level::Test, |_| {});
    let p = rig.pair();
    let mut s = rig.connect(&p);
    let bad = [
        ("logs", json!({"lines": 10, "path": "../../settings.json"})),
        ("testArtifact", json!({"run": "r1", "name": "../clients.json"})),
        ("testArtifact", json!({"run": "r1", "name": "a/../../clients.json"})),
        ("testArtifact", json!({"run": "r1", "name": "C:\\Windows\\win.ini"})),
        ("testArtifact", json!({"run": "..", "name": "a.png"})),
        ("testStart", json!({"suite": "golden", "filter": "..\\"})),
        ("testStart", json!({"suite": "export", "megapixels": 24, "out": "D:/"})),
        ("testStart", json!({"suite": "export", "megapixels": 1e9})),
        ("testStart", json!({"suite": "export", "megapixels": 61})),
    ];
    for (cmd, args) in bad {
        let e = s.call::<Value>(cmd, args.clone()).unwrap_err();
        assert_eq!(device_code(e), ErrorCode::BadArgs, "{cmd} {args}");
    }
    assert!(rig.device.calls.lock().unwrap().is_empty());
    // 格式上合格的名字也只是查表的键
    let e = s.call::<Value>("testArtifact", json!({"run": "r1", "name": "/etc/passwd"})).unwrap_err();
    assert_eq!(device_code(e), ErrorCode::UnknownArtifact);
}

// ---------------------------------------------------------------- 边界

/// 声称超长、一个字节一个字节慢慢发、连上不说话：都占不了多久，别人照样能用。
#[test]
fn 超大报文和慢速连接() {
    let rig = Rig::new(Level::Observe, |l| l.handshake = Duration::from_millis(500));
    let p = rig.pair();
    use std::io::{Read, Write};
    let mut buf = [0u8; 16];

    let mut huge = raw(&rig);
    huge.write_all(&u32::MAX.to_be_bytes()).unwrap();
    assert!(matches!(huge.read(&mut buf), Ok(0) | Err(_)), "不等内容，直接断开");
    let mut slightly = raw(&rig);
    slightly.write_all(&(wire::MAX_HANDSHAKE as u32 + 1).to_be_bytes()).unwrap();
    assert!(matches!(slightly.read(&mut buf), Ok(0) | Err(_)));

    let silent = raw(&rig);
    let mut slow = raw(&rig);
    let start = std::time::Instant::now();
    slow.write_all(&[0, 0, 4, 0]).unwrap();
    while slow.write_all(b"x").is_ok() {
        std::thread::sleep(Duration::from_millis(30));
        assert!(start.elapsed() < Duration::from_secs(5), "慢慢发的连接一直没断");
    }
    drop(silent);
    rig.connect(&p).call::<StatusInfo>("status", Value::Null).unwrap();

    // 通过验证之后也有上限
    let m = mitm(
        rig.addr(),
        |w, n, b| if w == Way::ToDevice && n == 2 { vec![vec![0; wire::MAX_REQUEST + 1]] } else { vec![b] },
    );
    let mut s = Session::connect(&m.addr, &p.client_id, &p.key).unwrap();
    assert!(s.call::<Value>("status", Value::Null).is_err());
    rig.eventually("记进审计", |r| r.count(Event::Tampered, Outcome::Denied) == 1);
}

/// 期限从连上算起：快到期才发第一个字节，不能再多拖一倍。
#[test]
fn 握手期限不因为晚开口而变长() {
    let rig = Rig::new(Level::Observe, |l| l.handshake = Duration::from_millis(1500));
    use std::io::{Read, Write};
    let start = std::time::Instant::now();
    let mut s = raw(&rig);
    std::thread::sleep(Duration::from_millis(1200));
    s.write_all(&[0]).unwrap();
    assert!(matches!(s.read(&mut [0; 8]), Ok(0) | Err(_)));
    let took = start.elapsed();
    assert!(took >= Duration::from_millis(1300) && took < Duration::from_millis(2300), "{took:?}");
}

/// 满了以后再来的必须被拒绝，而且原因就是满了；正在验证的也占名额；腾出来以后能连上。
/// 不靠固定等待：占着名额的都不会自己到期，先连的先接受，要等的事一律等到看见为止。
#[test]
fn 连接数有上限_腾出来就恢复() {
    let mut rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    rig.restart(Level::Observe, |l| {
        l.connections = 2;
        l.handshake = Duration::from_secs(60);
    });
    let full = |r: &Rig| r.audit().iter().filter(|e| e.code == Some(ErrorCode::TooManyConnections)).count();
    let refused = |times: usize, what: &str| {
        let r = Session::connect(&rig.addr(), &p.client_id, &p.key);
        assert!(r.is_err(), "{what}，第三个连接却被接受了。{}", rig.trail());
        rig.eventually(&format!("{what}，因为满了而拒绝的记录"), |r| full(r) == times);
    };
    let sessions = |s: &mut Session| s.call::<StatusInfo>("status", Value::Null).unwrap().sessions;

    let (mut a, mut b) = (rig.connect(&p), rig.connect(&p));
    // 先问 b：它得到应答时，设备一定已经把它算进去了
    sessions(&mut b);
    assert_eq!(sessions(&mut a), 2, "{}", rig.trail());
    refused(1, "两个名额都是验证过的连接");

    drop(b);
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while sessions(&mut a) != 1 {
        assert!(std::time::Instant::now() < until, "断开的连接一直占着名额。{}", rig.trail());
        std::thread::sleep(Duration::from_millis(50));
    }
    let silent = raw(&rig);
    refused(2, "一个名额验证过、一个还没说话");

    drop(silent);
    rig.eventually("腾出来以后连上", |r| Session::connect(&r.addr(), &p.client_id, &p.key).is_ok());
    assert!(sessions(&mut a) >= 1);
}

/// 连上不说话的，到期就断开，名额让出来。
#[test]
fn 不说话的连接到期后让出名额() {
    let mut rig = Rig::new(Level::Observe, |_| {});
    let p = rig.pair();
    rig.restart(Level::Observe, |l| {
        l.connections = 2;
        l.handshake = Duration::from_millis(500);
    });
    use std::io::Read;
    let mut hold = [raw(&rig), raw(&rig)];
    // 一连上就设：等对方断开以后，有的系统不让再设
    hold.iter().for_each(|s| s.set_read_timeout(Some(Duration::from_secs(10))).unwrap());
    for s in &mut hold {
        // 设备那边断开时是读到末尾或连接被重置；等满 10 秒还没断就是没有到期
        let r = s.read(&mut [0; 8]);
        let waiting = |e: &std::io::Error| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
        assert!(!matches!(&r, Err(e) if waiting(e)) && !matches!(r, Ok(1..)), "没有到期断开：{r:?}。{}", rig.trail());
    }
    rig.eventually("到期以后连上", |r| {
        Session::connect(&r.addr(), &p.client_id, &p.key)
            .and_then(|mut s| s.call::<StatusInfo>("status", Value::Null))
            .is_ok()
    });
}

#[test]
fn 乱七八糟的开头() {
    let rig = Rig::new(Level::Observe, |_| {});
    for junk in [
        &b"GET / HTTP/1.1"[..],
        b"{}",
        b"\xff\xfe\x00",
        br#"{"magic":"OTHER","version":{"major":1,"minor":0},"open":{"kind":"pair","opaque":""}}"#,
        br#"{"magic":"SHIMMER-REMOTE","version":{"major":1,"minor":0},"open":{"kind":"admin"}}"#,
        br#"{"magic":"SHIMMER-REMOTE","version":{"major":1,"minor":0},"open":{"kind":"pair","opaque":"!!"}}"#,
        br#"{"magic":"SHIMMER-REMOTE","version":{"major":1,"minor":0},"open":{"kind":"connect","clientId":"x","ephemeral":"AA==","nonce":""}}"#,
    ] {
        let mut s = raw(&rig);
        write(&mut s, junk);
        if let Ok(b) = read(&mut s) {
            assert!(matches!(serde_json::from_slice(&b).unwrap(), HelloReply::Refused { .. }));
        }
        assert!(read(&mut s).is_err(), "之后断开");
    }
    // 浏览器之类直接发 HTTP：前 4 个字节按长度看是超长，马上断开
    use std::io::{Read, Write};
    let mut s = raw(&rig);
    s.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    assert!(matches!(s.read(&mut [0; 8]), Ok(0) | Err(_)));
    rig.pair();
}

/// 已配对的客户端请求太频繁：拒绝，不逐条记，断开重连也不重新算；别的客户端不受影响。
#[test]
fn 请求太频繁就拒绝_合并成一条记录() {
    let mut rig = Rig::new(Level::Observe, |l| l.requests_per_minute = 20);
    let a = rig.pair();
    rig.s().new_code().unwrap();
    let b = rig.pair();
    let mut s = rig.connect(&a);
    for _ in 0..19 {
        s.call::<StatusInfo>("status", Value::Null).unwrap();
    }
    for _ in 0..50 {
        let ClientError::Device(e) = s.call::<Value>("status", Value::Null).unwrap_err() else { panic!() };
        assert_eq!(e.code, ErrorCode::Busy);
    }
    drop(s);
    let again = Session::connect(&rig.addr(), &a.client_id, &a.key);
    assert!(again.and_then(|mut s| s.call::<Value>("status", Value::Null)).is_err(), "重连不重新开始算");
    rig.connect(&b).call::<StatusInfo>("status", Value::Null).unwrap();
    assert_eq!(rig.count(Event::Request, Outcome::Ok), 20);
    // 关服务时把还没写的合并记录写出来
    rig.server.take().unwrap().stop();
    let text = std::fs::read_to_string(rig.dir.0.join("remote/audit.jsonl")).unwrap();
    let merged: Vec<Entry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let merged: Vec<_> = merged.iter().filter(|e| e.event == Event::Suppressed).collect();
    assert_eq!(merged.len(), 1);
    assert_eq!((merged[0].count, merged[0].code), (Some(51), Some(ErrorCode::Busy)));
    assert_eq!(merged[0].client.as_ref().unwrap().id, a.client_id);
}

// ---------------------------------------------------------------- 开发机防着设备

/// 恶意的设备报一个很大的长度，或者给的比说的多：不照单全收，免得耗尽开发机的内存。
#[test]
fn 产物太大或比说的多就不收() {
    let rig = Rig::new(Level::Test, |_| {});
    let mut s = rig.connect(&rig.pair());
    let info = |bytes| ArtifactInfo { name: "a.png".into(), bytes, sha256: String::new() };
    let e = s.artifact("r1", &info(1 << 40)).unwrap_err();
    assert!(matches!(&e, ClientError::Protocol(m) if m.contains("太大")), "{e:?}");
    assert!(rig.device.calls.lock().unwrap().is_empty(), "一段都不取");
    let e = s.artifact("r1", &info(100)).unwrap_err();
    assert!(matches!(&e, ClientError::Protocol(m) if m.contains("比说的多")), "{e:?}");
}
