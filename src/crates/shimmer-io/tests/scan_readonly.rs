//! V4 原图只读（动态部分）、V9 路径、V10 扫描、缩略图缓存的存取。
mod common;

use common::{TempDir, bytes, make_photo_folder, snapshot, within};
use shimmer_io::{
    EntryKind, ErrorKind, Fs, FsConfig, Opts, PhotoState, ScanControl, ScanEvent, ScanOptions, SourcePath,
    SourceReader, ThumbCache, ThumbFormat, Thumbnail, ThumbnailDecoder, WritableRoot,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// 假的解码器：读文件头 16 字节当作"缩略图"。
struct FakeDecoder(AtomicUsize);
impl ThumbnailDecoder for FakeDecoder {
    fn version(&self) -> u32 {
        1
    }
    fn make_thumbnail(&self, src: &mut dyn SourceReader, _max_edge: u32) -> Result<Thumbnail, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let head = src.read_at(0, 16).map_err(|e| e.to_string())?;
        if head.len() < 16 {
            return Err("太短".into());
        }
        Ok(Thumbnail { format: ThumbFormat::Jpeg, width: 4, height: 3, data: head })
    }
}

fn under(p: &Path, dir: &Path) -> bool {
    p.starts_with(dir)
}

#[test]
fn 全部操作之后照片目录逐字节不变_也没有多出文件() {
    let photos_dir = TempDir::new("photos");
    let work = TempDir::new("work");
    let names = make_photo_folder(photos_dir.path());
    let before = snapshot(photos_dir.path());

    let fb = Arc::new(FaultBackend::default());
    let fs = Fs::with_backend(fb.clone(), FsConfig::default());
    let folder = SourcePath::new(photos_dir.path());

    // 扫描
    let (entries, ignored) = fs.scan_folder(&folder, ScanOptions::default()).collect().unwrap();
    assert_eq!(ignored, 2);
    // 指纹、完整哈希、读取、状态检查
    for n in &names {
        let src = folder.join(n);
        let fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();
        fs.full_hash(&src, Opts::default()).wait().unwrap();
        fs.read_range(&src, 10, 100, Opts::default()).wait().unwrap();
        fs.read_all(&src, 10 << 20, Opts::default()).wait().unwrap();
        assert!(matches!(fs.check_photo(&src, &fp, Opts::default()).wait().unwrap().state, PhotoState::Online { .. }));
    }
    // 缩略图（缓存在工作目录）
    let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(work.path().join("cache"))).unwrap();
    let dec: Arc<dyn ThumbnailDecoder> = Arc::new(FakeDecoder(AtomicUsize::new(0)));
    for e in entries.iter().filter(|e| matches!(e.kind, EntryKind::Photo { .. })) {
        let src = SourcePath::new(&e.path);
        let fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();
        cache.get_or_make(&src, &fp, 256, dec.clone(), Opts::default()).wait().unwrap();
    }
    // 项目包写在别处
    let root = WritableRoot::project_package(work.path().join("项目.shimmer"));
    fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap();
    fs.write_atomic(&root.join("project.json").unwrap(), b"{}".to_vec(), Opts::default()).wait().unwrap();
    // 试图把项目包建在照片文件夹里：被拒绝
    let bad = WritableRoot::project_package(photos_dir.path().join("坏.shimmer"));
    assert_eq!(
        fs.create_dir_all(&bad.as_writable(), Opts::default()).wait().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    // 导出到照片文件夹：只能新建，同名已存在时失败而不是覆盖
    let out = shimmer_io::ExportDir::new(photos_dir.path());
    let e = fs.export_new(&out.file("IMG_0001.JPG").unwrap(), b"x".to_vec(), Opts::default()).wait().unwrap_err();
    assert!(e.is_already_exists());

    // 访问记录：照片目录里没有任何改动磁盘的操作（导出尝试除外，它只建临时文件，失败后删掉）
    let writes: Vec<_> = fb
        .accesses()
        .into_iter()
        .filter(|a| a.op.is_mutation() && under(&a.path, photos_dir.path()))
        .filter(|a| !a.path.to_string_lossy().ends_with(shimmer_io::TEMP_SUFFIX))
        .collect();
    assert!(writes.iter().all(|a| a.op == BackendOp::Link), "{writes:?}");

    let after = snapshot(photos_dir.path());
    assert_eq!(before.keys().collect::<Vec<_>>(), after.keys().collect::<Vec<_>>(), "文件清单变了");
    assert!(before == after, "有文件内容变了");
}

