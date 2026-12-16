//! 解码子进程。只和主进程说话：标准输入收命令，标准输出发应答，图像数据走共享内存。
//! 不打开任何文件、不联网。崩溃、卡死都由主进程处理（`decoder.rs`）。

mod orient;
mod raster;
mod raw;
mod similar;

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use shimmer_decode::Shm;
use shimmer_decode::proto::{Command, Fault, Format, Layout, Meta, Options, PROTOCOL, RawColor, Reply, Want};

static IGNORE_EOF: AtomicBool = AtomicBool::new(false);

/// 处理一张图失败的原因：阶段、错误码、说明
pub type Failed = (&'static str, i32, String);

/// 本进程自己的错误码（LibRaw 的错误码是负的小整数，这里取不会重叠的范围）
pub mod code {
    pub const UNSUPPORTED: i32 = -300001;
    pub const CORRUPT: i32 = -300002;
    pub const TOO_LARGE: i32 = -300003;
    pub const COLOR: i32 = -300004;
}

fn main() {
    shimmer_decode::quiet_crashes();
    shimmer_raw_sys::quiet_abort();
    let test_hooks = std::env::args().skip(1).any(|a| a == "--test-hooks");

    // 单独的线程读命令，解码途中也能发现主进程已经退出
    let (sender, commands) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Some(command) = line.ok().and_then(|l| serde_json::from_str(&l).ok()) else {
                std::process::exit(3); // 主进程不会发错误的命令
            };
            let _ = sender.send(command);
        }
        while IGNORE_EOF.load(Ordering::Relaxed) {
            std::thread::park();
        }
        std::process::exit(0);
    });

    reply(&Reply::Hello { protocol: PROTOCOL, libraw: shimmer_raw_sys::version() });

    while let Ok(command) = commands.recv() {
        let Command::Decode { id, want, input, input_bytes, hint, options, fault } = command else {
            std::process::exit(3);
        };
        let result = match fault {
            Some(_) if !test_hooks => Err(("fault", 0, "fault injection is disabled".to_string())),
            Some(fault) => {
                inject(fault, id, &commands);
                Ok(())
            }
            None => Job { id, want, options, commands: &commands }.run(&input, input_bytes, &hint),
        };
        if let Err((stage, code, message)) = result {
            reply(&Reply::Failed { id, stage: stage.into(), code, message });
        }
    }
}

pub fn reply(message: &Reply) {
    let mut line = serde_json::to_vec(message).expect("应答总能序列化");
    line.push(b'\n');
    let mut out = std::io::stdout().lock();
    if out.write_all(&line).and_then(|()| out.flush()).is_err() {
        std::process::exit(0); // 主进程已经不在了
    }
}

pub fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// 一次解码请求
pub struct Job<'a> {
    pub id: u64,
    pub want: Want,
    pub options: Options,
    pub commands: &'a Receiver<Command>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Raw,
    Jpeg,
    Png,
    Tiff,
}

/// 先按扩展名猜，再看文件头。TIFF 头的文件既可能是普通 TIFF，也可能是 RAW（DNG、NEF 等）。
fn guess(hint: &str, data: &[u8]) -> Vec<Kind> {
    let tiff_magic = data.starts_with(b"II*\0")
        || data.starts_with(b"MM\0*")
        || data.starts_with(b"II+\0")
        || data.starts_with(b"MM\0+");
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        return vec![Kind::Jpeg];
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return vec![Kind::Png];
    }
    let tiff_ext = matches!(hint, "tif" | "tiff");
    match (tiff_magic, tiff_ext) {
        (true, true) => vec![Kind::Tiff, Kind::Raw],
        (true, false) => vec![Kind::Raw, Kind::Tiff],
        _ => vec![Kind::Raw],
    }
}

