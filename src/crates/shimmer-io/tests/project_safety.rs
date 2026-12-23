//! 编辑不丢（铁律 9）：读失败不能当成"没编辑过"，关闭后的修改不能悄悄丢，存不上要让用户知道。
//!
//! 故障都由 `FaultBackend` 注入；只用程序生成的文件，放在测试自己的临时目录里。
mod common;

use common::{TempDir, bytes};
use shimmer_contract::{
    Engine, FormatVersion,
    project::{PhotoFlag, layout, load_photo_edits},
};
use shimmer_io::{
    ErrorKind, Fs, FsConfig, Library, LibraryConfig, PhotoStatus, Project, ProjectEvent, ProjectScanEvent, ScanOptions,
    SourcePath,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
    project::{OpenErrorCode, ProjectErrorCode},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

fn tone(v: f64) -> String {
    format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}"#)
}

fn find_exposure(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Object(m) => {
            m.get("exposure").and_then(|x| x.as_f64()).or_else(|| m.values().find_map(find_exposure))
        }
        serde_json::Value::Array(a) => a.iter().find_map(find_exposure),
        _ => None,
    }
}

fn exposure(p: &Project, photo: &str) -> Option<f64> {
    find_exposure(&serde_json::to_value(p.document(photo, None).unwrap()).unwrap())
}

fn scan_all(p: &Project) {
    let (tx, rx) = mpsc::channel();
    p.scan(ScanOptions::default(), move |e| {
        let _ = tx.send(e);
    });
    while !matches!(rx.recv_timeout(Duration::from_secs(30)).expect("扫描没有结束"), ProjectScanEvent::Checked { .. })
    {
    }
}

/// 一个建好的项目：照片文件夹、项目目录、两张照片，第一张改过（曝光 0.4）并已关闭。
struct Made {
    dir: TempDir,
    folder: PathBuf,
    /// 改过的那张
    id: String,
    /// 它的编辑文件和内容
    edit: PathBuf,
    before: Vec<u8>,
}

