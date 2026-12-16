//! 跑完整套 C 项检查，结果 JSON 输出到标准输出（或 --out 指定的文件），任何一项不达标返回 1。
//! 结果只含系统类型、相机型号和数字，不含路径、用户名、电脑名。
//!
//! 用法：tv-decode-check --samples <目录> --manifest <清单> [--png <目录>] [--out <文件>]
//!       [--only c2,c3,c4] [--seed N] [--bad-files N] [--repeat N] [--quality N]

mod bad_files;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tv_decode::proto::{Fault, Want};
use tv_decode::{Config, Decoder, Failure, Image};

/// C3：每个坏文件最迟多久返回
const FILE_LIMIT: Duration = Duration::from_secs(10);
/// C4：传图最多多花多少毫秒
const TRANSFER_LIMIT_MS: f64 = 150.0;

struct Args {
    samples: PathBuf,
    manifest: PathBuf,
    png: Option<PathBuf>,
    out: Option<PathBuf>,
    only: String,
    seed: u64,
    bad_files: usize,
    repeat: usize,
    quality: i32,
}

fn parse_args() -> Result<Args> {
    let mut a = Args {
        samples: PathBuf::new(),
        manifest: PathBuf::new(),
        png: None,
        out: None,
        only: "c2,c3,c4".into(),
        seed: 20261216,
        bad_files: 240,
        repeat: 20,
        quality: 2,
    };
    let mut it = std::env::args().skip(1);
    while let Some(key) = it.next() {
        let value = it.next().with_context(|| format!("{key} 缺少参数值"))?;
        match key.as_str() {
            "--samples" => a.samples = value.into(),
            "--manifest" => a.manifest = value.into(),
            "--png" => a.png = Some(value.into()),
            "--out" => a.out = Some(value.into()),
            "--only" => a.only = value,
            "--seed" => a.seed = value.parse()?,
            "--bad-files" => a.bad_files = value.parse()?,
            "--repeat" => a.repeat = value.parse()?,
            "--quality" => a.quality = value.parse()?,
            _ => bail!("不认识的参数 {key}"),
        }
    }
    Ok(a)
}

struct Sample {
    id: String,
    megapixels: f64,
    data: Vec<u8>,
    /// C2 得到的结果，C3 用来确认坏文件之后正常照片的像素仍然一致
    hash: Option<u64>,
    raw_size: (u32, u32),
}

fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("helper-hold-worker") {
        return hold_worker();
    }
    tv_decode::quiet_crashes();
    let args = parse_args()?;
    let mut samples = load_samples(&args)?;
    let on = |name: &str| args.only.split(',').any(|s| s == name);

    let mut report = json!({
        "check": "ARCH-20261216-03 C",
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "threads": std::thread::available_parallelism().map_or(0, |n| n.get()),
        "debug_build": cfg!(debug_assertions),
        "quality": args.quality,
    });
    let mut pass = true;
    // C3 要用 C2 得到的像素校验值和 RAW 尺寸
    if on("c2") || on("c3") {
        let c2 = check_samples(&args, &mut samples)?;
        pass &= c2["pass"] == true;
        report["c2"] = c2;
    }
    if on("c3") {
        let c3 = check_bad_files(&args, &samples)?;
        pass &= c3["pass"] == true;
        report["c3"] = c3;
    }
    if on("c4") {
        let c4 = check_transfer(&args, &samples)?;
        pass &= c4["pass"] == true;
        report["c4"] = c4;
    }
    report["pass"] = pass.into();

    let text = serde_json::to_string_pretty(&report)?;
    match &args.out {
        Some(path) => std::fs::write(path, text)?,
        None => println!("{text}"),
    }
    eprintln!("结论：{}", if pass { "达标" } else { "不达标" });
    std::process::exit(i32::from(!pass));
}

fn worker_path() -> Result<PathBuf> {
    let name = format!("tv-decode-worker{}", std::env::consts::EXE_SUFFIX);
    Ok(std::env::current_exe()?.with_file_name(name))
}

fn decoder(args: &Args) -> Result<Decoder> {
    let mut config = Config::new(worker_path()?);
    config.quality = args.quality;
    config.test_hooks = true;
    Ok(Decoder::new(config))
}

