//! V7：子进程出任何问题，主进程都不退出、不卡住；超时和取消在 2 秒内返回。

mod common;

use std::time::{Duration, Instant};

use common::{Base, PngSpec, bad_file, config, jpeg, pattern_rgb8, png, tiff_rgb16};
use shimmer_decode::proto::Fault;
use shimmer_decode::{CancelToken, Decoder, Failure, Want};

fn quick_config() -> shimmer_decode::Config {
    let mut c = config();
    c.stall_timeout = Duration::from_secs(1);
    c.total_timeout = Duration::from_secs(3);
    c
}

fn good_png() -> Vec<u8> {
    png(PngSpec::rgb8(32, 32, &pattern_rgb8(32, 32)))
}

#[test]
fn 每种故障都被接住() {
    let mut d = Decoder::new(quick_config());
    let file = good_png();
    for fault in Fault::ALL {
        let started = Instant::now();
        let r = d.decode_with_fault(&file, "png", Want::Image, Some(fault), &CancelToken::new());
        let elapsed = started.elapsed();
        let err = match r {
            Ok(_) => panic!("{fault:?} 居然成功了"),
            Err(e) => e,
        };
        let expected = match fault {
            Fault::Segfault | Fault::Abort | Fault::Exit => matches!(err, Failure::Crashed { .. }),
            Fault::Hang | Fault::HangIgnoringEof | Fault::Chatter => matches!(err, Failure::TimedOut { .. }),
            Fault::Garbage
            | Fault::Flood
            | Fault::HugeSize
            | Fault::NeedFlood
            | Fault::EarlyDone
            | Fault::WrongSize
            | Fault::BadMeta => {
                matches!(err, Failure::BadReply(_))
            }
        };
        assert!(expected, "{fault:?} → {err:?}");
        // 超时的上限是总时限 3 秒，再加结束子进程的时间不超过 2 秒
        assert!(elapsed < Duration::from_secs(5), "{fault:?} 用了 {elapsed:?}");
        assert!(d.worker_pid().is_none(), "{fault:?} 之后出过错的子进程要丢掉");
        // 主进程一切正常，下一张图照常解码
        let ok = d.decode_bytes(&file, "png", Want::Image, &CancelToken::new());
        assert!(ok.is_ok(), "{fault:?} 之后：{:?}", ok.err());
    }
    eprintln!("{:?}", d.stats);
}

#[test]
fn 没开测试开关时不执行故障注入() {
    let mut c = config();
    c.test_hooks = false;
    let mut d = Decoder::new(c);
    let r = d.decode_with_fault(&good_png(), "png", Want::Image, Some(Fault::Segfault), &CancelToken::new());
    assert!(matches!(r, Err(Failure::Rejected { .. })), "{:?}", r.err());
}

#[test]
fn 取消在两秒内返回且子进程被结束() {
    let mut d = Decoder::new(config()); // 默认时限很长，只靠取消返回
    d.ensure_started().unwrap();
    let pid = d.worker_pid().unwrap();
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        trigger.cancel();
        Instant::now()
    });
    let r = d.decode_with_fault(&good_png(), "png", Want::Image, Some(Fault::HangIgnoringEof), &cancel);
    let returned = Instant::now();
    let cancelled_at = canceller.join().unwrap();
    assert!(matches!(r, Err(Failure::Cancelled)), "{:?}", r.err());
    let lag = returned.duration_since(cancelled_at);
    assert!(lag < Duration::from_secs(2), "取消后 {lag:?} 才返回");
    eprintln!("取消后 {lag:?} 返回");
    let until = Instant::now() + Duration::from_secs(2);
    while shimmer_decode::process_alive(pid) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!shimmer_decode::process_alive(pid), "取消后子进程还在");
    assert_eq!(d.stats.cancels, 1);
    // 已经取消的标记：不启动子进程，直接返回
    let r = d.decode_bytes(&good_png(), "png", Want::Image, &cancel);
    assert!(matches!(r, Err(Failure::Cancelled)));
}

