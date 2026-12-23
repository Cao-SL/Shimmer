//! V3 故障注入：高延迟、超时、读到一半断开、权限拒绝、文件消失、文件被占用、磁盘满、一万个文件。
//! 每种情况下：进程不退出（测试能走到最后），每次调用在"期限 + 1 秒"内返回，错误分类正确。
mod common;

use common::{TempDir, bytes, within};
use shimmer_io::{
    CancelToken, ErrorKind, ExportDir, Fs, FsConfig, IoTask, LockOutcome, Opts, ScanEvent, ScanOptions, SourcePath,
    WritableRoot,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
};
use std::{
    io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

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
    // 期限给足 5 秒：延迟和期限离得太近，机器一忙就会变成超时，那不是这里要查的
    let o = Opts::default().timeout(Duration::from_secs(5));
    let data = within(Duration::from_secs(6), || fs.read_all(&src, 10 << 20, o).wait()).unwrap();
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
    assert!(fs.metadata(&src, Opts::default()).wait().is_ok());
    // 卡住的建目录操作过一会儿会真的执行：等它做完再删临时目录，免得留下垃圾
    wait_until("后台建完目录", || root.path().exists());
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
    // 每读一块要 2 秒。开始读第一块之后马上取消，这时一定还没读完
    let slow = Duration::from_secs(2);
    fb.add_rule(Rule::new(Fault::Delay(slow)).ops(&[BackendOp::Read]));
    let src = SourcePath::new(dir.path().join("a.ARW"));
    let token = CancelToken::new();
    let task = fs.full_hash(&src, Opts::default().timeout(Duration::from_secs(30)).cancel(&token));
    let reads = || fb.accesses().iter().filter(|a| a.op == BackendOp::Read).count();
    wait_until("开始读", || reads() > 0);
    token.cancel();
    let e = within(Duration::from_millis(500), || task.wait()).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    // 后台在下一块之前停下：第一块读完之后没有再读
    std::thread::sleep(slow + Duration::from_millis(500));
    assert_eq!(reads(), 1);
}

