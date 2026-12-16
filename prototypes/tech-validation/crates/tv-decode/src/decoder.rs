//! 父进程一侧：启动、复用、超时结束、重启子进程。
//!
//! 原则：子进程的任何输出都当作不可信数据。等待一律带时限，读取一律有长度上限，
//! 出现任何异常就丢弃这个子进程，下一张图用新的。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use crate::os::Job;
use crate::proto::{Command, Fault, MAX_LINE, PROTOCOL, Photo, Reply, Want};
use crate::shm::{Shm, unique_name};

#[derive(Debug, Clone)]
pub struct Config {
    pub worker: PathBuf,
    /// 一张图从提交到返回的总时限，包含启动子进程和重试
    pub total_timeout: Duration,
    /// 多久没有任何消息就认为卡死
    pub stall_timeout: Duration,
    /// 子进程从启动到报到的时限
    pub startup_timeout: Duration,
    /// 连续三次启动失败后，多久之内直接报错、不再尝试
    pub cooldown: Duration,
    /// 子进程私有内存上限（仅 Windows 生效）
    pub memory_limit: u64,
    /// LibRaw 自己的单次分配上限
    pub max_raw_memory_mb: u32,
    /// 结果最大多少字节，超过就拒绝
    pub max_output_bytes: u64,
    /// 一个子进程最多处理多少张，防止内存慢慢变大
    pub jobs_per_worker: u32,
    /// LibRaw 的去马赛克档位：2 快，3 慢
    pub quality: i32,
    /// 允许故障注入，只用于测试
    pub test_hooks: bool,
}

impl Config {
    pub fn new(worker: PathBuf) -> Self {
        Self {
            worker,
            total_timeout: Duration::from_secs(9),
            stall_timeout: Duration::from_secs(6),
            startup_timeout: Duration::from_secs(5),
            cooldown: Duration::from_secs(5),
            memory_limit: 4 << 30,
            max_raw_memory_mb: 1024,
            max_output_bytes: 1536 << 20,
            jobs_per_worker: 50,
            quality: 2,
            test_hooks: false,
        }
    }
}

const MAX_STARTUP_FAILURES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    EmptyInput,
    /// 子进程正常地报告打不开
    Rejected {
        stage: String,
        code: i32,
        message: String,
    },
    /// 子进程在处理这张图时退出了
    Crashed {
        exit_code: Option<i32>,
        stage: String,
    },
    TimedOut {
        stage: String,
    },
    /// 子进程输出了不合协议的内容，或声明的尺寸不合理
    BadReply(String),
    /// 子进程起不来，与照片无关
    Unavailable(String),
    /// 父进程这边建不出共享内存，与照片无关
    Resource(String),
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub started: u32,
    pub crashes: u32,
    pub timeouts: u32,
    pub bad_replies: u32,
    /// 在用过的子进程里失败、换新子进程后得到正常结果或正常报错的次数
    pub saved_by_retry: u32,
}

/// 解码结果。像素留在共享内存里，不复制。
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub photo: Photo,
    /// 从发出请求（合成图是发出“开始”）到收到“完成”
    pub elapsed: Duration,
    /// 处理过程中两条消息之间最长的间隔，用来定卡死时限
    pub longest_silence: Duration,
    pub data: Arc<Shm>,
}

pub struct Decoder {
    pub config: Config,
    pub stats: Stats,
    worker: Option<Worker>,
    startup_failures: u32,
    blocked_until: Option<Instant>,
    next_id: u64,
}