#[test]
fn 扫描分类_忽略附属文件_不读视频和其他文件的内容() {
    let dir = TempDir::new("classify");
    make_photo_folder(dir.path());
    let fb = Arc::new(FaultBackend::default());
    let fs = Fs::with_backend(fb.clone(), FsConfig::default());
    let (entries, ignored) = fs.scan_folder(&SourcePath::new(dir.path()), ScanOptions::default()).collect().unwrap();
    let kind = |n: &str| entries.iter().find(|e| e.name == n).map(|e| e.kind);
    assert_eq!(kind("IMG_0001.ARW"), Some(EntryKind::Photo { raw: true }));
    assert_eq!(kind("IMG_0001.JPG"), Some(EntryKind::Photo { raw: false }));
    assert_eq!(kind("🌸花.png"), Some(EntryKind::Photo { raw: false }));
    assert_eq!(kind("C0001.MP4"), Some(EntryKind::Video));
    assert_eq!(kind("说明.txt"), Some(EntryKind::Other));
    assert_eq!(kind("子文件夹"), Some(EntryKind::Folder));
    assert_eq!(kind("._IMG_0001.ARW"), None);
    assert_eq!(kind(".DS_Store"), None);
    assert_eq!(kind("IMG_9999.JPG"), None, "只扫这一层");
    assert_eq!(ignored, 2);
    assert_eq!(entries.len(), 9, "6 张照片 + 1 个视频 + 1 个文本 + 1 个子文件夹");
    assert!(
        entries.iter().filter(|e| e.kind != EntryKind::Folder).all(|e| e.size.is_some() && e.modified_ms.is_some())
    );
    // 扫描没有打开任何文件
    assert!(fb.accesses().iter().all(|a| a.op != BackendOp::OpenRead), "{:?}", fb.accesses());

    // 视频不生成缩略图，也不打开
    let work = TempDir::new("classify-cache");
    let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(work.path())).unwrap();
    let video = SourcePath::new(dir.path().join("C0001.MP4"));
    let mut fp = shimmer_io::fingerprint::pending(1, String::new());
    fp.quick_hash = "0".into();
    let dec: Arc<dyn ThumbnailDecoder> = Arc::new(FakeDecoder(AtomicUsize::new(0)));
    assert!(cache.get_or_make(&video, &fp, 256, dec, Opts::default()).wait().is_err());
    assert!(fb.accesses().iter().all(|a| !(a.op == BackendOp::OpenRead && a.path.ends_with("C0001.MP4"))));
}

/// 扫描一个文件夹，返回（子文件夹的名字，其他项的名字，被忽略的项数），都按名字排好；顺便核对扫描没有多碰磁盘
fn listed(dir: &Path, cfg: FsConfig) -> (Vec<String>, Vec<String>, usize) {
    let fb = Arc::new(FaultBackend::default());
    let fs = Fs::with_backend(fb.clone(), cfg);
    let (entries, ignored) = fs.scan_folder(&SourcePath::new(dir), ScanOptions::default()).collect().unwrap();
    assert!(
        fb.accesses().iter().all(|a| matches!(a.op, BackendOp::ReadDir | BackendOp::ReadDirNext)),
        "只列目录，不为每一项另外访问：{:?}",
        fb.accesses()
    );
    let (folders, files): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.kind == EntryKind::Folder);
    let names = |v: Vec<shimmer_io::ScanEntry>| {
        let mut n: Vec<_> = v.into_iter().map(|e| e.name).collect();
        n.sort();
        n
    };
    (names(folders), names(files), ignored)
}

