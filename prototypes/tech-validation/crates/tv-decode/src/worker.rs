//! 解码子进程。只和父进程说话：标准输入收命令，标准输出发应答，图像数据走共享内存。
//! 不读文件、不联网。

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use tv_decode::Shm;
use tv_decode::proto::{Command, Fault, PROTOCOL, Photo, Reply, Want};
use tv_raw_sys::Raw;

static IGNORE_EOF: AtomicBool = AtomicBool::new(false);

/// 处理一张图失败的原因：阶段、错误码、说明
type Failed = (&'static str, i32, String);

fn main() {
    tv_decode::quiet_crashes();
    tv_raw_sys::quiet_abort();
    let test_hooks = std::env::args().skip(1).any(|a| a == "--test-hooks");

    // 单独的线程读命令，解码途中也能发现父进程已经退出
    let (sender, commands) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Some(command) = line.ok().and_then(|l| serde_json::from_str(&l).ok()) else {
                std::process::exit(3); // 父进程不会发错误的命令
            };
            let _ = sender.send(command);
        }
        while IGNORE_EOF.load(Ordering::Relaxed) {
            std::thread::park();
        }
        std::process::exit(0);
    });

    reply(&Reply::Hello {
        protocol: PROTOCOL,
        libraw: tv_raw_sys::version(),
        capabilities: tv_raw_sys::capabilities(),
    });

    let mut synth: Option<(u32, u32, Vec<u16>)> = None;
    while let Ok(command) = commands.recv() {
        match command {
            Command::Decode {
                id,
                want,
                input,
                input_bytes,
                quality,
                max_raw_memory_mb,
                max_output_bytes,
                fault,
            } => {
                let result = match fault {
                    Some(_) if !test_hooks => {
                        Err(("fault", 0, "fault injection is disabled".to_string()))
                    }
                    Some(fault) => {
                        inject(fault, id);
                        Ok(())
                    }
                    None => {
                        let job = Job {
                            id,
                            want,
                            quality,
                            max_raw_memory_mb,
                            max_output_bytes,
                        };
                        job.run(&input, input_bytes, &commands)
                    }
                };
                if let Err((stage, code, message)) = result {
                    reply(&Reply::Failed {
                        id,
                        stage: stage.into(),
                        code,
                        message,
                    });
                }
            }
            Command::Synth {
                id,
                width,
                height,
                early,
            } if test_hooks => {
                if synth.as_ref().is_none_or(|s| (s.0, s.1) != (width, height)) {
                    let count = width as usize * height as usize * 3;
                    synth = Some((
                        width,
                        height,
                        (0..count).map(tv_decode::synth_value).collect(),
                    ));
                }
                let pixels = &synth.as_ref().expect("刚刚备好").2;
                let bytes = size_of_val(&pixels[..]) as u64;
                let early = early.then(|| request_output(&commands, id, bytes).expect("合成图"));
                if let Some(out) = &early {
                    out.touch();
                }
                reply(&Reply::SynthReady { id });
                let Ok(Command::SynthGo { .. }) = commands.recv() else {
                    std::process::exit(3)
                };
                let mut out =
                    early.unwrap_or_else(|| request_output(&commands, id, bytes).expect("合成图"));
                out.words_mut().copy_from_slice(pixels);
                drop(out);
                reply(&Reply::Done {
                    id,
                    width,
                    height,
                    photo: Photo::default(),
                });
            }
            _ => std::process::exit(3),
        }
    }
}

fn reply(message: &Reply) {
    let mut line = serde_json::to_vec(message).expect("应答总能序列化");
    line.push(b'\n');
    let mut out = std::io::stdout().lock();
    if out.write_all(&line).and_then(|()| out.flush()).is_err() {
        std::process::exit(0); // 父进程已经不在了
    }
}

struct Job {
    id: u64,
    want: Want,
    quality: i32,
    max_raw_memory_mb: u32,
    max_output_bytes: u64,
}