fn load_samples(args: &Args) -> Result<Vec<Sample>> {
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(&args.manifest).context("读清单")?)?;
    let list = manifest["samples"]
        .as_array()
        .context("清单里没有 samples")?;
    list.iter()
        .map(|s| {
            let file = s["file"].as_str().context("清单缺 file")?;
            Ok(Sample {
                id: s["id"].as_str().context("清单缺 id")?.into(),
                megapixels: s["megapixels"].as_f64().context("清单缺 megapixels")?,
                data: std::fs::read(args.samples.join(file))
                    .with_context(|| format!("读 {file}"))?,
                hash: None,
                raw_size: (0, 0),
            })
        })
        .collect()
}

// ---------- C2 ----------

fn check_samples(args: &Args, samples: &mut [Sample]) -> Result<Value> {
    let mut decoder = decoder(args)?;
    let mut rows = Vec::new();
    let mut pass = true;
    for s in samples.iter_mut() {
        eprintln!("C2 {}", s.id);
        // 第一次用新的子进程，量启动时间和内存峰值；第二次复用，确认结果逐像素一致
        decoder.retire_worker();
        let started = Instant::now();
        let first = decoder.decode(&s.data, Want::Rgb16);
        let first_ms = ms(started.elapsed());
        let image = match first {
            Ok(image) => image,
            Err(e) => {
                pass = false;
                rows.push(json!({ "id": s.id, "ok": false, "error": failure_json(&e) }));
                continue;
            }
        };
        let peak = decoder.worker_peak_memory();
        let hash = hash(&image);
        s.hash = Some(hash);
        s.raw_size = (image.photo.raw_width, image.photo.raw_height);
        let stats = pixel_stats(&image);

        let started = Instant::now();
        let again = decoder.decode(&s.data, Want::Rgb16);
        let reused_ms = ms(started.elapsed());
        let same = again.as_ref().is_ok_and(|i| self::hash(i) == hash);
        drop(again);

        let started = Instant::now();
        let preview = decoder.decode(&s.data, Want::JpegPreview);
        let preview_ms = ms(started.elapsed());

        if let Some(dir) = &args.png {
            std::fs::create_dir_all(dir)?;
            let (w, h) = (image.width as usize, image.height as usize);
            let step = w.max(h).div_ceil(1200);
            write_png(
                &dir.join(format!("{}.png", s.id)),
                &image,
                [0, 0, w, h],
                step,
            )?;
            // 正中间 1:1 的一块，缩小图看不出逐像素的花纹和块状痕迹
            let crop = [w / 2 - 400, h / 2 - 300, 800, 600];
            write_png(&dir.join(format!("{}-crop.png", s.id)), &image, crop, 1)?;
            if let Ok(p) = &preview {
                std::fs::write(dir.join(format!("{}-camera.jpg", s.id)), p.data.bytes())?;
            }
        }

        let megapixels = f64::from(image.width) * f64::from(image.height) / 1e6;
        let size_ok = (megapixels / s.megapixels - 1.0).abs() < 0.1;
        // 只能挡住全黑、全白、纯色；画面是否正常由人看 PNG
        let picture_ok = stats.1 > 1000.0 && (500.0..65000.0).contains(&stats.0);
        let ok = size_ok && picture_ok && same && image.photo.data_errors == 0;
        pass &= ok;
        let p = &image.photo;
        rows.push(json!({
            "id": s.id,
            "ok": ok,
            "make": p.make, "model": p.model, "libraw_decoder": p.decoder,
            "width": image.width, "height": image.height, "megapixels": round(megapixels),
            "raw_width": p.raw_width, "raw_height": p.raw_height,
            "nef_compression": p.nef_compression, "is_xtrans": p.is_xtrans,
            "data_errors": p.data_errors,
            "open_ms": round(p.open_ms), "unpack_ms": round(p.unpack_ms),
            "process_ms": round(p.process_ms), "write_ms": round(p.write_ms),
            "longest_silence_ms": round(ms(image.longest_silence)),
            "total_ms_new_worker": round(first_ms), "total_ms_reused_worker": round(reused_ms),
            "identical_when_repeated": same,
            "worker_peak_mb": peak.map(|b| b >> 20),
            "mean_16bit": round(stats.0), "stddev_16bit": round(stats.1),
            "preview": match &preview {
                Ok(i) => json!({ "width": i.width, "height": i.height, "bytes": i.data.len(), "ms": round(preview_ms) }),
                Err(e) => failure_json(e),
            },
        }));
    }
    Ok(json!({ "pass": pass, "count": rows.len(), "samples": rows }))
}

