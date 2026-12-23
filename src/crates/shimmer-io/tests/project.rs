//! 项目包：V1 打开文件夹和照片、V6 多种修法、V8 版本与不认识的文件、项目锁下的只读、自动保存、
//! 扫描核对照片状态，以及计划 3.4 的边界情况。V2（强制结束）在 `autosave_kill.rs`。
//!
//! 只用程序生成的文件，放在测试自己的临时目录里。
mod common;

use common::{TempDir, bytes, make_photo_folder, snapshot};
use shimmer_contract::project::{PhotoFlag, layout, load_photo_edits, load_project};
use shimmer_io::{
    ErrorKind, Fs, FsConfig, Library, LibraryConfig, PhotoStatus, Project, ProjectEvent, ProjectScanEvent, ScanOptions,
    SourcePath,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
    fingerprint::Identity,
    project::{OpenErrorCode, ProjectErrorCode, ReadOnlyKind},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

fn library(projects: &Path) -> Library {
    let mut cfg = LibraryConfig::new(projects, "test");
    cfg.autosave_delay = Duration::from_millis(200);
    Library::new(Fs::new(FsConfig::default()), cfg)
}

/// 扫描到核对完，返回全部事件。
fn scan_all(p: &Project) -> Vec<ProjectScanEvent> {
    let (tx, rx) = mpsc::channel();
    p.scan(ScanOptions::default(), move |e| {
        let _ = tx.send(e);
    });
    let mut out = Vec::new();
    loop {
        let e = rx.recv_timeout(Duration::from_secs(30)).expect("扫描没有结束");
        let end = matches!(e, ProjectScanEvent::Checked { .. } | ProjectScanEvent::Cancelled);
        out.push(e);
        if end {
            return out;
        }
    }
}

fn scanned_photo_names(events: &[ProjectScanEvent]) -> Vec<String> {
    let mut names: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            ProjectScanEvent::Batch { photos, .. } => Some(photos.iter().map(|p| p.file_name.clone())),
            _ => None,
        })
        .flatten()
        .collect();
    names.sort();
    names
}

fn id_of(p: &Project, name: &str) -> String {
    let ids = p.summary().photo_ids;
    p.describe(&ids).into_iter().find(|v| v.file_name == name).unwrap_or_else(|| panic!("没有 {name}")).id
}

fn tone(v: f64) -> String {
    format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}"#)
}

fn reply_ok(reply: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(reply).unwrap()["ok"].as_bool().unwrap()
}

/// 文档里第一个 `exposure` 参数的值。
fn exposure(p: &Project, photo: &str, variant: Option<&str>) -> Option<f64> {
    fn find(v: &serde_json::Value) -> Option<f64> {
        match v {
            serde_json::Value::Object(m) => {
                m.get("exposure").and_then(|x| x.as_f64()).or_else(|| m.values().find_map(find))
            }
            serde_json::Value::Array(a) => a.iter().find_map(find),
            _ => None,
        }
    }
    find(&serde_json::to_value(p.document(photo, variant).unwrap()).unwrap())
}

fn packages(projects: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(projects)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "shimmer"))
        .collect();
    v.sort();
    v
}

