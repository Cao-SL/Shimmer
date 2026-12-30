//! 原图的本机副本（`IO-20261216-01` V2 和 V1 里"复制到本机"这一段）：内容相同、原图不变、按最近使用淘汰、
//! 正在用的不淘汰、清空后能重来；复制途中断开、没权限、取消、缓存盘写不了。
mod common;

use common::{TempDir, bytes};
use shimmer_io::{
    CancelToken, ErrorKind, Fs, FsConfig, LocationKind, Opts, Originals, SourcePath, WritableRoot,
    backend::fault::{BackendOp, Fault, FaultBackend, Rule},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const MB: usize = 1 << 20;

struct Bed {
    dir: TempDir,
    faults: Arc<FaultBackend>,
    fs: Fs,
}

/// 路径里有 NAS 的当成网络位置
fn kind(p: &Path) -> LocationKind {
    if p.to_string_lossy().contains("NAS") { LocationKind::Network } else { LocationKind::Local }
}

impl Bed {
    fn new(name: &str) -> Self {
        let dir = TempDir::new(name);
        std::fs::create_dir_all(dir.path().join("NAS")).unwrap();
        let faults = Arc::new(FaultBackend::default());
        let cfg = FsConfig {
            default_timeout: Duration::from_millis(1500),
            location_classifier: Some(kind),
            ..FsConfig::default()
        };
        let fs = Fs::with_backend(faults.clone(), cfg);
        Self { dir, faults, fs }
    }
    fn originals(&self, max: u64) -> Originals {
        Originals::new(self.fs.clone(), WritableRoot::cache(self.dir.path().join("cache")), max).unwrap()
    }
    fn photo(&self, name: &str, seed: u64, len: usize) -> SourcePath {
        let p = self.dir.path().join("NAS").join(name);
        std::fs::write(&p, bytes(seed, len)).unwrap();
        SourcePath::new(p)
    }
    fn fingerprint(&self, p: &SourcePath) -> shimmer_io::Fingerprint {
        self.fs.quick_fingerprint(p, Opts::default()).wait().unwrap()
    }
    fn fetch(&self, o: &Originals, p: &SourcePath) -> Result<Option<shimmer_io::Lease>, shimmer_io::IoError> {
        o.fetch(p, &self.fingerprint(p), &CancelToken::new(), &mut |_, _| {})
    }
    fn copies(&self) -> Vec<PathBuf> {
        let dir = self.dir.path().join("cache/originals/v1");
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().map(|e| e.unwrap().path()).collect();
        v.sort();
        v
    }
}

fn set_modified(p: &Path, t: SystemTime) {
    std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
}

/// 删除是在后台做的：等一等
fn wait_gone(p: &Path) {
    let until = Instant::now() + Duration::from_secs(5);
    while p.exists() {
        assert!(Instant::now() < until, "没有删掉");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn stamp(p: &SourcePath) -> (Vec<u8>, SystemTime) {
    (std::fs::read(p.as_path()).unwrap(), std::fs::metadata(p.as_path()).unwrap().modified().unwrap())
}

#[test]
fn 副本和原图相同_原图不变_名字里没有照片名() {
    let b = Bed::new("originals-same");
    let photo = b.photo("隐私-secret.ARW", 1, 3 * MB + 17);
    let before = stamp(&photo);
    let o = b.originals(100 * MB as u64);
    assert!(o.wants(&photo));
    let local = b.dir.path().join("本机.jpg");
    std::fs::write(&local, b"x").unwrap();
    assert!(!o.wants(&SourcePath::new(&local)), "本机硬盘上的照片不复制");
    let fp = b.fingerprint(&photo);
    assert!(o.get(&fp).is_none());

    let mut seen = Vec::new();
    let lease = o.fetch(&photo, &fp, &CancelToken::new(), &mut |a, t| seen.push((a, t))).unwrap().unwrap();
    let total = before.0.len() as u64;
    assert_eq!(seen.first(), Some(&(0, total)), "一开始就报进度");
    assert_eq!(seen.last(), Some(&(total, total)));
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0));
    assert_eq!(std::fs::read(lease.path().as_path()).unwrap(), before.0, "副本逐字节相同");
    assert!(lease.holds(&before.0) && !lease.holds(&before.0[1..]));
    assert_eq!(stamp(&photo), before, "原图不变");
    assert_eq!(o.usage().bytes, total);
    let names = b.copies();
    assert_eq!(names.len(), 1);
    let name = names[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(!name.contains("secret") && !name.contains("隐私"), "{name}");

    // 第二次直接给，不碰原图；原图所在的位置断了也给
    b.faults.add_rule(Rule::new(Fault::Fail(io::ErrorKind::NetworkDown)).path("NAS"));
    b.faults.clear_accesses();
    let again = o.get(&fp).unwrap();
    assert_eq!(again.path().as_path(), lease.path().as_path());
    assert!(b.faults.accesses().iter().all(|a| !a.path.to_string_lossy().contains("NAS")));
    // 照片目录里从来没有写过东西
    assert_eq!(std::fs::read_dir(b.dir.path().join("NAS")).unwrap().count(), 1);
}

#[test]
fn 超过上限按最近使用淘汰_正在用的不淘汰_重开后次序还在() {
    let b = Bed::new("originals-lru");
    let photos: Vec<SourcePath> = (0..5).map(|i| b.photo(&format!("{i}.jpg"), i as u64 + 1, MB)).collect();
    let fps: Vec<_> = photos.iter().map(|p| b.fingerprint(p)).collect();
    let o = b.originals(3 * MB as u64);
    let held = b.fetch(&o, &photos[0]).unwrap().unwrap();
    drop(b.fetch(&o, &photos[1]).unwrap().unwrap());
    std::thread::sleep(Duration::from_millis(30));
    drop(b.fetch(&o, &photos[2]).unwrap().unwrap());
    std::thread::sleep(Duration::from_millis(30));
    drop(o.get(&fps[1]).unwrap()); // 1 比 2 用得晚
    drop(b.fetch(&o, &photos[3]).unwrap().unwrap());
    let has = |o: &Originals| fps.iter().map(|f| o.get(f).is_some()).collect::<Vec<_>>();
    assert_eq!(has(&o), [true, true, false, true, false], "淘汰最久没用的 2；0 最旧但正在用");
    assert_eq!(b.copies().len(), 3);

    // 比上限还大的不复制，也不为它淘汰别的
    let big = b.photo("big.arw", 99, 3 * MB + 1);
    assert!(b.fetch(&o, &big).unwrap().is_none());
    assert_eq!(b.copies().len(), 3);

    // 重开（内存里的记录没了）：照目录重建；很久以前没写完的临时文件清掉，不认识的不动。
    // 刚写的临时文件可能是另一个浮光正在写的，留着
    drop(held);
    let dir = b.dir.path().join("cache/originals/v1");
    let (stale, live) = (dir.join(".copy.abc.shimmer-tmp"), dir.join(".copy.def.shimmer-tmp"));
    std::fs::write(&stale, b"half").unwrap();
    std::fs::write(&live, b"writing").unwrap();
    set_modified(&stale, SystemTime::now() - Duration::from_secs(48 * 3600));
    std::fs::write(dir.join("用户自己放的.txt"), b"x").unwrap();
    drop(o);
    let o = b.originals(3 * MB as u64);
    assert_eq!(o.usage().files, 3);
    assert!(!stale.exists() && live.exists() && dir.join("用户自己放的.txt").exists());

    // 调小上限马上淘汰；清空后能重新复制；上限 0 不复制
    o.set_max_bytes(MB as u64);
    assert_eq!(o.usage().files, 1);
    assert_eq!(o.clear().files, 0);
    assert!(b.fetch(&o, &photos[4]).unwrap().is_some());
    o.set_max_bytes(0);
    assert!(!o.wants(&photos[4]));
    assert_eq!(o.usage().files, 0);
}

#[test]
fn 副本被从外面删掉或改了_重新复制() {
    let b = Bed::new("originals-external");
    let photo = b.photo("a.jpg", 1, MB);
    let o = b.originals(100 * MB as u64);
    drop(b.fetch(&o, &photo).unwrap().unwrap());
    std::fs::remove_file(&b.copies()[0]).unwrap();
    assert!(o.get(&b.fingerprint(&photo)).is_none());
    drop(b.fetch(&o, &photo).unwrap().unwrap());
    std::fs::write(&b.copies()[0], b"short").unwrap();
    let l = b.fetch(&o, &photo).unwrap().unwrap();
    assert_eq!(std::fs::read(l.path().as_path()).unwrap(), stamp(&photo).0);
}

#[test]
fn 复制途中出的故障_原因相符_不留半截文件() {
    let b = Bed::new("originals-faults");
    let photo = b.photo("a.arw", 1, 6 * MB);
    let before = stamp(&photo);
    let fp = b.fingerprint(&photo);
    let o = b.originals(100 * MB as u64);
    let cases: Vec<(&str, Rule, ErrorKind)> = vec![
        ("读到一半断开", Rule::new(Fault::CutAfter(2 * MB as u64)).ops(&[BackendOp::OpenRead]), ErrorKind::Offline),
        (
            "卡住",
            Rule::new(Fault::Delay(Duration::from_secs(6))).ops(&[BackendOp::Read]).after(2).times(1),
            ErrorKind::Timeout,
        ),
        ("没权限", Rule::new(Fault::Fail(io::ErrorKind::PermissionDenied)), ErrorKind::PermissionDenied),
        ("不见了", Rule::new(Fault::Fail(io::ErrorKind::NotFound)), ErrorKind::NotFound),
    ];
    for (what, rule, want) in cases {
        b.faults.clear_rules();
        b.faults.add_rule(rule.path("NAS"));
        let started = Instant::now();
        let e = o.fetch(&photo, &fp, &CancelToken::new(), &mut |_, _| {}).unwrap_err();
        assert_eq!(e.kind(), want, "{what}");
        assert!(started.elapsed() < Duration::from_secs(3), "{what}：{:?}", started.elapsed());
        assert!(b.copies().is_empty(), "{what}：留下了 {:?}", b.copies());
    }
    b.faults.clear_rules();
    assert!(o.fetch(&photo, &fp, &CancelToken::new(), &mut |_, _| {}).unwrap().is_some(), "撤掉故障后照样能复制");
    assert_eq!(stamp(&photo), before);
}

#[test]
fn 慢但在往前走的不算超时_随时能取消() {
    let b = Bed::new("originals-slow");
    let photo = b.photo("a.arw", 1, 6 * MB);
    let fp = b.fingerprint(&photo);
    let o = b.originals(100 * MB as u64);
    // 每一块 400 毫秒，加起来超过 1.5 秒的期限
    b.faults.add_rule(Rule::new(Fault::Delay(Duration::from_millis(400))).path("NAS").ops(&[BackendOp::Read]));
    let started = Instant::now();
    assert!(o.fetch(&photo, &fp, &CancelToken::new(), &mut |_, _| {}).unwrap().is_some());
    assert!(started.elapsed() > Duration::from_millis(1500), "{:?}", started.elapsed());
    o.clear();

    let cancel = CancelToken::new();
    let at = std::cell::Cell::new(None);
    let e = o
        .fetch(&photo, &fp, &cancel, &mut |done, _| {
            if done > 0 && at.get().is_none() {
                at.set(Some(Instant::now()));
                cancel.cancel();
            }
        })
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    assert!(at.get().unwrap().elapsed() < Duration::from_millis(300), "取消马上生效");
    b.faults.clear_rules();
    // 临时文件的删除排在卡住的写入后面，稍等
    let until = Instant::now() + Duration::from_secs(3);
    while !b.copies().is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(b.copies().is_empty());
}

#[test]
fn 缓存盘写不了_不算打不开照片() {
    let b = Bed::new("originals-disk");
    let photo = b.photo("a.arw", 1, 2 * MB);
    let o = b.originals(100 * MB as u64);
    for (op, kind) in [
        (BackendOp::CreateWrite, io::ErrorKind::PermissionDenied),
        (BackendOp::WriteAt, io::ErrorKind::StorageFull),
        (BackendOp::SyncWrite, io::ErrorKind::StorageFull),
        (BackendOp::Rename, io::ErrorKind::PermissionDenied),
    ] {
        b.faults.clear_rules();
        b.faults.add_rule(Rule::new(Fault::Fail(kind)).path("originals").ops(&[op]));
        assert!(b.fetch(&o, &photo).unwrap().is_none(), "{op:?}");
        assert!(b.copies().is_empty(), "{op:?}");
    }
}

#[test]
fn 复制期间原图被改写_用改过之后的内容() {
    let b = Bed::new("originals-changed");
    let photo = b.photo("a.arw", 1, 3 * MB);
    let fp = b.fingerprint(&photo);
    let o = b.originals(100 * MB as u64);
    let new = bytes(7, 3 * MB);
    let mut once = Some(new.clone());
    let lease = o
        .fetch(&photo, &fp, &CancelToken::new(), &mut |done, _| {
            if done > 0
                && let Some(d) = once.take()
            {
                std::fs::write(photo.as_path(), d).unwrap();
                let t = SystemTime::now() + Duration::from_secs(5);
                std::fs::File::options().write(true).open(photo.as_path()).unwrap().set_modified(t).unwrap();
            }
        })
        .unwrap()
        .unwrap();
    assert!(std::fs::read(lease.path().as_path()).unwrap() == new, "不能是新旧各一半");
    drop(lease);
    assert_eq!(b.copies().len(), 1);
    assert!(o.get(&b.fingerprint(&photo)).is_some(), "名字按实际复制到的内容起");
}

#[test]
fn 同一张同时要_只复制一份() {
    let b = Bed::new("originals-once");
    let photo = b.photo("a.arw", 1, 4 * MB);
    let fp = b.fingerprint(&photo);
    let o = b.originals(100 * MB as u64);
    b.faults.add_rule(Rule::new(Fault::Delay(Duration::from_millis(50))).path("NAS").ops(&[BackendOp::Read]));
    b.faults.clear_accesses();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| assert!(o.fetch(&photo, &fp, &CancelToken::new(), &mut |_, _| {}).unwrap().is_some()));
        }
    });
    let created = b.faults.accesses().iter().filter(|a| a.op == BackendOp::CreateWrite).count();
    assert_eq!(created, 1);
}

