//! 照片所在的位置（`IO-20261216-01`）：断开和恢复（V3）、整批重新关联（V4）、大文件夹（V5）、
//! 卡住的位置不拖累别的（V6）。网络位置都是用故障注入模拟的，真实的共享目录没有测。
mod common;

use common::{TempDir, bytes, snapshot};
use shimmer_io::{
    CancelToken, ErrorKind, Fs, FsConfig, Library, LibraryConfig, LocationKind, LocationState, PhotoStatus, Project,
    ProjectEvent, ProjectScanEvent, RelinkReport, ScanOptions, SourcePath,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard, mpsc},
    time::{Duration, Instant},
};

/// 路径里有 NAS 的当成网络位置
fn kind(p: &Path) -> LocationKind {
    if p.to_string_lossy().contains("NAS") { LocationKind::Network } else { LocationKind::Local }
}

/// "卡住"的测试用的期限
const SHORT: Duration = Duration::from_millis(1500);

/// 同一个程序里的测试是一起跑的。比较用时的那条要等别的都停下再量，不然量到的是别的测试占了多少磁盘和 CPU
static TURN: RwLock<()> = RwLock::new(());

enum Turn {
    Shared(#[allow(dead_code)] RwLockReadGuard<'static, ()>),
    Alone(#[allow(dead_code)] RwLockWriteGuard<'static, ()>),
}

impl Turn {
    // 别的测试失败时锁会标成"坏了"，这里只用它排队，照样能用
    fn shared() -> Self {
        Self::Shared(TURN.read().unwrap_or_else(|e| e.into_inner()))
    }
    fn alone() -> Self {
        Self::Alone(TURN.write().unwrap_or_else(|e| e.into_inner()))
    }
}

struct Bed {
    dir: TempDir,
    faults: Arc<FaultBackend>,
    lib: Library,
    /// 放在最后：别的都收拾完了才轮到下一条
    _turn: Turn,
}

impl Bed {
    fn new(name: &str) -> Self {
        Self::with_timeout(name, FsConfig::default().default_timeout, Turn::shared())
    }
    /// 单次访问的期限。只有"卡住"的测试要短的；别的测试和生成几万个文件的那条同时跑，期限短了，机器忙时会误报超时
    fn with_timeout(name: &str, default_timeout: Duration, turn: Turn) -> Self {
        let dir = TempDir::new(name);
        let faults = Arc::new(FaultBackend::default());
        let cfg = FsConfig { default_timeout, location_classifier: Some(kind), ..FsConfig::default() };
        let fs = Fs::with_backend(faults.clone(), cfg);
        let lib = Library::new(fs, LibraryConfig::new(dir.path().join("projects"), "test"));
        Self { dir, faults, lib, _turn: turn }
    }
    /// 再来一份独立的访问层和项目库，没有注入故障，项目放在另一个目录
    fn another_library(&self, projects: &str) -> Library {
        let cfg = FsConfig { location_classifier: Some(kind), ..FsConfig::default() };
        let fs = Fs::with_backend(Arc::new(FaultBackend::default()), cfg);
        Library::new(fs, LibraryConfig::new(self.dir.path().join(projects), "test"))
    }
    fn folder(&self, rel: &str) -> PathBuf {
        let p = self.dir.path().join(rel);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn open(&self, folder: &Path) -> (Project, Arc<Mutex<Vec<ProjectEvent>>>) {
        let p = self.lib.open_folder(&SourcePath::new(folder)).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        p.on_event(move |e| sink.lock().unwrap().push(e));
        (p, events)
    }
}

fn scan(p: &Project) -> Vec<ProjectScanEvent> {
    let (tx, rx) = mpsc::channel();
    p.scan(ScanOptions::default(), move |e| _ = tx.send(e));
    let mut out = Vec::new();
    loop {
        out.push(rx.recv_timeout(Duration::from_secs(120)).expect("扫描没有结束"));
        if matches!(out.last(), Some(ProjectScanEvent::Checked { .. } | ProjectScanEvent::Cancelled)) {
            return out;
        }
    }
}

fn views(p: &Project) -> Vec<shimmer_io::PhotoView> {
    p.describe(&p.summary().photo_ids)
}

fn edit(p: &Project, id: &str, exposure: f64) {
    let cmd =
        format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{exposure}}}}}"#);
    assert!(p.edit(id, None, &cmd).unwrap().contains(r#""ok":true"#));
}

fn changes(events: &Mutex<Vec<ProjectEvent>>) -> Vec<LocationState> {
    let all = std::mem::take(&mut *events.lock().unwrap());
    all.iter().filter_map(|e| if let ProjectEvent::Location { state, .. } = e { Some(*state) } else { None }).collect()
}

fn offline() -> Rule {
    Rule::new(Fault::Fail(io::ErrorKind::NetworkUnreachable)).path("NAS")
}

#[test]
fn 位置断开和恢复_照片状态一起变_修改照常() {
    let b = Bed::new("location");
    let nas = b.folder("NAS/旅行");
    for i in 0..30u64 {
        std::fs::write(nas.join(format!("IMG_{i:04}.JPG")), bytes(i + 1, 3000)).unwrap();
    }
    let before = snapshot(&nas);
    let (p, events) = b.open(&nas);
    scan(&p);
    assert!(!p.check_locations(), "一直好好的，不用重新核对");
    assert_eq!((p.location(), changes(&events)), (LocationState::Online, vec![]));

    b.faults.add_rule(offline());
    assert!(!p.check_locations());
    assert_eq!(p.location(), LocationState::Offline);
    {
        let all = events.lock().unwrap();
        assert!(
            matches!(&all[..], [ProjectEvent::PhotoStatuses { photo_ids, status: PhotoStatus::Offline, reason: Some(ErrorKind::Offline), .. }, ProjectEvent::Location { .. }] if photo_ids.len() == 30),
            "一个事件说完全部照片：{all:?}"
        );
    }
    assert_eq!(changes(&events), [LocationState::Offline]);
    p.check_locations();
    assert_eq!(changes(&events), [], "没变就不再说");
    let id = p.summary().photo_ids[0].clone();
    assert!(p.photo_target(&id).unwrap().offline);
    edit(&p, &id, 0.4);
    p.set_rating(&id, 4).unwrap();
    p.flush().unwrap();
    // 断着的时候打开的项目：扫描马上说连不上，已知的照片还在
    p.close().unwrap();
    drop(p);
    b.faults.clear_rules();
    let (p, events) = b.open(&nas);
    b.faults.add_rule(offline());
    let ev = scan(&p);
    assert!(ev.iter().any(|e| matches!(e, ProjectScanEvent::Done { photos: 30, offline: 30, .. })), "{ev:?}");
    assert_eq!((p.summary().location, changes(&events)), (LocationState::Offline, vec![LocationState::Offline]));
    let v = views(&p);
    assert!(v.iter().all(|v| v.status == PhotoStatus::Offline && v.status_reason == Some(ErrorKind::Offline)));
    assert!(v[0].edited && v[0].rating == 4, "修改和星级都在");

    b.faults.clear_rules();
    assert!(p.check_locations(), "回来了，要重新核对");
    assert_eq!(changes(&events), [LocationState::Online]);
    scan(&p);
    assert!(views(&p).iter().all(|v| v.status == PhotoStatus::Ok && v.status_reason.is_none()));
    assert_eq!(snapshot(&nas), before, "照片文件夹一个字节都没变");
}

#[test]
fn 位置没有回应时每次检查最多几秒_文件夹不见了说的是不见了() {
    let b = Bed::with_timeout("location-stuck", SHORT, Turn::shared());
    let nas = b.folder("NAS/旅行");
    std::fs::write(nas.join("a.JPG"), bytes(1, 3000)).unwrap();
    let (p, events) = b.open(&nas);
    scan(&p);
    p.check_locations();
    b.faults.add_rule(Rule::new(Fault::Delay(Duration::from_secs(8))).path("NAS"));
    let t = Instant::now();
    p.check_locations();
    // 第一次没回应再等一次（测试里默认期限 1.5 秒，探测 3 秒）
    assert!(t.elapsed() < Duration::from_secs(6), "{:?}", t.elapsed());
    assert_eq!(changes(&events), [LocationState::Offline]);
    b.faults.clear_rules();
    std::fs::rename(&nas, b.dir.path().join("NAS/改名了")).unwrap();
    // 卡住的访问还占着线程，等它们结束
    std::thread::sleep(Duration::from_secs(8));
    p.check_locations();
    assert_eq!(p.location(), LocationState::Missing);
    assert_eq!(views(&p)[0].status_reason, Some(ErrorKind::NotFound));
}

fn relink(p: &Project, to: &Path) -> RelinkReport {
    let mut last = (0, 0);
    let before = p.project_file();
    let plan = p.plan_relink(&SourcePath::new(to), &CancelToken::new(), &mut |done, total| last = (done, total));
    let plan = plan.unwrap();
    assert!(!plan.report().applied && p.project_file() == before, "没有确认之前什么都不改");
    let r = p.apply_relink(plan).unwrap();
    assert_eq!(r.applied, r.matched > 0);
    assert!(last.0 == last.1 && last.1 >= r.total, "进度走到头：{last:?}");
    r
}

#[test]
fn 整批重新关联_内容变了的和不见了的分开说() {
    let b = Bed::new("relink");
    let old = b.folder("照片/旧名字");
    for i in 0..200u64 {
        std::fs::write(old.join(format!("IMG_{i:04}.JPG")), bytes(i + 1, 150_000)).unwrap();
    }
    let (p, _) = b.open(&old);
    scan(&p);
    let ids: HashMap<String, String> = views(&p).into_iter().map(|v| (v.file_name, v.id)).collect();
    let id = |i: u64| ids[&format!("IMG_{i:04}.JPG")].clone();
    for i in 0..200 {
        edit(&p, &id(i), 0.1 + i as f64 / 1000.0);
    }
    p.set_rating(&id(7), 5).unwrap();
    let document = |p: &Project, i: u64| p.document(&id(i), None).unwrap();
    let edits: Vec<_> = (0..200).map(|i| document(&p, i)).collect();

    let new = b.dir.path().join("照片/新名字");
    std::fs::rename(&old, &new).unwrap();
    for i in 10..13u64 {
        std::fs::write(new.join(format!("IMG_{i:04}.JPG")), bytes(9000 + i, 150_000)).unwrap();
    }
    for i in 20..25u64 {
        std::fs::remove_file(new.join(format!("IMG_{i:04}.JPG"))).unwrap();
    }
    // 改过名字的靠内容认；新来的不管
    std::fs::rename(new.join("IMG_0030.JPG"), new.join("精选.JPG")).unwrap();
    std::fs::write(new.join("后来加的.JPG"), bytes(5000, 150_000)).unwrap();
    let before = snapshot(&new);
    scan(&p);
    assert!(views(&p).iter().all(|v| v.status == PhotoStatus::Offline));

    let r = relink(&p, &new);
    let names = |r: std::ops::Range<u64>| r.map(|i| format!("IMG_{i:04}.JPG")).collect::<Vec<_>>();
    let (mut changed, mut missing) = (r.changed.clone(), r.missing.clone());
    changed.sort();
    missing.sort();
    assert_eq!((r.total, r.matched, r.applied), (200, 192, true));
    assert_eq!((changed, missing, r.unreadable.len()), (names(10..13), names(20..25), 0));

    let check = |p: &Project| {
        let ev = scan(p);
        // 内容变了的三张、后来加的一张，作为没有修改的新照片出现
        let v = views(p);
        assert_eq!(v.len(), 204, "{ev:?}");
        let by_id: HashMap<&str, &shimmer_io::PhotoView> = v.iter().map(|v| (v.id.as_str(), v)).collect();
        for i in 0..200 {
            let away = (10..13).contains(&i) || (20..25).contains(&i);
            let one = by_id[id(i).as_str()];
            assert_eq!(one.status, if away { PhotoStatus::Offline } else { PhotoStatus::Ok }, "{i}");
            assert_eq!(document(p, i), edits[i as usize], "修改都在：{i}");
        }
        assert_eq!(by_id[id(30).as_str()].file_name, "精选.JPG");
        assert_eq!(by_id[id(7).as_str()].rating, 5);
        let fresh: Vec<&shimmer_io::PhotoView> = v.iter().filter(|v| !ids.values().any(|x| *x == v.id)).collect();
        assert!(fresh.len() == 4 && fresh.iter().all(|v| !v.edited && v.status == PhotoStatus::Ok));
    };
    check(&p);
    p.close().unwrap();
    drop(p);
    // 关掉重开：按新文件夹找得到同一个项目包里的内容
    let pkg = std::fs::read_dir(b.dir.path().join("projects")).unwrap().next().unwrap().unwrap().path();
    let p = b.lib.open_project(&pkg).unwrap();
    check(&p);
    assert_eq!(p.location(), LocationState::Online);
    assert_eq!(snapshot(&new), before, "只读新文件夹");
}

/// 照片来自两个文件夹：一个在暂时断开的共享目录上，一个改了名。重新关联改了名的那个，另一个里的一点都不能动
#[test]
fn 重新关联时_别的文件夹里离线的照片一点都不变() {
    let b = Bed::new("relink-others");
    let (nas, two) = (b.folder("NAS/甲"), b.folder("乙"));
    let mut files = Vec::new();
    for (i, f) in
        [nas.join("IMG_1.JPG"), nas.join("IMG_2.JPG"), two.join("IMG_1.JPG"), two.join("IMG_3.JPG")].iter().enumerate()
    {
        std::fs::write(f, bytes(i as u64 + 1, 3000)).unwrap();
        files.push(SourcePath::new(f));
    }
    let p = b.lib.open_photos(&files).unwrap();
    scan(&p);
    let on_nas = |path: &str| path.contains("NAS");
    let others = || {
        let file = p.project_file();
        let photos: Vec<_> = file.photos.iter().filter(|x| on_nas(&x.path)).cloned().collect();
        let ids: Vec<String> = photos.iter().map(|x| x.id.clone()).collect();
        let sources: Vec<_> = file.sources.iter().filter(|s| on_nas(&s.path)).map(|s| s.path.clone()).collect();
        let status: Vec<_> = p.describe(&ids).into_iter().map(|v| (v.status, v.status_reason)).collect();
        (photos, sources, status)
    };
    edit(&p, &others().0[0].id, 0.3);

    b.faults.add_rule(offline());
    let moved = b.dir.path().join("乙改名");
    std::fs::rename(&two, &moved).unwrap();
    scan(&p);
    p.check_locations();
    let before = others();
    assert_eq!(before.2, vec![(PhotoStatus::Offline, Some(ErrorKind::Offline)); 2]);
    let r = relink(&p, &moved);
    assert_eq!((r.total, r.matched, r.missing.len()), (2, 2, 0), "只说改了名的那个文件夹");
    assert_eq!(others(), before, "路径、来源、状态都没动");
    assert_eq!(p.location(), LocationState::Offline, "共享目录还断着");

    b.faults.clear_rules();
    assert!(p.check_locations(), "共享目录回来了");
    scan(&p);
    let v = views(&p);
    assert!(v.len() == 4 && v.iter().all(|v| v.status == PhotoStatus::Ok), "{v:?}");
    assert_eq!(p.location(), LocationState::Online);
}

#[test]
fn 重新关联选错文件夹_中途取消_连不上时什么都不改() {
    let b = Bed::new("relink-none");
    let old = b.folder("照片");
    for i in 0..5u64 {
        std::fs::write(old.join(format!("IMG_{i}.JPG")), bytes(i + 1, 50_000)).unwrap();
    }
    let (p, _) = b.open(&old);
    scan(&p);
    p.flush().unwrap();
    let file = p.project_file();
    let wrong = b.folder("别的照片");
    std::fs::write(wrong.join("IMG_0.JPG"), bytes(77, 40_000)).unwrap();
    let r = relink(&p, &wrong);
    assert_eq!((r.matched, r.applied, r.changed.len(), r.missing.len()), (0, false, 1, 4));
    assert_eq!(p.project_file(), file);

    let nas = b.folder("NAS/照片");
    for i in 0..5u64 {
        std::fs::copy(old.join(format!("IMG_{i}.JPG")), nas.join(format!("IMG_{i}.JPG"))).unwrap();
    }
    let cancel = CancelToken::new();
    let r = p.plan_relink(&SourcePath::new(&nas), &cancel, &mut |done, _| {
        if done == 2 {
            cancel.cancel();
        }
    });
    assert_eq!(r.err().unwrap().io.unwrap().kind, ErrorKind::Cancelled);
    b.faults.add_rule(offline().after(8));
    let e = p.plan_relink(&SourcePath::new(&nas), &CancelToken::new(), &mut |_, _| {}).err().unwrap();
    assert_eq!(e.io.unwrap().kind, ErrorKind::Offline);
    b.faults.clear_rules();
    // 浮光自己的文件夹、不是文件夹的，不能当照片文件夹
    let own = b.dir.path().join("projects");
    assert!(p.plan_relink(&SourcePath::new(own), &CancelToken::new(), &mut |_, _| {}).is_err());
    assert_eq!(p.project_file(), file, "没有改");
    assert_eq!(relink(&p, &nas).matched, 5, "之后照样能关联");
}

/// 一个有 `n` 个照片文件的目录（内容很小）。
fn many(dir: &Path, n: usize) {
    for i in 0..n {
        std::fs::write(dir.join(format!("DSC_{i:05}.JPG")), (i as u64).to_le_bytes().repeat(8)).unwrap();
    }
}

/// 打开一个大文件夹：（第一批、列完、核对完）各用多久。
fn time_open(lib: &Library, folder: &Path, n: usize) -> (Duration, Duration, Duration) {
    let p = lib.open_folder(&SourcePath::new(folder)).unwrap();
    let (tx, rx) = mpsc::channel();
    let t = Instant::now();
    p.scan(ScanOptions::default(), move |e| _ = tx.send((t.elapsed(), e)));
    let (mut first, mut listed) = (None, None);
    loop {
        let (at, e) = rx.recv_timeout(Duration::from_secs(300)).expect("扫描没有结束");
        match e {
            ProjectScanEvent::Batch { .. } => _ = first.get_or_insert(at),
            ProjectScanEvent::Done { photos, .. } => {
                assert_eq!(photos, n);
                listed = Some(at);
            }
            ProjectScanEvent::Checked { ok, .. } => {
                assert_eq!(ok, n);
                return (first.unwrap(), listed.unwrap(), at);
            }
            e => panic!("{e:?}"),
        }
    }
}

#[test]
fn 一万和两万个文件_用时不是平方级() {
    let b = Bed::new("many");
    let (small, big) = (b.folder("一万"), b.folder("两万"));
    many(&small, 10_000);
    many(&big, 20_000);
    // 各量两次、次序对称（一万、两万、两万、一万），各取快的：只量一次的话，机器中途忙起来就不可比了。
    // 第二次用另一份项目库，一样是第一次打开
    let again = b.another_library("projects-again");
    let fastest = |a: (Duration, Duration, Duration), b: (Duration, Duration, Duration)| {
        println!("两次各自的（第一批、列完、核对完）：{a:?}，{b:?}");
        (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2))
    };
    let one = time_open(&b.lib, &small, 10_000);
    let two = time_open(&b.lib, &big, 20_000);
    let two = fastest(two, time_open(&again, &big, 20_000));
    let one = fastest(one, time_open(&again, &small, 10_000));
    println!("一万个：第一批 {:?}，列完 {:?}，核对完 {:?}", one.0, one.1, one.2);
    println!("两万个：第一批 {:?}，列完 {:?}，核对完 {:?}", two.0, two.1, two.2);
    assert!(one.0 < Duration::from_secs(1), "一秒内出现第一批：{:?}", one.0);
    // 机器忙时差几百毫秒很正常，短的那一段加一点余量
    let slack = Duration::from_millis(300);
    assert!(two.1 <= one.1.mul_f64(2.5) + slack, "列完：{:?} → {:?}", one.1, two.1);
    assert!(two.2 <= one.2.mul_f64(2.5) + slack, "核对完：{:?} → {:?}", one.2, two.2);
}