/// 均值和标准差，隔行隔列抽样
fn pixel_stats(image: &Image) -> (f64, f64) {
    let (mut n, mut sum, mut squares) = (0.0, 0.0, 0.0);
    for v in image.data.words().iter().step_by(101) {
        let v = f64::from(*v);
        n += 1.0;
        sum += v;
        squares += v * v;
    }
    let mean: f64 = sum / n;
    (mean, (squares / n - mean * mean).max(0.0).sqrt())
}

/// FNV-1a，按 8 字节一组
fn hash(image: &Image) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for v in image.data.words().chunks(4) {
        let word = v.iter().fold(0u64, |w, v| w << 16 | u64::from(*v));
        h = (h ^ word).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// 把 [左, 上, 宽, 高] 这一块按 step×step 取平均缩小，写成 8 位 PNG
fn write_png(path: &Path, image: &Image, area: [usize; 4], step: usize) -> Result<()> {
    let [left, top, width, height] = area;
    let (ow, oh) = (width / step, height / step);
    let pixels = image.data.words();
    let mut out = Vec::with_capacity(ow * oh * 3);
    for y in 0..oh {
        for x in 0..ow {
            for c in 0..3 {
                let mut sum = 0u64;
                for dy in 0..step {
                    let row = (top + y * step + dy) * image.width as usize + left;
                    for dx in 0..step {
                        sum += u64::from(pixels[(row + x * step + dx) * 3 + c]);
                    }
                }
                out.push(((sum / (step * step) as u64) >> 8) as u8);
            }
        }
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, ow as u32, oh as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&out)?;
    Ok(())
}

// ---------- C3 ----------

/// 把结果归成几类，便于统计
fn outcome(result: &Result<Image, Failure>) -> &'static str {
    match result {
        Ok(_) => "decoded",
        Err(Failure::EmptyInput | Failure::Rejected { .. }) => "error",
        Err(Failure::Crashed { .. }) => "crash_recovered",
        Err(Failure::TimedOut { .. }) => "timeout_recovered",
        Err(Failure::BadReply(_)) => "bad_reply_recovered",
        Err(Failure::Unavailable(_) | Failure::Resource(_)) => "environment_problem",
    }
}

fn failure_json(f: &Failure) -> Value {
    match f {
        Failure::EmptyInput => json!({ "kind": "empty_input" }),
        Failure::Rejected {
            stage,
            code,
            message,
        } => {
            json!({ "kind": "rejected", "stage": stage, "code": code, "message": message })
        }
        Failure::Crashed { exit_code, stage } => json!({
            "kind": "crashed", "stage": stage,
            "exit_code": exit_code.map(|c| format!("{:#010x}", c as u32)),
        }),
        Failure::TimedOut { stage } => json!({ "kind": "timed_out", "stage": stage }),
        Failure::BadReply(why) => json!({ "kind": "bad_reply", "why": why }),
        Failure::Unavailable(why) => json!({ "kind": "unavailable", "why": why }),
        Failure::Resource(why) => json!({ "kind": "resource", "why": why }),
    }
}

