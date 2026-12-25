//! 主进程一侧：启动、复用、超时结束、取消、重启子进程。
//!
//! 原则：子进程的任何输出都当作不可信数据。等待一律带时限，读取一律有长度上限，
//! 出现任何异常就丢弃这个子进程，下一张图用新的。取消也是直接结束子进程：重启只要几十毫秒，
//! 而让解码库中途停下没有可靠的办法。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use crate::os::Job;
use crate::proto::{Command, Fault, Layout, MAX_LINE, Meta, Options, PROTOCOL, Reply, Want};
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
    /// 一个子进程最多处理多少张，防止内存慢慢变大
    pub jobs_per_worker: u32,
    pub options: Options,
    /// 允许故障注入，只用于测试
    pub test_hooks: bool,
}

impl Config {
    pub fn new(worker: PathBuf) -> Self {
        Self {
            worker,
            total_timeout: Duration::from_secs(120),
            stall_timeout: Duration::from_secs(30),
            // 新装的程序第一次启动时可能被杀毒软件扫描数秒，5 秒不够（本机实测）
            startup_timeout: Duration::from_secs(15),
            cooldown: Duration::from_secs(5),
            memory_limit: 2560 << 20,
            jobs_per_worker: 50,
            options: Options::default(),
            test_hooks: false,
        }
    }

    /// 和当前程序放在同一目录的子进程
    pub fn next_to_current_exe() -> std::io::Result<Self> {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().ok_or(std::io::ErrorKind::NotFound)?;
        Ok(Self::new(dir.join(format!("{}{}", crate::WORKER_NAME, std::env::consts::EXE_SUFFIX))))
    }
}

const MAX_STARTUP_FAILURES: u32 = 3;
/// 等消息时每隔这么久看一次有没有取消
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// 取消标记。任何线程都可以调用 [`CancelToken::cancel`]，正在进行的解码在 0.1 秒内结束。
#[derive(Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    /// 另外跟着的取消标记，见 [`CancelToken::following`]
    also: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    /// 跟着别处的取消标记走：`cancelled` 返回 true 时这个也算取消了（文件访问层有它自己的取消令牌）。
    pub fn following(cancelled: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self { flag: Arc::default(), also: Some(Arc::new(cancelled)) }
    }
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst) || self.also.as_ref().is_some_and(|f| f())
    }
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CancelToken({})", self.is_cancelled())
    }
}

/// 要解码的文件内容，放在和子进程共用的内存里。照片由调用方经文件访问层读进来，本模块不打开照片。
pub struct Input {
    name: String,
    data: Shm,
}

impl Input {
    /// 建一块 `len` 字节的共享内存，由 `fill` 直接填好，不多占一份内存。空文件是 [`Failure::EmptyInput`]。
    pub fn filled<E: From<Failure>>(len: u64, fill: impl FnOnce(&mut [u8]) -> Result<(), E>) -> Result<Self, E> {
        let len = usize::try_from(len).map_err(|_| Failure::Resource("文件过大".into()))?;
        if len == 0 {
            return Err(Failure::EmptyInput.into());
        }
        let name = unique_name();
        let mut data = Shm::create(&name, len).map_err(resource)?;
        fill(data.bytes_mut())?;
        Ok(Self { name, data })
    }

    pub fn bytes(&self) -> &[u8] {
        self.data.bytes()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    EmptyInput,
    /// 从调用方给的流里读不出来（缩略图）。打开照片时由调用方先读好（[`Input`]），不会有这一种
    Io(String),
    /// 子进程正常地报告打不开（格式不支持、文件损坏、太大）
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
    Cancelled,
    /// 子进程输出了不合协议的内容，或声明的尺寸、色彩信息不合理
    BadReply(String),
    /// 子进程起不来，与照片无关
    Unavailable(String),
    /// 主进程这边建不出共享内存，与照片无关
    Resource(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "文件是空的"),
            Self::Io(e) => write!(f, "读不出文件：{e}"),
            Self::Rejected { stage, code, message } => write!(f, "打不开（{stage}，{code}）：{message}"),
            Self::Crashed { exit_code, stage } => write!(f, "解码进程在 {stage} 阶段退出（{exit_code:?}）"),
            Self::TimedOut { stage } => write!(f, "解码超时（{stage}）"),
            Self::Cancelled => write!(f, "已取消"),
            Self::BadReply(e) => write!(f, "解码进程的答复不合理：{e}"),
            Self::Unavailable(e) => write!(f, "解码进程不可用：{e}"),
            Self::Resource(e) => write!(f, "内存不足：{e}"),
        }
    }
}

