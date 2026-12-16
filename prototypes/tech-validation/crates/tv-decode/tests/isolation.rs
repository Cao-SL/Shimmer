//! 不依赖样张的隔离测试：真的启动子进程，故障注入、坏输入、连续启动失败、父进程被杀。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tv_decode::proto::{Fault, Want};
use tv_decode::{Config, Decoder, Failure};

fn config() -> Config {
    let mut c = Config::new(PathBuf::from(env!("CARGO_BIN_EXE_tv-decode-worker")));
    c.total_timeout = Duration::from_secs(4);
    c.stall_timeout = Duration::from_secs(2);
    c.test_hooks = true;
    c
}

fn tiny_dng() -> Vec<u8> {
    dng(64, 48)
}

/// 一张未压缩 DNG：左半边灰、右半边亮，RGGB，16 位。
fn dng(width: u32, height: u32) -> Vec<u8> {
    // (标签, 类型, 数量, 值或内联数据)；类型 1=BYTE 2=ASCII 3=SHORT 4=LONG 5=RATIONAL 10=SRATIONAL
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
    let short = |v: u16| v.to_le_bytes().to_vec();
    let long = |v: u32| v.to_le_bytes().to_vec();
    let rationals = |v: &[(i32, i32)]| -> Vec<u8> {
        v.iter()
            .flat_map(|(a, b)| [a.to_le_bytes(), b.to_le_bytes()].concat())
            .collect()
    };
    entries.push((254, 4, 1, long(0)));
    entries.push((256, 4, 1, long(width)));
    entries.push((257, 4, 1, long(height)));
    entries.push((258, 3, 1, short(16)));
    entries.push((259, 3, 1, short(1)));
    entries.push((262, 3, 1, short(32803))); // CFA
    entries.push((271, 2, 8, b"Shimmer\0".to_vec()));
    entries.push((272, 2, 5, b"Test\0".to_vec()));
    entries.push((273, 4, 1, long(0))); // 数据位置，最后回填
    entries.push((274, 3, 1, short(1)));
    entries.push((277, 3, 1, short(1)));
    entries.push((278, 4, 1, long(height)));
    entries.push((279, 4, 1, long(width * height * 2)));
    entries.push((284, 3, 1, short(1)));
    entries.push((33421, 3, 2, [short(2), short(2)].concat()));
    entries.push((33422, 1, 4, vec![0, 1, 1, 2]));
    entries.push((50706, 1, 4, vec![1, 4, 0, 0])); // DNGVersion
    entries.push((50708, 2, 13, b"Shimmer Test\0".to_vec()));
    entries.push((50717, 4, 1, long(65535))); // WhiteLevel
    let identity = [
        (1, 1),
        (0, 1),
        (0, 1),
        (0, 1),
        (1, 1),
        (0, 1),
        (0, 1),
        (0, 1),
        (1, 1),
    ];
    entries.push((50721, 10, 9, rationals(&identity))); // ColorMatrix1
    entries.push((50728, 5, 3, rationals(&[(1, 1), (1, 1), (1, 1)]))); // AsShotNeutral
    entries.push((50778, 3, 1, short(21)));

    let ifd_len = 2 + entries.len() * 12 + 4;
    let mut extra_at = 8 + ifd_len;
    let pixels_at = extra_at
        + entries
            .iter()
            .filter(|e| e.3.len() > 4)
            .map(|e| e.3.len().next_multiple_of(2))
            .sum::<usize>();
    let mut file = b"II\x2a\x00\x08\x00\x00\x00".to_vec();
    let mut extra = Vec::new();
    file.extend((entries.len() as u16).to_le_bytes());
    for (tag, kind, count, mut value) in entries {
        if tag == 273 {
            value = (pixels_at as u32).to_le_bytes().to_vec();
        }
        file.extend(tag.to_le_bytes());
        file.extend(kind.to_le_bytes());
        file.extend(count.to_le_bytes());
        if value.len() > 4 {
            value.resize(value.len().next_multiple_of(2), 0);
            file.extend((extra_at as u32).to_le_bytes());
            extra_at += value.len();
            extra.extend(value);
        } else {
            value.resize(4, 0);
            file.extend(value);
        }
    }
    file.extend([0; 4]);
    file.extend(extra);
    assert_eq!(file.len(), pixels_at);
    for _ in 0..height {
        for x in 0..width {
            file.extend(if x < width / 2 { 8_000u16 } else { 40_000 }.to_le_bytes());
        }
    }
    file
}

