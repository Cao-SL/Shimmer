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
    p.close();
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
    p.close();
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
    p.close();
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
    p.close();
    assert_eq!(std::fs::read(&pj).unwrap(), before, "更新版本的项目描述不能写回");
    assert!(edit_file(&p, &id).is_file());
    drop(p);

    // 读不懂的更新版本（主版本号更大且结构不对）：打不开，不改文件
    std::fs::write(&pj, r#"{"format":"shimmer.project","formatVersion":"9.0","whatever":true}"#).unwrap();
    let before = std::fs::read(&pj).unwrap();
    match library(&projects).open_project(&pkg) {
        Ok(p) => assert_eq!(p.read_only().map(|r| r.reason), Some(ReadOnlyKind::NewerVersion)),
        Err(e) => assert!(matches!(e.code, OpenErrorCode::UnsupportedVersion | OpenErrorCode::Unreadable), "{e}"),
    }
    assert_eq!(std::fs::read(&pj).unwrap(), before);
    // 损坏的项目描述：打不开，不覆盖
    std::fs::write(&pj, "{ 坏了").unwrap();
    let err = library(&projects).open_folder(&SourcePath::new(&photos)).unwrap_err();
    assert_eq!(err.code, OpenErrorCode::Unreadable);
    assert_eq!(std::fs::read(&pj).unwrap(), "{ 坏了".as_bytes());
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
    // c：读不懂
    assert_eq!(p.edit(&c, None, &tone(2.0)).unwrap_err().code, ProjectErrorCode::EditsUnreadable);
    // b 和星级照常
    assert!(reply_ok(&p.edit(&b, None, &tone(0.7)).unwrap()));
    p.set_rating(&b, 5).unwrap();
    p.close();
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
    p2.close();
    drop(p2);
    assert_eq!(package_snapshot(p1.package()), pkg_before, "只读实例不写任何文件");
    // 第一个实例照常
    assert!(reply_ok(&p1.edit(&id, None, &tone(1.0)).unwrap()));
    p1.close();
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
    p.close();
    drop(p);

    let moved_to = dir.path().join("别处");
    std::fs::create_dir_all(&moved_to).unwrap();
    std::fs::rename(photos.join("IMG_0001.ARW"), moved_to.join("改名.ARW")).unwrap();
    let size = std::fs::metadata(photos.join("DSC_0002.NEF")).unwrap().len() as usize;
    std::fs::write(photos.join("DSC_0002.NEF"), bytes(555, size)).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    let data = std::fs::read(photos.join("IMG_0004.dng")).unwrap();
    std::fs::write(photos.join("IMG_0004.dng"), data).unwrap(); // 内容不变，修改时间变了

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
    assert!(ev.iter().any(|e| matches!(e, ProjectScanEvent::Checked { replaced: 1, .. })), "{ev:?}");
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
    drop(p);
    // 照片的目录被删：这张照片回到没编辑过，其他照常
    std::fs::remove_dir_all(pkg.join(layout::photo_dir(&id))).unwrap();
    let p = library(&projects).open_project(&pkg).unwrap();
    assert_eq!(exposure(&p, &id, None), None);
    assert!(!p.describe(std::slice::from_ref(&id))[0].edited);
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
    let ctl = p.scan(ScanOptions::default(), move |e| {
        let _ = tx.send(e);
    });
    // 第一批到了就暂停、再取消
    let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(first, ProjectScanEvent::Batch { .. }));
    ctl.pause();
    ctl.cancel();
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