/// 项目包的快照，不含项目锁（锁文件被持有者独占锁住、读不了；心跳文件每 5 秒更新）。
fn package_snapshot(pkg: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn go(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if e.file_name().to_string_lossy().starts_with(shimmer_io::lock::LOCK_FILE) {
                continue;
            }
            if e.file_type().unwrap().is_dir() {
                out.insert(p.strip_prefix(root).unwrap().join(""), Vec::new());
                go(root, &p, out);
            } else {
                out.insert(p.strip_prefix(root).unwrap().to_path_buf(), std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    go(pkg, pkg, &mut out);
    out
}

fn edit_file(p: &Project, photo: &str) -> PathBuf {
    p.package().join(layout::photo_dir(photo)).join(layout::EDIT_FILE)
}

#[test]
fn v1_打开文件夹建立项目_再次打开得到同一个() {
    let dir = TempDir::new("v1-folder");
    let photos = dir.path().join("旅行 照片");
    std::fs::create_dir_all(&photos).unwrap();
    let mut names = make_photo_folder(&photos);
    names.sort();
    let before = snapshot(&photos);
    let projects = dir.path().join("projects");

    let lib = library(&projects);
    let p = lib.open_folder(&SourcePath::new(&photos)).unwrap();
    let s = p.summary();
    assert_eq!(s.name, "旅行 照片");
    assert!(s.read_only.is_none());
    assert_eq!(s.photo_count, 0, "打开时还没扫描");
    let events = scan_all(&p);
    assert_eq!(scanned_photo_names(&events), names);
    let mut others = Vec::new();
    let mut folders = Vec::new();
    for e in &events {
        if let ProjectScanEvent::Batch { folders: f, others: o, .. } = e {
            folders.extend(f.iter().map(|x| x.name.clone()));
            others.extend(o.iter().map(|x| x.name.clone()));
        }
    }
    others.sort();
    assert_eq!(others, vec!["C0001.MP4".to_owned(), "说明.txt".to_owned()]);
    assert_eq!(folders, vec!["子文件夹".to_owned()]);
    let done = events.iter().find_map(|e| match e {
        ProjectScanEvent::Done { photos, added, offline, ignored, .. } => Some((*photos, *added, *offline, *ignored)),
        _ => None,
    });
    assert_eq!(done, Some((6, 6, 0, 2)));
    let checked = events.iter().find_map(|e| match e {
        ProjectScanEvent::Checked { checked, ok, .. } => Some((*checked, *ok)),
        _ => None,
    });
    assert_eq!(checked, Some((6, 6)));
    let ids = {
        let mut v = p.summary().photo_ids;
        v.sort();
        v
    };
    // 核对后指纹有了快速哈希，写进项目描述
    p.close().unwrap();
    let pf = load_project(&std::fs::read_to_string(p.package().join(layout::PROJECT_FILE)).unwrap()).unwrap().value;
    assert!(pf.photos.iter().all(|x| x.fingerprint.quick_hash.len() == 32 && x.fingerprint.modified_at.ends_with('Z')));
    assert!(p.package().join(layout::EXPORTS_FILE).is_file());
    let id = pf.id.clone();
    drop(p);

    // 新的库（相当于重开程序）：同一个项目包、同一个项目、照片编号不变
    let lib2 = library(&projects);
    let p2 = lib2.open_folder(&SourcePath::new(&photos)).unwrap();
    assert_eq!(p2.id(), id);
    let mut ids2 = p2.summary().photo_ids;
    ids2.sort();
    assert_eq!(ids2, ids);
    let events = scan_all(&p2);
    assert!(
        events.iter().any(|e| matches!(e, ProjectScanEvent::Done { added: 0, offline: 0, .. })),
        "再扫描不应有新照片"
    );
    // 路径写法不同（末尾分隔符、大小写）也是同一个
    if matches!(std::env::consts::OS, "windows" | "macos") {
        let upper = PathBuf::from(format!("{}{}", photos.to_string_lossy().to_uppercase(), std::path::MAIN_SEPARATOR));
        assert_eq!(lib2.package_for_folder(&SourcePath::new(&upper), 0), p2.package());
    }
    p2.close().unwrap();
    drop(p2);
    assert_eq!(packages(&projects).len(), 1);
    // 照片文件夹一个字节都没变、一个文件都没多（V4）
    assert_eq!(snapshot(&photos), before);
}

#[test]
fn v1_单张照片进散图项目() {
    let dir = TempDir::new("v1-loose");
    let a = dir.path().join("a").join("IMG_1.JPG");
    let b = dir.path().join("b").join("IMG_1.JPG");
    for (i, f) in [&a, &b].iter().enumerate() {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, bytes(i as u64 + 7, 50_000)).unwrap();
    }
    let txt = dir.path().join("a").join("说明.txt");
    std::fs::write(&txt, "x").unwrap();
    let projects = dir.path().join("projects");
    let lib = library(&projects);
    let p = lib.open_photos(&[SourcePath::new(&a), SourcePath::new(&txt)]).unwrap();
    let s = p.summary();
    assert_eq!(s.name, "散图");
    assert_eq!(s.added.len(), 1, "文本文件不加入");
    let id_a = s.added[0].clone();
    p.close().unwrap();
    drop(p);

    // 再开：a 沿用原来的编号，b（同名、不同文件夹）是另一张
    let lib = library(&projects);
    let p = lib.open_photos(&[SourcePath::new(&a), SourcePath::new(&b)]).unwrap();
    let s = p.summary();
    assert_eq!(s.photo_count, 2);
    assert_eq!(s.added.len(), 1);
    assert_ne!(s.added[0], id_a);
    assert!(s.photo_ids.contains(&id_a));
    assert_eq!(p.package(), lib.loose_package());
    // 散图项目的扫描：逐张核对
    let events = scan_all(&p);
    assert!(events.iter().any(|e| matches!(e, ProjectScanEvent::Checked { checked: 2, ok: 2, .. })));
    p.close().unwrap();
    drop(p);
    assert_eq!(packages(&projects), vec![projects.join("散图.shimmer")]);
}

#[test]
fn 同名文件夹在不同位置是不同的项目_同一进程再开得到同一个() {
    let dir = TempDir::new("same-name");
    let f1 = dir.path().join("一").join("DCIM");
    let f2 = dir.path().join("二").join("DCIM");
    for f in [&f1, &f2] {
        std::fs::create_dir_all(f).unwrap();
        std::fs::write(f.join("IMG_0001.JPG"), bytes(1, 1000)).unwrap();
    }
    let projects = dir.path().join("projects");
    let lib = library(&projects);
    let p1 = lib.open_folder(&SourcePath::new(&f1)).unwrap();
    let p2 = lib.open_folder(&SourcePath::new(&f2)).unwrap();
    assert_ne!(p1.id(), p2.id());
    assert_ne!(p1.package(), p2.package());
    // 同一进程里再打开同一个文件夹：同一个项目，不会被自己的锁挡成只读
    let again = lib.open_folder(&SourcePath::new(&f1)).unwrap();
    assert_eq!(again.id(), p1.id());
    assert!(again.read_only().is_none());
    // 打开项目包本身也是同一个
    let pkg = lib.open_project(p1.package()).unwrap();
    assert_eq!(pkg.id(), p1.id());
    assert_eq!(packages(&projects).len(), 2);
}

#[test]
fn 空文件夹和只有视频的文件夹() {
    let dir = TempDir::new("empty");
    let empty = dir.path().join("空");
    let video = dir.path().join("视频");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&video).unwrap();
    std::fs::write(video.join("C0001.MP4"), bytes(1, 10_000)).unwrap();
    let lib = library(&dir.path().join("projects"));
    let p = lib.open_folder(&SourcePath::new(&empty)).unwrap();
    let ev = scan_all(&p);
    assert!(ev.iter().any(|e| matches!(e, ProjectScanEvent::Done { photos: 0, .. })));
    let p = lib.open_folder(&SourcePath::new(&video)).unwrap();
    let ev = scan_all(&p);
    assert!(ev.iter().any(|e| matches!(e, ProjectScanEvent::Done { photos: 0, listed: 1, .. })));
    // 不是文件夹
    let err = lib.open_folder(&SourcePath::new(video.join("C0001.MP4"))).unwrap_err();
    assert_eq!(err.code, OpenErrorCode::InvalidInput);
}

#[test]
fn v6_多种修法_互不影响() {
    let dir = TempDir::new("v6");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let lib = library(&projects);
    let p = lib.open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    let id = id_of(&p, "IMG_0001.ARW");

    // 新照片只有一种修法 v1
    let v = p.variants(&id).unwrap();
    assert_eq!((v.active.as_str(), v.variants.len(), v.edited), ("v1", 1, false));
    assert!(reply_ok(&p.edit(&id, None, &tone(1.0)).unwrap()));
    // 复制 v1 → v2，改 v2；v1 不受影响
    let v2 = p.create_variant(&id, Some("v1"), None).unwrap();
    assert_eq!((v2.id.as_str(), v2.name.as_str(), v2.edited), ("v2", "修法 2", true));
    assert_eq!(p.variants(&id).unwrap().active, "v2", "新修法成为当前修法");
    assert!(reply_ok(&p.edit(&id, Some("v2"), &tone(-1.0)).unwrap()));
    assert_eq!(exposure(&p, &id, Some("v1")), Some(1.0));
    assert_eq!(exposure(&p, &id, Some("v2")), Some(-1.0));
    // 空白新建 v3，再删掉
    let v3 = p.create_variant(&id, None, Some("黑白".into())).unwrap();
    assert_eq!((v3.id.as_str(), v3.edited), ("v3", false));
    assert_eq!(exposure(&p, &id, Some("v3")), None);
    p.delete_variant(&id, "v3").unwrap();
    assert_eq!(p.variants(&id).unwrap().active, "v1", "删掉当前修法后切到剩下的第一种");
    // 切换、改名；撤销只影响自己那种修法
    p.set_active_variant(&id, "v2").unwrap();
    p.rename_variant(&id, "v2", "暗一点").unwrap();
    assert!(reply_ok(&p.edit(&id, Some("v1"), r#"{"cmd":"undo"}"#).unwrap()));
    assert_eq!(exposure(&p, &id, Some("v1")), None);
    assert_eq!(exposure(&p, &id, Some("v2")), Some(-1.0));
    assert!(reply_ok(&p.edit(&id, Some("v1"), r#"{"cmd":"redo"}"#).unwrap()));
    // 错误情况
    assert_eq!(p.delete_variant(&id, "v9").unwrap_err().code, ProjectErrorCode::UnknownVariant);
    assert_eq!(p.edit(&id, Some("v9"), &tone(0.5)).unwrap_err().code, ProjectErrorCode::UnknownVariant);
    assert_eq!(p.rename_variant(&id, "v1", "  ").unwrap_err().code, ProjectErrorCode::InvalidValue);
    assert_eq!(p.variants("nope").unwrap_err().code, ProjectErrorCode::UnknownPhoto);
    p.delete_variant(&id, "v1").unwrap();
    assert_eq!(p.delete_variant(&id, "v2").unwrap_err().code, ProjectErrorCode::LastVariant);
    // 别的照片没有被写
    let other = id_of(&p, "DSC_0002.NEF");
    p.close().unwrap();
    assert!(!edit_file(&p, &other).exists(), "没改过的照片不写编辑文件");
    drop(p);

    // 重开：修法、名称、当前修法、文档都在
    let p = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    let v = p.variants(&id).unwrap();
    assert_eq!(v.active, "v2");
    assert_eq!(v.variants.iter().map(|x| (x.id.as_str(), x.name.as_str())).collect::<Vec<_>>(), vec![("v2", "暗一点")]);
    assert_eq!(exposure(&p, &id, None), Some(-1.0));
    let view = &p.describe(std::slice::from_ref(&id))[0];
    assert!(view.edited);
    assert_eq!(view.active_variant, "v2");
}

#[test]
fn 星级和旗标_自动保存() {
    let dir = TempDir::new("rating");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let p = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    let id = id_of(&p, "IMG_0001.JPG");
    p.set_rating(&id, 4).unwrap();
    p.set_flag(&id, PhotoFlag::Pick).unwrap();
    assert_eq!(p.set_rating(&id, 6).unwrap_err().code, ProjectErrorCode::InvalidValue);
    assert!(reply_ok(&p.edit(&id, None, &tone(0.25)).unwrap()));
    // 不关闭、不调 flush：等自动保存
    let t0 = Instant::now();
    let path = p.package().join(layout::PROJECT_FILE);
    let ef = edit_file(&p, &id);
    loop {
        let pf = load_project(&std::fs::read_to_string(&path).unwrap()).unwrap().value;
        let saved = pf.photos.iter().any(|x| x.id == id && x.rating == 4 && x.flag == PhotoFlag::Pick);
        if saved && ef.is_file() && !p.has_unsaved() {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(2), "2 秒内应当已经写盘");
        std::thread::sleep(Duration::from_millis(20));
    }
    let edits = load_photo_edits(&std::fs::read_to_string(&ef).unwrap()).unwrap().value;
    assert_eq!(edits.photo_id, id);
    let view = &p.describe(std::slice::from_ref(&id))[0];
    assert_eq!((view.rating, view.flag.clone(), view.format.as_str()), (4, PhotoFlag::Pick, "JPG"));
}

/// 改文件里的 formatVersion，加一个不认识的字段。
fn bump_version(path: &Path, version: &str) {
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["formatVersion"] = serde_json::Value::String(version.into());
    v["futureField"] = serde_json::json!({"x": 1});
    std::fs::write(path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
}

#[test]
fn v8_更新版本的项目描述只读_照片编辑照常() {
    let dir = TempDir::new("v8-project");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let p = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    let id = id_of(&p, "IMG_0001.JPG");
    let pkg = p.package().to_path_buf();
    // 先 close 再动磁盘上的文件：只 drop 不保证是最后一份（见 `Project` 的说明）
    p.close().unwrap();
    drop(p);
    let pj = pkg.join(layout::PROJECT_FILE);
    bump_version(&pj, "1.9");
    let before = std::fs::read(&pj).unwrap();

    let p = library(&projects).open_project(&pkg).unwrap();
    let ro = p.read_only().cloned().expect("应当只读");
    assert_eq!(ro.reason, ReadOnlyKind::NewerVersion);
    assert!(!ro.message.is_empty());
    assert_eq!(p.set_rating(&id, 3).unwrap_err().code, ProjectErrorCode::ReadOnly);
    // 照片的编辑文件是当前版本：照常改、照常保存
    assert!(reply_ok(&p.edit(&id, None, &tone(0.5)).unwrap()));
    scan_all(&p);
    p.close().unwrap();
    assert_eq!(std::fs::read(&pj).unwrap(), before, "更新版本的项目描述不能写回");
    assert!(edit_file(&p, &id).is_file());
    drop(p);

    // 主版本号更大、但当前程序读得出内容：也是只读打开（契约 `编辑文档.md` 第 8 节）
    bump_version(&pj, "9.0");
    let before = std::fs::read(&pj).unwrap();
    let p = library(&projects).open_project(&pkg).unwrap();
    assert_eq!(p.read_only().map(|r| r.reason), Some(ReadOnlyKind::NewerVersion));
    assert_eq!(p.set_rating(&id, 3).unwrap_err().code, ProjectErrorCode::ReadOnly);
    p.close().unwrap();
    assert_eq!(std::fs::read(&pj).unwrap(), before);

    // 读不懂的更新版本（主版本号更大且结构不对）：打不开，说明是版本不支持，不改文件
    std::fs::write(&pj, r#"{"format":"shimmer.project","formatVersion":"9.0","whatever":true}"#).unwrap();
    let before = std::fs::read(&pj).unwrap();
    let err = library(&projects).open_project(&pkg).unwrap_err();
    assert_eq!(err.code, OpenErrorCode::UnsupportedVersion, "{err}");
    assert_eq!(std::fs::read(&pj).unwrap(), before);
    // 损坏的项目描述：打不开，不覆盖
    std::fs::write(&pj, "{ 坏了").unwrap();
    let err = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap_err();
    assert_eq!(err.code, OpenErrorCode::Unreadable);
    assert_eq!(std::fs::read(&pj).unwrap(), "{ 坏了".as_bytes());
}

/// 同一个程序里，比程序新的项目只读（或打不开）时，**其他项目**照常打开、修改、保存。
#[test]
fn v8_更新版本的项目只读时_其他项目照常使用() {
    let dir = TempDir::new("v8-others");
    let projects = dir.path().join("projects");
    let folders = ["新版本", "读不懂", "普通"].map(|n| dir.path().join(n));
    for f in &folders {
        std::fs::create_dir_all(f).unwrap();
        make_photo_folder(f);
    }
    // 前两个项目先建好，再改成更新的版本
    for (f, version) in [(&folders[0], "1.9"), (&folders[1], "9.0")] {
        let p = library(&projects).open_folder(&SourcePath::new(f)).unwrap();
        scan_all(&p);
        p.close().unwrap();
        let pj = p.package().join(layout::PROJECT_FILE);
        if version == "9.0" {
            std::fs::write(&pj, r#"{"format":"shimmer.project","formatVersion":"9.0","whatever":true}"#).unwrap();
        } else {
            bump_version(&pj, version);
        }
    }

    // 普通项目先开着，再在同一个库里打开那两个
    let lib = library(&projects);
    let ok = lib.open_folder(&SourcePath::new(&folders[2])).unwrap();
    scan_all(&ok);
    let id = id_of(&ok, "IMG_0001.JPG");
    let newer = lib.open_folder(&SourcePath::new(&folders[0])).unwrap();
    assert_eq!(newer.read_only().map(|r| r.reason), Some(ReadOnlyKind::NewerVersion));
    scan_all(&newer);
    assert_eq!(lib.open_folder(&SourcePath::new(&folders[1])).unwrap_err().code, OpenErrorCode::UnsupportedVersion);
    let newer_id = newer.summary().photo_ids[0].clone();
    assert_eq!(newer.set_rating(&newer_id, 1).unwrap_err().code, ProjectErrorCode::ReadOnly);

    // 只读的开着时，普通项目能改、能存
    assert!(ok.read_only().is_none());
    assert!(reply_ok(&ok.edit(&id, None, &tone(0.6)).unwrap()));
    ok.set_rating(&id, 4).unwrap();
    ok.flush().unwrap();
    let pf = load_project(&std::fs::read_to_string(ok.package().join(layout::PROJECT_FILE)).unwrap()).unwrap().value;
    assert!(pf.photos.iter().any(|x| x.id == id && x.rating == 4));
    assert!(edit_file(&ok, &id).is_file());
    // 关掉再开也照常
    ok.close().unwrap();
    let ok = lib.open_folder(&SourcePath::new(&folders[2])).unwrap();
    assert!(ok.read_only().is_none());
    assert_eq!(exposure(&ok, &id, None), Some(0.6));
}

#[test]
fn v8_更新版本的编辑文件只读_其他照片照常_不认识的文件保留() {
    let dir = TempDir::new("v8-edits");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let p = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    let a = id_of(&p, "IMG_0001.JPG");
    let b = id_of(&p, "DSC_0002.NEF");
    let c = id_of(&p, "IMG_0004.dng");
    for id in [&a, &b, &c] {
        assert!(reply_ok(&p.edit(id, None, &tone(0.1)).unwrap()));
    }
    let pkg = p.package().to_path_buf();
    p.close().unwrap();
    drop(p);

    // a：更新版本；c：损坏；包里放一些不认识的文件
    bump_version(&pkg.join(layout::photo_dir(&a)).join(layout::EDIT_FILE), "1.9");
    std::fs::write(pkg.join(layout::photo_dir(&c)).join(layout::EDIT_FILE), "not json").unwrap();
    std::fs::write(pkg.join("future.bin"), bytes(9, 100)).unwrap();
    std::fs::create_dir_all(pkg.join(layout::photo_dir(&a)).join("future")).unwrap();
    std::fs::write(pkg.join(layout::photo_dir(&a)).join("future").join("x.dat"), bytes(8, 10)).unwrap();
    std::fs::write(pkg.join(layout::photo_dir(&b)).join("notes.txt"), "备注").unwrap();
    // 项目描述里加不认识的字段
    let pj = pkg.join(layout::PROJECT_FILE);
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&pj).unwrap()).unwrap();
    v["futureField"] = serde_json::json!([1, 2]);
    v["photos"][0]["futurePhotoField"] = serde_json::json!("keep");
    std::fs::write(&pj, serde_json::to_string(&v).unwrap()).unwrap();
    let keep = |s: &std::collections::BTreeMap<PathBuf, Vec<u8>>| {
        s.iter()
            .filter(|(k, _)| {
                let k = k.to_string_lossy();
                !k.ends_with(layout::PROJECT_FILE) && !k.contains(&*b) && !k.starts_with(".shimmer-lock")
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = keep(&snapshot(&pkg));
    let notes_before = std::fs::read(pkg.join(layout::photo_dir(&b)).join("notes.txt")).unwrap();

    let p = library(&projects).open_project(&pkg).unwrap();
    assert!(p.read_only().is_none());
    let views = p.describe(&[a.clone(), b.clone(), c.clone()]);
    assert!(views[0].edits_read_only.as_deref().is_some_and(|m| m.contains("更新版本")), "{:?}", views[0]);
    assert!(views[1].edits_read_only.is_none());
    assert!(views[2].edits_read_only.is_some());
    // a：只读，改不了，看得了
    let r = p.edit(&a, None, &tone(2.0)).unwrap();
    assert!(!reply_ok(&r) && r.contains("readOnly"), "{r}");
    assert!(reply_ok(&p.edit(&a, None, r#"{"cmd":"getDocument"}"#).unwrap()));
    assert_eq!(p.create_variant(&a, None, None).unwrap_err().code, ProjectErrorCode::ReadOnly);
    // 共用引擎：看给，改不给。文件级的只读不在引擎里（文档本身可改），所以假设拿"看"的引擎违规改了
    // 又记了号，也不能写这个文件（最后的快照对比会查）
    assert_eq!(p.engine(&a, "v1", true).unwrap_err().code, ProjectErrorCode::ReadOnly);
    let view = p.engine(&a, "v1", false).expect("只读的编辑文件也能看");
    assert!(reply_ok(&view.lock().unwrap().handle_json(&tone(2.0))));
    p.mark_edited(&a);
    p.flush().unwrap();
    assert!(!p.has_unsaved(), "只读的编辑文件不进待保存列表");
    // c：读不懂
    assert_eq!(p.edit(&c, None, &tone(2.0)).unwrap_err().code, ProjectErrorCode::EditsUnreadable);
    for for_edit in [true, false] {
        assert_eq!(p.engine(&c, "v1", for_edit).unwrap_err().code, ProjectErrorCode::EditsUnreadable);
    }
    // b 和星级照常
    assert!(reply_ok(&p.edit(&b, None, &tone(0.7)).unwrap()));
    p.set_rating(&b, 5).unwrap();
    p.close().unwrap();
    drop(p);

    assert_eq!(keep(&snapshot(&pkg)), before, "只读的文件和不认识的文件都不能被改动或删除");
    assert_eq!(std::fs::read(pkg.join(layout::photo_dir(&b)).join("notes.txt")).unwrap(), notes_before);
    let pf: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&pj).unwrap()).unwrap();
    assert_eq!(pf["futureField"], serde_json::json!([1, 2]), "不认识的字段原样保留");
    assert_eq!(pf["photos"][0]["futurePhotoField"], "keep");
    let p = library(&projects).open_project(&pkg).unwrap();
    assert_eq!(exposure(&p, &b, None), Some(0.7));
}

#[test]
fn 另一个实例打开时只读_什么都不写() {
    let dir = TempDir::new("locked");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let p1 = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p1);
    let id = id_of(&p1, "IMG_0001.JPG");
    p1.flush().unwrap();
    let pkg_before = package_snapshot(p1.package());

    // 另一个库（另一个实例）
    let p2 = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    let ro = p2.read_only().cloned().expect("应当只读");
    assert_eq!(ro.reason, ReadOnlyKind::Locked);
    assert_eq!(p2.id(), p1.id());
    let r = p2.edit(&id, None, &tone(1.0)).unwrap();
    assert!(!reply_ok(&r));
    assert_eq!(p2.set_rating(&id, 1).unwrap_err().code, ProjectErrorCode::ReadOnly);
    assert_eq!(p2.create_variant(&id, None, None).unwrap_err().code, ProjectErrorCode::ReadOnly);
    assert!(p2.describe(std::slice::from_ref(&id))[0].edits_read_only.is_some());
    scan_all(&p2);
    p2.close().unwrap();
    drop(p2);
    assert_eq!(package_snapshot(p1.package()), pkg_before, "只读实例不写任何文件");
    // 第一个实例照常
    assert!(reply_ok(&p1.edit(&id, None, &tone(1.0)).unwrap()));
    p1.close().unwrap();
    assert!(edit_file(&p1, &id).is_file());
}

#[test]
fn 扫描核对_离线_被替换_修改时间变了内容没变() {
    let dir = TempDir::new("status");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let lib = library(&projects);
    let p = lib.open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    let gone = id_of(&p, "IMG_0001.ARW");
    let replaced = id_of(&p, "DSC_0002.NEF");
    let touched = id_of(&p, "IMG_0004.dng");
    assert!(reply_ok(&p.edit(&gone, None, &tone(0.3)).unwrap()));
    p.close().unwrap();
    drop(p);

    let moved_to = dir.path().join("别处");
    std::fs::create_dir_all(&moved_to).unwrap();
    std::fs::rename(photos.join("IMG_0001.ARW"), moved_to.join("改名.ARW")).unwrap();
    // 修改时间明确往后拨，不靠"过一会儿再写就会不同"：大小和修改时间都没变的照片不会再核对
    let bump_mtime = |name: &str| {
        let f = std::fs::File::options().write(true).open(photos.join(name)).unwrap();
        let t = f.metadata().unwrap().modified().unwrap() + Duration::from_secs(5);
        f.set_modified(t).unwrap();
    };
    let size = std::fs::metadata(photos.join("DSC_0002.NEF")).unwrap().len() as usize;
    std::fs::write(photos.join("DSC_0002.NEF"), bytes(555, size)).unwrap();
    bump_mtime("DSC_0002.NEF");
    bump_mtime("IMG_0004.dng"); // 内容不变，修改时间变了

    let p = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let s2 = statuses.clone();
    p.on_event(move |e| {
        if let ProjectEvent::PhotoStatus { photo_id, status, .. } = e {
            s2.lock().unwrap().push((photo_id, status));
        }
    });
    let ev = scan_all(&p);
    assert!(ev.iter().any(|e| matches!(e, ProjectScanEvent::Done { offline: 1, added: 0, .. })), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, ProjectScanEvent::Checked { checked: 2, replaced: 1, .. })), "{ev:?}");
    let views = p.describe(&[gone.clone(), replaced.clone(), touched.clone()]);
    assert_eq!(views[0].status, PhotoStatus::Offline);
    assert_eq!(views[0].status_reason, Some(ErrorKind::NotFound));
    assert!(views[0].edited, "离线的照片编辑还在");
    assert_eq!(views[1].status, PhotoStatus::Replaced);
    assert_eq!(views[2].status, PhotoStatus::Ok);
    let seen = statuses.lock().unwrap().clone();
    assert!(seen.contains(&(gone.clone(), PhotoStatus::Offline)));
    assert!(seen.contains(&(replaced.clone(), PhotoStatus::Replaced)));

    // 指向新位置：认得出是同一张，编辑跟着走
    assert_eq!(p.relink(&gone, &SourcePath::new(moved_to.join("改名.ARW"))).unwrap(), Identity::Same);
    assert_eq!(p.describe(std::slice::from_ref(&gone))[0].status, PhotoStatus::Ok);
    assert_eq!(p.describe(std::slice::from_ref(&gone))[0].file_name, "改名.ARW");
    assert_eq!(exposure(&p, &gone, None), Some(0.3));
    // 指向一张不相干的照片：认不出，不改
    assert_eq!(p.relink(&replaced, &SourcePath::new(photos.join("IMG_0001.JPG"))).unwrap(), Identity::Different);
    // 用户确认"被替换的还是这张"
    p.accept_replacement(&replaced).unwrap();
    assert_eq!(p.describe(std::slice::from_ref(&replaced))[0].status, PhotoStatus::Ok);
}

#[test]
fn 磁盘满时自动保存失败_腾出空间后写成() {
    let dir = TempDir::new("diskfull");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let fb = Arc::new(FaultBackend::default());
    let mut cfg = LibraryConfig::new(&projects, "test");
    cfg.autosave_delay = Duration::from_millis(100);
    let lib = Library::new(Fs::with_backend(fb.clone(), FsConfig::default()), cfg);
    let p = lib.open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    p.flush().unwrap();
    let id = id_of(&p, "IMG_0001.JPG");
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    p.on_event(move |e| {
        let _ = tx.lock().unwrap().send(e);
    });

    fb.add_rule(Rule::new(Fault::Fail(io::ErrorKind::StorageFull)).ops(&[BackendOp::WriteNew]).path("shimmer"));
    assert!(reply_ok(&p.edit(&id, None, &tone(0.9)).unwrap()));
    let failed = loop {
        match rx.recv_timeout(Duration::from_secs(5)).expect("应当报告保存失败") {
            ProjectEvent::SaveFailed { error, .. } => break error,
            _ => continue,
        }
    };
    assert_eq!(failed.kind, ErrorKind::DiskFull);
    assert!(p.has_unsaved(), "失败的改动还留着");
    assert!(!edit_file(&p, &id).exists());
    fb.clear_rules();
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("应当在重试后写成") {
            ProjectEvent::SaveRecovered { .. } => break,
            _ => continue,
        }
    }
    assert!(!p.has_unsaved());
    let edits = load_photo_edits(&std::fs::read_to_string(edit_file(&p, &id)).unwrap()).unwrap().value;
    assert_eq!(edits.variants.len(), 1);
}

#[test]
fn 项目包被删掉一部分() {
    let dir = TempDir::new("partial");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let p = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    let id = id_of(&p, "IMG_0001.JPG");
    assert!(reply_ok(&p.edit(&id, None, &tone(0.4)).unwrap()));
    let pkg = p.package().to_path_buf();
    p.close().unwrap();
    drop(p);
    // 照片的目录被删：这张照片回到没编辑过，其他照常
    std::fs::remove_dir_all(pkg.join(layout::photo_dir(&id))).unwrap();
    let p = library(&projects).open_project(&pkg).unwrap();
    assert_eq!(exposure(&p, &id, None), None);
    assert!(!p.describe(std::slice::from_ref(&id))[0].edited);
    p.close().unwrap();
    drop(p);
    // 项目描述被删：按项目打开时报错、不改动；按文件夹打开时重新建立
    std::fs::remove_file(pkg.join(layout::PROJECT_FILE)).unwrap();
    assert_eq!(library(&projects).open_project(&pkg).unwrap_err().code, OpenErrorCode::Unreadable);
    let p = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    assert_eq!(p.package(), pkg);
    assert_eq!(scanned_photo_names(&scan_all(&p)).len(), 6);
}

#[test]
fn 扫描可以取消() {
    let dir = TempDir::new("cancel");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    for i in 0..3000 {
        std::fs::write(photos.join(format!("IMG_{i:05}.JPG")), [i as u8; 16]).unwrap();
    }
    let p = library(&dir.path().join("projects")).open_folder(&SourcePath::new(&photos)).unwrap();
    let (tx, rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let mut first = true;
    let ctl = p.scan(ScanOptions::default(), move |e| {
        let _ = tx.send(e);
        // 送出第一批后停在这里，等主线程取消完再往下走：否则机器快时，取消之前就可能已经核对完
        if std::mem::take(&mut first) {
            go_rx.recv().unwrap();
        }
    });
    // 第一批到了就暂停、再取消
    let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(first, ProjectScanEvent::Batch { .. }));
    ctl.pause();
    ctl.cancel();
    go_tx.send(()).unwrap();
    let t0 = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_secs(5)).expect("取消后应当结束") {
            ProjectScanEvent::Cancelled => break,
            ProjectScanEvent::Checked { .. } => panic!("取消了不应核对完"),
            _ => {}
        }
    }
    assert!(t0.elapsed() < Duration::from_secs(2));
}

/// 用户打开"文档"、主目录或盘根这类**包含项目目录**的文件夹：照片照样受保护，
/// 但项目目录是程序自己的地方，所有项目（包括这一个）都要能照常保存。
/// 修正前：这个文件夹被登记为照片文件夹后，项目目录也被挡住，此后同一进程里所有项目的自动保存都失败。
#[test]
fn 打开包含项目目录的文件夹_照片受保护_所有项目照常保存() {
    let dir = TempDir::new("contains-projects");
    let home = dir.path().join("主目录");
    let projects = home.join("文档").join("浮光").join("项目");
    let trip = dir.path().join("旅行");
    for d in [&home, &trip] {
        std::fs::create_dir_all(d).unwrap();
        make_photo_folder(d);
    }
    let lib = library(&projects);
    // 先打开一个普通的照片文件夹，改一次，能保存
    let a = lib.open_folder(&SourcePath::new(&trip)).unwrap();
    scan_all(&a);
    let a_id = id_of(&a, "IMG_0001.JPG");
    a.set_rating(&a_id, 2).unwrap();
    a.flush().unwrap();
    let home_photos_before = snapshot(&home.join("子文件夹"));
    let home_top_before: Vec<_> = std::fs::read_dir(&home)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_file())
        .map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()))
        .collect();

    // 打开包含项目目录的文件夹：能打开、能保存
    let h = lib.open_folder(&SourcePath::new(&home)).expect("包含项目目录的文件夹应当能打开");
    assert!(h.read_only().is_none());
    scan_all(&h);
    let h_id = id_of(&h, "IMG_0001.ARW");
    h.set_rating(&h_id, 5).unwrap();
    assert!(reply_ok(&h.edit(&h_id, None, &tone(0.5)).unwrap()));
    h.flush().expect("这个项目自己的保存不应被挡住");
    assert!(edit_file(&h, &h_id).is_file());

    // 之前打开的项目也照常保存（修正前这里失败）
    a.set_rating(&a_id, 3).unwrap();
    assert!(reply_ok(&a.edit(&a_id, None, &tone(0.25)).unwrap()));
    a.flush().expect("其他项目的自动保存不应被挡住");
    let pf = load_project(&std::fs::read_to_string(a.package().join(layout::PROJECT_FILE)).unwrap()).unwrap().value;
    assert!(pf.photos.iter().any(|x| x.id == a_id && x.rating == 3));

    // 照片仍受保护：照片本身、照片文件夹里项目目录以外的地方都不能写
    let fs = lib.fs();
    assert!(fs.is_protected(&home.join("IMG_0001.ARW")));
    assert!(fs.is_protected(&home.join("新.shimmer").join("project.json")));
    assert!(fs.is_protected(&home.join("文档").join("别的.txt")));
    assert!(!fs.is_protected(&projects.join("x.shimmer").join("project.json")));
    let bad = shimmer_io::WritableRoot::project_package(home.join("坏.shimmer"));
    assert_eq!(
        fs.create_dir_all(&bad.as_writable(), shimmer_io::Opts::default()).wait().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    // 项目目录里的照片单独打开后也受保护（项目目录的豁免不覆盖照片本身）
    let inner_photo = projects.join("IMG_7.JPG");
    std::fs::write(&inner_photo, bytes(77, 5000)).unwrap();
    let loose = lib.open_photos(&[SourcePath::new(&inner_photo)]).unwrap();
    assert!(fs.is_protected(&inner_photo));
    loose.flush().unwrap();
    assert_eq!(std::fs::read(&inner_photo).unwrap(), bytes(77, 5000));

    a.close().unwrap();
    h.close().unwrap();
    loose.close().unwrap();
    // 照片文件夹里项目目录以外：一个字节都没变、一个文件都没多
    assert_eq!(snapshot(&home.join("子文件夹")), home_photos_before);
    let home_top_after: Vec<_> = std::fs::read_dir(&home)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_file())
        .map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()))
        .collect();
    assert_eq!(home_top_after, home_top_before);
    let dirs: Vec<_> = std::fs::read_dir(&home)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(dirs.len(), 2, "只有原来的子文件夹和项目目录所在的“文档”：{dirs:?}");
}

/// 项目目录本身（或其中的文件夹）不能当照片文件夹打开：否则项目目录会被登记为照片文件夹，
/// 所有项目都无法保存。
#[test]
fn 项目目录本身不能当照片文件夹打开() {
    let dir = TempDir::new("projects-as-folder");
    let projects = dir.path().join("projects");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let lib = library(&projects);
    let a = lib.open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&a);
    let id = id_of(&a, "IMG_0001.JPG");
    let inner = projects.join("别的文件夹");
    std::fs::create_dir_all(&inner).unwrap();
    for f in [&projects, &inner] {
        match lib.open_folder(&SourcePath::new(f)) {
            Ok(_) => panic!("项目目录不能当照片文件夹打开"),
            Err(e) => assert_eq!(e.code, OpenErrorCode::InvalidInput),
        }
    }
    a.set_rating(&id, 1).unwrap();
    a.flush().expect("其他项目照常保存");
}

