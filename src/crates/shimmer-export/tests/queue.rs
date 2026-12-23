//! V8：排队导出——一张失败不影响其他、中途取消、连着加两批、照片打开时程序出错。
use shimmer_contract::EditDocument;
use shimmer_core::{
    doc::Assets,
    pipeline::prepare,
    source::{Pyramid, SourceImage},
};
use shimmer_export::{
    ExportError, ExportSettings, Reason,
    error::Result,
    exif::Exif,
    job::{Env, Exported},
    queue::{Batch, Phase, Queue, Ready, Source, Status},
    settings::Format,
};
use shimmer_io::{CancelToken, ExportDir, ExportHooks, Fs, FsConfig};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

struct Fake {
    pyramid: Arc<Pyramid>,
    recorded: Mutex<Vec<u32>>,
}

impl Source<u32> for Fake {
    fn open(&self, item: &u32, _: &CancelToken) -> Result<Ready> {
        match item % 25 {
            7 => return Err(ExportError::new(Reason::OriginalMissing, "测试")),
            13 => panic!("测试：解码时程序出错"),
            _ => {}
        }
        let prep = prepare(&EditDocument::new(), &self.pyramid.source, &Assets::new(), None).unwrap();
        // 每四张用同一个名字，顺便检查批内重名
        Ok(Ready {
            pyramid: self.pyramid.clone(),
            prep,
            exif: Exif::default(),
            stem: format!("照片{}", item / 4),
            incomplete: item % 20 == 1,
        })
    }
    fn exported(&self, item: &u32, _: &ExportSettings, _: &Exported) -> bool {
        self.recorded.lock().unwrap().push(*item);
        !item.is_multiple_of(10)
    }
}

struct Fixture {
    dir: PathBuf,
    queue: Queue<u32>,
    fake: Arc<Fake>,
    events: mpsc::Receiver<Status<u32>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(edge: u32) -> Fixture {
    let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("shimmer-export-queue-{}", shimmer_io::random_id()));
    let data = (0..edge * edge).flat_map(|i| [(i % 97) as f32 / 97.0, 0.4, (i % 31) as f32 / 31.0, 1.0]).collect();
    let pyramid = Arc::new(Pyramid::build(Arc::new(SourceImage::from_rgba_f32(edge, edge, data).unwrap())).unwrap());
    let fake = Arc::new(Fake { pyramid, recorded: Mutex::default() });
    let (tx, events) = mpsc::channel();
    let env = Env { fs: Fs::new(FsConfig::default()), hooks: ExportHooks::default() };
    let queue = Queue::new(env, fake.clone(), move |s| drop(tx.send(s.clone())));
    Fixture { dir, queue, fake, events }
}

impl Fixture {
    fn batch(&self, items: std::ops::Range<u32>) -> Batch<u32> {
        Batch {
            items: items.collect(),
            settings: ExportSettings { format: Format::Png, ..Default::default() },
            dir: ExportDir::new(&self.dir),
            today: "20261216".into(),
        }
    }
    fn wait(&self, id: u64) -> (Status<u32>, Vec<Status<u32>>) {
        let mut seen = Vec::new();
        loop {
            let s = self.events.recv_timeout(Duration::from_secs(120)).expect("没有等到结果");
            if s.id != id {
                continue;
            }
            seen.push(s.clone());
            if matches!(s.phase, Phase::Finished | Phase::Cancelled) {
                return (s, seen);
            }
        }
    }
    fn files(&self) -> Vec<String> {
        std::fs::read_dir(&self.dir)
            .map(|d| d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default()
    }
}

#[test]
fn v8_一百张_几张失败_其余都在() {
    let f = fixture(64);
    let id = f.queue.add(f.batch(0..100)).id;
    let (s, seen) = f.wait(id);
    assert_eq!((s.phase, s.total, s.succeeded, s.failures.len()), (Phase::Finished, 100, 92, 8));
    let missing: Vec<u32> = s.failures.iter().filter(|x| x.reason == Reason::OriginalMissing).map(|x| x.item).collect();
    assert_eq!(missing, [7, 32, 57, 82]);
    assert_eq!(s.failures.iter().filter(|x| x.reason == Reason::Other).count(), 4);
    assert_eq!((s.unrecorded, s.incomplete), (10, 5));
    assert_eq!(s.progress, 1.0);
    assert!(seen.windows(2).all(|w| w[0].progress <= w[1].progress));
    let files = f.files();
    assert_eq!(files.len(), 92);
    assert!(files.iter().all(|n| n.ends_with(".png")), "有临时文件留下：{files:?}");
    assert_eq!(f.fake.recorded.lock().unwrap().len(), 92);
    assert!(f.queue.last_file(id).is_some());
    f.queue.dismiss(id);
    assert!(f.queue.statuses().is_empty());
}

#[test]
fn v8_中途取消_做完的留着_没有半截文件_后一批照常() {
    let f = fixture(1200);
    let first = f.queue.add(f.batch(0..100)).id;
    let second = f.queue.add(f.batch(200..203)).id;
    assert_eq!(f.queue.statuses().len(), 2);
    // 等做完几张再取消
    loop {
        let s = f.events.recv_timeout(Duration::from_secs(60)).unwrap();
        if s.succeeded >= 3 {
            break;
        }
    }
    let t = std::time::Instant::now();
    f.queue.cancel(first);
    let (s, _) = f.wait(first);
    assert!(t.elapsed() < Duration::from_secs(5), "取消用了 {:?}", t.elapsed());
    assert_eq!(s.phase, Phase::Cancelled);
    assert!(s.succeeded >= 3 && s.succeeded + s.failures.len() < 100);
    let (s2, _) = f.wait(second);
    assert_eq!((s2.phase, s2.succeeded), (Phase::Finished, 3));
    let files = f.files();
    assert_eq!(files.len(), s.succeeded + 3, "{files:?}");
    assert!(files.iter().all(|n| n.ends_with(".png")));
}

#[test]
fn 退出前全部停下() {
    let f = fixture(1200);
    f.queue.add(f.batch(0..50));
    let second = f.queue.add(f.batch(200..250)).id;
    while f.events.recv_timeout(Duration::from_secs(60)).unwrap().succeeded == 0 {}
    f.queue.stop(Duration::from_secs(10));
    assert!(!f.queue.is_busy());
    let s = f.queue.statuses();
    assert!(s.iter().all(|s| s.phase == Phase::Cancelled), "{s:?}");
    assert_eq!(s.iter().find(|s| s.id == second).unwrap().succeeded, 0);
    assert!(f.files().iter().all(|n| n.ends_with(".png")));
}
