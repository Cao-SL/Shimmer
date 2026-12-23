//! 同一个项目在本进程里重复打开、旧的写入晚到时，编辑不丢（IO-20261216-02 第二轮）。
//!
//! 故障都由 `FaultBackend` 注入；只用程序生成的文件，放在测试自己的临时目录里。
mod common;

use common::{TempDir, bytes};
use shimmer_contract::project::{layout, load_photo_edits};
use shimmer_io::{
    ErrorKind, Fs, FsConfig, Library, LibraryConfig, Project, ProjectScanEvent, ScanOptions, SourcePath,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Barrier, mpsc},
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

fn set(p: &Project, photo: &str, v: f64) {
    let r = p.edit(photo, None, &tone(v)).unwrap();
    assert!(r.contains(r#""ok":true"#), "{r}");
}

fn saved(edit: &Path) -> Option<f64> {
    let f = load_photo_edits(&std::fs::read_to_string(edit).unwrap()).expect("编辑文件读不出").value;
    find_exposure(&serde_json::to_value(&f.variants[0].document).unwrap())
}

fn fault_fs(timeout: Duration) -> (Arc<FaultBackend>, Fs) {
    let fb = Arc::new(FaultBackend::default());
    let fs = Fs::with_backend(fb.clone(), FsConfig { default_timeout: timeout, ..FsConfig::default() });
    (fb, fs)
}

/// 自动保存的间隔很长：只有 `flush`、关闭会写。
fn library(projects: &Path, fs: Fs) -> Library {
    let mut cfg = LibraryConfig::new(projects, "test");
    cfg.autosave_delay = Duration::from_secs(600);
    Library::new(fs, cfg)
}

fn photo_folder(work: &Path) -> PathBuf {
    let folder = work.join("原图");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("A.JPG"), bytes(7, 20_000)).unwrap();
    folder
}

/// 扫描一遍，返回照片编号。
fn scan(p: &Project) -> String {
    let (tx, rx) = mpsc::channel();
    p.scan(ScanOptions::default(), move |e| {
        let _ = tx.send(e);
    });
    while !matches!(rx.recv_timeout(Duration::from_secs(30)).expect("扫描没有结束"), ProjectScanEvent::Checked { .. })
    {
    }
    p.summary().photo_ids[0].clone()
}

fn edit_file(p: &Project, id: &str) -> PathBuf {
    p.package().join(layout::photo_dir(id)).join(layout::EDIT_FILE)
}

/// 两处同时第一次打开同一个项目：得到同一个、都能改；修正前后一个被自己进程的项目锁挡成只读。
#[test]
fn 同时第一次打开同一个项目_得到同一个_都能改() {
    let dir = TempDir::new("open-twice");
    let folder = photo_folder(dir.path());
    // 第一轮连项目包都还没有，之后的几轮是已有的项目
    for round in 0..4 {
        let (fb, fs) = fault_fs(Duration::from_secs(15));
        // 打开的中途停一下，两处一定重叠
        let slow = Rule::new(Fault::Delay(Duration::from_millis(300)));
        fb.add_rule(slow.ops(&[BackendOp::OpenRead]).path(layout::PROJECT_FILE));
        let lib = library(&dir.path().join("projects"), fs);
        let start = Arc::new(Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let (lib, folder, start) = (lib.clone(), SourcePath::new(&folder), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    lib.open_folder(&folder).unwrap()
                })
            })
            .collect();
        let both: Vec<Project> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        for p in &both {
            assert!(p.read_only().is_none(), "第 {round} 轮：{:?}", p.read_only());
        }
        let id = scan(&both[0]);
        let v = 0.1 * f64::from(round + 1);
        set(&both[0], &id, v);
        assert_eq!(exposure(&both[1], &id), Some(v), "第 {round} 轮：应当是同一个项目");
        let _ = both[1].close();
        assert!(both[0].is_closed());
        assert_eq!(saved(&edit_file(&both[0], &id)), Some(v));
    }
}

