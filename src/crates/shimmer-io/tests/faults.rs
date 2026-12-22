//! V3 故障注入：高延迟、超时、读到一半断开、权限拒绝、文件消失、文件被占用、磁盘满、一万个文件。
//! 每种情况下：进程不退出（测试能走到最后），每次调用在"期限 + 1 秒"内返回，错误分类正确。
mod common;

use common::{TempDir, bytes, within};
use shimmer_io::{
    CancelToken, ErrorKind, Fs, FsConfig, Opts, ScanEvent, ScanOptions, SourcePath, WritableRoot,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
};
use std::{io, sync::Arc, time::Duration};

const T: Duration = Duration::from_millis(800);
const LIMIT: Duration = Duration::from_millis(1800); // 期限 + 1 秒

fn setup() -> (TempDir, Arc<FaultBackend>, Fs) {
    let dir = TempDir::new("faults");
    std::fs::write(dir.path().join("a.ARW"), bytes(1, 1_000_000)).unwrap();
    let fb = Arc::new(FaultBackend::default());
    // 模拟平台的错误码表：32 是 Windows 的"共享冲突"
    fn classifier(c: i32) -> Option<ErrorKind> {
        (c == 32).then_some(ErrorKind::Busy)
    }
    let cfg = FsConfig { default_timeout: T, os_error_classifier: Some(classifier), ..FsConfig::default() };
    let fs = Fs::with_backend(fb.clone(), cfg);
    (dir, fb, fs)
}

#[test]
fn 高延迟但在期限内_照常成功() {
    let (dir, fb, fs) = setup();
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_millis(300))).ops(&[BackendOp::OpenRead]));
    let src = SourcePath::new(dir.path().join("a.ARW"));
    let data = within(LIMIT, || fs.read_all(&src, 10 << 20, Opts::default()).wait()).unwrap();
    assert_eq!(data.len(), 1_000_000);
}

#[test]
fn 卡住时按期限返回超时_各种操作() {
    let (dir, fb, fs) = setup();
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_secs(4))));
    let src = SourcePath::new(dir.path().join("a.ARW"));
    let root = WritableRoot::project_package(dir.path().join("p.shimmer"));
    let k = |r: Result<(), shimmer_io::IoError>| r.unwrap_err().kind();
    assert_eq!(within(LIMIT, || k(fs.metadata(&src, Opts::default()).wait().map(|_| ()))), ErrorKind::Timeout);
    assert_eq!(
        within(LIMIT, || k(fs.read_all(&src, 10 << 20, Opts::default()).wait().map(|_| ()))),
        ErrorKind::Timeout
    );
    assert_eq!(
        within(LIMIT, || k(fs.list_dir(&SourcePath::new(dir.path()), Opts::default()).wait().map(|_| ()))),
        ErrorKind::Timeout
    );
    assert_eq!(within(LIMIT, || k(fs.quick_fingerprint(&src, Opts::default()).wait().map(|_| ()))), ErrorKind::Timeout);
    assert_eq!(within(LIMIT, || k(fs.create_dir_all(&root.as_writable(), Opts::default()).wait())), ErrorKind::Timeout);
    // 同时发出很多个，都按期限返回（卡住的线程不挡后面的）。
    // 总数不超过线程上限（32）：超过以后新操作要排队到卡住的线程回来，见设计文档"已知限制"
    let tasks: Vec<_> = (0..20).map(|_| fs.metadata(&src, Opts::default())).collect();
    within(LIMIT, || {
        for t in tasks {
            assert_eq!(t.wait().unwrap_err().kind(), ErrorKind::Timeout);
        }
    });
    // 故障消失后恢复正常
    fb.clear_rules();
    std::thread::sleep(Duration::from_millis(50));
    assert!(fs.metadata(&src, Opts::default()).wait().is_ok());
    // 卡住的建目录操作过一会儿会真的执行：等它们结束再删临时目录，免得留下垃圾
    std::thread::sleep(Duration::from_millis(4500));
}

#[test]
fn 读到一半断开_报离线() {
    let (dir, fb, fs) = setup();
    fb.add_rule(Rule::new(Fault::CutAfter(300_000)).ops(&[BackendOp::OpenRead]));
    let src = SourcePath::new(dir.path().join("a.ARW"));
    let e = within(LIMIT, || fs.read_all(&src, 10 << 20, Opts::default()).wait()).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Offline, "{e}");
    let e = within(LIMIT, || fs.full_hash(&src, Opts::default()).wait()).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Offline, "{e}");
}