fn check_bad_files(args: &Args, samples: &[Sample]) -> Result<Value> {
    let mut decoder = decoder(args)?;
    let mut counts: BTreeMap<&str, BTreeMap<&str, u32>> = BTreeMap::new();
    let mut preview_counts: BTreeMap<&str, u32> = BTreeMap::new();
    let mut errors: BTreeMap<String, u32> = BTreeMap::new();
    let mut decoded: BTreeMap<&str, BTreeMap<&str, u32>> = BTreeMap::new();
    let mut notable = Vec::new();
    let (mut slowest, mut slowest_preview) = (Duration::ZERO, Duration::ZERO);
    let (mut environment_problems, mut good_checks, mut good_failures) = (0, 0, 0);

    let good_still_works = |decoder: &mut Decoder, i: usize| -> bool {
        let s = &samples[i % samples.len()];
        let result = decoder.decode(&s.data, Want::Rgb16);
        result.is_ok_and(|image| Some(hash(&image)) == s.hash)
    };

    for index in 0..args.bad_files {
        let case = bad_files::make(args.seed, index, samples);
        // 先取预览、再完整解码，和产品里打开一个文件夹时的顺序一样
        let started = Instant::now();
        let preview = decoder.decode(&case.data, Want::JpegPreview);
        slowest_preview = slowest_preview.max(started.elapsed());
        *preview_counts.entry(outcome(&preview)).or_default() += 1;

        let started = Instant::now();
        let result = decoder.decode(&case.data, Want::Rgb16);
        let elapsed = started.elapsed();
        slowest = slowest.max(elapsed);
        let kind = outcome(&result);
        *counts
            .entry(case.kind)
            .or_default()
            .entry(kind)
            .or_default() += 1;
        if let Ok(image) = &result {
            // 解得出不等于没坏：分清与原图一致、LibRaw 报了数据错误、不一致却没有任何提示
            let original = samples
                .iter()
                .find(|s| s.id == case.sample)
                .and_then(|s| s.hash);
            let class = if Some(hash(image)) == original {
                "same_as_original"
            } else if image.photo.data_errors > 0 {
                "different_with_data_errors"
            } else {
                "different_without_any_warning"
            };
            *decoded
                .entry(case.kind)
                .or_default()
                .entry(class)
                .or_default() += 1;
        }
        eprintln!(
            "C3 {index} {} {} {} {:.0} ms",
            case.kind,
            case.sample,
            kind,
            ms(elapsed)
        );

        for (want, r) in [("preview", &preview), ("rgb16", &result)] {
            environment_problems += u32::from(outcome(r) == "environment_problem");
            match r {
                Ok(_) => {}
                Err(Failure::Rejected { stage, message, .. }) if want == "rgb16" => {
                    *errors.entry(format!("{stage}: {message}")).or_default() += 1;
                }
                Err(Failure::EmptyInput | Failure::Rejected { .. }) => {}
                Err(f) => notable.push(json!({
                    "case": index, "kind": case.kind, "sample": case.sample,
                    "change": case.change, "want": want, "failure": failure_json(f),
                })),
            }
        }
        // 出过崩溃或超时，以及每 20 个坏文件，都确认一次正常照片还能打开且像素一致
        let trouble = !matches!(kind, "decoded" | "error");
        if trouble || index % 20 == 19 {
            good_checks += 1;
            good_failures += u32::from(!good_still_works(&mut decoder, index));
        }
    }

    let mut injected = Vec::new();
    let mut injected_ok = true;
    for (fault, expected) in [
        (Fault::Segfault, "crash_recovered"),
        (Fault::Abort, "crash_recovered"),
        (Fault::Exit, "crash_recovered"),
        (Fault::Hang, "timeout_recovered"),
        (Fault::HangIgnoringEof, "timeout_recovered"),
        (Fault::Chatter, "timeout_recovered"),
        (Fault::Garbage, "bad_reply_recovered"),
        (Fault::Flood, "bad_reply_recovered"),
        (Fault::WrongSize, "bad_reply_recovered"),
        (Fault::HugeSize, "bad_reply_recovered"),
        (Fault::NeedFlood, "bad_reply_recovered"),
        (Fault::EarlyDone, "bad_reply_recovered"),
    ] {
        eprintln!("C3 故障注入 {fault:?}");
        let started = Instant::now();
        let result = decoder.decode_with_fault(&samples[0].data, Want::Rgb16, Some(fault));
        let elapsed = started.elapsed();
        let good = good_still_works(&mut decoder, good_checks as usize);
        good_checks += 1;
        good_failures += u32::from(!good);
        let ok = outcome(&result) == expected && elapsed <= FILE_LIMIT && good;
        injected_ok &= ok;
        injected.push(json!({
            "fault": fault, "ok": ok, "outcome": outcome(&result),
            "detail": result.as_ref().err().map(failure_json),
            "ms": round(ms(elapsed)), "good_photo_after": good,
        }));
    }

    eprintln!("C3 全部正常样张重新解码");
    let mut all_good_after = true;
    for i in 0..samples.len() {
        all_good_after &= good_still_works(&mut decoder, i);
    }
    let orphan = check_parent_exit()?;

    let mut totals: BTreeMap<&str, u32> = BTreeMap::new();
    for by_outcome in counts.values() {
        for (k, n) in by_outcome {
            *totals.entry(k).or_default() += n;
        }
    }
    let within_limit = slowest <= FILE_LIMIT && slowest_preview <= FILE_LIMIT;
    let pass = args.bad_files >= 200
        && within_limit
        && environment_problems == 0
        && good_failures == 0
        && all_good_after
        && injected_ok
        && orphan["ok"] == true;
    let s = decoder.stats;
    Ok(json!({
        "pass": pass,
        "seed": args.seed,
        "bad_files": args.bad_files,
        "totals": totals,
        "by_kind": counts,
        "preview_totals": preview_counts,
        "decoded_details": decoded,
        "error_messages": errors,
        "crashes_and_timeouts": notable,
        "slowest_ms": round(ms(slowest)),
        "slowest_preview_ms": round(ms(slowest_preview)),
        "every_file_within_10s": within_limit,
        "environment_problems": environment_problems,
        "good_photo_checks": good_checks,
        "good_photo_failures": good_failures,
        "all_samples_identical_afterwards": all_good_after,
        "fault_injection": injected,
        "parent_exit": orphan,
        "worker": {
            "started": s.started, "crashes": s.crashes, "timeouts": s.timeouts,
            "bad_replies": s.bad_replies, "saved_by_retry": s.saved_by_retry,
        },
    }))
}