/// 改名卡住、调用方拿到超时之后又改了一次：旧的改名晚到，不能把新的内容盖掉。
#[test]
fn 卡住的旧改名晚到_不盖掉后来写成的编辑() {
    const STUCK: Duration = Duration::from_secs(3);
    let dir = TempDir::new("late-rename");
    let folder = photo_folder(dir.path());
    let (fb, fs) = fault_fs(Duration::from_secs(1));
    let p = library(&dir.path().join("projects"), fs).open_folder(&SourcePath::new(&folder)).unwrap();
    let id = scan(&p);
    set(&p, &id, 0.1);
    p.flush().unwrap();

    fb.add_rule(Rule::new(Fault::Delay(STUCK)).ops(&[BackendOp::Rename]).path(layout::EDIT_FILE).times(1));
    let t0 = Instant::now();
    set(&p, &id, 0.5);
    assert_eq!(p.flush().unwrap_err().kind(), ErrorKind::Timeout);
    set(&p, &id, 0.9);
    // 自动保存失败后隔一会儿再试，这里直接反复试到写成
    while let Err(e) = p.flush() {
        assert_eq!(e.kind(), ErrorKind::Timeout);
        assert!(t0.elapsed() < Duration::from_secs(30), "一直写不进去");
    }
    let edit = edit_file(&p, &id);
    assert_eq!(saved(&edit), Some(0.9));
    // 等卡住的那次一定已经落地
    std::thread::sleep((STUCK + Duration::from_millis(500)).saturating_sub(t0.elapsed()));
    assert_eq!(saved(&edit), Some(0.9), "旧的改名晚到，盖掉了后来写成的编辑");
    let _ = p.close();
    assert_eq!(saved(&edit), Some(0.9));
}

/// 改了项目存放位置（换一个 `Library`，文件访问层还是同一个）之后，再打开正开着的项目：
/// 得到正开着的那一个，能改；不会被自己的项目锁挡成只读，也不会在新位置另建一个。
#[test]
fn 改了存放位置后再打开正开着的项目_还是同一个_能改() {
    let dir = TempDir::new("moved-projects");
    let folder = SourcePath::new(photo_folder(dir.path()));
    let (_, fs) = fault_fs(Duration::from_secs(15));
    let old = library(&dir.path().join("projects"), fs.clone());
    let p = old.open_folder(&folder).unwrap();
    let id = scan(&p);
    set(&p, &id, 0.3);

    let new_dir = dir.path().join("新位置");
    let new = library(&new_dir, fs);
    // 按文件夹打开；按项目包打开（界面从本机记录里查到老位置时走这条）
    let by_folder = new.open_folder(&folder).unwrap();
    let by_package = new.open_project(p.package()).unwrap();
    for (what, q) in [("按文件夹", &by_folder), ("按项目包", &by_package)] {
        assert_eq!(q.id(), p.id(), "{what}");
        assert!(q.read_only().is_none(), "{what}：{:?}", q.read_only());
        assert_eq!(exposure(q, &id), Some(0.3), "{what}：应当看得到还没写盘的改动");
    }
    assert!(!new_dir.exists(), "没有在新位置另建项目");
    set(&by_folder, &id, 0.6);
    let edit = edit_file(&p, &id);
    let _ = p.close();
    assert_eq!(saved(&edit), Some(0.6));

    // 关掉之后就按新位置来（老位置的项目由调用方按记录去找）
    let fresh = new.open_folder(&folder).unwrap();
    assert_eq!(fresh.package().parent(), Some(new_dir.as_path()));
    let _ = fresh.close();
}

/// 最后一份刚被丢掉、还在收尾写盘时又打开：等它写完，拿到写好的内容，能改。
#[test]
fn 丢掉最后一份还在写盘时重新打开_等写完_能改() {
    let dir = TempDir::new("reopen-dropping");
    let folder = SourcePath::new(photo_folder(dir.path()));
    let (fb, fs) = fault_fs(Duration::from_secs(15));
    let lib = library(&dir.path().join("projects"), fs);
    let p = lib.open_folder(&folder).unwrap();
    let id = scan(&p);
    p.flush().unwrap();
    set(&p, &id, 0.7);
    fb.clear_accesses();
    fb.add_rule(
        Rule::new(Fault::Delay(Duration::from_millis(1000))).ops(&[BackendOp::WriteNew]).path(layout::EDIT_FILE),
    );
    let dropping = std::thread::spawn(move || drop(p));
    let t0 = Instant::now();
    while !fb.accesses().iter().any(|a| a.op == BackendOp::WriteNew) {
        assert!(t0.elapsed() < Duration::from_secs(30), "没有开始写");
        std::thread::sleep(Duration::from_millis(1));
    }
    let again = lib.open_folder(&folder).unwrap();
    assert!(again.read_only().is_none(), "{:?}", again.read_only());
    assert_eq!(exposure(&again, &id), Some(0.7));
    dropping.join().unwrap();
}
