//! V5 照片指纹：改名、移动后能认出是同一张；同一路径的内容被替换后能识别。
mod common;

use common::{TempDir, bytes};
use shimmer_io::{
    ErrorKind, Fs, FsConfig, Identity, Opts, PhotoState, SourcePath,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
    fingerprint::compare,
};
use std::{io, sync::Arc, time::Duration};

#[test]
fn 改名和移动后认得出() {
    let dir = TempDir::new("identity");
    let fs = Fs::new(FsConfig::default());
    let a = dir.path().join("IMG_0001.ARW");
    std::fs::write(&a, bytes(1, 3_000_000)).unwrap();
    let mut fp = fs.quick_fingerprint(&SourcePath::new(&a), Opts::default()).wait().unwrap();
    fp.full_hash = Some(fs.full_hash(&SourcePath::new(&a), Opts::default()).wait().unwrap());

    // 改名
    let b = dir.path().join("改名后.ARW");
    std::fs::rename(&a, &b).unwrap();
    let c = fs.check_photo(&SourcePath::new(&b), &fp, Opts::default()).wait().unwrap();
    assert_eq!(c.state, PhotoState::Online { identity: Identity::Same });
    // 原来的位置：离线
    let c = fs.check_photo(&SourcePath::new(&a), &fp, Opts::default()).wait().unwrap();
    assert_eq!(c.state, PhotoState::Offline { reason: ErrorKind::NotFound });

    // 移到别的文件夹
    std::fs::create_dir_all(dir.path().join("别处")).unwrap();
    let m = dir.path().join("别处").join("IMG_0001.ARW");
    std::fs::rename(&b, &m).unwrap();
    let c = fs.check_photo(&SourcePath::new(&m), &fp, Opts::default()).wait().unwrap();
    assert_eq!(c.state, PhotoState::Online { identity: Identity::Same });

    // 复制到别处（修改时间可能变了）：快速指纹相同，再用完整哈希确认是同一张
    let copy = dir.path().join("副本.ARW");
    std::fs::write(&copy, std::fs::read(&m).unwrap()).unwrap();
    let c = fs.check_photo(&SourcePath::new(&copy), &fp, Opts::default()).wait().unwrap();
    assert_eq!(c.state, PhotoState::Online { identity: Identity::Same });
    assert!(c.current.unwrap().full_hash.is_some(), "修改时间不同时应当算了完整哈希");
}

#[test]
fn 同一路径内容被替换时识别出来() {
    let dir = TempDir::new("replaced");
    let fs = Fs::new(FsConfig::default());
    let p = dir.path().join("IMG_0002.JPG");
    std::fs::write(&p, bytes(1, 500_000)).unwrap();
    let src = SourcePath::new(&p);
    let mut fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();

    // 换成另一张同样大小的照片
    std::fs::write(&p, bytes(2, 500_000)).unwrap();
    assert_eq!(fs.check_photo(&src, &fp, Opts::default()).wait().unwrap().state, PhotoState::Replaced);

    // 换成大小不同的
    std::fs::write(&p, bytes(1, 400_000)).unwrap();
    assert_eq!(fs.check_photo(&src, &fp, Opts::default()).wait().unwrap().state, PhotoState::Replaced);

    // 只改了中间（头尾都一样）：快速指纹认不出；有完整哈希时能认出
    let mut data = bytes(3, 500_000);
    std::fs::write(&p, &data).unwrap();
    fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();
    fp.full_hash = Some(fs.full_hash(&src, Opts::default()).wait().unwrap());
    std::thread::sleep(Duration::from_millis(20));
    data[250_000] ^= 0xff;
    std::fs::write(&p, &data).unwrap();
    let now = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();
    assert_eq!(now.quick_hash, fp.quick_hash);
    let state = fs.check_photo(&src, &fp, Opts::default()).wait().unwrap().state;
    if now.modified_at != fp.modified_at {
        assert_eq!(state, PhotoState::Replaced);
    } else {
        // 文件系统的时间精度不够，两次写入的修改时间一样：只能按"同一张"处理（已知限制，见设计文档）
        println!("修改时间没变，快速检查无法识别只改中间的替换");
    }
}

#[test]
fn 离线和读不了() {
    let dir = TempDir::new("offline");
    let p = dir.path().join("a.jpg");
    std::fs::write(&p, bytes(1, 1000)).unwrap();
    let fb = Arc::new(FaultBackend::default());
    let fs =
        Fs::with_backend(fb.clone(), FsConfig { default_timeout: Duration::from_millis(800), ..FsConfig::default() });
    let src = SourcePath::new(&p);
    let fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();

    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::NetworkUnreachable)).ops(&[BackendOp::Metadata]));
    assert_eq!(
        fs.check_photo(&src, &fp, Opts::default()).wait().unwrap().state,
        PhotoState::Offline { reason: ErrorKind::Offline }
    );
    fb.clear_rules();
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_secs(3))));
    let t0 = std::time::Instant::now();
    assert_eq!(
        fs.check_photo(&src, &fp, Opts::default()).wait().unwrap().state,
        PhotoState::Offline { reason: ErrorKind::Timeout }
    );
    assert!(t0.elapsed() < Duration::from_millis(1800));
    fb.clear_rules();
    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::PermissionDenied)).ops(&[BackendOp::OpenRead]));
    assert_eq!(
        fs.check_photo(&src, &fp, Opts::default()).wait().unwrap().state,
        PhotoState::Unreadable { reason: ErrorKind::PermissionDenied }
    );
}

#[test]
fn 指纹的序列化形式与契约一致() {
    let mut fp = shimmer_io::fingerprint::pending(3, "2026-12-16T08:00:00.000Z".into());
    fp.quick_hash = "ab".into();
    let s = serde_json::to_string(&fp).unwrap();
    assert_eq!(s, r#"{"size":3,"modifiedAt":"2026-12-16T08:00:00.000Z","quickHash":"ab"}"#);
    let back: shimmer_io::Fingerprint = serde_json::from_str(&s).unwrap();
    assert_eq!(compare(&fp, &back), Identity::Same);
}

#[test]
fn 算出的指纹带修改时间和32位快速哈希() {
    let dir = TempDir::new("fpform");
    let p = dir.path().join("a.jpg");
    std::fs::write(&p, bytes(4, 300_000)).unwrap();
    let fs = Fs::new(FsConfig::default());
    let fp = fs.quick_fingerprint(&SourcePath::new(&p), Opts::default()).wait().unwrap();
    assert_eq!(fp.quick_hash.len(), 32);
    assert!(fp.modified_at.ends_with('Z') && fp.modified_at.len() == 24, "{}", fp.modified_at);
}