fn assert_good(decoder: &mut Decoder) {
    let image = decoder
        .decode(&tiny_dng(), Want::Rgb16)
        .expect("正常照片应能打开");
    assert_eq!((image.width, image.height), (64, 48));
    let words = image.data.words();
    let at = |x: usize, y: usize| words[(y * 64 + x) * 3 + 1];
    assert!(at(50, 24) > at(10, 24), "右半边应比左半边亮");
    assert_eq!(image.photo.make, "Shimmer");
}

#[test]
fn good_photo_decodes_and_worker_is_reused() {
    let mut decoder = Decoder::new(config());
    for _ in 0..5 {
        assert_good(&mut decoder);
    }
    assert_eq!(decoder.stats.started, 1);
}

#[test]
fn every_fault_returns_in_time_and_next_photo_still_opens() {
    let mut decoder = Decoder::new(config());
    assert_good(&mut decoder);
    type Expect = fn(&Failure) -> bool;
    let crashed: Expect = |f| matches!(f, Failure::Crashed { .. });
    let timed_out: Expect = |f| matches!(f, Failure::TimedOut { .. });
    let bad_reply: Expect = |f| matches!(f, Failure::BadReply(_));
    for (fault, expect) in [
        (Fault::Segfault, crashed),
        (Fault::Abort, crashed),
        (Fault::Exit, crashed),
        (Fault::Hang, timed_out),
        (Fault::HangIgnoringEof, timed_out),
        (Fault::Chatter, timed_out),
        (Fault::Garbage, bad_reply),
        (Fault::Flood, bad_reply),
        (Fault::HugeSize, bad_reply),
        (Fault::NeedFlood, bad_reply),
        (Fault::EarlyDone, bad_reply),
        (Fault::WrongSize, bad_reply),
    ] {
        let started = Instant::now();
        let failure = decoder
            .decode_with_fault(b"any", Want::Rgb16, Some(fault))
            .err()
            .unwrap_or_else(|| panic!("{fault:?} 不该成功"));
        assert!(expect(&failure), "{fault:?} 得到 {failure:?}");
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "{fault:?} {:?}",
            started.elapsed()
        );
        assert_good(&mut decoder);
    }
}

#[test]
fn crash_reports_the_real_exit_code() {
    let mut decoder = Decoder::new(config());
    let failure = decoder
        .decode_with_fault(b"any", Want::Rgb16, Some(Fault::Segfault))
        .err();
    let Some(Failure::Crashed {
        exit_code: Some(code),
        ..
    }) = failure
    else {
        panic!("{failure:?}");
    };
    if cfg!(windows) {
        assert_eq!(code as u32, 0xc000_0005); // 访问冲突
    } else {
        assert!(code < 0, "应是被信号结束：{code}");
    }
}

#[test]
fn bad_inputs_are_errors() {
    let mut decoder = Decoder::new(config());
    assert!(matches!(
        decoder.decode(b"", Want::Rgb16),
        Err(Failure::EmptyInput)
    ));
    let mut truncated = tiny_dng();
    truncated.truncate(200);
    for data in [
        &b"x"[..],
        &[0; 100_000],
        "这不是照片".as_bytes(),
        b"%PDF-1.7\n",
        &truncated,
    ] {
        for want in [Want::Rgb16, Want::JpegPreview] {
            let failure = decoder.decode(data, want).err();
            assert!(
                matches!(failure, Some(Failure::Rejected { .. })),
                "{failure:?}"
            );
        }
    }
    assert_good(&mut decoder);
}