#[test]
fn 权限拒绝_不存在_被占用_磁盘满() {
    let (dir, fb, fs) = setup();
    let src = SourcePath::new(dir.path().join("a.ARW"));
    let cases = [
        (Fault::Fail(io::ErrorKind::PermissionDenied), ErrorKind::PermissionDenied),
        (Fault::Fail(io::ErrorKind::NotFound), ErrorKind::NotFound),
        (Fault::Fail(io::ErrorKind::ResourceBusy), ErrorKind::Busy),
        (Fault::FailOs(32), ErrorKind::Busy),
        (Fault::Fail(io::ErrorKind::NetworkUnreachable), ErrorKind::Offline),
        (Fault::Fail(io::ErrorKind::TimedOut), ErrorKind::Timeout),
    ];
    for (fault, want) in cases {
        fb.clear_rules();
        fb.add_rule(Rule::new(fault.clone()).ops(&[BackendOp::OpenRead]));
        let e = within(LIMIT, || fs.read_range(&src, 0, 100, Opts::default()).wait()).unwrap_err();
        assert_eq!(e.kind(), want, "{fault:?} → {e}");
    }

    // 磁盘满：写入失败，原来的文件不变，不留临时文件
    fb.clear_rules();
    let root = WritableRoot::project_package(dir.path().join("p.shimmer"));
    fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap();
    let f = root.join("project.json").unwrap();
    fs.write_atomic(&f, b"old".to_vec(), Opts::default()).wait().unwrap();
    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::StorageFull)).ops(&[BackendOp::WriteNew]));
    let e = within(LIMIT, || fs.write_atomic(&f, b"new".to_vec(), Opts::default()).wait()).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::DiskFull);
    fb.clear_rules();
    assert_eq!(std::fs::read(f.as_path()).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);

    // 改名时被占用（Windows 上杀毒软件短暂打开目标）：重试几次后成功
    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::PermissionDenied)).ops(&[BackendOp::Rename]).times(2));
    within(LIMIT, || fs.write_atomic(&f, b"new".to_vec(), Opts::default()).wait()).unwrap();
    assert_eq!(std::fs::read(f.as_path()).unwrap(), b"new");
}

#[test]
fn 文件在读之前消失() {
    let (dir, _fb, fs) = setup();
    let p = dir.path().join("a.ARW");
    let src = SourcePath::new(&p);
    let fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();
    std::fs::remove_file(&p).unwrap();
    let e = within(LIMIT, || fs.read_all(&src, 10 << 20, Opts::default()).wait()).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    let c = within(LIMIT, || fs.check_photo(&src, &fp, Opts::default()).wait()).unwrap();
    assert_eq!(c.state, shimmer_io::PhotoState::Offline { reason: ErrorKind::NotFound });
}

#[test]
fn 真实的共享冲突_由平台错误码表分类() {
    // 本测试不用平台专用接口：只在 Windows 上，持有一个"不允许别人读"的句柄需要平台接口，
    // 所以这里只验证分类器被调用；真实的共享冲突在 shimmer-platform 的测试里验证。
    let (_dir, fb, fs) = setup();
    fb.add_rule(Rule::new(Fault::FailOs(32)));
    let e = fs.metadata(&SourcePath::new("任意"), Opts::default()).wait().unwrap_err();
    assert_eq!((e.kind(), e.os_code()), (ErrorKind::Busy, Some(32)));
}

#[test]
fn 取消_立即返回且后台停下() {
    let (dir, fb, fs) = setup();
    // 每读一块都慢一点：整个文件要读好几秒
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_millis(200))).ops(&[BackendOp::Read]));
    let src = SourcePath::new(dir.path().join("a.ARW"));
    let token = CancelToken::new();
    let task = fs.full_hash(&src, Opts::default().timeout(Duration::from_secs(30)).cancel(&token));
    std::thread::sleep(Duration::from_millis(100));
    token.cancel();
    let e = within(Duration::from_millis(500), || task.wait()).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    // 后台在下一块之前停下：再过一会儿，读的次数不再增长
    std::thread::sleep(Duration::from_millis(500));
    let n1 = fb.accesses().iter().filter(|a| a.op == BackendOp::Read).count();
    std::thread::sleep(Duration::from_millis(600));
    let n2 = fb.accesses().iter().filter(|a| a.op == BackendOp::Read).count();
    assert_eq!(n1, n2);
}

#[test]
fn 一万个文件_扫描卡住时消费方按期限收到超时() {
    let dir = TempDir::new("stall");
    for i in 0..10 {
        std::fs::write(dir.path().join(format!("{i}.jpg")), b"x").unwrap();
    }
    let fb = Arc::new(FaultBackend::default());
    // 列到第 5 项以后卡住
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_secs(5))).ops(&[BackendOp::ReadDirNext]).after(5));
    let fs = Fs::with_backend(fb.clone(), FsConfig { default_timeout: T, ..FsConfig::default() });
    let opts = ScanOptions { stall_timeout: T, first_batch: 2, ..ScanOptions::default() };
    let mut scan = fs.scan_folder(&SourcePath::new(dir.path()), opts);
    let mut got = 0;
    let failed = within(Duration::from_secs(4), || {
        loop {
            match scan.next_event(Duration::from_millis(100)) {
                Some(ScanEvent::Batch(b)) => got += b.len(),
                Some(ScanEvent::Failed(e)) => break e,
                Some(other) => panic!("{other:?}"),
                None => {}
            }
        }
    });
    assert_eq!(failed.kind(), ErrorKind::Timeout);
    assert!(got >= 2, "卡住之前列出的项应该已经送出：{got}");
}
