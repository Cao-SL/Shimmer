//! V2 崩溃安全：子进程不停地改（编辑文档、修法名称、星级，以及应用外壳走的 `Project::engine` + `mark_edited`）
//! 并打印序号，父进程在随机时刻强制结束它，
//! 然后重开项目检查：项目能打开，所有文件都能按契约读出，没有半截文件；
//! 保存下来的序号不小于"强制结束前 2 秒时父进程已经收到的最大序号"（丢失的修改不超过最后 2 秒）。
//!
//! 子进程是本测试程序自己运行被忽略的 `autosave_child`（环境变量 `SHIMMER_IO_AUTOSAVE_CHILD` 指定工作目录）。
//! 快速档 5 次随 `cargo test` 运行；慢速档 200 次：`cargo test --test autosave_kill -- --ignored v2_强制结束200次`。
mod common;

use common::{TempDir, bytes};
use shimmer_contract::project::{layout, load_photo_edits, load_project};
use shimmer_io::{
    Fs, FsConfig, Library, LibraryConfig, Project, ProjectScanEvent, ScanOptions, SourcePath, TEMP_SUFFIX,
};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const CHILD_ENV: &str = "SHIMMER_IO_AUTOSAVE_CHILD";
/// 允许丢失的时间窗
const LOSS_WINDOW: Duration = Duration::from_secs(2);

/// 星级每隔这么多个序号换一次。星级只有 0～5，编不进序号，所以慢慢换、由星级反推序号的范围：
/// 6 个值轮一圈是 600 个序号，子进程每个序号至少睡 5 毫秒，一圈至少 3 秒，比 [`LOSS_WINDOW`] 长，
/// 旧的星级不会碰巧等于允许范围里的某个值。
const RATING_STEP: u64 = 100;

fn rating_at(n: u64) -> u8 {
    (n / RATING_STEP % 6) as u8
}

fn library(work: &Path) -> Library {
    // 用默认的自动保存间隔（1 秒），和应用里一样
    Library::new(Fs::new(FsConfig::default()), LibraryConfig::new(work.join("projects"), "test"))
}

fn tone(v: f64) -> String {
    format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v}}}}}"#)
}

fn scan_all(p: &Project) {
    let (tx, rx) = mpsc::channel();
    p.scan(ScanOptions::default(), move |e| {
        let _ = tx.send(e);
    });
    loop {
        if matches!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), ProjectScanEvent::Checked { .. }) {
            return;
        }
    }
}

/// 按文件名排好的四张照片的编号：A 用 `Project::edit` 改，B 改修法名称，C 改星级，D 用共用的引擎改。
fn photo_ids(p: &Project) -> Vec<String> {
    let mut v = p.describe(&p.summary().photo_ids);
    v.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    v.into_iter().map(|x| x.id).collect()
}