#[test]
fn 点开头的文件夹和项目包不列成子文件夹_照片文件照旧() {
    let dir = TempDir::new("skip-names");
    for d in [".git", ".隐藏的", "旧项目.shimmer", "OLD.SHIMMER", "a", "b.2026", "shimmer"] {
        std::fs::create_dir(dir.path().join(d)).unwrap();
    }
    // 规则只管文件夹：点开头的照片、名字像项目包的文件照旧列出
    for f in [".hidden.jpg", "file.shimmer", "x.jpg"] {
        std::fs::write(dir.path().join(f), b"x").unwrap();
    }
    let (folders, files, ignored) = listed(dir.path(), FsConfig::default());
    assert_eq!(folders, ["a", "b.2026", "shimmer"]);
    assert_eq!(files, [".hidden.jpg", "file.shimmer", "x.jpg"]);
    assert_eq!(ignored, 4);
    // 直接扫描这样的文件夹照常
    std::fs::write(dir.path().join(".隐藏的").join("y.jpg"), b"y").unwrap();
    assert_eq!(listed(&dir.path().join(".隐藏的"), FsConfig::default()).1, ["y.jpg"]);
}

#[test]
fn 系统标成隐藏的文件夹不列成子文件夹_照片文件照旧() {
    // 这里用假的判断办法核对规则；真的 Windows"隐藏"属性在 shimmer-platform 的 fs_attrs.rs 里测
    let dir = TempDir::new("skip-attr");
    std::fs::create_dir(dir.path().join("a")).unwrap();
    std::fs::write(dir.path().join("x.jpg"), b"x").unwrap();
    let with = |f: fn(&shimmer_io::backend::EntryMetadata) -> bool| {
        listed(dir.path(), FsConfig { hidden_attribute: Some(f), ..FsConfig::default() })
    };
    assert_eq!(with(|_| false), (vec!["a".to_owned()], vec!["x.jpg".to_owned()], 0));
    assert_eq!(with(|_| true), (vec![], vec!["x.jpg".to_owned()], 1), "都标成隐藏时只少文件夹");
    assert_eq!(with(|m| m.is_file()).0, ["a"], "拿到的是这一项自己的元数据");
}