impl Decoder {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            stats: Stats::default(),
            worker: None,
            startup_failures: 0,
            blocked_until: None,
            next_id: 1,
        }
    }

    pub fn decode(&mut self, file: &[u8], want: Want) -> Result<Image, Failure> {
        self.decode_with_fault(file, want, None)
    }

    pub fn decode_with_fault(
        &mut self,
        file: &[u8],
        want: Want,
        fault: Option<Fault>,
    ) -> Result<Image, Failure> {
        if file.is_empty() {
            return Err(Failure::EmptyInput);
        }
        let deadline = Instant::now() + self.config.total_timeout;
        let input_name = unique_name();
        let mut input = Shm::create(&input_name, file.len()).map_err(resource)?;
        input.bytes_mut().copy_from_slice(file);

        let mut retried = false;
        loop {
            let reused = self.worker.is_some();
            let id = self.take_id();
            let result = self.with_worker(deadline, |worker, config| {
                let command = Command::Decode {
                    id,
                    want,
                    input: input_name.clone(),
                    input_bytes: file.len() as u64,
                    quality: config.quality,
                    max_raw_memory_mb: config.max_raw_memory_mb,
                    max_output_bytes: config.max_output_bytes,
                    fault,
                };
                worker.stage = "open".into();
                worker.send(&command)?;
                worker.receive_image(config, id, want, false, deadline)
            });
            // 之前的坏照片可能已经悄悄写坏了子进程的内存，所以用过的子进程出问题时，
            // 换新的再试一次，才能判断是不是这张图的问题。
            let suspicious = matches!(result, Err(Failure::Crashed { .. } | Failure::BadReply(_)));
            if suspicious && reused && !retried {
                retried = true;
                continue;
            }
            if retried && matches!(result, Ok(_) | Err(Failure::Rejected { .. })) {
                self.stats.saved_by_retry += 1;
            }
            return result;
        }
    }

    /// 传图计时：子进程备好一张合成图后再送过来，`Image::elapsed` 只含送的时间
    pub fn synth(&mut self, width: u32, height: u32, early: bool) -> Result<Image, Failure> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let id = self.take_id();
        self.with_worker(deadline, |worker, config| {
            worker.send(&Command::Synth {
                id,
                width,
                height,
                early,
            })?;
            worker.receive_image(config, id, Want::Rgb16, true, deadline)
        })
    }

    /// 结束当前子进程，下一张图会用新的
    pub fn retire_worker(&mut self) {
        self.worker = None;
    }

    pub fn worker_pid(&self) -> Option<u32> {
        self.worker.as_ref().map(|w| w.child.id())
    }

    pub fn worker_peak_memory(&self) -> Option<u64> {
        self.worker.as_ref().and_then(|w| w.job.peak_memory())
    }

    /// 提前启动子进程；解码时也会按需启动
    pub fn ensure_started(&mut self) -> Result<(), Failure> {
        let deadline = Instant::now() + self.config.startup_timeout;
        self.with_worker(deadline, |_, _| Ok(()))
    }

    fn take_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// 取一个可用的子进程执行 f；只要结果不是成功，就丢弃这个子进程。
    fn with_worker<T>(
        &mut self,
        deadline: Instant,
        f: impl FnOnce(&mut Worker, &Config) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let mut worker = match self.worker.take() {
            Some(w) => w,
            None => self.start_worker(deadline)?,
        };
        let result = f(&mut worker, &self.config);
        match &result {
            Ok(_) => {
                worker.jobs += 1;
                if worker.jobs < self.config.jobs_per_worker {
                    self.worker = Some(worker);
                }
            }
            Err(Failure::Crashed { .. }) => self.stats.crashes += 1,
            Err(Failure::TimedOut { .. }) => self.stats.timeouts += 1,
            Err(Failure::BadReply(_)) => self.stats.bad_replies += 1,
            // 正常报错之后也换新的：解析坏文件时可能已经越界写过内存，而重启只要几十毫秒
            Err(_) => {}
        }
        result
    }

    fn start_worker(&mut self, deadline: Instant) -> Result<Worker, Failure> {
        if self.blocked_until.is_some_and(|t| Instant::now() < t) {
            return Err(Failure::Unavailable("连续启动失败，暂停重试".into()));
        }
        match Worker::start(&self.config, deadline) {
            Ok(worker) => {
                self.stats.started += 1;
                self.startup_failures = 0;
                self.blocked_until = None;
                Ok(worker)
            }
            Err(message) => {
                self.startup_failures += 1;
                if self.startup_failures >= MAX_STARTUP_FAILURES {
                    self.blocked_until = Some(Instant::now() + self.config.cooldown);
                }
                Err(Failure::Unavailable(message))
            }
        }
    }
}

fn resource(e: std::io::Error) -> Failure {
    Failure::Resource(e.to_string())
}