/// 变更单 1：应用外壳的 `edit_command` 经 `Project::engine` 共用引擎，改完调用 `mark_edited`（拿着引擎锁时调用），
/// 由后台自动保存；只读实例只能拿到"看"用的引擎，拿不到"改"用的。
#[test]
fn 共用的引擎_标记后后台保存_只读实例只能看() {
    let dir = TempDir::new("shared-engine");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_photo_folder(&photos);
    let projects = dir.path().join("projects");
    let p1 = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p1);
    let id = id_of(&p1, "IMG_0001.JPG");

    let engine = p1.engine(&id, "v1", true).unwrap();
    {
        let mut g = engine.lock().unwrap();
        assert!(reply_ok(&g.handle_json(&tone(1.5))));
        // 拿着引擎锁时记号，不会与自动保存线程互等
        p1.mark_edited(&id);
    }
    assert_eq!(exposure(&p1, &id, Some("v1")), Some(1.5), "与 Project::edit 是同一个引擎");
    for for_edit in [true, false] {
        assert_eq!(p1.engine(&id, "v9", for_edit).unwrap_err().code, ProjectErrorCode::UnknownVariant);
        assert_eq!(p1.engine("ffffffffffffffff", "v1", for_edit).unwrap_err().code, ProjectErrorCode::UnknownPhoto);
    }
    assert!(Arc::ptr_eq(&engine, &p1.engine(&id, "v1", false).unwrap()), "看和改拿到同一个引擎");
    assert!(p1.has_photo(&id) && !p1.has_photo("ffffffffffffffff"));

    // 等后台写完：has_unsaved 在写盘开始时就变成 false，所以看文件本身（不关项目、不调 flush）
    let want = p1.document(&id, Some("v1")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let saved = loop {
        let on_disk = std::fs::read_to_string(edit_file(&p1, &id)).ok().and_then(|t| load_photo_edits(&t).ok());
        if let Some(f) = on_disk.map(|l| l.value)
            && f.variants[0].document == want
        {
            break f;
        }
        assert!(Instant::now() < deadline, "10 秒内没有自动保存");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!p1.has_unsaved());

    let pkg_before = package_snapshot(p1.package());
    let p2 = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap();
    assert_eq!(p2.read_only().map(|r| r.reason), Some(ReadOnlyKind::Locked));
    assert_eq!(p2.engine(&id, "v1", true).unwrap_err().code, ProjectErrorCode::ReadOnly);
    let view = p2.engine(&id, "v1", false).expect("只读实例也能看");
    assert_eq!(*view.lock().unwrap().document(), saved.variants[0].document, "看到的是磁盘上的编辑");
    p2.mark_edited(&id);
    assert!(!p2.has_unsaved(), "只读实例不记改动");
    p2.close().unwrap();
    drop(p2);
    assert_eq!(package_snapshot(p1.package()), pkg_before, "只读实例不写任何文件");

    p1.close().unwrap();
    for for_edit in [true, false] {
        assert_eq!(p1.engine(&id, "v1", for_edit).unwrap_err().code, ProjectErrorCode::ReadOnly, "关闭后不再给引擎");
    }
}