impl Made {
    fn new(name: &str) -> Self {
        let dir = TempDir::new(name);
        // 文件夹名不能含 photos：故障规则按路径里的 photos 匹配项目包里的目录
        let folder = dir.path().join("原图");
        std::fs::create_dir_all(&folder).unwrap();
        for (i, n) in ["A.JPG", "B.JPG"].iter().enumerate() {
            std::fs::write(folder.join(n), bytes(i as u64 + 60, 20_000)).unwrap();
        }
        let p = library(dir.path(), Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&folder)).unwrap();
        scan_all(&p);
        let id = p.summary().photo_ids[0].clone();
        assert!(p.edit(&id, None, &tone(0.4)).unwrap().contains(r#""ok":true"#));
        p.close().unwrap();
        let edit = p.package().join(layout::photo_dir(&id)).join(layout::EDIT_FILE);
        let before = std::fs::read(&edit).expect("改过的照片应当有编辑文件");
        Self { dir, folder, id, edit, before }
    }

    fn unchanged(&self, when: &str) {
        assert_eq!(std::fs::read(&self.edit).unwrap(), self.before, "{when}：原来的编辑文件被改动了");
    }
}

fn library(work: &Path, fs: Fs) -> Library {
    library_with(work, fs, Duration::from_millis(200))
}

fn library_with(work: &Path, fs: Fs, autosave: Duration) -> Library {
    let mut cfg = LibraryConfig::new(work.join("projects"), "test");
    cfg.autosave_delay = autosave;
    Library::new(fs, cfg)
}

/// 写编辑文件很慢的库；自动保存的间隔很长，所以只有关闭（或 `flush`）会写。
fn slow_library(m: &Made) -> (Arc<FaultBackend>, Library) {
    let fb = Arc::new(FaultBackend::default());
    fb.add_rule(
        Rule::new(Fault::Delay(Duration::from_millis(1500))).ops(&[BackendOp::WriteNew]).path(layout::EDIT_FILE),
    );
    let lib = library_with(m.dir.path(), Fs::with_backend(fb.clone(), FsConfig::default()), Duration::from_secs(600));
    (fb, lib)
}

/// 等到编辑文件开始写（正卡在注入的延迟里）。
fn wait_writing(fb: &FaultBackend) {
    let t0 = Instant::now();
    while !fb.accesses().iter().any(|a| a.op == BackendOp::WriteNew && a.path.to_string_lossy().contains("edit.json")) {
        assert!(t0.elapsed() < Duration::from_secs(30), "没有开始写");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn saved_exposure(edit: &Path) -> Option<f64> {
    let f = load_photo_edits(&std::fs::read_to_string(edit).unwrap()).expect("编辑文件读不出").value;
    find_exposure(&serde_json::to_value(&f.variants[0].document).unwrap())
}

fn is_read_only(reply: &str) -> bool {
    let v: serde_json::Value = serde_json::from_str(reply).unwrap();
    v["ok"] == false && v["error"]["code"] == "readOnly"
}

/// 打开项目时列不了 `photos/`（哪些照片编辑过）：不能当成"都没编辑过"——那样一改就把原来的编辑整个盖掉。
#[test]
fn 列不了照片编辑目录时打不开_原来的编辑不变() {
    let m = Made::new("list-photos");
    let cases = [
        ("超时", Rule::new(Fault::Fail(io::ErrorKind::TimedOut)), BackendOp::ReadDir, ErrorKind::Timeout),
        ("卡住", Rule::new(Fault::Delay(Duration::from_secs(5))), BackendOp::ReadDir, ErrorKind::Timeout),
        (
            "权限拒绝",
            Rule::new(Fault::Fail(io::ErrorKind::PermissionDenied)),
            BackendOp::ReadDir,
            ErrorKind::PermissionDenied,
        ),
        ("掉线", Rule::new(Fault::Fail(io::ErrorKind::ConnectionReset)), BackendOp::ReadDir, ErrorKind::Offline),
        (
            "列到一半掉线",
            Rule::new(Fault::Fail(io::ErrorKind::ConnectionReset)),
            BackendOp::ReadDirNext,
            ErrorKind::Offline,
        ),
    ];
    for (what, rule, op, want) in cases {
        let fb = Arc::new(FaultBackend::default());
        // 期限 2 秒："卡住"那一条要等满它；其他操作都是本机毫秒级
        let cfg = FsConfig { default_timeout: Duration::from_secs(2), ..FsConfig::default() };
        let lib = library(m.dir.path(), Fs::with_backend(fb.clone(), cfg));
        fb.add_rule(rule.ops(&[op]).path("photos"));
        let r = lib.open_folder(&SourcePath::new(&m.folder));
        if let Ok(p) = &r {
            // 修正前走到这里：打开成功，照片看上去没编辑过，一改就盖掉
            fb.clear_rules();
            let _ = p.edit(&m.id, None, &tone(0.9));
            p.close().unwrap();
        }
        m.unchanged(what);
        let e = r.expect_err("列不了照片编辑目录时应当打不开");
        assert_eq!(e.code, OpenErrorCode::Io, "{what}");
        assert_eq!(e.io.as_ref().map(|x| x.kind), Some(want), "{what}");
        assert!(e.message.contains(want.label()), "{what}：{}", e.message);
        // 恢复之后照常打开，编辑还在；上一次失败没有占着锁
        fb.clear_rules();
        let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
        assert!(p.read_only().is_none(), "{what}：打不开时没有放掉项目锁");
        assert_eq!(exposure(&p, &m.id), Some(0.4), "{what}");
        p.close().unwrap();
        m.unchanged(what);
    }
}

/// 编辑文件本身读不了：这张照片报错、改不了，不覆盖；恢复后照常。
#[test]
fn 读不了编辑文件时这张照片报错_不覆盖_恢复后照常() {
    let m = Made::new("read-edit");
    let fb = Arc::new(FaultBackend::default());
    let lib = library(m.dir.path(), Fs::with_backend(fb.clone(), FsConfig::default()));
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    for (kind, want) in [
        (io::ErrorKind::TimedOut, ErrorKind::Timeout),
        (io::ErrorKind::PermissionDenied, ErrorKind::PermissionDenied),
        (io::ErrorKind::ConnectionReset, ErrorKind::Offline),
    ] {
        fb.add_rule(Rule::new(Fault::Fail(kind)).ops(&[BackendOp::OpenRead]).path(layout::EDIT_FILE));
        let e = p.edit(&m.id, None, &tone(0.9)).expect_err("读不了编辑文件时不能改");
        assert_eq!((e.code, e.io.map(|x| x.kind)), (ProjectErrorCode::Io, Some(want)));
        for for_edit in [true, false] {
            assert_eq!(p.engine(&m.id, "v1", for_edit).unwrap_err().code, ProjectErrorCode::Io);
        }
        assert_eq!(p.create_variant(&m.id, None, None).unwrap_err().code, ProjectErrorCode::Io);
        fb.clear_rules();
    }
    p.flush().unwrap();
    m.unchanged("读不了编辑文件");
    assert_eq!(exposure(&p, &m.id), Some(0.4), "恢复后读到原来的编辑");
    p.close().unwrap();
}

/// 项目包所在的盘被拔掉时，系统对里面的每个文件都报"不存在"。这不等于"没编辑过"：
/// 当成空白来改的话，盘插回来后自动保存会把原来的编辑盖掉。
#[test]
fn 整个项目包暂时不见时不当成没编辑过() {
    let m = Made::new("pkg-gone");
    let fb = Arc::new(FaultBackend::default());
    let lib = library(m.dir.path(), Fs::with_backend(fb.clone(), FsConfig::default()));
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::NotFound)).path(".shimmer"));
    let r = p.edit(&m.id, None, &tone(0.9));
    // 盘回来了
    fb.clear_rules();
    p.close().unwrap();
    m.unchanged("项目包暂时不见");
    let e = r.expect_err("项目包不见时不能改");
    assert_eq!((e.code, e.io.map(|x| x.kind)), (ProjectErrorCode::Io, Some(ErrorKind::Offline)));