/// 反复看 `done`，直到为真。用来等"调用方已经拿到超时、后台还没结束"的操作真的结束。
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !done() {
        assert!(t0.elapsed() < Duration::from_secs(30), "一直没等到：{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 写盘类操作的故障：卡住的时间比"期限 + 1 秒"长，所以按时返回一定是期限在起作用，不是操作自己结束了。
const STUCK: Duration = Duration::from_millis(2500);

fn stuck(op: BackendOp) -> Rule {
    Rule::new(Fault::Delay(STUCK)).ops(&[op]).times(1)
}

fn count(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

fn timed_out<R: std::fmt::Debug>(what: &str, task: IoTask<R>) {
    let e = within(LIMIT, || task.wait()).expect_err(what);
    assert_eq!(e.kind(), ErrorKind::Timeout, "{what}");
}

/// 原子写卡住：按期限返回；之后目标文件要么是旧内容、要么是完整的新内容，不留临时文件。
#[test]
fn 写入卡住时按期限返回_目标不会是半截() {
    let (dir, fb, fs) = setup();
    let root = WritableRoot::project_package(dir.path().join("p.shimmer"));
    fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap();
    let f = root.join("project.json").unwrap();
    fs.write_atomic(&f, b"old".to_vec(), Opts::default()).wait().unwrap();
    fb.clear_accesses();

    // 卡在写临时文件：调用方已经拿到超时，后台醒来后不再继续，目标不变
    fb.add_rule(stuck(BackendOp::WriteNew));
    timed_out("写临时文件", fs.write_atomic(&f, bytes(1, 300_000), Opts::default()));
    wait_until("后台放弃并清理", || fb.accesses().iter().any(|a| a.op == BackendOp::Remove));
    wait_until("临时文件清掉", || count(root.path()) == 1);
    assert!(fb.accesses().iter().all(|a| a.op != BackendOp::Rename), "调用方已放弃，不应再换上去");
    assert_eq!(std::fs::read(f.as_path()).unwrap(), b"old");

    // 卡在改名这一步：系统调用已经发出，收不回来，之后会真的换上去——但一定是完整的新内容
    fb.add_rule(stuck(BackendOp::Rename));
    timed_out("改名换上去", fs.write_atomic(&f, bytes(2, 300_000), Opts::default()));
    assert_eq!(std::fs::read(f.as_path()).unwrap(), b"old", "超时返回时还没换");
    wait_until("后台换上去", || std::fs::read(f.as_path()).unwrap() != b"old");
    assert_eq!(std::fs::read(f.as_path()).unwrap(), bytes(2, 300_000));
    assert_eq!(count(root.path()), 1);
}

#[test]
fn 改名和删除卡住时按期限返回() {
    let (dir, fb, fs) = setup();
    let root = WritableRoot::project_package(dir.path().join("p.shimmer"));
    let sub = root.join("sub").unwrap();
    fs.create_dir_all(&sub, Opts::default()).wait().unwrap();
    let [a, b, c] = ["a", "b", "sub/c"].map(|n| root.join(n).unwrap());
    fs.write_atomic(&a, b"a".to_vec(), Opts::default()).wait().unwrap();
    fs.write_atomic(&c, b"c".to_vec(), Opts::default()).wait().unwrap();

    fb.add_rule(stuck(BackendOp::Rename));
    timed_out("改名", fs.rename(&a, &b, Opts::default()));
    wait_until("后台改完名", || b.as_path().exists());
    assert_eq!(std::fs::read(b.as_path()).unwrap(), b"a");

    fb.add_rule(stuck(BackendOp::Remove));
    timed_out("删除文件", fs.remove_file(&b, Opts::default()));
    wait_until("后台删完", || !b.as_path().exists());

    // 删目录：卡在里面的文件上
    fb.add_rule(stuck(BackendOp::Remove));
    timed_out("删除目录", fs.remove_tree(&sub, Opts::default()));
    wait_until("后台结束", || !c.as_path().exists());
}

#[test]
fn 加锁卡住时按期限返回_之后不会占着锁() {
    let (dir, fb, fs) = setup();
    let root = WritableRoot::project_package(dir.path().join("p.shimmer"));
    fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap();
    fb.add_rule(stuck(BackendOp::Lock));
    timed_out("加锁", fs.lock_project(&root, "test", Opts::default()));
    // 后台醒来后会真的加上锁：没人要的锁要自己放掉，否则这个项目在本次运行里就一直只读了
    wait_until("后台加上锁又放掉", || fb.accesses().iter().any(|a| a.op == BackendOp::Remove));
    wait_until("能再加上锁", || {
        matches!(
            fs.lock_project(&root, "test", Opts::default()).wait().unwrap(),
            LockOutcome::Acquired { took_over: None, .. }
        )
    });
}

#[test]
fn 导出卡住时按期限返回_不会留下半截文件() {
    let (dir, fb, fs) = setup();
    let out = dir.path().join("导出");
    std::fs::create_dir_all(&out).unwrap();
    let export = ExportDir::new(&out);
    // 卡在写临时文件：放弃，导出文件夹里什么都没有
    fb.add_rule(stuck(BackendOp::WriteNew));
    timed_out("导出：写临时文件", fs.export_new(&export.file("a.jpg").unwrap(), bytes(1, 300_000), Opts::default()));
    wait_until("后台放弃并清理", || fb.accesses().iter().any(|a| a.op == BackendOp::Remove));
    wait_until("临时文件清掉", || count(&out) == 0);
    // 卡在放到最终位置：之后出现的一定是完整的文件
    fb.add_rule(stuck(BackendOp::Link));
    timed_out("导出：放到最终位置", fs.export_new(&export.file("b.jpg").unwrap(), bytes(2, 300_000), Opts::default()));
    wait_until("后台放好并清掉临时文件", || count(&out) == 1 && out.join("b.jpg").exists());
    assert_eq!(std::fs::read(out.join("b.jpg")).unwrap(), bytes(2, 300_000));
}

/// 真的一万个文件，列到第 6000 项卡住：之前列出的已经送到，然后在"期限 + 1 秒"内报超时。
#[test]
fn 一万个文件_扫描卡住时消费方按期限收到超时() {
    // 期限取 2 秒：前 6000 项要在"没有卡住"的情况下列完，期限太短时机器一忙就会提前算成卡住
    const STALL: Duration = Duration::from_secs(2);
    let dir = TempDir::new("stall");
    for i in 0..10_000 {
        std::fs::write(dir.path().join(format!("{i}.jpg")), b"").unwrap();
    }
    let fb = Arc::new(FaultBackend::default());
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_secs(6))).ops(&[BackendOp::ReadDirNext]).after(6000));
    let fs = Fs::with_backend(fb.clone(), FsConfig { default_timeout: T, ..FsConfig::default() });
    let opts = ScanOptions { stall_timeout: STALL, first_batch: 2, ..ScanOptions::default() };
    let batch = opts.batch;
    let mut scan = fs.scan_folder(&SourcePath::new(dir.path()), opts);
    let mut got = 0;
    // 从收到最后一批算起
    let mut last = Instant::now();
    let failed = loop {
        match scan.next_event(Duration::from_millis(100)) {
            Some(ScanEvent::Batch(b)) => {
                got += b.len();
                last = Instant::now();
            }
            Some(ScanEvent::Failed(e)) => break e,
            Some(other) => panic!("{other:?}"),
            None => {}
        }
    };
    let waited = last.elapsed();
    assert_eq!(failed.kind(), ErrorKind::Timeout);
    assert!(waited <= STALL + Duration::from_secs(1), "卡住后 {waited:?} 才报超时");
    // 手里没凑满一批的可能还没送出
    assert!(got <= 6000 && got + batch > 6000, "卡住之前列出的项应该已经送出：{got}");
    // 等后台的扫描线程放掉目录，再删临时目录
    drop(scan);
    wait_until("临时目录能删掉", || std::fs::remove_dir_all(dir.path()).is_ok() || !dir.path().exists());
}