#[test]
fn 卡住的位置不拖慢另一个文件夹() {
    // 从打开文件夹算起：打开要经过按卷分开的线程，隔离坏了先堵在这里；列目录是扫描自己的线程做的，只量它看不出来
    let first_batch = |lib: &Library, src: &SourcePath| {
        let (tx, rx) = mpsc::channel();
        let t = Instant::now();
        let p = lib.open_folder(src).unwrap();
        let ctl = p.scan(ScanOptions::default(), move |e| _ = tx.send((t.elapsed(), e)));
        loop {
            let (at, e) = rx.recv_timeout(Duration::from_secs(60)).expect("没有第一批");
            if matches!(e, ProjectScanEvent::Batch { .. }) {
                ctl.cancel();
                return at;
            }
        }
    };
    // 正常的和有位置卡着的各用一份访问层：线程、排队都是每份各有一套，卡住的那份影响不到正常的那份。
    // 两边挨着量、每轮对调先后：分成前后两段量的话，中间机器忙起来，比出来的是机器的忙闲
    let b = Bed::with_timeout("stuck", FsConfig::default().default_timeout, Turn::alone());
    let normal = b.another_library("projects-normal");
    // 卷是按路径的写法分的：测试里没有第二个盘，用一个没有的盘符，访问先在注入的那一层卡住
    b.faults.add_rule(Rule::new(Fault::Delay(Duration::from_secs(10))).path("NAS-stuck"));
    let nas = if std::env::consts::OS == "windows" {
        let free = (b'D'..=b'Z').map(|c| format!("{}:\\", c as char)).find(|d| !Path::new(d).exists()).unwrap();
        PathBuf::from(free).join("NAS-stuck")
    } else {
        PathBuf::from("/Volumes/NAS-stuck")
    };
    let folders: Vec<_> = (0..10).map(|i| b.folder(&format!("本机{i}"))).collect();
    folders.iter().for_each(|f| many(f, 2000));
    let (mut plain, mut busy, mut waiting) = (Vec::new(), Vec::new(), Vec::new());
    for (round, local) in folders.iter().enumerate() {
        let src = SourcePath::new(local);
        for stuck in [round % 2 == 1, round % 2 == 0] {
            let lib = if stuck { &b.lib } else { &normal };
            if stuck {
                // 前几轮发出的可能已经放弃，每次都重新发，量的时候一定有访问卡着。短的期限只给它们：
                // 本机的访问用平常的期限，机器忙时打开一个文件夹自己就可能超过一秒半
                waiting.extend((0..64).map(|i| {
                    let p = SourcePath::new(nas.join(format!("IMG_{round}_{i}.JPG")));
                    b.lib.fs().metadata(&p, shimmer_io::Opts::default().timeout(SHORT))
                }));
            }
            std::thread::sleep(Duration::from_millis(200));
            let took = first_batch(lib, &src);
            if stuck { &mut busy } else { &mut plain }.push(took);
        }
    }
    let (p, q) = (*plain.iter().min().unwrap(), *busy.iter().min().unwrap());
    println!("第一批：没有故障 {plain:?}，另一个位置卡住 {busy:?}");
    assert!(q <= p * 2 + Duration::from_millis(50), "{p:?} → {q:?}");
    assert!(b.faults.accesses().iter().any(|a| a.op == BackendOp::Metadata), "确实有访问卡着");
    for w in waiting {
        assert_eq!(w.wait().unwrap_err().kind(), ErrorKind::Timeout, "发给那个位置的访问全都卡到了期限");
    }
}