#[test]
fn 一万个文件_一秒内给出第一批_可暂停和取消() {
    let dir = TempDir::new("10k");
    for i in 0..10_000 {
        let name = match i % 10 {
            0 => format!("C{i:05}.MP4"),
            1 => format!("._DSC{i:05}.ARW"),
            2 => format!("备注{i:05}.txt"),
            _ => format!("DSC{i:05}.ARW"),
        };
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    let fb = Arc::new(FaultBackend::default());
    let fs = Fs::with_backend(fb.clone(), FsConfig::default());

    // 完整扫一遍：第一批的时间和总数
    let t0 = Instant::now();
    let mut scan = fs.scan_folder(&SourcePath::new(dir.path()), ScanOptions::default());
    let mut first = None;
    let mut total = 0;
    let (mut videos, mut photos) = (0, 0);
    loop {
        match scan.next_event(Duration::from_millis(50)) {
            Some(ScanEvent::Batch(b)) => {
                first.get_or_insert(t0.elapsed());
                total += b.len();
                videos += b.iter().filter(|e| e.kind == EntryKind::Video).count();
                photos += b.iter().filter(|e| matches!(e.kind, EntryKind::Photo { .. })).count();
            }
            Some(ScanEvent::Finished { listed, ignored }) => {
                assert_eq!((listed, ignored), (9000, 1000));
                break;
            }
            Some(other) => panic!("{other:?}"),
            None => {}
        }
    }
    let first = first.unwrap();
    println!("一万个文件：第一批 {first:?}，全部 {:?}", t0.elapsed());
    assert!(first < Duration::from_secs(1), "第一批用了 {first:?}");
    assert_eq!((total, videos, photos), (9000, 1000, 7000));
    assert!(fb.accesses().iter().all(|a| a.op != BackendOp::OpenRead));

    // 暂停：暂停后不再有新批次；继续后能走完。列到 1000 项以后每项慢 20 毫秒：剩下的要三分钟才列得完，
    // 所以"暂停时还没列完"是确定的，不靠主线程抢在扫描线程前面
    let slow = || Rule::new(Fault::Delay(Duration::from_millis(20))).ops(&[BackendOp::ReadDirNext]).after(1000);
    fb.add_rule(slow());
    let mut scan = fs.scan_folder(&SourcePath::new(dir.path()), ScanOptions { batch: 100, ..ScanOptions::default() });
    let ctl = scan.control();
    let mut got = 0;
    while got == 0 {
        if let Some(ScanEvent::Batch(b)) = scan.next_event(Duration::from_millis(50)) {
            got += b.len();
        }
    }
    ctl.pause();
    // 暂停前已经送出、还在路上的批次收掉
    while let Some(ScanEvent::Batch(b)) = scan.next_event(Duration::from_millis(200)) {
        got += b.len();
    }
    let paused_at = got;
    std::thread::sleep(Duration::from_millis(300));
    assert!(scan.next_event(Duration::from_millis(300)).is_none(), "暂停期间不应有新批次");
    assert!(paused_at < 9000);
    fb.clear_rules();
    ctl.resume();
    let mut done = false;
    while !done {
        match scan.next_event(Duration::from_millis(100)) {
            Some(ScanEvent::Batch(b)) => got += b.len(),
            Some(ScanEvent::Finished { .. }) => done = true,
            Some(other) => panic!("{other:?}"),
            None => {}
        }
    }
    assert_eq!(got, 9000);

    // 取消：列到一半时取消。同样靠放慢保证取消时一定没列完，所以结束事件只能是"已取消"
    fb.add_rule(slow());
    fb.clear_accesses();
    let mut scan = fs.scan_folder(&SourcePath::new(dir.path()), ScanOptions { batch: 10, ..ScanOptions::default() });
    let mut got = 0;
    while got == 0 {
        if let Some(ScanEvent::Batch(b)) = scan.next_event(Duration::from_millis(50)) {
            got += b.len();
        }
    }
    scan.control().cancel();
    let ended = within(Duration::from_secs(2), || {
        loop {
            match scan.next_event(Duration::from_millis(50)) {
                Some(ScanEvent::Batch(b)) => got += b.len(),
                None => {}
                Some(e) => break e,
            }
        }
    });
    assert!(matches!(ended, ScanEvent::Cancelled), "{ended:?}");
    // 后台也真的停下了：没有接着把目录列完
    let listed = fb.accesses().iter().filter(|a| a.op == BackendOp::ReadDirNext).count();
    assert!(got < 9000 && listed < 10_000, "送出 {got}，列了 {listed}");

    // 开始之前就取消了：一批都不送
    let ctl = ScanControl::new();
    ctl.cancel();
    let mut scan = fs.scan_folder_with(&SourcePath::new(dir.path()), ScanOptions::default(), ctl);
    let first = within(Duration::from_secs(2), || scan.next_event(Duration::from_secs(2)));
    assert!(matches!(first, Some(ScanEvent::Cancelled)), "{first:?}");
}

#[test]
fn 空文件夹和只有视频的文件夹() {
    let dir = TempDir::new("empty");
    let fs = Fs::new(FsConfig::default());
    let (e, ig) = fs.scan_folder(&SourcePath::new(dir.path()), ScanOptions::default()).collect().unwrap();
    assert_eq!((e.len(), ig), (0, 0));
    std::fs::write(dir.path().join("a.mov"), b"").unwrap();
    let (e, _) = fs.scan_folder(&SourcePath::new(dir.path()), ScanOptions::default()).collect().unwrap();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].kind, EntryKind::Video);
    // 不存在的文件夹
    let e = fs.scan_folder(&SourcePath::new(dir.path().join("没有")), ScanOptions::default()).collect().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[test]
