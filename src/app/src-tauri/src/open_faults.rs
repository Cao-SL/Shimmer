//! 打开照片的故障注入（`IO-20261216-01` V1、V3、V8）：照片在"网络位置"上，注入高延迟、读到一半断开、无权限、
//! 文件消失、被占用。经过真的解码子进程，照片是程序生成的 PNG。
#[cfg(test)]
mod tests {
    use crate::{
        io_cmd::{Relinking, Watch},
        photo::{FLAT_MIDDLE, Progress, flat_tiff},
        project_cmd::HubEvent,
        view_cmd::tests::{TempDir, World, active, doc, expose, world_on, write_png},
    };
    use shimmer_decode::reason;
    use shimmer_io::{
        Fs, FsConfig, LocationKind, LocationState, PhotoStatus,
        backend::fault::{BackendOp, Fault, FaultBackend, Rule},
        fingerprint::is_pending,
    };
    use std::{
        io,
        path::{MAIN_SEPARATOR, Path},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    /// 每一次访问的期限（应用里是 15 秒，测试里缩短）
    const LIMIT: Duration = Duration::from_secs(1);

    /// `<临时目录>/NAS/` 下面的当成网络位置
    fn nas() -> String {
        format!("{MAIN_SEPARATOR}NAS{MAIN_SEPARATOR}")
    }

    fn kind(p: &Path) -> LocationKind {
        if p.to_string_lossy().contains(&nas()) { LocationKind::Network } else { LocationKind::Local }
    }

    struct Bed {
        w: World,
        faults: Arc<FaultBackend>,
        project: String,
        photos: Vec<String>,
    }

    fn bed(name: &str) -> Bed {
        let dir = TempDir::new(name);
        let folder = dir.0.join("NAS").join("旅行");
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..3u32 {
            write_png(&folder.join(format!("{i}.png")), 320, 200, i * 40);
        }
        let faults = Arc::new(FaultBackend::default());
        let cfg = FsConfig {
            default_timeout: LIMIT,
            location_classifier: Some(kind),
            os_error_classifier: Some(shimmer_platform::fs_errors::classify_os_error),
            ..FsConfig::default()
        };
        let w = world_on(dir, Fs::with_backend(faults.clone(), cfg));
        let token = w.hub.issue_token(folder);
        let project =
            serde_json::to_value(w.hub.open_folder(&token).unwrap()).unwrap()["id"].as_str().unwrap().to_owned();
        w.hub.scan_blocking(&project);
        let photos = w.hub.photo_ids_by_name(&project);
        let b = Bed { w, faults, project, photos };
        // 等核对完：每张都记下了指纹
        let until = Instant::now() + Duration::from_secs(20);
        let mut again = Instant::now() + Duration::from_secs(3);
        while b.photos.iter().any(|p| is_pending(&b.target(p).fingerprint)) {
            assert!(Instant::now() < until, "核对没有结束");
            std::thread::sleep(Duration::from_millis(10));
            // 期限只有一秒，机器很忙时正常的核对也可能超时：再扫一遍
            if Instant::now() > again {
                b.w.hub.scan_blocking(&b.project);
                again += Duration::from_secs(3);
            }
        }
        b
    }

    impl Bed {
        fn target(&self, photo: &str) -> shimmer_io::project::PhotoTarget {
            self.w.hub.photo_target(&self.project, photo).unwrap()
        }
        /// 打开；返回结果（失败时是原因代码或错误码）、第一次有进展的时间、总时间
        fn open(&self, photo: &str) -> (Result<(), String>, Option<Duration>, Duration) {
            let first = Mutex::new(None);
            let start = Instant::now();
            let r = self.w.views.open(photo, &self.target(photo), &|_| {
                first.lock().unwrap().get_or_insert_with(|| start.elapsed());
            });
            let r = r.map(|_| ()).map_err(|e| match e.code() {
                "photoUnopenable" => e.detail("reason").as_str().unwrap().to_owned(),
                other => other.to_owned(),
            });
            let first = *first.lock().unwrap();
            (r, first, start.elapsed())
        }
        fn close_photo(&self) {
            self.w.views.release(|_| true);
        }
        fn cut(&self, fault: Fault) {
            self.faults.add_rule(Rule::new(fault).path(nas()));
        }
        fn originals(&self) -> Vec<Vec<u8>> {
            (0..3).map(|i| std::fs::read(self.w.dir.0.join(format!("NAS/旅行/{i}.png"))).unwrap()).collect()
        }
    }

    /// 四种故障（加上被占用），打开时一直都在：马上有进展，原因和故障相符，程序照常，撤掉之后照样能打开
    #[test]
    fn 复制到本机时出的故障_原因相符() {
        let b = bed("open-faults-copy");
        let before = b.originals();
        let photo = &b.photos[0];
        let mut cases = vec![
            ("高延迟", Fault::Delay(Duration::from_secs(8)), reason::NO_RESPONSE),
            ("读到一半断开", Fault::CutAfter(100), reason::OFFLINE),
            ("无权限", Fault::Fail(io::ErrorKind::PermissionDenied), reason::NO_PERMISSION),
            ("文件消失", Fault::Fail(io::ErrorKind::NotFound), reason::MISSING),
        ];
        if cfg!(windows) {
            cases.push(("被别的程序占用", Fault::FailOs(32), reason::BUSY));
        }
        let mut seen = std::collections::HashSet::new();
        for (what, fault, want) in cases {
            b.cut(fault);
            let (r, first, total) = b.open(photo);
            assert_eq!(r.unwrap_err(), want, "{what}");
            assert!(first.is_some_and(|t| t < Duration::from_secs(3)), "{what}：{first:?}");
            assert!(total < Duration::from_secs(8), "{what}：{total:?}");
            assert!(seen.insert(want), "各有各的原因");
            b.faults.clear_rules();
        }
        // 看指纹时还好好的，复制的途中才断开
        b.faults.add_rule(
            Rule::new(Fault::Fail(io::ErrorKind::ConnectionReset)).path(nas()).ops(&[BackendOp::Read]).after(2),
        );
        assert_eq!(b.open(photo).0.unwrap_err(), reason::OFFLINE);
        b.faults.clear_rules();
        assert_eq!(b.open(photo).0, Ok(()));
        assert_eq!(b.originals(), before, "原图不变");
    }

    /// 本机副本读不了：改为直接读原图；原图也读不了时，给的是原图的原因
    #[test]
    fn 读本机副本时出的故障_改读原图() {
        let b = bed("open-faults-read");
        let photo = &b.photos[0];
        for (what, fault) in [
            ("高延迟", Fault::Delay(Duration::from_secs(4))),
            ("读到一半断开", Fault::CutAfter(100)),
            ("无权限", Fault::Fail(io::ErrorKind::PermissionDenied)),
            ("文件消失", Fault::Fail(io::ErrorKind::NotFound)),
        ] {
            // 有副本、没有解码缓存
            assert_eq!(b.open(photo).0, Ok(()));
            b.close_photo();
            b.w.views.clear_decoded();
            let on_copy = |fault| Rule::new(fault).path("originals").ops(&[BackendOp::OpenRead, BackendOp::Read]);
            b.faults.add_rule(on_copy(fault.clone()));
            let (r, first, total) = b.open(photo);
            assert_eq!(r, Ok(()), "{what}：原图还在，照样打得开");
            assert!(
                first.unwrap() < Duration::from_secs(3) && total < Duration::from_secs(8),
                "{what}：{first:?} {total:?}"
            );
            b.close_photo();
            b.w.views.clear_decoded();
            b.faults.clear_rules();

            assert_eq!(b.open(photo).0, Ok(()));
            b.close_photo();
            b.w.views.clear_decoded();
            b.faults.add_rule(on_copy(fault));
            b.cut(Fault::Fail(io::ErrorKind::NetworkUnreachable));
            assert_eq!(b.open(photo).0.unwrap_err(), reason::OFFLINE, "{what}：两边都读不了");
            b.faults.clear_rules();
        }
    }

    /// 卡住的时候用户点取消，或者换了一张：马上停下来
    #[test]
    fn 卡住时能取消() {
        let b = bed("open-faults-cancel");
        b.cut(Fault::Delay(Duration::from_secs(5)));
        let photo = b.photos[0].clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let opening = s.spawn(|| {
                let r = b.w.views.open(&photo, &b.target(&photo), &|p| _ = tx.send(p));
                (r.unwrap_err().code().to_owned(), Instant::now())
            });
            assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), Progress::Connecting);
            std::thread::sleep(Duration::from_millis(200));
            let at = Instant::now();
            b.w.views.cancel_open("别的照片");
            b.w.views.cancel_open(&photo);
            let (code, done) = opening.join().unwrap();
            assert_eq!(code, "cancelled");
            assert!(done - at < Duration::from_secs(1), "{:?}", done - at);
        });
    }

    /// 照片进了缓存之后位置断开：照样打开、改、导出、关掉重开；没进缓存的给出原因
    #[test]
    fn 断开后缓存里的照片照常用() {
        let b = bed("open-offline");
        let before = b.originals();
        let (a, other) = (&b.photos[0], &b.photos[1]);
        let d = doc(a, &active(&b.w, &b.project, a));
        for decoded in [true, false] {
            b.faults.clear_rules();
            assert_eq!(b.open(a).0, Ok(()));
            b.close_photo();
            if !decoded {
                b.w.views.clear_decoded();
            }
            b.cut(Fault::Delay(Duration::from_secs(20)));
            let (r, first, total) = b.open(other);
            assert_eq!(r.unwrap_err(), reason::NO_RESPONSE, "没进缓存的");
            assert!(first.unwrap() < Duration::from_secs(3) && total < Duration::from_secs(8));
            let (r, _, total) = b.open(a);
            assert_eq!(r, Ok(()), "解码缓存在不在：{decoded}");
            assert!(total < Duration::from_secs(6), "{total:?}");
            expose(&b.w, &d, if decoded { 0.5 } else { 1.0 });
        }
        // 导出要的内容、拍摄信息都从本机来
        b.close_photo();
        b.faults.clear_accesses();
        let ready = b.w.views.photo_for_export(a, &b.target(a), &shimmer_io::CancelToken::new()).unwrap();
        assert_eq!((ready.pyramid.source.width, ready.pyramid.source.height), (320, 200));
        assert!(!ready.read_from.as_path().to_string_lossy().contains(&nas()));
        assert_eq!(std::fs::read(ready.read_from.as_path()).unwrap(), before[0]);
        drop(ready);

        // 关掉项目再打开，修改还在
        b.w.hub.close(&b.project, false).unwrap();
        b.w.hub.open_known(&b.project).unwrap();
        let document = b.w.edits.document_of(&d).unwrap();
        assert!(serde_json::to_string(&document).unwrap().contains("\"exposure\":1"), "{document:?}");
        assert_eq!(b.open(a).0, Ok(()));
        assert_eq!(b.originals(), before, "原图不变");
        b.w.hub.close_all();
    }

    /// 大小、头尾都没变，只改了中间（修改时间变了）：连得上时不用旧的副本和解码缓存；连不上时用本机最新的
    #[test]
    fn 只改了中间的照片_连得上时看新的_连不上时用本机的() {
        let b = bed("open-middle");
        let path = b.w.dir.0.join("NAS/旅行/z.tif");
        let put = |middle: u8, secs: u64| {
            std::fs::write(&path, flat_tiff(middle)).unwrap();
            let t = std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();
        };
        put(50, 0);
        b.w.hub.scan_blocking(&b.project);
        let z = b.w.hub.photo_ids_by_name(&b.project).pop().unwrap();
        wait_for("记下指纹", Duration::from_secs(20), || !is_pending(&b.target(&z).fingerprint));
        let export = || {
            let r = b.w.views.photo_for_export(&z, &b.target(&z), &shimmer_io::CancelToken::new()).unwrap();
            (r.pyramid.source.bytes()[FLAT_MIDDLE].to_vec(), std::fs::read(r.read_from.as_path()).unwrap())
        };
        let open = || {
            assert_eq!(b.open(&z).0, Ok(()));
            b.close_photo();
            b.w.views.wait_decoded();
        };
        open();
        let (old, file) = export();
        assert!(file == flat_tiff(50));
        put(200, 60);
        let (new, file) = export();
        assert!(new != old && file == flat_tiff(200), "导出的是新内容");
        open();
        b.cut(Fault::Fail(io::ErrorKind::NetworkUnreachable));
        for decoded in [true, false] {
            if !decoded {
                b.w.views.clear_decoded();
            }
            let (seen, file) = export();
            assert!(seen == new && file == flat_tiff(200), "解码缓存在不在：{decoded}");
        }
        b.w.hub.close_all();
    }

    /// 只有可能断开的位置才在本机留副本；本机硬盘上的照片不重复占地方
    #[test]
    fn 网络位置的照片有副本_本机的没有() {
        let b = bed("open-copies");
        let copies = |b: &Bed| std::fs::read_dir(b.w.dir.0.join("cache/originals/v1")).map_or(0, |d| d.count());
        let local = b.w.dir.0.join("本机");
        std::fs::create_dir_all(&local).unwrap();
        write_png(&local.join("x.png"), 100, 60, 7);
        let token = b.w.hub.issue_token(local);
        let s = serde_json::to_value(b.w.hub.open_folder(&token).unwrap()).unwrap();
        let id = s["id"].as_str().unwrap();
        b.w.hub.scan_blocking(id);
        let x = &b.w.hub.photo_ids_by_name(id)[0];
        let progress = Mutex::new(Vec::new());
        b.w.views.open(x, &b.w.hub.photo_target(id, x).unwrap(), &|p| progress.lock().unwrap().push(p)).unwrap();
        assert!(progress.lock().unwrap().is_empty(), "本机的照片不显示进度");
        assert_eq!(copies(&b), 0);
        let (a, target) = (&b.photos[0], b.target(&b.photos[0]));
        b.w.views.open(a, &target, &|p| progress.lock().unwrap().push(p)).unwrap();
        assert_eq!(copies(&b), 1);
        let progress = progress.into_inner().unwrap();
        let total = std::fs::metadata(target.src.as_path()).unwrap().len();
        assert_eq!(progress.first(), Some(&Progress::Connecting));
        assert!(progress.contains(&Progress::Copying { done: total, total }));
        assert_eq!(progress.last(), Some(&Progress::Decoding));
        b.w.hub.close_all();
    }

    fn wait_for(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) {
        let until = Instant::now() + limit;
        while !ok() {
            assert!(Instant::now() < until, "等不到：{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 定时看位置：断开后照片一起变成离线，撤掉故障后自己恢复；关掉以后不再看
    #[test]
    fn 位置断开后自动恢复() {
        let b = bed("open-watch");
        let project = b.w.hub.project(&b.project).unwrap();
        let count = |s: PhotoStatus| project.describe(&b.photos).iter().filter(|v| v.status == s).count();
        assert_eq!(count(PhotoStatus::Ok), 3);
        let watch = Watch::every(&b.w.hub, Duration::from_millis(100));
        wait_for("看过一遍", Duration::from_secs(5), || {
            b.faults.accesses().iter().any(|a| a.op == BackendOp::Metadata && a.path.ends_with("旅行"))
        });
        b.cut(Fault::Fail(io::ErrorKind::NetworkUnreachable));
        wait_for("都离线", Duration::from_secs(10), || count(PhotoStatus::Offline) == 3);
        assert_eq!(project.location(), LocationState::Offline);
        b.faults.clear_rules();
        wait_for("都恢复", Duration::from_secs(10), || count(PhotoStatus::Ok) == 3);
        assert_eq!(project.location(), LocationState::Online);

        watch.set_every(None);
        std::thread::sleep(Duration::from_millis(400));
        b.faults.clear_accesses();
        std::thread::sleep(Duration::from_millis(500));
        assert!(!b.faults.accesses().iter().any(|a| a.path.to_string_lossy().contains(&nas())), "关掉后不再访问");
        drop(watch);
        drop(project);
        b.w.hub.close_all();
    }

    /// 断开期间文件夹里多出来的照片、子文件夹和别的文件：恢复后送给界面，不用手动刷新
    #[test]
    fn 断开期间新增的_恢复后送给界面() {
        let b = bed("open-added");
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        b.w.hub.subscribe(Arc::new(move |e| {
            if let HubEvent::Listed(v) = e {
                sink.lock().unwrap().push(v);
            }
        }));
        b.w.hub.check_locations();
        b.cut(Fault::Fail(io::ErrorKind::NetworkUnreachable));
        b.w.hub.check_locations();
        let project = b.w.hub.project(&b.project).unwrap();
        assert_eq!(project.location(), LocationState::Offline);
        let folder = b.w.dir.0.join("NAS/旅行");
        write_png(&folder.join("新的.png"), 40, 30, 7);
        std::fs::write(folder.join("片子.mp4"), b"x").unwrap();
        std::fs::create_dir(folder.join("第二天")).unwrap();
        b.faults.clear_rules();
        b.w.hub.check_locations();
        let list = |key: &str| -> Vec<serde_json::Value> {
            events.lock().unwrap().iter().flat_map(|v| v[key].as_array().unwrap().clone()).collect()
        };
        wait_for("新增的", Duration::from_secs(10), || !list("photos").is_empty() && !list("folders").is_empty());
        let photos = list("photos");
        assert_eq!(photos.len(), 1, "原来就有的不再送：{photos:?}");
        assert_eq!((&photos[0]["fileName"], &photos[0]["status"]), (&"新的.png".into(), &"ok".into()));
        assert_eq!(list("others")[0]["name"], "片子.mp4");
        let day = &list("folders")[0];
        assert!(day["token"].is_string() && day["path"].is_null(), "只给令牌，不给路径：{day}");
        assert!(events.lock().unwrap().iter().all(|v| v["type"] == "listed" && v["projectId"] == b.project.as_str()));
        drop(project);
        b.w.hub.close_all();
    }

    /// 照片文件夹改了名：重新关联后，再打开新文件夹得到的还是原来的项目，修改都在
    #[test]
    fn 重新关联后打开新文件夹还是这个项目() {
        let b = bed("open-relink");
        let a = &b.photos[0];
        let d = doc(a, &active(&b.w, &b.project, a));
        assert_eq!(b.open(a).0, Ok(()));
        expose(&b.w, &d, 1.5);
        b.close_photo();
        let to = b.w.dir.0.join("NAS").join("云南");
        std::fs::rename(b.w.dir.0.join("NAS").join("旅行"), &to).unwrap();
        let token = b.w.hub.issue_token(to.clone());
        let relinking = Relinking::default();
        let paths = || b.w.hub.project(&b.project).unwrap().project_file().photos;
        let before = paths();
        let r = relinking.check(&b.w.hub, &b.project, &token, &mut |_, _| {}).unwrap();
        assert_eq!((r.matched, r.total, r.applied), (3, 3, false));
        // 不确认就是不改；别的项目拿不走
        relinking.cancel();
        assert!(relinking.apply(&b.w.hub, &b.project).is_err());
        relinking.check(&b.w.hub, &b.project, &token, &mut |_, _| {}).unwrap();
        assert!(relinking.apply(&b.w.hub, "别的项目").is_err());
        assert!(paths() == before, "确认之前什么都不改");
        assert!(relinking.apply(&b.w.hub, &b.project).unwrap().applied);
        assert!(relinking.apply(&b.w.hub, &b.project).is_err(), "只改一次");
        b.w.hub.close(&b.project, false).unwrap();
        let again = serde_json::to_value(b.w.hub.open_folder(&b.w.hub.issue_token(to)).unwrap()).unwrap();
        assert_eq!(again["id"], b.project.as_str());
        let document = b.w.edits.document_of(&d).unwrap();
        assert!(serde_json::to_string(&document).unwrap().contains("\"exposure\":1.5"), "{document:?}");
        assert_eq!(b.open(a).0, Ok(()));
        b.w.hub.close_all();
    }
}