#[test]
#[ignore = "只作为 V2 测试的子进程运行"]
fn autosave_child() {
    let Some(work) = std::env::var_os(CHILD_ENV).map(PathBuf::from) else { return };
    let lib = library(&work);
    let p = lib.open_folder(&SourcePath::new(work.join("photos"))).unwrap();
    assert!(p.read_only().is_none(), "子进程应当拿到锁");
    let ids = photo_ids(&p);
    let engine = p.engine(&ids[3], "v1", true).unwrap();
    for n in 1u64.. {
        let r = p.edit(&ids[0], None, &tone(n as f64 / 1000.0)).unwrap();
        assert!(r.contains(r#""ok":true"#), "{r}");
        p.rename_variant(&ids[1], "v1", &format!("seq-{n}")).unwrap();
        p.set_rating(&ids[2], rating_at(n)).unwrap();
        {
            // 与应用外壳的 edit_command 一样：拿着引擎锁改，改完记号
            let mut g = engine.lock().unwrap();
            let r = g.handle_json(&tone(n as f64 / 1000.0));
            assert!(r.contains(r#""ok":true"#), "{r}");
            p.mark_edited(&ids[3]);
        }
        println!("SEQ {n}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 每轮的统计。
struct Round {
    received: u64,
    bound: u64,
    saved: u64,
    temp_left: usize,
}

fn exposure_of(doc: &serde_json::Value) -> Option<f64> {
    match doc {
        serde_json::Value::Object(m) => {
            m.get("exposure").and_then(|x| x.as_f64()).or_else(|| m.values().find_map(exposure_of))
        }
        serde_json::Value::Array(a) => a.iter().find_map(exposure_of),
        _ => None,
    }
}

fn count_temp(dir: &Path) -> usize {
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            n += count_temp(&e.path());
        } else if e.file_name().to_string_lossy().ends_with(TEMP_SUFFIX) {
            n += 1;
        }
    }
    n
}

fn random_ms(lo: u64, hi: u64) -> u64 {
    let r = u64::from_str_radix(&shimmer_io::random_id()[..16], 16).unwrap();
    lo + r % (hi - lo)
}

fn one_round(work: &Path, ids: &[String], pkg: &Path) -> Round {
    // 每轮子进程的序号从 1 开始：先把上一轮留下的序号归零（正常关闭，确保写盘）
    {
        let p = library(work).open_folder(&SourcePath::new(work.join("photos"))).unwrap();
        assert!(p.edit(&ids[0], None, &tone(0.0)).unwrap().contains(r#""ok":true"#));
        p.rename_variant(&ids[1], "v1", "seq-0").unwrap();
        p.set_rating(&ids[2], 0).unwrap();
        assert!(p.edit(&ids[3], None, &tone(0.0)).unwrap().contains(r#""ok":true"#));
        p.close().unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "autosave_child", "--ignored", "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, work)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel::<(u64, Instant)>();
    let reader = std::thread::spawn(move || {
        for line in out.lines() {
            let Ok(line) = line else { break };
            // 测试框架会把"test autosave_child ... "和子进程打印的内容放在同一行
            if let Some(i) = line.find("SEQ ")
                && let Ok(n) = line[i + 4..].trim().parse()
                && tx.send((n, Instant::now())).is_err()
            {
                break;
            }
        }
    });
    // 等到开始改了，再随机等 0.3～4 秒后强制结束
    let mut seqs = vec![rx.recv_timeout(Duration::from_secs(30)).expect("子进程没有开始")];
    let deadline = Instant::now() + Duration::from_millis(random_ms(300, 4000));
    while Instant::now() < deadline {
        if let Ok(x) = rx.recv_timeout(Duration::from_millis(5)) {
            seqs.push(x);
        }
    }
    child.kill().unwrap();
    let killed = Instant::now();
    child.wait().unwrap();
    let _ = reader.join();
    seqs.extend(rx.try_iter());
    let received = seqs.iter().map(|s| s.0).max().unwrap_or(0);
    let bound = seqs.iter().filter(|s| s.1 + LOSS_WINDOW <= killed).map(|s| s.0).max().unwrap_or(0);

    // 重开之前：所有文件都能按契约读出（原子写：要么旧内容，要么新内容）
    let temp_left = count_temp(pkg);
    let pf = load_project(&std::fs::read_to_string(pkg.join(layout::PROJECT_FILE)).unwrap()).expect("项目描述读不出");
    assert!(!pf.access.is_read_only());
    // 每轮开始时都写过一次，所以编辑文件一定在
    let edits = |id: &str| {
        let text = std::fs::read_to_string(pkg.join(layout::photo_dir(id)).join(layout::EDIT_FILE)).unwrap();
        load_photo_edits(&text).expect("编辑文件读不出").value
    };
    let exposure_seq = |id: &str| {
        let doc = serde_json::to_value(&edits(id).variants[0].document).unwrap();
        (exposure_of(&doc).expect("没有曝光参数") * 1000.0).round() as u64
    };
    let saved_exposure = exposure_seq(&ids[0]);
    let saved_name: u64 = edits(&ids[1]).variants[0].name.strip_prefix("seq-").unwrap().parse().unwrap();
    let saved_engine = exposure_seq(&ids[3]);
    // 几个文件各自独立保存，取最小的作为"保存下来的序号"
    let saved = saved_exposure.min(saved_name).min(saved_engine);
    assert!(
        saved >= bound,
        "丢的修改超过 2 秒：收到 {received}，强制结束前 2 秒已收到 {bound}，\
         保存的编辑 {saved_exposure}、名称 {saved_name}、经共用引擎的编辑 {saved_engine}"
    );
    // 星级：保存的值必须是允许范围 [bound, received + 1] 里某个序号时的值
    let rating = pf.value.photos.iter().find(|p| p.id == ids[2]).expect("项目描述里没有这张照片").rating;
    assert!(
        (bound..=received + 1).any(|n| rating_at(n) == rating),
        "星级丢的修改超过 2 秒：收到 {received}，强制结束前 2 秒已收到 {bound}，保存的星级是 {rating}"
    );
    // 上限是"收到的 + 1"而不是"收到的"：子进程每轮先改（第 n 轮的改动已在内存里、可能已被自动保存），
    // 后打印 `SEQ n`；在两者之间被强制结束时，磁盘上是 n，父进程只收到 n-1。下一轮的改动要等 `SEQ n`
    // 打印之后才开始，所以不可能超过 +1——这是精确的上限，不是为了让测试通过而放宽。
    assert!(saved_exposure.max(saved_name).max(saved_engine) <= received + 1, "保存的不应比做过的还多");

    // 重开：能打开、可写，遗留的临时文件被清掉，内容与磁盘一致
    let p = library(work).open_folder(&SourcePath::new(work.join("photos"))).unwrap();
    assert!(p.read_only().is_none(), "上一个实例被强制结束后应当接管锁");
    assert_eq!(count_temp(pkg), 0, "重开时应清掉遗留的临时文件");
    p.close().unwrap();
    Round { received, bound, saved, temp_left }
}

fn run(rounds: usize) {
    let dir = TempDir::new("v2-kill");
    let work = dir.path();
    let photos = work.join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    for (i, n) in ["A.JPG", "B.JPG", "C.JPG", "D.JPG"].iter().enumerate() {
        std::fs::write(photos.join(n), bytes(i as u64 + 40, 20_000)).unwrap();
    }
    // 先建好项目、扫描一次，让照片有编号
    let p = library(work).open_folder(&SourcePath::new(&photos)).unwrap();
    scan_all(&p);
    let ids = photo_ids(&p);
    let pkg = p.package().to_path_buf();
    p.close().unwrap();
    drop(p);

    let t0 = Instant::now();
    let (mut temp_rounds, mut max_lag, mut bounded) = (0, 0, 0);
    for i in 0..rounds {
        let r = one_round(work, &ids, &pkg);
        if r.temp_left > 0 {
            temp_rounds += 1;
        }
        max_lag = max_lag.max(r.received.saturating_sub(r.saved));
        // 下限为 0 的轮次（开始不到 2 秒就结束了）只检查了"没有半截文件"，没检查丢失上限
        if r.bound > 0 {
            bounded += 1;
        }
        if i % 20 == 0 {
            println!("第 {i} 轮：收到 {}，下限 {}，保存 {}", r.received, r.bound, r.saved);
        }
    }
    println!(
        "V2：{rounds} 轮，用时 {:.0} 秒；{bounded} 轮检查了丢失上限（跑满 2 秒以上）；\
         {temp_rounds} 轮被打断在写盘中途（留下临时文件）；收到与保存的最大差 {max_lag} 个序号",
        t0.elapsed().as_secs_f64()
    );
}

#[test]
fn v2_强制结束5次() {
    run(5);
}

#[test]
#[ignore = "慢速档：200 次，约 10 分钟"]
fn v2_强制结束200次() {
    run(200);
}