/// 同一个目标上，卡住的旧操作完成之前，后来的不会先做：旧的晚到也盖不掉、删不掉新的。
#[test]
fn 卡住的旧操作晚到_不影响同一个目标上后来写成的内容() {
    let (dir, fb, fs) = setup();
    let root = WritableRoot::project_package(dir.path().join("p.shimmer"));
    fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap();
    let [f, other, moved] = ["project.json", "b.json", "c.json"].map(|n| root.join(n).unwrap());
    let long = || Opts::default().timeout(Duration::from_secs(20));
    let read = |p: &shimmer_io::WritablePath| std::fs::read(p.as_path()).unwrap();
    let settle = |t0: Instant| {
        std::thread::sleep((STUCK + Duration::from_millis(500)).saturating_sub(t0.elapsed()));
    };
    fs.write_atomic(&f, b"old".to_vec(), Opts::default()).wait().unwrap();

    // 旧的改名卡住 → 后来的排在它后面，最后留下的是新的
    let t0 = Instant::now();
    fb.add_rule(stuck(BackendOp::Rename));
    timed_out("卡住的写入", fs.write_atomic(&f, b"stale".to_vec(), Opts::default()));
    fs.write_atomic(&f, b"new".to_vec(), long()).wait().unwrap();
    assert_eq!(read(&f), b"new");
    settle(t0);
    assert_eq!(read(&f), b"new", "旧的改名晚到，盖掉了新的");

    // 期限短、等不到前一次的那个按时返回，不再写，不留临时文件；别的目标不用等
    fb.add_rule(stuck(BackendOp::Rename));
    timed_out("卡住的写入", fs.write_atomic(&f, b"slow".to_vec(), Opts::default()));
    timed_out("等不到前一次", fs.write_atomic(&f, b"gave up".to_vec(), Opts::default()));
    within(LIMIT, || fs.write_atomic(&other, b"b".to_vec(), Opts::default()).wait()).unwrap();
    wait_until("卡住的那次落地", || read(&f) == b"slow");
    wait_until("临时文件清掉", || count(root.path()) == 2);
    assert_eq!(read(&f), b"slow");

    // 旧的删除卡住 → 后来写的不会被删掉
    let t0 = Instant::now();
    fb.add_rule(stuck(BackendOp::Remove).path("project.json"));
    timed_out("卡住的删除", fs.remove_file(&f, Opts::default()));
    fs.write_atomic(&f, b"new 2".to_vec(), long()).wait().unwrap();
    settle(t0);
    assert_eq!(read(&f), b"new 2", "旧的删除晚到，删掉了新的");

    // 旧的移动卡住（占着两头）→ 后来写到它目标上的不会被盖掉
    let t0 = Instant::now();
    fb.add_rule(stuck(BackendOp::Rename));
    timed_out("卡住的移动", fs.rename(&other, &moved, Opts::default()));
    fs.write_atomic(&moved, b"new c".to_vec(), long()).wait().unwrap();
    settle(t0);
    assert_eq!(read(&moved), b"new c", "旧的移动晚到，盖掉了新的");
}