/// 父进程被强行结束时，连标准输入关闭都不理会的子进程也要跟着结束（Windows 靠 Job Object）。
fn check_parent_exit() -> Result<Value> {
    let mut parent = std::process::Command::new(std::env::current_exe()?)
        .arg("helper-hold-worker")
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    let stdout = parent.stdout.take().context("没有输出管道")?;
    std::io::BufRead::read_line(&mut std::io::BufReader::new(stdout), &mut line)?;
    let pid: u32 = line.trim().parse().context("子进程号")?;
    std::thread::sleep(Duration::from_millis(500)); // 等故障注入生效
    let alive_before = tv_decode::process_alive(pid);
    parent.kill()?;
    parent.wait()?;
    let started = Instant::now();
    while tv_decode::process_alive(pid) && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let gone = !tv_decode::process_alive(pid);
    Ok(json!({ "ok": alive_before && gone, "worker_gone_after_ms": round(ms(started.elapsed())) }))
}

/// 上一项检查里扮演父进程：启动子进程、打印它的进程号，让它卡死，等着被结束。
fn hold_worker() -> Result<()> {
    let mut config = Config::new(worker_path()?);
    config.test_hooks = true;
    config.total_timeout = Duration::from_secs(60);
    config.stall_timeout = Duration::from_secs(60);
    let mut decoder = Decoder::new(config);
    decoder
        .ensure_started()
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    println!("{}", decoder.worker_pid().context("子进程没起来")?);
    std::io::stdout().flush()?;
    // Unix 没有 Job Object，靠子进程发现标准输入关闭，所以只测解码线程卡死
    let fault = if cfg!(windows) {
        Fault::HangIgnoringEof
    } else {
        Fault::Hang
    };
    let _ = decoder.decode_with_fault(b"x", Want::Rgb16, Some(fault));
    Ok(())
}

// ---------- C4 ----------