fn 路径_超长_中文和表情_只差大小写() {
    let dir = TempDir::new("paths");
    let fs = Fs::new(FsConfig::default());
    // 超过 260 个字符的路径
    let mut deep = dir.path().to_path_buf();
    while deep.as_os_str().len() < 300 {
        deep = deep.join("很长的文件夹名称_long_folder_name_0123456789");
    }
    std::fs::create_dir_all(&deep).unwrap();
    let photo = deep.join("🌸 照片 IMG_0001.ARW");
    std::fs::write(&photo, bytes(7, 150_000)).unwrap();
    assert!(photo.as_os_str().len() > 260);
    let src = SourcePath::new(&photo);
    let fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();
    assert_eq!(fp.size, 150_000);
    let (entries, _) = fs.scan_folder(&SourcePath::new(&deep), ScanOptions::default()).collect().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "🌸 照片 IMG_0001.ARW");
    // 刚扫描过的照片文件夹已被登记：项目包建在里面会被拒绝
    let inside = WritableRoot::project_package(deep.join("项目.shimmer"));
    let e = fs.create_dir_all(&inside.as_writable(), Opts::default()).wait().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::PermissionDenied);
    assert!(!deep.join("项目.shimmer").exists());
    // 长路径下的项目包写入（另一棵同样超长的目录）
    let mut pkg_dir = dir.path().join("pkg");
    while pkg_dir.as_os_str().len() < 300 {
        pkg_dir = pkg_dir.join("很长的项目目录名称_long_package_dir_0123456789");
    }
    let root = WritableRoot::project_package(pkg_dir.join("项目.shimmer"));
    fs.create_dir_all(&root.as_writable(), Opts::default()).wait().unwrap();
    let f = root.join("photos/0123/edit.json").unwrap();
    fs.create_dir_all(&f.parent().unwrap(), Opts::default()).wait().unwrap();
    fs.write_atomic(&f, b"{}".to_vec(), Opts::default()).wait().unwrap();
    assert_eq!(fs.read_all(&f, 10, Opts::default()).wait().unwrap(), b"{}");

    // Windows 的 \\?\ 路径形式
    if std::env::consts::OS == "windows" {
        let verbatim = SourcePath::new(format!(r"\\?\{}", photo.display()));
        assert_eq!(fs.quick_fingerprint(&verbatim, Opts::default()).wait().unwrap(), fp);
    }

    // 只差大小写的两个文件名：大小写不敏感的文件系统上是同一个文件（Windows、macOS 默认）
    let d2 = dir.path().join("case");
    std::fs::create_dir_all(&d2).unwrap();
    std::fs::write(d2.join("IMG_1.ARW"), b"upper").unwrap();
    std::fs::write(d2.join("img_1.arw"), b"lower").unwrap();
    let n = std::fs::read_dir(&d2).unwrap().count();
    let (entries, _) = fs.scan_folder(&SourcePath::new(&d2), ScanOptions::default()).collect().unwrap();
    assert_eq!(entries.len(), n, "扫描结果与目录实际项数一致");
    println!("只差大小写的两个文件名在本机文件系统上是 {n} 个文件");
}

#[test]
fn 共享目录_只差大小写的两个文件各自列出() {
    // Linux 上的 Samba 可以同时有 IMG_1.ARW 和 img_1.arw。用一个假的底层模拟这种目录
    use shimmer_io::backend::{DirIter, FsBackend, RawEntry, RawKind, RawMeta, ReadHandle, StdBackend, TryLock};
    use std::{io, time::SystemTime};
    struct CaseSensitive;
    impl FsBackend for CaseSensitive {
        fn metadata(&self, _: &Path) -> io::Result<RawMeta> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn read_dir(&self, _: &Path) -> io::Result<DirIter> {
            let e = |n: &str| {
                Ok(RawEntry {
                    name: n.into(),
                    kind: RawKind::File,
                    size: Some(1),
                    modified: Some(SystemTime::now()),
                    os_meta: None,
                })
            };
            Ok(Box::new(vec![e("IMG_1.ARW"), e("img_1.arw")].into_iter()))
        }
        fn open_read(&self, p: &Path) -> io::Result<Box<dyn ReadHandle>> {
            StdBackend.open_read(p)
        }
        fn write_new(&self, _: &Path, _: &[u8], _: &dyn Fn() -> bool) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn rename_replace(&self, _: &Path, _: &Path) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn link_no_replace(&self, _: &Path, _: &Path) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn remove_file(&self, _: &Path) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn remove_empty_dir(&self, _: &Path) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn create_dir_all(&self, _: &Path) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn sync_dir(&self, _: &Path) -> io::Result<()> {
            Ok(())
        }
        fn set_modified(&self, _: &Path, _: SystemTime) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn try_lock(&self, _: &Path) -> io::Result<TryLock> {
            Ok(TryLock::Unsupported)
        }
    }
    let fs = Fs::with_backend(Arc::new(CaseSensitive), FsConfig::default());
    let (entries, _) = fs.scan_folder(&SourcePath::new("共享"), ScanOptions::default()).collect().unwrap();
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["IMG_1.ARW", "img_1.arw"]);
    assert_ne!(entries[0].path, entries[1].path);
}