    // 打开时也一样：项目描述、照片编辑目录只是一时打不开，目录里其实有
    let project_json = p.package().join(layout::PROJECT_FILE);
    let project_before = std::fs::read(&project_json).unwrap();
    for (op, path) in [(BackendOp::OpenRead, layout::PROJECT_FILE), (BackendOp::ReadDir, "photos")] {
        fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::NotFound)).ops(&[op]).path(path));
        let r = lib.open_folder(&SourcePath::new(&m.folder));
        fb.clear_rules();
        if let Ok(p) = &r {
            let _ = p.edit(&m.id, None, &tone(0.9));
            p.close().unwrap();
        }
        assert_eq!(std::fs::read(&project_json).unwrap(), project_before, "{path}：项目描述被盖掉了");
        m.unchanged(path);
        assert_eq!(r.expect_err("目录里有却打不开，应当报错").code, OpenErrorCode::Io, "{path}");
    }
}

/// 两处同时关闭：后来的等先来的写完才返回；正在关闭时的修改得到明确的错误。
#[test]
fn 同时关闭时后来的等先来的写完_关闭中的修改被拒绝() {
    let m = Made::new("close-twice");
    let (fb, lib) = slow_library(&m);
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(p.edit(&m.id, None, &tone(0.7)).unwrap().contains(r#""ok":true"#));
    let first = {
        let p = p.clone();
        std::thread::spawn(move || p.close().unwrap())
    };
    wait_writing(&fb);
    m.unchanged("还没写完");
    assert!(!p.is_closed());
    assert!(is_read_only(&p.edit(&m.id, None, &tone(0.9)).unwrap()), "正在关闭时不能再改");
    assert_eq!(p.set_rating(&m.id, 3).unwrap_err().code, ProjectErrorCode::ReadOnly);
    p.close().unwrap();
    // 修正前第二次关闭马上返回，这时还没写上
    assert_eq!(saved_exposure(&m.edit), Some(0.7), "close 返回时改动应当已经写完");
    assert!(p.is_closed());
    first.join().unwrap();
    // 项目锁也已经放掉：另一个实例能写
    let other = library(m.dir.path(), Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(other.read_only().is_none());
    assert_eq!(exposure(&other, &m.id), Some(0.7));
}

/// 关闭还没写完时又打开同一个项目：等写完再开，拿到写好的内容，不会被自己的锁挡成只读。
#[test]
fn 正在关闭时重新打开_等写完_能改() {
    let m = Made::new("reopen-closing");
    let (fb, lib) = slow_library(&m);
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(p.edit(&m.id, None, &tone(0.7)).unwrap().contains(r#""ok":true"#));
    let first = std::thread::spawn(move || p.close().unwrap());
    wait_writing(&fb);
    let again = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(again.read_only().is_none(), "{:?}", again.read_only());
    assert_eq!(exposure(&again, &m.id), Some(0.7));
    first.join().unwrap();
}

/// 关闭之后的修改不会再保存，所以都要返回错误，不能返回成功。
#[test]
fn 关闭之后的修改都返回只读错误_磁盘不变() {
    let m = Made::new("after-close");
    let p = library(m.dir.path(), Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&m.folder)).unwrap();
    // 先用过一次，文档已经在内存里
    assert_eq!(exposure(&p, &m.id), Some(0.4));
    let v2 = p.create_variant(&m.id, None, None).unwrap().id;
    p.close().unwrap();
    let edit = std::fs::read(&m.edit).unwrap();
    let project = std::fs::read(p.package().join(layout::PROJECT_FILE)).unwrap();

    let other = p.summary().photo_ids.into_iter().find(|x| *x != m.id).unwrap();
    for photo in [&m.id, &other] {
        for cmd in
            [tone(0.9), r#"{"cmd":"undo"}"#.to_owned(), format!(r#"{{"cmd":"batch","commands":[{}]}}"#, tone(0.9))]
        {
            assert!(is_read_only(&p.edit(photo, Some("v1"), &cmd).unwrap()), "{cmd}");
        }
        assert_eq!(p.set_rating(photo, 5).unwrap_err().code, ProjectErrorCode::ReadOnly);
        assert_eq!(p.set_flag(photo, PhotoFlag::Pick).unwrap_err().code, ProjectErrorCode::ReadOnly);
        assert_eq!(p.create_variant(photo, None, None).unwrap_err().code, ProjectErrorCode::ReadOnly);
        assert_eq!(p.rename_variant(photo, "v1", "改名").unwrap_err().code, ProjectErrorCode::ReadOnly);
        assert_eq!(p.engine(photo, "v1", true).unwrap_err().code, ProjectErrorCode::ReadOnly);
        assert_eq!(p.accept_replacement(photo).unwrap_err().code, ProjectErrorCode::ReadOnly);
    }
    assert_eq!(p.delete_variant(&m.id, &v2).unwrap_err().code, ProjectErrorCode::ReadOnly);
    assert_eq!(p.set_active_variant(&m.id, "v1").unwrap_err().code, ProjectErrorCode::ReadOnly);
    // 看照样可以
    assert!(p.edit(&m.id, Some("v1"), r#"{"cmd":"getDocument"}"#).unwrap().contains(r#""ok":true"#));
    assert_eq!(
        p.document(&m.id, Some("v1")).map(|d| find_exposure(&serde_json::to_value(d).unwrap())).unwrap(),
        Some(0.4)
    );
    p.flush().unwrap();
    p.close().unwrap();
    assert_eq!(std::fs::read(&m.edit).unwrap(), edit);
    assert_eq!(std::fs::read(p.package().join(layout::PROJECT_FILE)).unwrap(), project);
}

/// 一边改一边关：返回成功的最后一次修改一定在磁盘上，没赶上的一定返回了错误。
#[test]
fn 边改边关闭_返回成功的都已写盘() {
    let m = Made::new("edit-while-closing");
    let lib = library(m.dir.path(), Fs::new(FsConfig::default()));
    for round in 0..10 {
        let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
        let (tx, rx) = mpsc::channel();
        let editor = {
            let (p, id) = (p.clone(), m.id.clone());
            std::thread::spawn(move || {
                let mut last = 0;
                for n in 1u32.. {
                    let r = p.edit(&id, None, &tone(f64::from(n) / 100_000.0)).unwrap();
                    if is_read_only(&r) {
                        return last;
                    }
                    assert!(r.contains(r#""ok":true"#), "{r}");
                    last = n;
                    let _ = tx.send(());
                }
                unreachable!()
            })
        };
        for _ in 0..=round * 3 {
            rx.recv().unwrap();
        }
        p.close().unwrap();
        let last = editor.join().unwrap();
        let saved = (saved_exposure(&m.edit).unwrap() * 100_000.0).round() as u32;
        assert_eq!(saved, last, "第 {round} 轮");
    }
}

/// 内容不合契约（不应发生）时没有写盘：要发事件让用户知道，不能只记日志；改动留着，不反复自动重试。
#[test]
fn 内容不合契约没有写盘时发出保存失败_改好后写成() {
    let m = Made::new("rejected");
    let p = library(m.dir.path(), Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&m.folder)).unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    p.on_event(move |e| {
        if matches!(e, ProjectEvent::SaveFailed { .. } | ProjectEvent::SaveRecovered { .. }) {
            let _ = tx.lock().unwrap().send(e);
        }
    });
    let engine = p.engine(&m.id, "v1", true).unwrap();
    let good = {
        let mut g = engine.lock().unwrap();
        let good = g.document().clone();
        let mut bad = good.clone();
        bad.format_version = FormatVersion::new(9, 0);
        *g = Engine::from_document(g.registry().clone(), bad);
        good
    };
    p.mark_edited(&m.id);
    match rx.recv_timeout(Duration::from_secs(10)).expect("没有写盘却没有通知") {
        ProjectEvent::SaveFailed { error, .. } => assert_eq!(error.kind, ErrorKind::Other),
        e => panic!("{e:?}"),
    }
    m.unchanged("内容不合契约");
    assert!(p.has_unsaved(), "没存上的改动还算未保存");
    assert!(p.flush().is_err(), "还是不合契约：flush 报错");
    assert!(matches!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), ProjectEvent::SaveFailed { .. }));
    m.unchanged("内容不合契约");

    {
        let mut g = engine.lock().unwrap();
        *g = Engine::from_document(g.registry().clone(), good);
        assert!(g.handle_json(&tone(0.6)).contains(r#""ok":true"#));
    }
    p.mark_edited(&m.id);
    assert!(matches!(rx.recv_timeout(Duration::from_secs(10)).expect("应当恢复"), ProjectEvent::SaveRecovered { .. }));
    assert!(!p.has_unsaved());
    assert_eq!(saved_exposure(&m.edit), Some(0.6));
}

/// 扫描线程拿着最后一份项目时：收到 `checked` 就说明它已经放手——改动写完了、项目锁放掉了。
#[test]
fn 收到核对完时扫描线程已经放掉项目() {
    let m = Made::new("scan-release");
    let p = library_with(m.dir.path(), Fs::new(FsConfig::default()), Duration::from_secs(600))
        .open_folder(&SourcePath::new(&m.folder))
        .unwrap();
    assert!(p.edit(&m.id, None, &tone(0.8)).unwrap().contains(r#""ok":true"#));
    let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
    let (tx, rx) = mpsc::channel();
    let (work, folder, edit) = (m.dir.path().to_path_buf(), m.folder.clone(), m.edit.clone());
    let mut first = true;
    p.scan(ScanOptions::default(), move |e| {
        if std::mem::take(&mut first) {
            // 等主线程放掉它那份，这样扫描线程拿着的就是最后一份
            dropped_rx.recv().unwrap();
        }
        if matches!(e, ProjectScanEvent::Checked { .. }) {
            let saved = saved_exposure(&edit);
            let other = library(&work, Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&folder)).unwrap();
            let _ = tx.send((saved, other.read_only().is_none()));
        }
    });
    drop(p);
    dropped_tx.send(()).unwrap();
    let (saved, writable) = rx.recv_timeout(Duration::from_secs(30)).expect("扫描没有结束");
    assert_eq!(saved, Some(0.8), "改动应当已经写盘");
    assert!(writable, "项目锁应当已经放掉");
}

/// 列目录时没拿到一张照片的大小和修改时间（记成 0 和空）：核对时补上，不能报"被替换"。
#[test]
fn 加入时没拿到大小和时间的照片_核对后补上_不算被替换() {
    let m = Made::new("no-metadata");
    let pkg = library(m.dir.path(), Fs::new(FsConfig::default()))
        .package_for_folder(&SourcePath::new(&m.folder), 0)
        .join(layout::PROJECT_FILE);
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&pkg).unwrap()).unwrap();
    v["photos"][0]["fingerprint"] = serde_json::to_value(shimmer_io::fingerprint::pending(0, String::new())).unwrap();
    std::fs::write(&pkg, v.to_string()).unwrap();

    let p = library(m.dir.path(), Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&m.folder)).unwrap();
    scan_all(&p);
    let ids = p.summary().photo_ids;
    assert_eq!(p.describe(&ids).iter().map(|v| v.status).collect::<Vec<_>>(), [PhotoStatus::Ok; 2]);
    let fp = &p.project_file().photos[0].fingerprint;
    assert_eq!((fp.size, fp.quick_hash.len()), (20_000, 32));
}

/// 关闭时写不进去：调用方拿到哪些内容没写成、为什么；项目还开着、内容还在、还能改；盘好了之后再关就写成。
#[test]
fn 关闭时写不进去_返回没写成的内容_项目还开着_能再关() {
    let m = Made::new("close-fails");
    let fb = Arc::new(FaultBackend::default());
    let lib = library_with(m.dir.path(), Fs::with_backend(fb.clone(), FsConfig::default()), Duration::from_millis(50));
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    p.on_event(move |e| _ = tx.lock().unwrap().send(e));
    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::StorageFull)).ops(&[BackendOp::WriteNew]));
    assert!(p.edit(&m.id, None, &tone(0.7)).unwrap().contains(r#""ok":true"#));
    p.set_rating(&m.id, 4).unwrap();

    for _ in 0..2 {
        let e = p.close().expect_err("磁盘满时关闭应当报错");
        assert_eq!((e.project_id.as_str(), e.unsaved_project), (p.id(), true));
        assert_eq!(e.unsaved_photos, std::slice::from_ref(&m.id));
        assert_eq!(e.error.kind, ErrorKind::DiskFull);
        let text = e.to_string();
        assert!(text.contains("磁盘满") && !text.contains("shimmer"), "可以写日志，不带路径：{text}");
        assert_eq!((p.is_closing(), p.is_closed()), (false, false));
        m.unchanged("没写成");
    }
    assert!(rx.try_iter().any(|e| matches!(e, ProjectEvent::SaveFailed { .. })), "界面应当收到保存失败");
    // 还能改；项目锁还拿着；再打开是同一个
    assert!(p.edit(&m.id, None, &tone(0.8)).unwrap().contains(r#""ok":true"#));
    let other = library(m.dir.path(), Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(other.read_only().is_some(), "项目还开着，别的实例只能看");
    other.close().unwrap();
    assert_eq!(exposure(&lib.open_folder(&SourcePath::new(&m.folder)).unwrap(), &m.id), Some(0.8));

    // 盘好了：自动保存接着重试（关闭失败后它还在跑），不用用户再改
    fb.clear_rules();
    let t0 = Instant::now();
    while !rx.try_iter().any(|e| matches!(e, ProjectEvent::SaveRecovered { .. })) {
        assert!(t0.elapsed() < Duration::from_secs(20), "关闭失败后自动保存没有接着重试");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(saved_exposure(&m.edit), Some(0.8));
    assert!(p.edit(&m.id, None, &tone(0.9)).unwrap().contains(r#""ok":true"#));
    p.close().unwrap();
    assert!(p.is_closed());
    assert_eq!(saved_exposure(&m.edit), Some(0.9));
    let again = library(m.dir.path(), Fs::new(FsConfig::default())).open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(again.read_only().is_none());
    assert_eq!(again.describe(std::slice::from_ref(&m.id))[0].rating, 4);
}

/// 用户决定放弃：不管写没写成都关掉，返回丢了什么；磁盘上还是原来的，项目锁放掉。
#[test]
fn 放弃没写成的改动也能关掉_返回丢了什么() {
    let m = Made::new("close-anyway");
    let fb = Arc::new(FaultBackend::default());
    let lib = library_with(m.dir.path(), Fs::with_backend(fb.clone(), FsConfig::default()), Duration::from_secs(600));
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::StorageFull)).ops(&[BackendOp::WriteNew]).path(layout::EDIT_FILE));
    assert!(p.edit(&m.id, None, &tone(0.7)).unwrap().contains(r#""ok":true"#));
    let e = p.close_anyway().expect_err("应当说明丢了什么");
    assert_eq!((e.unsaved_project, e.unsaved_photos), (false, vec![m.id.clone()]));
    assert_eq!((p.is_closing(), p.is_closed()), (false, true));
    assert!(is_read_only(&p.edit(&m.id, None, &tone(0.9)).unwrap()));
    m.unchanged("放弃");
    fb.clear_rules();
    let again = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(again.read_only().is_none());
    assert_eq!(exposure(&again, &m.id), Some(0.4));
}

/// `is_closing` 只在关闭进行中为真；关闭失败的那段时间里来打开的，拿到还开着的那一个。
#[test]
fn 正在关闭看得出来_关不成时打开的一方拿到还开着的项目() {
    let m = Made::new("is-closing");
    let (fb, lib) = slow_library(&m);
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert_eq!((p.is_closing(), p.is_closed()), (false, false));
    assert!(p.edit(&m.id, None, &tone(0.7)).unwrap().contains(r#""ok":true"#));
    // 慢 1.5 秒之后报磁盘满：延迟和报错是先后两步
    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::StorageFull)).ops(&[BackendOp::Rename]).path(layout::EDIT_FILE));
    let failing = {
        let p = p.clone();
        std::thread::spawn(move || p.close())
    };
    wait_writing(&fb);
    assert_eq!((p.is_closing(), p.is_closed()), (true, false));
    let same = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(failing.join().unwrap().is_err());
    assert_eq!((same.is_closing(), same.is_closed(), same.read_only().is_none()), (false, false, true));
    assert_eq!(exposure(&same, &m.id), Some(0.7), "没写成的内容还在");
    m.unchanged("没写成");

    fb.clear_rules();
    let (fb, closing) = (fb, p.clone());
    fb.clear_accesses();
    fb.add_rule(Rule::new(Fault::Delay(Duration::from_millis(500))).ops(&[BackendOp::WriteNew]));
    let t = std::thread::spawn(move || closing.close());
    wait_writing(&fb);
    assert!(p.is_closing() && same.is_closing(), "克隆看到的一样");
    t.join().unwrap().unwrap();
    assert_eq!((p.is_closing(), p.is_closed()), (false, true));
    assert_eq!(saved_exposure(&m.edit), Some(0.7));
}

/// 改名卡在系统里时放弃关闭：那次改名以后还会落地，所以项目锁等它结束才放，下一个持有者写的不会被它盖掉。
/// （下一个持有者打开时会清掉遗留的临时文件，多半能让旧的改名落空；这里让它清不掉，只靠项目锁。）
#[test]
fn 改名卡住时放弃关闭_等它落地才放项目锁() {
    let m = Made::new("late-after-close");
    let fb = Arc::new(FaultBackend::default());
    let cfg = FsConfig { default_timeout: Duration::from_secs(1), ..FsConfig::default() };
    let lib = library_with(m.dir.path(), Fs::with_backend(fb.clone(), cfg), Duration::from_secs(600));
    let p = lib.open_folder(&SourcePath::new(&m.folder)).unwrap();
    assert!(p.edit(&m.id, None, &tone(0.7)).unwrap().contains(r#""ok":true"#));
    fb.add_rule(
        Rule::new(Fault::Delay(Duration::from_secs(6))).ops(&[BackendOp::Rename]).path(layout::EDIT_FILE).times(1),
    );
    assert_eq!(p.close_anyway().unwrap_err().error.kind, ErrorKind::Timeout);
    m.unchanged("还没落地");
    let elsewhere = || {
        let fb = Arc::new(FaultBackend::default());
        let denied = Rule::new(Fault::Fail(io::ErrorKind::PermissionDenied));
        fb.add_rule(denied.ops(&[BackendOp::Remove]).path(shimmer_io::TEMP_SUFFIX));
        library(m.dir.path(), Fs::with_backend(fb, FsConfig::default())).open_folder(&SourcePath::new(&m.folder))
    };
    let other = elsewhere().unwrap();
    assert!(other.read_only().is_some(), "旧的改名还没落地，别的实例还不能写");
    other.close().unwrap();
    let e = lib.open_folder(&SourcePath::new(&m.folder)).expect_err("同一个进程里也先不给打开");
    assert_eq!((e.code, e.io.map(|x| x.kind)), (OpenErrorCode::Io, Some(ErrorKind::Timeout)));

    let t0 = Instant::now();
    let next = loop {
        let q = elsewhere().unwrap();
        if q.read_only().is_none() {
            break q;
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "一直没有放掉项目锁");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(saved_exposure(&m.edit), Some(0.7), "放锁时那次改名已经落地");
    assert!(next.edit(&m.id, None, &tone(0.9)).unwrap().contains(r#""ok":true"#));
    next.close().unwrap();
    assert_eq!(saved_exposure(&m.edit), Some(0.9));
}