/// 用合成图量传图。
/// 起点：整张图已经在子进程自己的内存里（相当于进程内解码刚结束），父进程发出“开始”。
/// 终点一：父进程把映射里的整张图读完一遍，减去在自己内存里读同一张图的时间。
/// 终点二：父进程把整张图复制到自己新申请的内存里。
///
/// 内存页在处理照片的同时提前备好，这部分不在合成图的计时里（另列一组不提前的作对照），
/// 所以再用 6100 万像素的真实样张，比较“子进程解码并读到”和“进程内解码并读到”的总时间。
fn check_transfer(args: &Args, samples: &[Sample]) -> Result<Value> {
    let (width, height) = (9504u32, 6336u32);
    let values = width as usize * height as usize * 3;
    let expected: Vec<u16> = (0..values).map(tv_decode::synth_value).collect();
    let expected_sum = sum(&expected);
    let mut decoder = decoder(args)?;
    let mut content_ok = true;
    let mut groups = serde_json::Map::new();
    let mut pass = args.repeat >= 10;

    for (name, early) in [("prepared_early", true), ("not_prepared", false)] {
        let (mut handover, mut direct, mut copied) = (vec![], vec![], vec![]);
        let (mut read, mut own_read, mut copy) = (vec![], vec![], vec![]);
        for round in 0..args.repeat * 2 {
            eprintln!("C4 {name} 第 {} 轮", round + 1);
            let image = decoder
                .synth(width, height, early)
                .map_err(|e| anyhow::anyhow!("传图失败：{e:?}"))?;
            let sent = ms(image.elapsed);
            handover.push(sent);
            let started = Instant::now();
            if round % 2 == 0 {
                content_ok &= sum(image.data.words()) == expected_sum;
                let mapped = ms(started.elapsed());
                let started = Instant::now();
                content_ok &= sum(&expected) == expected_sum;
                let own = ms(started.elapsed());
                read.push(mapped);
                own_read.push(own);
                direct.push(sent + (mapped - own).max(0.0));
            } else {
                let own = image.data.words().to_vec();
                let spent = ms(started.elapsed());
                content_ok &= own == expected;
                copy.push(spent);
                copied.push(sent + spent);
            }
        }
        if early {
            pass &= percentile(&direct, 0.95) <= TRANSFER_LIMIT_MS;
        }
        groups.insert(
            name.into(),
            json!({
                "extra_ms_read_mapping": summary(&direct),
                "extra_ms_copy_to_own_memory": summary(&copied),
                "parts": {
                    "handover_ms": summary(&handover),
                    "read_mapping_ms": summary(&read),
                    "same_read_in_own_memory_ms": summary(&own_read),
                    "copy_out_ms": summary(&copy),
                },
            }),
        );
    }

    let photo = samples
        .iter()
        .find(|s| s.id == "sony-61mp")
        .context("没有 6100 万像素样张")?;
    let (mut via_worker, mut in_process) = (vec![], vec![]);
    for round in 0..args.repeat {
        eprintln!("C4 真实样张 第 {} 轮", round + 1);
        let started = Instant::now();
        let image = decoder
            .decode(&photo.data, Want::Rgb16)
            .map_err(|e| anyhow::anyhow!("解码失败：{e:?}"))?;
        let total = sum(image.data.words());
        via_worker.push(ms(started.elapsed()));

        let started = Instant::now();
        let own = decode_here(&photo.data, args.quality).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        content_ok &= sum(&own) == total;
        in_process.push(ms(started.elapsed()));
    }
    let extra = percentile(&via_worker, 0.5) - percentile(&in_process, 0.5);
    pass &= content_ok && extra <= TRANSFER_LIMIT_MS;
    Ok(json!({
        "pass": pass,
        "limit_ms": TRANSFER_LIMIT_MS,
        "width": width, "height": height, "megabytes": values * 2 / 1_000_000,
        "repeat": args.repeat,
        "content_identical": content_ok,
        "synthetic": groups,
        "real_photo": {
            "sample": photo.id,
            "via_worker_ms": summary(&via_worker),
            "in_process_ms": summary(&in_process),
            "median_extra_ms": round(extra),
        },
    }))
}

/// 在本进程里直接用 LibRaw 解码，只给 C4 当对照。产品不允许这样做。
fn decode_here(file: &[u8], quality: i32) -> Result<Vec<u16>, tv_raw_sys::Error> {
    let mut raw = tv_raw_sys::Raw::open(file, 1024, Box::new(|_, _, _| true))?;
    raw.unpack()?;
    raw.process(quality)?;
    let (w, h) = raw.image_size()?;
    let mut out = vec![0; w as usize * h as usize * 3];
    raw.copy_rgb16(&mut out)?;
    Ok(out)
}

fn sum(words: &[u16]) -> u64 {
    words.iter().map(|v| u64::from(*v)).sum()
}

fn percentile(values: &[f64], p: f64) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    // 最近秩法：至少有 p 比例的值不大于它
    v[((v.len() as f64 * p).ceil() as usize).clamp(1, v.len()) - 1]
}

fn summary(v: &[f64]) -> Value {
    json!({
        "median": round(percentile(v, 0.5)), "p95": round(percentile(v, 0.95)),
        "min": round(percentile(v, 0.0)), "max": round(percentile(v, 1.0)),
    })
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn round(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