/// 每张照片：文件名 → 配对的另一张的文件名
fn pairs(p: &Project) -> Vec<(String, String)> {
    let v = views(p);
    let names: HashMap<&str, &str> = v.iter().map(|v| (v.id.as_str(), v.file_name.as_str())).collect();
    let mut out: Vec<(String, String)> =
        v.iter().filter_map(|v| Some((v.file_name.clone(), names[v.companion_id.as_deref()?].to_owned()))).collect();
    out.sort();
    out
}

fn both(a: &str, b: &str) -> [(String, String); 2] {
    [(a.to_owned(), b.to_owned()), (b.to_owned(), a.to_owned())]
}

#[test]
fn 同时拍出的_raw_和_jpeg_配成一对() {
    let b = Bed::new("pairs");
    let dir = b.folder("照片");
    let put = |name: &str, seed: u64| std::fs::write(dir.join(name), bytes(seed, 3000)).unwrap();
    for (i, name) in [
        "IMG_1.ARW",
        "IMG_1.JPG",
        "IMG_2.JPG",
        "IMG_3.ARW",
        "IMG_4.ARW",
        "IMG_4.JPG",
        "IMG_4.DNG",
        "IMG_5.ARW",
        "img_5.jpg",
    ]
    .iter()
    .enumerate()
    {
        put(name, i as u64 + 1);
    }
    // 旧项目：以前是两张各标各的，都改过
    let (p, _) = b.open(&dir);
    scan(&p);
    let id = |p: &Project, name: &str| views(p).into_iter().find(|v| v.file_name == name).unwrap().id;
    let (raw, jpeg) = (id(&p, "IMG_1.ARW"), id(&p, "IMG_1.JPG"));
    assert_eq!(pairs(&p), both("IMG_1.ARW", "IMG_1.JPG"));
    edit(&p, &raw, 0.5);
    edit(&p, &jpeg, -0.5);
    p.set_rating(&id(&p, "IMG_2.JPG"), 2).unwrap();
    p.close().unwrap();
    let pkg = std::fs::read_dir(b.dir.path().join("projects")).unwrap().next().unwrap().unwrap().path();
    let file = pkg.join("project.json");
    let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    for x in json["photos"].as_array_mut().unwrap() {
        x.as_object_mut().unwrap().remove("companion");
        if x["id"] == raw.as_str() {
            x["rating"] = 1.into();
        }
        if x["id"] == jpeg.as_str() {
            (x["rating"], x["flag"]) = (4.into(), "pick".into());
        }
    }
    std::fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();

    let (p, _) = b.open(&dir);
    assert_eq!(pairs(&p), [], "旧项目没有配对信息");
    scan(&p);
    assert_eq!(pairs(&p), both("IMG_1.ARW", "IMG_1.JPG"), "打开时自动配上");
    let look = |p: &Project| p.describe(&[raw.clone(), jpeg.clone()]);
    for v in look(&p) {
        assert!(v.edited, "两张的修改都在");
        assert_eq!((v.rating, v.flag), (4, shimmer_contract::project::PhotoFlag::Pick));
    }
    p.set_rating(&jpeg, 5).unwrap();
    p.set_flag(&raw, shimmer_contract::project::PhotoFlag::Reject).unwrap();
    p.close().unwrap();

    // 关掉重开：不用扫描，配对和共用的标记就在
    let (p, events) = b.open(&dir);
    assert_eq!(pairs(&p), both("IMG_1.ARW", "IMG_1.JPG"));
    for v in look(&p) {
        assert_eq!((v.rating, v.flag), (5, shimmer_contract::project::PhotoFlag::Reject));
    }
    // RAW 被拿走：JPEG 单独显示；另一张来了就配上
    std::fs::rename(dir.join("IMG_1.ARW"), b.dir.path().join("拿走.ARW")).unwrap();
    put("IMG_2.NEF", 50);
    scan(&p);
    assert_eq!(pairs(&p), both("IMG_2.JPG", "IMG_2.NEF"));
    let nef = views(&p).into_iter().find(|v| v.file_name == "IMG_2.NEF").unwrap();
    assert_eq!(nef.rating, 2, "新来的一张跟着原来的星级");
    // 配上的两张、拆开的两张各说一次
    let said = |e: &ProjectEvent| if let ProjectEvent::Pairs { pairs, .. } = e { pairs.len() } else { 0 };
    assert_eq!(events.lock().unwrap().iter().map(said).sum::<usize>(), 4);
    assert!(look(&p).iter().all(|v| v.edited), "拆开以后修改也都在");
    // 第三张同名的出现：不猜，拆开
    put("IMG_2.HEIC", 51);
    scan(&p);
    assert_eq!(pairs(&p), []);
}