impl Job {
    fn run(&self, input: &str, bytes: u64, commands: &Receiver<Command>) -> Result<(), Failed> {
        let id = self.id;
        let input =
            Shm::open(input, bytes as usize, false).map_err(|e| ("input", 0, e.to_string()))?;
        let heartbeat = |stage: &str, step: i32, total: i32| {
            reply(&Reply::Progress {
                id,
                stage: stage.into(),
                step,
                total,
            });
            true
        };
        let at = |stage| move |e: tv_raw_sys::Error| (stage, e.code, e.message);

        let started = Instant::now();
        let mut raw = Raw::open(input.bytes(), self.max_raw_memory_mb, Box::new(heartbeat))
            .map_err(at("open"))?;
        let mut photo = Photo {
            open_ms: ms(started),
            ..Photo::default()
        };

        if self.want == Want::JpegPreview {
            fill(&mut photo, &raw);
            let (jpeg, width, height) = raw.jpeg_preview().map_err(at("preview"))?;
            let mut out = request_output(commands, id, jpeg.len() as u64)?;
            out.bytes_mut().copy_from_slice(jpeg);
            drop(out);
            reply(&Reply::Done {
                id,
                width,
                height,
                photo,
            });
            return Ok(());
        }

        let started = Instant::now();
        raw.unpack().map_err(at("unpack"))?;
        photo.unpack_ms = ms(started);

        // 处理要花几百毫秒到几秒，趁这段时间把放结果的内存页备好。
        // 等解包成功才要，免得乱写尺寸的坏文件白占内存。
        let expected = raw.info();
        let expected = u64::from(expected.width) * u64::from(expected.height) * 6;
        if expected == 0 || expected > self.max_output_bytes {
            return Err(("size", 0, "image is empty or too large".into()));
        }
        let early = Arc::new(request_output(commands, id, expected)?);
        let touched = Arc::clone(&early);
        let touching = std::thread::spawn(move || touched.touch());

        let started = Instant::now();
        raw.process(self.quality).map_err(at("process"))?;
        photo.process_ms = ms(started);
        fill(&mut photo, &raw);

        let (width, height) = raw.image_size().map_err(at("size"))?;
        let bytes = u64::from(width) * u64::from(height) * 6;
        let _ = touching.join();
        let mut out = match Arc::into_inner(early) {
            Some(shm) if shm.len() as u64 == bytes => shm,
            _ => request_output(commands, id, bytes)?, // 例如非方形像素的相机，处理后尺寸会变
        };
        let started = Instant::now();
        raw.copy_rgb16(out.words_mut()).map_err(at("copy"))?;
        photo.write_ms = ms(started);
        drop(out); // 先解除映射再报完成，之后子进程碰不到这块内存
        reply(&Reply::Done {
            id,
            width,
            height,
            photo,
        });
        Ok(())
    }
}

fn fill(photo: &mut Photo, raw: &Raw) {
    let info = raw.info();
    photo.make = info.make;
    photo.model = info.model;
    photo.decoder = info.decoder;
    photo.raw_width = info.raw_width;
    photo.raw_height = info.raw_height;
    photo.nef_compression = info.nef_compression;
    photo.is_xtrans = info.is_xtrans;
    photo.data_errors = info.data_errors;
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn request_output(commands: &Receiver<Command>, want_id: u64, want: u64) -> Result<Shm, Failed> {
    reply(&Reply::Need {
        id: want_id,
        bytes: want,
    });
    match commands.recv() {
        Ok(Command::Output { id, name, bytes }) if id == want_id && bytes == want => {
            Shm::open(&name, bytes as usize, true).map_err(|e| ("output", 0, e.to_string()))
        }
        _ => std::process::exit(3),
    }
}

fn inject(fault: Fault, id: u64) {
    let done = |width, height| {
        reply(&Reply::Done {
            id,
            width,
            height,
            photo: Photo::default(),
        })
    };
    let hang = || loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    };
    match fault {
        Fault::Segfault => unsafe { std::ptr::write_volatile(0x10 as *mut u8, 1) },
        Fault::Abort => std::process::abort(),
        Fault::Exit => std::process::exit(0),
        Fault::Hang => hang(),
        Fault::HangIgnoringEof => {
            IGNORE_EOF.store(true, Ordering::Relaxed);
            hang();
        }
        Fault::Garbage => {
            let mut out = std::io::stdout().lock();
            let _ = out
                .write_all(b"\xff\x00\x1b[2J not json {{{\n")
                .and_then(|()| out.flush());
            drop(out);
            hang();
        }
        Fault::Flood => {
            let mut out = std::io::stdout().lock();
            while out.write_all(&[b'x'; 4096]).is_ok() {}
        }
        Fault::Chatter => loop {
            reply(&Reply::Progress {
                id,
                stage: "chatter".into(),
                step: 0,
                total: 1,
            });
        },
        Fault::HugeSize => reply(&Reply::Need {
            id,
            bytes: 65535 * 65535 * 6,
        }),
        Fault::NeedFlood => loop {
            reply(&Reply::Need { id, bytes: 1 << 20 });
        },
        Fault::EarlyDone => done(10, 10),
        Fault::WrongSize => {
            reply(&Reply::Need { id, bytes: 600 });
            done(6000, 4000);
        }
    }
}