impl std::error::Error for Failure {}

/// "这张照片打不开"的原因代码，给界面按语言取一句话（界面的 `open.reason.*`）。
/// 稳定的英文代码，不带任何解码库给的原文。
pub mod reason {
    /// 不支持这种文件格式
    pub const UNSUPPORTED: &str = "unsupported";
    /// 文件已损坏或不完整（含空文件）
    pub const CORRUPT: &str = "corrupt";
    /// 照片所在的位置连不上（共享目录断开、移动盘拔掉）
    pub const OFFLINE: &str = "offline";
    /// 照片所在的位置太久没有回应
    pub const NO_RESPONSE: &str = "noResponse";
    /// 没有访问权限
    pub const NO_PERMISSION: &str = "noPermission";
    /// 文件不见了
    pub const MISSING: &str = "missing";
    /// 正被别的程序占用
    pub const BUSY: &str = "busy";
    /// 因为别的原因读不了
    pub const UNREADABLE: &str = "unreadable";
    /// 图像太大
    pub const TOO_LARGE: &str = "tooLarge";
    /// 解码超时
    pub const TIMEOUT: &str = "timeout";
    /// 解码程序不可用（找不到、起不来）
    pub const DECODER_UNAVAILABLE: &str = "decoderUnavailable";
    /// 内存不足
    pub const OUT_OF_MEMORY: &str = "outOfMemory";
    /// 其他
    pub const OTHER: &str = "other";
    /// 全部代码（界面的语言文件里每个都要有一句）
    pub const ALL: [&str; 13] = [
        UNSUPPORTED,
        CORRUPT,
        OFFLINE,
        NO_RESPONSE,
        NO_PERMISSION,
        MISSING,
        BUSY,
        UNREADABLE,
        TOO_LARGE,
        TIMEOUT,
        DECODER_UNAVAILABLE,
        OUT_OF_MEMORY,
        OTHER,
    ];
}