impl Job<'_> {
    pub fn progress(&self, stage: &str) {
        reply(&Reply::Progress { id: self.id, stage: stage.into() });
    }

    fn run(&self, input: &str, bytes: u64, hint: &str) -> Result<(), Failed> {
        let input = Shm::open(input, bytes as usize, false).map_err(|e| ("input", 0, e.to_string()))?;
        let data = input.bytes();
        let kinds = guess(hint, data);
        if self.want == Want::JpegPreview {
            return raw::preview(self, data);
        }
        let mut first_error = None;
        for kind in kinds {
            let result = match kind {
                Kind::Raw => raw::decode(self, data),
                Kind::Jpeg => raster::decode(self, data, Format::Jpeg),
                Kind::Png => raster::decode(self, data, Format::Png),
                Kind::Tiff => raster::decode(self, data, Format::Tiff),
            };
            match result {
                Ok(()) => return Ok(()),
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        Err(first_error.expect("至少试过一种"))
    }

    /// 要共享内存。主进程答复的必须正是这一块，否则说明协议乱了，直接退出。
    pub fn request_output(&self, want: u64) -> Result<Shm, Failed> {
        if want > self.options.max_output_bytes {
            return Err(("size", code::TOO_LARGE, "image is too large".into()));
        }
        reply(&Reply::Need { id: self.id, bytes: want });
        match self.commands.recv() {
            Ok(Command::Output { id, name, bytes }) if id == self.id && bytes == want => {
                Shm::open(&name, bytes as usize, true).map_err(|e| ("output", 0, e.to_string()))
            }
            _ => std::process::exit(3),
        }
    }

    pub fn done(&self, width: u32, height: u32, layout: Layout, meta: Meta) {
        reply(&Reply::Done { id: self.id, width, height, layout, meta: Box::new(meta) });
    }

    pub fn check_pixels(&self, width: u32, height: u32) -> Result<(), Failed> {
        let n = u64::from(width) * u64::from(height);
        if width == 0 || height == 0 {
            return Err(("size", code::CORRUPT, "image is empty".into()));
        }
        if n > self.options.max_pixels {
            return Err(("size", code::TOO_LARGE, format!("{width}x{height} exceeds the pixel limit")));
        }
        Ok(())
    }
}

fn inject(fault: Fault, id: u64, commands: &Receiver<Command>) {
    let done =
        |width, height, layout, meta: Meta| reply(&Reply::Done { id, width, height, layout, meta: Box::new(meta) });
    let hang = || loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    };
    match fault {
        Fault::Segfault => unsafe { std::ptr::write_volatile(std::ptr::without_provenance_mut::<u8>(0x10), 1) },
        Fault::Abort => std::process::abort(),
        Fault::Exit => std::process::exit(0),
        Fault::Hang => hang(),
        Fault::HangIgnoringEof => {
            IGNORE_EOF.store(true, Ordering::Relaxed);
            hang();
        }
        Fault::Garbage => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\xff\x00\x1b[2J not json {{{\n").and_then(|()| out.flush());
            drop(out);
            hang();
        }
        Fault::Flood => {
            let mut out = std::io::stdout().lock();
            while out.write_all(&[b'x'; 4096]).is_ok() {}
        }
        Fault::Chatter => loop {
            reply(&Reply::Progress { id, stage: "chatter".into() });
        },
        Fault::HugeSize => reply(&Reply::Need { id, bytes: 65535 * 65535 * 16 }),
        Fault::NeedFlood => loop {
            reply(&Reply::Need { id, bytes: 1 << 20 });
        },
        Fault::EarlyDone => done(10, 10, Layout::RgbaF32, Meta::default()),
        Fault::WrongSize => {
            reply(&Reply::Need { id, bytes: 600 });
            let _ = commands.recv();
            done(6000, 4000, Layout::RgbaF32, Meta::default());
        }
        Fault::BadMeta => {
            reply(&Reply::Need { id, bytes: 6 });
            let _ = commands.recv();
            let raw = RawColor {
                as_shot_mul: [f32::NAN, 1.0, 1.0],
                cam_to_working: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                xyz_to_cam: None,
                monochrome: false,
            };
            done(1, 1, Layout::Rgb16, Meta { raw: Some(raw), ..Meta::default() });
        }
    }
}