#[test]
fn macos_同一文件名的两种unicode写法() {
    // macOS（APFS）上查找文件名时不区分 NFC 和 NFD 两种写法；其他系统上它们是两个不同的名字。
    // 在自动构建的 macOS 上运行时验证前者；在本机（Windows）上只验证"列出的名字原样保留"
    let dir = TempDir::new("nfc");
    let nfc = "caf\u{e9}.jpg";
    let nfd = "cafe\u{301}.jpg";
    std::fs::write(dir.path().join(nfc), b"x").unwrap();
    let fs = Fs::new(FsConfig::default());
    let via_nfd = fs.exists(&SourcePath::new(dir.path().join(nfd)), Opts::default()).wait().unwrap();
    if std::env::consts::OS == "macos" {
        assert!(via_nfd, "macOS 上用另一种写法应能找到同一个文件");
    } else {
        println!("{}：用另一种写法{}找到", std::env::consts::OS, if via_nfd { "能" } else { "不能" });
    }
    let (entries, _) = fs.scan_folder(&SourcePath::new(dir.path()), ScanOptions::default()).collect().unwrap();
    assert_eq!(entries.len(), 1);
}

#[test]
fn 缩略图缓存_命中_失效_损坏_清理() {
    let photos = TempDir::new("thumb-photos");
    let work = TempDir::new("thumb-cache");
    let fs = Fs::new(FsConfig::default());
    let p = photos.path().join("a.jpg");
    std::fs::write(&p, bytes(1, 5000)).unwrap();
    let src = SourcePath::new(&p);
    let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(work.path())).unwrap();
    let dec = Arc::new(FakeDecoder(AtomicUsize::new(0)));
    let d: Arc<dyn ThumbnailDecoder> = dec.clone();
    let fp = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();

    let t1 = cache.get_or_make(&src, &fp, 256, d.clone(), Opts::default()).wait().unwrap();
    let t2 = cache.get_or_make(&src, &fp, 256, d.clone(), Opts::default()).wait().unwrap();
    assert_eq!(t1, t2);
    assert_eq!(dec.0.load(Ordering::SeqCst), 1, "第二次应命中缓存");

    // 照片内容变了：指纹变了，键也变了，重新生成
    std::fs::write(&p, bytes(2, 5000)).unwrap();
    let fp2 = fs.quick_fingerprint(&src, Opts::default()).wait().unwrap();
    let t3 = cache.get_or_make(&src, &fp2, 256, d.clone(), Opts::default()).wait().unwrap();
    assert_ne!(t1, t3);
    assert_eq!(dec.0.load(Ordering::SeqCst), 2);

    // 缓存文件被写坏：当作没有，重新生成
    let key = ThumbCache::key(&fp2, 256, 1);
    let file = work.path().join("thumbs/v1").join(&key[..2]).join(format!("{key}.thumb"));
    std::fs::write(&file, b"garbage").unwrap();
    assert_eq!(cache.get(&key, Opts::default()).wait().unwrap(), None);
    cache.get_or_make(&src, &fp2, 256, d.clone(), Opts::default()).wait().unwrap();
    assert_eq!(dec.0.load(Ordering::SeqCst), 3);

    // 原图坏了（太短）：报"内容损坏"，不崩溃
    let short = photos.path().join("b.jpg");
    std::fs::write(&short, b"tiny").unwrap();
    let fp3 = fs.quick_fingerprint(&SourcePath::new(&short), Opts::default()).wait().unwrap();
    let e = cache.get_or_make(&SourcePath::new(&short), &fp3, 256, d.clone(), Opts::default()).wait().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Corrupt);

    // 清理：旧格式版本的目录删掉；总量上限为 0 时全部删掉
    std::fs::create_dir_all(work.path().join("thumbs/v0/ab")).unwrap();
    std::fs::write(work.path().join("thumbs/v0/ab/x.thumb"), b"old").unwrap();
    let r = cache.prune(u64::MAX, Opts::default()).wait().unwrap();
    assert_eq!((r.kept, r.removed), (2, 0));
    assert!(!work.path().join("thumbs/v0").exists());
    let r = cache.prune(0, Opts::default()).wait().unwrap();
    assert_eq!((r.kept, r.removed), (0, 2));
    // 照片本身没被碰
    assert_eq!(std::fs::read(&p).unwrap(), bytes(2, 5000));
}