#[test]
fn 超时后在两秒内返回() {
    let mut c = config();
    c.stall_timeout = Duration::from_secs(30);
    c.total_timeout = Duration::from_millis(1500);
    let mut d = Decoder::new(c);
    d.ensure_started().unwrap();
    let started = Instant::now();
    let r = d.decode_with_fault(&good_png(), "png", Want::Image, Some(Fault::HangIgnoringEof), &CancelToken::new());
    let elapsed = started.elapsed();
    assert!(matches!(r, Err(Failure::TimedOut { .. })), "{:?}", r.err());
    assert!(elapsed < Duration::from_millis(1500) + Duration::from_secs(2), "{elapsed:?}");
    eprintln!("时限 1.5 秒，{elapsed:?} 返回");
}

#[test]
fn 空文件和不存在的子进程() {
    let mut d = Decoder::new(config());
    assert!(matches!(d.decode_bytes(&[], "png", Want::Image, &CancelToken::new()), Err(Failure::EmptyInput)));
    let mut c = config();
    c.worker = std::path::PathBuf::from("不存在的子进程.exe");
    c.cooldown = Duration::from_secs(60);
    let mut d = Decoder::new(c);
    for _ in 0..5 {
        let r = d.decode_bytes(&good_png(), "png", Want::Image, &CancelToken::new());
        assert!(matches!(r, Err(Failure::Unavailable(_))));
    }
    // 连续失败三次后进入冷却：不再尝试启动
    assert_eq!(d.stats.started, 0);
}

/// 用程序生成的 JPEG、PNG、TIFF 做 240 个坏文件。RAW 的坏文件在 samples.rs（要样张）。
#[test]
fn 两百四十个坏文件不拖垮主程序() {
    let data = pattern_rgb8(200, 150);
    let data16: Vec<u16> = data.iter().map(|&v| u16::from(v) * 257).collect();
    let icc = shimmer_core::output::OutputSpace::DisplayP3.icc().unwrap();
    let bases = [
        Base {
            id: "png".into(),
            data: png(PngSpec { icc: Some(icc.clone()), ..PngSpec::rgb8(200, 150, &data) }),
            size: (200, 150),
        },
        Base { id: "jpeg".into(), data: jpeg::encode(200, 150, 3, &data, &[jpeg::icc_app(&icc)]), size: (200, 150) },
        Base { id: "tiff".into(), data: tiff_rgb16(200, 150, &data16, Some(&icc), Some(1)), size: (200, 150) },
    ];
    let mut d = Decoder::new(quick_config());
    let mut outcomes = std::collections::BTreeMap::<String, u32>::new();
    let started = Instant::now();
    let mut slowest = (Duration::ZERO, String::new());
    for i in 0..240 {
        let bad = bad_file(0x5eed_0001, i, &bases);
        let hint = match bad.base.as_str() {
            "jpeg" => "jpg",
            "tiff" => "tif",
            other => other,
        };
        let t = Instant::now();
        let r = d.decode_bytes(&bad.data, hint, Want::Image, &CancelToken::new());
        let elapsed = t.elapsed();
        if elapsed > slowest.0 {
            slowest = (elapsed, format!("#{i} {} {} {}", bad.kind, bad.base, bad.change));
        }
        let outcome = match &r {
            Ok(img) => {
                // 成功的结果也要能安全地交给内核
                img.to_source().unwrap();
                "ok".to_string()
            }
            Err(Failure::Rejected { stage, .. }) => format!("rejected:{stage}"),
            Err(Failure::EmptyInput) => "empty".into(),
            Err(e) => format!("{e:?}").split(['(', ' ', '{']).next().unwrap().to_string(),
        };
        assert!(
            !matches!(r, Err(Failure::Unavailable(_) | Failure::Resource(_))),
            "#{i} {}：{:?}",
            bad.change,
            r.err()
        );
        *outcomes.entry(format!("{}/{}", bad.base, outcome)).or_default() += 1;
    }
    eprintln!("240 个坏文件用了 {:?}，最慢 {:?}（{}）", started.elapsed(), slowest.0, slowest.1);
    eprintln!("{outcomes:#?}");
    eprintln!("{:?}", d.stats);
    assert!(slowest.0 < Duration::from_secs(5));
    // 之后照常解码
    assert!(d.decode_bytes(&good_png(), "png", Want::Image, &CancelToken::new()).is_ok());
}
