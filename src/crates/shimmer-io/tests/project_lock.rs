//! V7 项目锁：第二个实例打开同一个项目时得到"只读"；第一个实例异常退出后，锁能被安全接管。
//!
//! "另一个实例"是本测试程序自己作为子进程运行被忽略的 `child_holder`（环境变量 `SHIMMER_IO_LOCK_CHILD` 指定项目包）。
mod common;

use common::TempDir;
use shimmer_io::{Fs, FsConfig, LockOutcome, Opts, WritableRoot, lock::LOCK_INFO_FILE};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    time::Duration,
};

const CHILD_ENV: &str = "SHIMMER_IO_LOCK_CHILD";

#[test]
#[ignore = "只作为项目锁测试的子进程运行"]
fn child_holder() {
    let Some(dir) = std::env::var_os(CHILD_ENV) else { return };
    let fs = Fs::new(FsConfig::default());
    match fs.lock_project(&WritableRoot::project_package(dir), "test", Opts::default()).wait().unwrap() {
        LockOutcome::Acquired { lock, .. } => {
            println!("LOCKED {}", std::process::id());
            std::thread::sleep(Duration::from_secs(60));
            drop(lock);
        }
        LockOutcome::ReadOnly { .. } => println!("READONLY"),
    }
}

#[test]
fn 第二个实例只读_第一个异常退出后接管() {
    let dir = TempDir::new("lock");
    let root = WritableRoot::project_package(dir.path());
    let fs = Fs::new(FsConfig::default());

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_holder", "--ignored", "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    // 测试框架会把"test child_holder ... "和子进程打印的内容放在同一行
    let mut line = String::new();
    let child_pid: u32 = loop {
        line.clear();
        assert!(out.read_line(&mut line).unwrap() > 0, "子进程没有拿到锁");
        if let Some(i) = line.find("LOCKED ") {
            break line[i + 7..].trim().parse().unwrap();
        }
    };

    // 第二个实例：只读，能看到对方是谁
    match fs.lock_project(&root, "test", Opts::default()).wait().unwrap() {
        LockOutcome::ReadOnly { holder } => assert_eq!(holder.map(|h| h.pid), Some(child_pid)),
        LockOutcome::Acquired { .. } => panic!("对方还在，不应拿到锁"),
    }

    // 对方被强制结束：接管，并报告上一个持有者
    child.kill().unwrap();
    child.wait().unwrap();
    let lock = match fs.lock_project(&root, "test", Opts::default()).wait().unwrap() {
        LockOutcome::Acquired { lock, took_over } => {
            assert_eq!(took_over.map(|h| h.pid), Some(child_pid));
            lock
        }
        LockOutcome::ReadOnly { .. } => panic!("对方已经不在，应当接管"),
    };

    // 同一进程里再开一次（相当于又一个实例）：只读
    assert!(matches!(fs.lock_project(&root, "test", Opts::default()).wait().unwrap(), LockOutcome::ReadOnly { .. }));

    // 正常释放：信息文件删掉；下一个实例拿到锁时没有"接管"
    lock.release();
    assert!(!dir.path().join(LOCK_INFO_FILE).exists());
    match fs.lock_project(&root, "test", Opts::default()).wait().unwrap() {
        LockOutcome::Acquired { took_over, .. } => assert!(took_over.is_none()),
        LockOutcome::ReadOnly { .. } => panic!("锁已释放"),
    }
}

#[test]
fn 只有项目包能加锁() {
    let dir = TempDir::new("lock-cache");
    let fs = Fs::new(FsConfig::default());
    assert!(fs.lock_project(&WritableRoot::cache(dir.path()), "test", Opts::default()).wait().is_err());
}