/// 读线程交给调用方的东西
enum Event {
    Message(Reply),
    Garbage(&'static str),
    Closed,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<Event>,
    job: Job,
    jobs: u32,
    /// 子进程最近一次报告的阶段，崩溃和超时时用来说明卡在哪
    stage: String,
}

impl Worker {
    fn start(config: &Config, deadline: Instant) -> Result<Self, String> {
        let mut command = std::process::Command::new(&config.worker);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if config.test_hooks {
            command.arg("--test-hooks");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|e| format!("启动失败：{e}"))?;
        // 子进程收到命令之前只会报到，所以放进 Job 之前的这一小段时间里没有照片数据
        let attached = Job::attach(&child, config.memory_limit);
        let (job, stdin, stdout) = match (attached, child.stdin.take(), child.stdout.take()) {
            (Ok(job), Some(stdin), Some(stdout)) => (job, stdin, stdout),
            (attached, ..) => {
                stop(&mut child);
                return Err(format!("放进 Job 失败：{:?}", attached.err()));
            }
        };
        // 通道有上限：子进程狂发消息时读线程会停下来等，父进程内存不会涨
        let (sender, events) = sync_channel(64);
        let reading =
            std::thread::Builder::new().spawn(move || read_events(BufReader::new(stdout), &sender));
        if let Err(e) = reading {
            stop(&mut child);
            return Err(format!("建不出读线程：{e}"));
        }
        let mut worker = Self {
            child,
            stdin,
            events,
            job,
            jobs: 0,
            stage: "startup".into(),
        };
        let hello_by = deadline.min(Instant::now() + config.startup_timeout);
        match worker.receive(hello_by) {
            Ok(Event::Message(Reply::Hello {
                protocol: PROTOCOL, ..
            })) => {
                worker.stage = "idle".into();
                Ok(worker)
            }
            Ok(other) => Err(format!(
                "没有正常报到：{:?}",
                worker.unexpected(other, "startup")
            )),
            Err(e) => Err(format!("没有按时报到：{e:?}")),
        }
    }

    /// 命令都很短，一张图最多三条，远小于管道缓冲区，子进程不读也不会阻塞在这里
    fn send(&mut self, command: &Command) -> Result<(), Failure> {
        let mut line = serde_json::to_vec(command).expect("命令总能序列化");
        line.push(b'\n');
        if self
            .stdin
            .write_all(&line)
            .and_then(|()| self.stdin.flush())
            .is_err()
        {
            return Err(self.crashed());
        }
        Ok(())
    }

    fn receive(&mut self, until: Instant) -> Result<Event, Failure> {
        // recv_timeout 在已经超时、但通道里有消息时仍会返回消息，所以先自己看时间
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Failure::TimedOut {
                stage: self.stage.clone(),
            });
        }
        match self.events.recv_timeout(left) {
            Ok(event) => Ok(event),
            Err(RecvTimeoutError::Timeout) => Err(Failure::TimedOut {
                stage: self.stage.clone(),
            }),
            Err(RecvTimeoutError::Disconnected) => Ok(Event::Closed),
        }
    }

    fn receive_image(
        &mut self,
        config: &Config,
        id: u64,
        want: Want,
        synth: bool,
        deadline: Instant,
    ) -> Result<Image, Failure> {
        let mut started = Instant::now();
        let mut heard = started;
        let mut longest_silence = Duration::ZERO;
        let mut output: Option<Arc<Shm>> = None;
        let mut touching = None;
        // 正常最多要两次（预计尺寸、实际尺寸）。不限次数的话，子进程可以让父进程不停申请内存，
        // 还能通过不读答复让父进程卡在写管道上。
        let mut needs_left = 2;
        let mut synth_ready_expected = synth;
        loop {
            let event = self.receive(deadline.min(heard + config.stall_timeout))?;
            longest_silence = longest_silence.max(heard.elapsed());
            heard = Instant::now();
            match event {
                Event::Message(Reply::Progress { id: got, stage, .. }) if got == id => {
                    self.stage = shorten(stage);
                }
                Event::Message(Reply::Failed {
                    id: got,
                    stage,
                    code,
                    message,
                }) if got == id => {
                    return Err(Failure::Rejected {
                        stage: shorten(stage),
                        code,
                        message: shorten(message),
                    });
                }
                Event::Message(Reply::Need { id: got, bytes }) if got == id && needs_left > 0 => {
                    needs_left -= 1;
                    if bytes == 0 || bytes > config.max_output_bytes {
                        return Err(Failure::BadReply("要的共享内存大小超出允许范围".into()));
                    }
                    let name = unique_name();
                    let shm = Arc::new(Shm::create(&name, bytes as usize).map_err(resource)?);
                    self.send(&Command::Output { id, name, bytes })?;
                    // 趁子进程还在处理，把自己这一侧的内存页也备好
                    let mine = Arc::clone(&shm);
                    touching = std::thread::Builder::new().spawn(move || mine.touch()).ok();
                    output = Some(shm);
                }
                Event::Message(Reply::SynthReady { id: got })
                    if got == id && synth_ready_expected =>
                {
                    synth_ready_expected = false;
                    if let Some(thread) = touching.take() {
                        let _ = thread.join();
                    }
                    started = Instant::now();
                    self.send(&Command::SynthGo { id })?;
                }
                Event::Message(Reply::Done {
                    id: got,
                    width,
                    height,
                    photo,
                }) if got == id => {
                    let Some(data) = output else {
                        return Err(Failure::BadReply("没要共享内存就说完成".into()));
                    };
                    // 之后按宽高去读，所以必须和父进程自己建的映射大小完全一致
                    if want == Want::Rgb16 && !size_matches(width, height, data.len()) {
                        return Err(Failure::BadReply("声明的宽高与共享内存大小不符".into()));
                    }
                    self.stage = "idle".into();
                    return Ok(Image {
                        width,
                        height,
                        photo,
                        elapsed: started.elapsed(),
                        longest_silence,
                        data,
                    });
                }
                other => {
                    let stage = self.stage.clone();
                    return Err(self.unexpected(other, &stage));
                }
            }
        }
    }

    fn unexpected(&mut self, event: Event, when: &str) -> Failure {
        match event {
            Event::Closed => self.crashed(),
            Event::Garbage(why) => Failure::BadReply(format!("{why}（{when}）")),
            Event::Message(_) => Failure::BadReply(format!("这个时候不该有的消息（{when}）")),
        }
    }

    /// 输出管道断开后稍等一下，取退出码
    fn crashed(&mut self) -> Failure {
        let exit_code = wait_briefly(&mut self.child, Duration::from_millis(500));
        Failure::Crashed {
            exit_code,
            stage: self.stage.clone(),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    // 结束后要回收；但即使系统迟迟不回收，也不无限等
    wait_briefly(child, Duration::from_millis(500));
}

fn wait_briefly(child: &mut Child, limit: Duration) -> Option<i32> {
    let until = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                #[cfg(unix)]
                if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
                    return Some(-signal);
                }
                return status.code();
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(1)),
            _ => return None,
        }
    }
}