#[test]
fn 单独打开的照片和重新关联后_配对照样在() {
    let b = Bed::new("pairs-loose");
    let (one, two) = (b.folder("一"), b.folder("二"));
    let mut files = Vec::new();
    for (i, f) in [one.join("A.CR3"), one.join("A.JPG"), two.join("B.CR3"), one.join("B.JPG")].into_iter().enumerate() {
        std::fs::write(&f, bytes(i as u64 + 1, 3000)).unwrap();
        files.push(SourcePath::new(f));
    }
    let p = b.lib.open_photos(&files).unwrap();
    scan(&p);
    assert_eq!(pairs(&p), both("A.CR3", "A.JPG"), "不同文件夹里的 B 不配");

    let moved = b.dir.path().join("一改名");
    std::fs::rename(&one, &moved).unwrap();
    scan(&p);
    assert_eq!(pairs(&p), both("A.CR3", "A.JPG"), "一起不见的还是一对");
    let r = relink(&p, &moved);
    assert_eq!((r.matched, r.total), (3, 3));
    assert_eq!(pairs(&p), both("A.CR3", "A.JPG"));
    scan(&p);
    assert_eq!(pairs(&p), both("A.CR3", "A.JPG"));
    assert!(views(&p).iter().all(|v| v.status == PhotoStatus::Ok));
}

