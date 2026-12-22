//! V2（第一段：原子写这一层）：写入过程中随机时刻强制结束进程，重开后每个文件都完整、能解析，
//! 没有半截文件；遗留的临时文件能被清理。
//!
//! 子进程就是本测试程序自己：用环境变量 `SHIMMER_IO_CRASH_CHILD` 指定工作目录，运行被忽略的 `child_writer`。
//! 快速档 20 次随普通测试跑；慢速档 200 次：`cargo test -p shimmer-io --test crash -- --ignored slow_`。
mod common;

use common::TempDir;
use shimmer_io::{Fs, FsConfig, Opts, WritableRoot};
use std::{
    collections::hash_map::RandomState,
    hash::BuildHasher,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const CHILD_ENV: &str = "SHIMMER_IO_CRASH_CHILD";
const FILES: usize = 8;

/// 一个文件的内容：序号、长度和填充；长度随序号变化，半截文件一定解析不了或长度对不上。
fn content(seq: u64, k: usize) -> Vec<u8> {
    let pad = 1000 + (seq as usize * 7919 + k * 104_729) % 300_000;
    serde_json::to_vec(&serde_json::json!({ "seq": seq, "file": k, "pad_len": pad, "pad": "x".repeat(pad) })).unwrap()
}

fn check(data: &[u8], k: usize) -> Result<u64, String> {
    let v: serde_json::Value = serde_json::from_slice(data).map_err(|e| format!("解析失败：{e}"))?;
    let pad = v["pad"].as_str().ok_or("没有 pad")?;
    if v["file"].as_u64() != Some(k as u64) || v["pad_len"].as_u64() != Some(pad.len() as u64) {
        return Err("内容不一致".into());
    }
    let seq = v["seq"].as_u64().ok_or("没有 seq")?;
    if content(seq, k) != data {
        return Err("与按序号重新生成的内容不同".into());
    }
    Ok(seq)
}

#[test]
#[ignore = "只作为崩溃测试的子进程运行"]
fn child_writer() {
    let Some(dir) = std::env::var_os(CHILD_ENV) else { return };
    let fs = Fs::new(FsConfig::default());
    let root = WritableRoot::project_package(dir);
    let mut seq = std::fs::read_to_string(Path::new(root.path()).join("seq"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0u64);
    loop {
        seq += 1;
        for k in 0..FILES {
            let p = root.join(format!("photos/{k}/edit.json")).unwrap();
            fs.create_dir_all(&p.parent().unwrap(), Opts::default()).wait().unwrap();
            fs.write_atomic(&p, content(seq, k), Opts::default()).wait().unwrap();
        }
        fs.write_atomic(&root.join("seq").unwrap(), seq.to_string().into_bytes(), Opts::default()).wait().unwrap();
    }
}

fn rand_ms(lo: u64, hi: u64) -> u64 {
    lo + RandomState::new().hash_one(Instant::now()) % (hi - lo)
}

fn run(rounds: usize, require_mid_write: bool) {
    let dir = TempDir::new("crash");
    let root = WritableRoot::project_package(dir.path());
    let fs = Fs::new(FsConfig::default());
    let exe = std::env::current_exe().unwrap();
    let (mut with_temp, mut max_seq) = (0, 0);
    let t0 = Instant::now();
    for round in 0..rounds {
        let mut child = Command::new(&exe)
            .args(["--exact", "child_writer", "--ignored", "--test-threads=1"])
            .env(CHILD_ENV, dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(rand_ms(50, 400)));
        child.kill().unwrap();
        child.wait().unwrap();

        // 重开：每个已经存在的文件都完整
        let mut temps = 0;
        for k in 0..FILES {
            let d = dir.path().join(format!("photos/{k}"));
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd {
                let e = e.unwrap();
                let name = e.file_name().to_string_lossy().into_owned();
                if name.ends_with(shimmer_io::TEMP_SUFFIX) {
                    temps += 1;
                    continue;
                }
                assert_eq!(name, "edit.json", "第 {round} 次：多出了文件 {name}");
                let data = std::fs::read(e.path()).unwrap();
                let seq = check(&data, k).unwrap_or_else(|why| panic!("第 {round} 次，文件 {k}：{why}"));
                max_seq = max_seq.max(seq);
            }
        }
        if temps > 0 {
            with_temp += 1;
        }
        // 清理遗留的临时文件，之后不应再有
        fs.cleanup_temp_files(&root, Duration::ZERO, Opts::default()).wait().unwrap();
        let left = walk_count(dir.path(), shimmer_io::TEMP_SUFFIX);
        assert_eq!(left, 0, "第 {round} 次：清理后还有 {left} 个临时文件");
    }
    println!(
        "强制结束 {rounds} 次，用时 {:?}；其中 {with_temp} 次正好在写到一半时结束（留下了临时文件）；最后写到第 {max_seq} 轮",
        t0.elapsed()
    );
    assert!(max_seq > 0, "子进程一次也没写成功");
    if require_mid_write {
        assert!(with_temp > 0, "没有一次在写到一半时结束，测试没有覆盖到");
    }
}

fn walk_count(dir: &Path, suffix: &str) -> usize {
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            n += walk_count(&e.path(), suffix);
        } else if e.file_name().to_string_lossy().ends_with(suffix) {
            n += 1;
        }
    }
    n
}

#[test]
fn 强制结束_快速档_20次() {
    run(20, false);
}

#[test]
#[ignore = "慢速档：200 次，约一两分钟"]
fn slow_强制结束_200次() {
    run(200, true);
}