fn size_matches(width: u32, height: u32, bytes: usize) -> bool {
    width > 0
        && height > 0
        && u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|n| n.checked_mul(6))
            == Some(bytes as u64)
}

/// 子进程给的文字会进界面和日志，限制长度
fn shorten(text: String) -> String {
    if text.chars().count() <= 200 {
        text
    } else {
        text.chars().take(200).collect()
    }
}

fn read_events(mut stdout: impl BufRead, sender: &SyncSender<Event>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        let event = match stdout
            .by_ref()
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => Event::Closed,
            Ok(_) if line.last() != Some(&b'\n') && line.len() == MAX_LINE => {
                Event::Garbage("输出的一行过长")
            }
            Ok(_) => match serde_json::from_slice(&line) {
                Ok(reply) => Event::Message(reply),
                Err(_) => Event::Garbage("输出的不是约定的格式"),
            },
        };
        // 出现垃圾或断开之后，后面的内容都不再可信
        let last = !matches!(event, Event::Message(_));
        if sender.send(event).is_err() || last {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(bytes: &[u8]) -> Vec<Event> {
        let (sender, receiver) = sync_channel(64);
        read_events(bytes, &sender);
        drop(sender);
        receiver.iter().collect()
    }

    #[test]
    fn reader_stops_at_garbage() {
        let got = events(
            b"{\"type\":\"synth_ready\",\"id\":1}\nhello\n{\"type\":\"synth_ready\",\"id\":2}\n",
        );
        assert!(matches!(
            got[..],
            [
                Event::Message(Reply::SynthReady { id: 1 }),
                Event::Garbage(_)
            ]
        ));
    }

    #[test]
    fn reader_limits_line_length_and_reports_truncation() {
        assert!(matches!(
            events(&vec![b'x'; MAX_LINE * 3])[..],
            [Event::Garbage(_)]
        ));
        assert!(matches!(
            events(b"{\"type\":\"synth")[..],
            [Event::Garbage(_)]
        ));
        assert!(matches!(events(b"")[..], [Event::Closed]));
    }

    #[test]
    fn declared_sizes_are_checked() {
        assert!(size_matches(100, 50, 30_000));
        assert!(!size_matches(100, 50, 30_001));
        assert!(!size_matches(0, 50, 0));
        assert!(!size_matches(u32::MAX, u32::MAX, 6));
    }
}