impl Failure {
    /// 给界面的原因代码（见 [`reason`]）
    pub fn reason(&self) -> &'static str {
        use crate::proto::code;
        match self {
            Self::EmptyInput => reason::CORRUPT,
            Self::Io(_) => reason::UNREADABLE,
            Self::Rejected { code, .. } => match *code {
                code::UNSUPPORTED
                | code::LIBRAW_FILE_UNSUPPORTED
                | code::LIBRAW_NOT_IMPLEMENTED
                | code::RAW_SYS_COLORS
                | code::RAW_SYS_NOT_BUILT => reason::UNSUPPORTED,
                code::CORRUPT | code::LIBRAW_DATA_ERROR | code::LIBRAW_IO_ERROR | code::RAW_SYS_EXCEPTION => {
                    reason::CORRUPT
                }
                code::TOO_LARGE | code::LIBRAW_TOO_BIG | code::LIBRAW_MEMPOOL_OVERFLOW => reason::TOO_LARGE,
                code::LIBRAW_UNSUFFICIENT_MEMORY => reason::OUT_OF_MEMORY,
                _ => reason::OTHER,
            },
            Self::TimedOut { .. } => reason::TIMEOUT,
            Self::Unavailable(_) => reason::DECODER_UNAVAILABLE,
            Self::Resource(_) => reason::OUT_OF_MEMORY,
            Self::Crashed { .. } | Self::Cancelled | Self::BadReply(_) => reason::OTHER,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub started: u32,
    pub crashes: u32,
    pub timeouts: u32,
    pub bad_replies: u32,
    pub cancels: u32,
    /// 在用过的子进程里失败、换新子进程后得到正常结果或正常报错的次数
    pub saved_by_retry: u32,
}

/// 解码结果。像素留在共享内存里，不复制。
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub meta: Meta,
    /// 从发出请求到收到"完成"
    pub elapsed: Duration,
    /// 处理过程中两条消息之间最长的间隔
    pub longest_silence: Duration,
    /// 子进程私有内存的峰值（仅 Windows；不含共享内存）
    pub worker_peak_memory: Option<u64>,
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
        Self { config, stats: Stats::default(), worker: None, startup_failures: 0, blocked_until: None, next_id: 1 }
    }

    /// 解一张已经读进共用内存的照片。`hint` 是扩展名（小写），只作提示，以内容为准。
    pub fn decode_input(
        &mut self,
        input: &Input,
        hint: &str,
        want: Want,
        cancel: &CancelToken,
    ) -> Result<Decoded, Failure> {
        self.decode_shm(input, hint, want, None, cancel)
    }

    /// 照片已经在内存里（测试、剪贴板）
    pub fn decode_bytes(
        &mut self,
        file: &[u8],
        hint: &str,
        want: Want,
        cancel: &CancelToken,
    ) -> Result<Decoded, Failure> {
        self.decode_with_fault(file, hint, want, None, cancel)
    }

    pub fn decode_with_fault(
        &mut self,
        file: &[u8],
        hint: &str,
        want: Want,
        fault: Option<Fault>,
        cancel: &CancelToken,
    ) -> Result<Decoded, Failure> {
        let input = Input::filled::<Failure>(file.len() as u64, |b| {
            b.copy_from_slice(file);
            Ok(())
        })?;
        self.decode_shm(&input, hint, want, fault, cancel)
    }

    fn decode_shm(
        &mut self,
        input: &Input,
        hint: &str,
        want: Want,
        fault: Option<Fault>,
        cancel: &CancelToken,
    ) -> Result<Decoded, Failure> {
        let deadline = Instant::now() + self.config.total_timeout;
        let mut retried = false;
        loop {
            if cancel.is_cancelled() {
                self.stats.cancels += 1;
                return Err(Failure::Cancelled);
            }
            let reused = self.worker.is_some();
            let id = self.take_id();
            let result = self.with_worker(deadline, cancel, |worker, config| {
                let command = Command::Decode {
                    id,
                    want,
                    input: input.name.clone(),
                    input_bytes: input.data.len() as u64,
                    hint: hint.chars().take(16).collect(),
                    options: config.options,
                    fault,
                };
                worker.stage = "open".into();
                worker.send(&command)?;
                worker.receive_image(config, id, want, deadline, cancel)
            });
            // 之前的坏照片可能已经悄悄写坏了子进程的内存，所以用过的子进程出问题时，
            // 换新的再试一次，才能判断是不是这张图的问题。
            let suspicious = matches!(result, Err(Failure::Crashed { .. } | Failure::BadReply(_)));
            if suspicious && reused && !retried && fault.is_none() {
                retried = true;
                continue;
            }
            if retried && matches!(result, Ok(_) | Err(Failure::Rejected { .. })) {
                self.stats.saved_by_retry += 1;
            }
            return result;
        }
    }

    /// 结束当前子进程，下一张图会用新的
    pub fn retire_worker(&mut self) {
        self.worker = None;
    }

    pub fn worker_pid(&self) -> Option<u32> {
        self.worker.as_ref().map(|w| w.child.id())
    }

    /// 提前启动子进程；解码时也会按需启动
    pub fn ensure_started(&mut self) -> Result<(), Failure> {
        let deadline = Instant::now() + self.config.startup_timeout;
        self.with_worker(deadline, &CancelToken::new(), |_, _| Ok(()))
    }

    /// 子进程报到时给的 LibRaw 版本（空表示这个构建没有 LibRaw）
    pub fn libraw_version(&self) -> Option<&str> {
        self.worker.as_ref().map(|w| w.libraw.as_str())
    }

    fn take_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// 取一个可用的子进程执行 f；只要结果不是成功，就丢弃这个子进程。
    fn with_worker<T>(
        &mut self,
        deadline: Instant,
        cancel: &CancelToken,
        f: impl FnOnce(&mut Worker, &Config) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let mut worker = match self.worker.take() {
            Some(w) => w,
            None => self.start_worker(deadline, cancel)?,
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
            Err(Failure::Cancelled) => self.stats.cancels += 1,
            // 正常报错之后也换新的：解析坏文件时可能已经越界写过内存，而重启只要几十毫秒
            Err(_) => {}
        }
        result
    }

    fn start_worker(&mut self, deadline: Instant, cancel: &CancelToken) -> Result<Worker, Failure> {
        if self.blocked_until.is_some_and(|t| Instant::now() < t) {
            return Err(Failure::Unavailable("连续启动失败，暂停重试".into()));
        }
        match Worker::start(&self.config, deadline, cancel) {
            Ok(worker) => {
                self.stats.started += 1;
                self.startup_failures = 0;
                self.blocked_until = None;
                Ok(worker)
            }
            Err(Failure::Cancelled) => Err(Failure::Cancelled),
            Err(e) => {
                self.startup_failures += 1;
                if self.startup_failures >= MAX_STARTUP_FAILURES {
                    self.blocked_until = Some(Instant::now() + self.config.cooldown);
                }
                Err(Failure::Unavailable(e.to_string()))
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
    libraw: String,
    /// 子进程最近一次报告的阶段，崩溃和超时时用来说明卡在哪
    stage: String,
}

impl Worker {
    fn start(config: &Config, deadline: Instant, cancel: &CancelToken) -> Result<Self, Failure> {
        let unavailable = |s: String| Failure::Unavailable(s);
        let mut command = std::process::Command::new(&config.worker);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if config.test_hooks {
            command.arg("--test-hooks");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|e| unavailable(format!("启动失败：{e}")))?;
        // 子进程收到命令之前只会报到，所以放进 Job 之前的这一小段时间里没有照片数据
        let attached = Job::attach(&child, config.memory_limit);
        let (job, stdin, stdout) = match (attached, child.stdin.take(), child.stdout.take()) {
            (Ok(job), Some(stdin), Some(stdout)) => (job, stdin, stdout),
            (attached, ..) => {
                stop(&mut child);
                return Err(unavailable(format!("放进 Job 失败：{:?}", attached.err())));
            }
        };
        // 通道有上限：子进程狂发消息时读线程会停下来等，主进程内存不会涨
        let (sender, events) = sync_channel(64);
        let reading = std::thread::Builder::new().spawn(move || read_events(BufReader::new(stdout), &sender));
        if let Err(e) = reading {
            stop(&mut child);
            return Err(unavailable(format!("建不出读线程：{e}")));
        }
        let mut worker = Self { child, stdin, events, job, jobs: 0, libraw: String::new(), stage: "startup".into() };
        let hello_by = deadline.min(Instant::now() + config.startup_timeout);
        match worker.receive(hello_by, cancel) {
            Ok(Event::Message(Reply::Hello { protocol: PROTOCOL, libraw })) => {
                worker.libraw = libraw.chars().take(64).collect();
                worker.stage = "idle".into();
                Ok(worker)
            }
            Ok(other) => Err(unavailable(format!("没有正常报到：{:?}", worker.unexpected(other, "startup")))),
            Err(Failure::Cancelled) => Err(Failure::Cancelled),
            Err(e) => Err(unavailable(format!("没有按时报到：{e:?}"))),
        }
    }

    /// 命令都很短，一张图最多三条，远小于管道缓冲区，子进程不读也不会阻塞在这里
    fn send(&mut self, command: &Command) -> Result<(), Failure> {
        let mut line = serde_json::to_vec(command).expect("命令总能序列化");
        line.push(b'\n');
        if self.stdin.write_all(&line).and_then(|()| self.stdin.flush()).is_err() {
            return Err(self.crashed());
        }
        Ok(())
    }

    /// 等下一条消息，直到 until；期间每 50 毫秒看一次取消标记
    fn receive(&mut self, until: Instant, cancel: &CancelToken) -> Result<Event, Failure> {
        loop {
            if cancel.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            // recv_timeout 在已经超时、但通道里有消息时仍会返回消息，所以先自己看时间
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Failure::TimedOut { stage: self.stage.clone() });
            }
            match self.events.recv_timeout(left.min(CANCEL_POLL)) {
                Ok(event) => return Ok(event),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(Event::Closed),
            }
        }
    }

    fn receive_image(
        &mut self,
        config: &Config,
        id: u64,
        want: Want,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Decoded, Failure> {
        let started = Instant::now();
        let mut heard = started;
        let mut longest_silence = Duration::ZERO;
        let mut output: Option<Arc<Shm>> = None;
        let mut touching = None;
        // 正常最多要两次（预计尺寸、实际尺寸）。不限次数的话，子进程可以让主进程不停申请内存，
        // 还能通过不读答复让主进程卡在写管道上。
        let mut needs_left = 2;
        loop {
            let event = self.receive(deadline.min(heard + config.stall_timeout), cancel)?;
            longest_silence = longest_silence.max(heard.elapsed());
            heard = Instant::now();
            match event {
                Event::Message(Reply::Progress { id: got, stage }) if got == id => {
                    self.stage = shorten(stage);
                }
                Event::Message(Reply::Failed { id: got, stage, code, message }) if got == id => {
                    return Err(Failure::Rejected { stage: shorten(stage), code, message: shorten(message) });
                }
                Event::Message(Reply::Need { id: got, bytes }) if got == id && needs_left > 0 => {
                    needs_left -= 1;
                    if bytes == 0 || bytes > config.options.max_output_bytes {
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
                Event::Message(Reply::Done { id: got, width, height, layout, meta }) if got == id => {
                    if let Some(t) = touching.take() {
                        let _ = t.join();
                    }
                    let Some(data) = output else {
                        return Err(Failure::BadReply("没要共享内存就说完成".into()));
                    };
                    check_done(want, width, height, layout, &meta, data.len())?;
                    self.stage = "idle".into();
                    let mut meta = *meta;
                    sanitize_meta(&mut meta);
                    return Ok(Decoded {
                        width,
                        height,
                        layout,
                        meta,
                        elapsed: started.elapsed(),
                        longest_silence,
                        worker_peak_memory: self.job.peak_memory(),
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
        Failure::Crashed { exit_code, stage: self.stage.clone() }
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

/// 核对"完成"消息：之后按宽高去读，所以必须和主进程自己建的映射大小完全一致
fn check_done(want: Want, width: u32, height: u32, layout: Layout, meta: &Meta, bytes: usize) -> Result<(), Failure> {
    let bad = |s: &str| Err(Failure::BadReply(s.into()));
    match (want, layout) {
        (Want::Image, Layout::Rgb16 | Layout::RgbaF32) => {
            let expect =
                u64::from(width).checked_mul(u64::from(height)).and_then(|n| n.checked_mul(layout.bytes_per_pixel()));
            if width == 0 || height == 0 || expect != Some(bytes as u64) {
                return bad("声明的宽高与共享内存大小不符");
            }
        }
        (Want::JpegPreview, Layout::Jpeg) => {}
        _ => return bad("结果的排列与请求不符"),
    }
    if (layout == Layout::Rgb16) != meta.raw.is_some() && want == Want::Image {
        return bad("RAW 的色彩信息与排列不符");
    }
    if let Some(raw) = &meta.raw {
        let finite = raw.as_shot_mul.iter().chain(raw.cam_to_working.iter().flatten()).all(|v| v.is_finite())
            && raw.xyz_to_cam.is_none_or(|m| m.iter().flatten().all(|v| v.is_finite()));
        if !finite || raw.as_shot_mul.iter().any(|&m| m <= 0.0 || m > 1e4) {
            return bad("RAW 的色彩信息不合理");
        }
    }
    Ok(())
}

/// 子进程给的文字会进界面和日志，限制长度和条数
/// 截短说明里的文字、限制提示条数。做两次和做一次结果相同（读缓存时会再做一次）。
pub(crate) fn sanitize_meta(meta: &mut Meta) {
    for s in [
        &mut meta.make,
        &mut meta.model,
        &mut meta.decoder,
        &mut meta.profile_source,
        &mut meta.profile_description,
        &mut meta.source_format,
    ] {
        *s = shorten(std::mem::take(s));
    }
    meta.warnings.truncate(8);
    for w in &mut meta.warnings {
        *w = shorten(std::mem::take(w));
    }
    if meta.preview_similarity.is_some_and(|v| !v.is_finite()) {
        meta.preview_similarity = None;
    }
}

fn shorten(text: String) -> String {
    if text.chars().count() <= 200 { text } else { text.chars().take(200).collect() }
}

fn read_events(mut stdout: impl BufRead, sender: &SyncSender<Event>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        let event = match stdout.by_ref().take(MAX_LINE as u64).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => Event::Closed,
            Ok(_) if line.last() != Some(&b'\n') && line.len() == MAX_LINE => Event::Garbage("输出的一行过长"),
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
    fn 读到垃圾就停() {
        let got =
            events(b"{\"type\":\"need\",\"id\":1,\"bytes\":5}\nhello\n{\"type\":\"need\",\"id\":2,\"bytes\":5}\n");
        assert!(matches!(got[..], [Event::Message(Reply::Need { id: 1, .. }), Event::Garbage(_)]));
    }

    #[test]
    fn 限制行长() {
        assert!(matches!(events(&vec![b'x'; MAX_LINE * 3])[..], [Event::Garbage(_)]));
        assert!(matches!(events(b"{\"type\":\"need")[..], [Event::Garbage(_)]));
        assert!(matches!(events(b"")[..], [Event::Closed]));
    }

    #[test]
    fn 打不开的原因代码() {
        let rejected = |code| Failure::Rejected { stage: "open".into(), code, message: "x".into() };
        assert_eq!(rejected(-2).reason(), reason::UNSUPPORTED);
        assert_eq!(rejected(-300001).reason(), reason::UNSUPPORTED);
        assert_eq!(rejected(-300002).reason(), reason::CORRUPT);
        assert_eq!(rejected(-100008).reason(), reason::CORRUPT);
        assert_eq!(rejected(-300003).reason(), reason::TOO_LARGE);
        assert_eq!(rejected(-100007).reason(), reason::OUT_OF_MEMORY);
        assert_eq!(rejected(12345).reason(), reason::OTHER);
        assert_eq!(Failure::EmptyInput.reason(), reason::CORRUPT);
        assert_eq!(Failure::Io("NotFound".into()).reason(), reason::UNREADABLE);
        assert_eq!(Failure::TimedOut { stage: "s".into() }.reason(), reason::TIMEOUT);
        assert_eq!(Failure::Unavailable("x".into()).reason(), reason::DECODER_UNAVAILABLE);
        assert_eq!(Failure::Crashed { exit_code: None, stage: "s".into() }.reason(), reason::OTHER);
        for r in reason::ALL {
            assert!(!r.is_empty() && r.chars().all(|c| c.is_ascii_alphabetic()), "{r}");
        }
    }

    #[test]
    fn 核对声明的尺寸() {
        let meta = Meta::default();
        assert!(check_done(Want::Image, 100, 50, Layout::RgbaF32, &meta, 80_000).is_ok());
        assert!(check_done(Want::Image, 100, 50, Layout::RgbaF32, &meta, 80_001).is_err());
        assert!(check_done(Want::Image, 0, 50, Layout::RgbaF32, &meta, 0).is_err());
        assert!(check_done(Want::Image, u32::MAX, u32::MAX, Layout::RgbaF32, &meta, 16).is_err());
        // Rgb16 必须带 RAW 色彩信息
        assert!(check_done(Want::Image, 1, 1, Layout::Rgb16, &meta, 6).is_err());
        assert!(check_done(Want::Image, 1, 1, Layout::Jpeg, &meta, 6).is_err());
    }
}