#[test]
fn 缩略图缓存超过上限时自动清理() {
    use shimmer_io::{Opts, ThumbCache, ThumbFormat, Thumbnail, WritableRoot};
    let b = Bed::new("thumb-limit");
    const MAX: u64 = 1 << 20;
    let root = b.dir.path().join("cache");
    let cache = ThumbCache::new(b.lib.fs().clone(), WritableRoot::cache(&root)).unwrap().with_limit(MAX);
    let used = || {
        let mut n = 0;
        for d in std::fs::read_dir(root.join("thumbs/v1")).unwrap().flatten() {
            n += std::fs::read_dir(d.path())
                .unwrap()
                .flatten()
                .filter_map(|f| f.metadata().ok())
                .map(|m| m.len())
                .sum::<u64>();
        }
        n
    };
    let thumb = Thumbnail { format: ThumbFormat::Jpeg, width: 8, height: 8, data: vec![7; 20_000] };
    for i in 0..200u32 {
        cache.put(&format!("{i:032x}"), &thumb, Opts::default()).wait().unwrap();
    }
    let until = Instant::now() + Duration::from_secs(20);
    while used() > MAX {
        assert!(Instant::now() < until, "没有清理：{}", used());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(used() > MAX / 2, "只清到上限附近");
    assert!(cache.get(&format!("{:032x}", 199), Opts::default()).wait().unwrap().is_some(), "最近的留着");
}