#[test]
fn photo_without_preview_is_an_error_not_a_crash() {
    let mut decoder = Decoder::new(config());
    let failure = decoder.decode(&tiny_dng(), Want::JpegPreview).err();
    assert!(
        matches!(failure, Some(Failure::Rejected { .. })),
        "{failure:?}"
    );
    assert_eq!(decoder.stats.crashes, 0);
}

#[test]
fn faults_are_ignored_without_the_flag() {
    let mut c = config();
    c.test_hooks = false;
    let mut decoder = Decoder::new(c);
    let failure = decoder
        .decode_with_fault(b"any", Want::Rgb16, Some(Fault::Segfault))
        .err();
    assert!(
        matches!(failure, Some(Failure::Rejected { .. })),
        "{failure:?}"
    );
    assert_eq!(decoder.stats.crashes, 0);
}

#[test]
fn oversized_photo_is_refused() {
    let mut c = config();
    c.max_output_bytes = 1000;
    let mut decoder = Decoder::new(c);
    let failure = decoder.decode(&tiny_dng(), Want::Rgb16).err();
    assert!(
        matches!(failure, Some(Failure::Rejected { .. })),
        "{failure:?}"
    );
}

#[test]
fn repeated_startup_failures_stop_retrying_then_recover() {
    let mut c = config();
    let good = std::mem::replace(&mut c.worker, PathBuf::from("no-such-worker"));
    c.cooldown = Duration::from_millis(300);
    let mut decoder = Decoder::new(c);
    for _ in 0..5 {
        let failure = decoder.decode(&tiny_dng(), Want::Rgb16).err();
        assert!(
            matches!(failure, Some(Failure::Unavailable(_))),
            "{failure:?}"
        );
    }
    // 组件恢复后，冷却期内仍直接报错，过了冷却期恢复正常
    decoder.config.worker = good;
    assert!(decoder.decode(&tiny_dng(), Want::Rgb16).is_err());
    std::thread::sleep(Duration::from_millis(350));
    assert_good(&mut decoder);
}

#[test]
fn a_program_that_never_reports_in_is_given_up() {
    // 拿检查程序冒充子进程：参数不对，它会直接退出，不会报到
    let mut c = config();
    c.worker = PathBuf::from(env!("CARGO_BIN_EXE_tv-decode-check"));
    let started = Instant::now();
    let failure = Decoder::new(c).decode(&tiny_dng(), Want::Rgb16).err();
    assert!(
        matches!(failure, Some(Failure::Unavailable(_))),
        "{failure:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn worker_dies_with_its_parent() {
    use std::io::BufRead;
    let mut parent = std::process::Command::new(env!("CARGO_BIN_EXE_tv-decode-check"))
        .arg("helper-hold-worker")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(parent.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let worker: u32 = line.trim().parse().unwrap();
    std::thread::sleep(Duration::from_millis(500)); // 等子进程进入卡死状态
    assert!(tv_decode::process_alive(worker));
    parent.kill().unwrap();
    parent.wait().unwrap();
    let started = Instant::now();
    while tv_decode::process_alive(worker) {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "父进程没了，子进程还在"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 子进程内存上限只在 Windows 上有（Job Object）
#[cfg(windows)]
#[test]
fn worker_memory_is_limited() {
    let photo = dng(4000, 3000); // 处理时至少要 96 MB
    let mut c = config();
    let mut decoder = Decoder::new(c.clone());
    assert!(decoder.decode(&photo, Want::Rgb16).is_ok());
    let needed = decoder.worker_peak_memory().unwrap();
    assert!(needed > 90 << 20, "{needed}");

    c.memory_limit = 64 << 20;
    let mut decoder = Decoder::new(c);
    let failure = decoder.decode(&photo, Want::Rgb16).err();
    assert!(
        matches!(
            failure,
            Some(Failure::Rejected { .. } | Failure::Crashed { .. })
        ),
        "{failure:?}"
    );
    assert_good(&mut decoder);
}