/// 大小、头尾都一样，只改了中间：修改时间变了就不给旧的副本
#[test]
fn 原图改过之后不给旧副本() {
    let b = Bed::new("originals-middle");
    let photo = b.photo("a.arw", 1, MB);
    let o = b.originals(100 * MB as u64);
    let old = b.fingerprint(&photo);
    drop(b.fetch(&o, &photo).unwrap().unwrap());
    let mut data = stamp(&photo).0;
    data[MB / 2] ^= 0xff;
    std::fs::write(photo.as_path(), &data).unwrap();
    set_modified(photo.as_path(), SystemTime::now() + Duration::from_secs(60));
    let new = b.fingerprint(&photo);
    assert_eq!((&old.quick_hash, old.size), (&new.quick_hash, new.size), "快速指纹看不出来");
    assert!(o.get(&new).is_none());
    let copy = b.fetch(&o, &photo).unwrap().unwrap();
    assert!(std::fs::read(copy.path().as_path()).unwrap() == data);
}

#[test]
fn 不要了的副本_还有人用着就等放手再删() {
    let b = Bed::new("originals-discard");
    let photo = b.photo("a.arw", 1, MB);
    let o = b.originals(100 * MB as u64);
    let held = b.fetch(&o, &photo).unwrap().unwrap();
    let fp = b.fingerprint(&photo);
    o.discard(o.get(&fp).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    assert!(held.path().as_path().exists(), "别处还在用");
    assert!(o.get(&fp).is_none(), "不再给新的人用");
    // 重新复制的一份不受影响：前一份放手时删的不是它
    let fresh = b.fetch(&o, &photo).unwrap().unwrap();
    let old = held.path().as_path().to_path_buf();
    drop(held);
    wait_gone(&old);
    std::thread::sleep(Duration::from_millis(200));
    assert!(std::fs::read(fresh.path().as_path()).unwrap() == stamp(&photo).0);
    assert_eq!(o.usage().files, 1);
}

/// 只放得下一份，几处同时要两张照片：拿到手的副本一定读得到、内容对
#[test]
fn 一边淘汰一边复制_拿到手的不会被删() {
    let b = Bed::new("originals-race");
    let photos: Vec<SourcePath> = (0..2).map(|i| b.photo(&format!("{i}.jpg"), i + 1, 200_000)).collect();
    let want: Vec<Vec<u8>> = photos.iter().map(|p| stamp(p).0).collect();
    let o = b.originals(300_000);
    let got = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for t in 0..4usize {
            let (o, b, photos, want, got) = (&o, &b, &photos, &want, &got);
            s.spawn(move || {
                for n in 0..60 {
                    let i = (t + n) % 2;
                    let Some(l) = b.fetch(o, &photos[i]).unwrap() else { continue };
                    let data = std::fs::read(l.path().as_path());
                    assert!(data.is_ok_and(|d| d == want[i]), "拿着的时候不能被删");
                    got.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            });
        }
    });
    assert!(got.into_inner() > 0);
}
