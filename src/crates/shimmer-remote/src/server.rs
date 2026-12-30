//! 设备一侧：监听一个端口，配对、验证、按白名单分派请求，全部记审计日志。
//!
//! 标准库的阻塞 TCP 加线程：一个线程接受连接，每个连接一个线程，数量有上限。[`Server`] 存在就是开着，
//! 丢掉它（或 [`Server::stop`]）就断开全部连接、释放端口。没有建 [`Server`] 时本包什么也不做。
use crate::{
    audit::{self, Audit, Event, Note, Outcome, Window},
    crypto::{self, Channel, Ephemeral, PairingCode, Share, Side},
    net,
    proto::*,
    store::{ClientStore, ClientView},
    wire::{self, WireError},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use shimmer_io::{Fs, WritableRoot};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// 真正回答请求的一方，由应用外壳实现。只会收到 [`Call`] 列出的几种请求，参数已经核对过。
/// `status` 由服务自己回答，不会传过来。
pub trait Device: Send + Sync + 'static {
    fn call(&self, call: Call) -> Result<Value, RemoteError>;
    /// 正在跑的测试
    fn running(&self) -> Option<RunInfo>;
    /// 服务关了：把正在跑的测试也停下
    fn stopped(&self);
}

/// 各种期限和上限。只有测试会改它们。
#[derive(Clone, Debug)]
pub struct Limits {
    /// 配对码多久过期
    pub code_lifetime: Duration,
    /// 一个配对码能试几次
    pub code_attempts: u32,
    /// 一次连接最长多久
    pub session: Duration,
    /// 连着但不发请求，多久断开
    pub idle: Duration,
    /// 从连上到验证通过，总共多久
    pub handshake: Duration,
    /// 收、发一条报文多久
    pub message: Duration,
    /// 同时最多几个连接（含正在验证的）
    pub connections: usize,
    /// 每个客户端每分钟最多几条请求，连接一次也算一条。按客户端算，断开重连不会重新开始
    pub requests_per_minute: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            code_lifetime: Duration::from_secs(10 * 60),
            code_attempts: 5,
            session: Duration::from_secs(8 * 3600),
            idle: Duration::from_secs(5 * 60),
            handshake: Duration::from_secs(10),
            message: Duration::from_secs(20),
            connections: 8,
            // 命令行每 0.5 秒问一次进度，再取回全部金样图，也用不到一半
            requests_per_minute: 600,
        }
    }
}

/// 监听哪些地址
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    /// 局域网里的其他电脑能连
    Lan,
    /// 只有这台电脑自己能连
    Local,
}

pub struct Config {
    pub scope: Scope,
    /// 0 表示由系统挑一个（测试用）
    pub port: u16,
    /// 允许到哪一级
    pub level: Level,
    pub limits: Limits,
}

/// 界面上显示的状态。配对码只在这里给界面看，不写日志。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerView {
    pub port: u16,
    pub scope: Scope,
    pub level: Level,
    pub addresses: Vec<Ipv4Addr>,
    pub pairing: PairingView,
    pub clients: Vec<ClientView>,
    /// 现在连着的客户端的编号
    pub connected: Vec<String>,
    pub running: Option<RunInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PairingView {
    /// 没有可用的配对码，`reason` 说明上一个怎么了
    Closed {
        reason: PairingClosed,
    },
    Open {
        code: String,
        seconds_left: u64,
        attempts_left: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PairingClosed {
    /// 已经用它配对成功
    Used,
    Expired,
    /// 猜错太多
    Voided,
}

impl PairingClosed {
    fn code(self) -> ErrorCode {
        match self {
            Self::Used => ErrorCode::PairingClosed,
            Self::Expired => ErrorCode::CodeExpired,
            Self::Voided => ErrorCode::CodeVoided,
        }
    }
}

struct OpenCode {
    code: Zeroizing<String>,
    opaque: Arc<PairingCode>,
    expires: Instant,
    left: u32,
    generation: u64,
}

enum Pairing {
    Closed(PairingClosed),
    Open(OpenCode),
}

struct Conn {
    stream: TcpStream,
    closed: Arc<AtomicBool>,
    /// 验证通过之后才有
    client: Option<String>,
}

struct Shared {
    device: Arc<dyn Device>,
    store: ClientStore,
    audit: Audit,
    level: Level,
    limits: Limits,
    stop: AtomicBool,
    pairing: Mutex<Pairing>,
    generation: AtomicU64,
    conns: Mutex<HashMap<u64, Conn>>,
    next_conn: AtomicU64,
    /// 每个客户端这一分钟发了多少请求
    quotas: Mutex<HashMap<String, Window>>,
    /// 最近一次测试的运行编号，和启动它的客户端
    started: Mutex<Option<(String, String)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 开着的调试服务。
pub struct Server {
    shared: Arc<Shared>,
    addr: SocketAddr,
    scope: Scope,
    addresses: Vec<Ipv4Addr>,
    accept: Option<JoinHandle<()>>,
}

impl Server {
    /// 打开服务：先确认两个本地文件能用，再监听端口，然后生成第一个配对码。
    pub fn start(cfg: Config, device: Arc<dyn Device>, fs: Fs, root: &WritableRoot) -> Result<Self, RemoteError> {
        let audit = Audit::open(fs.clone(), root)?;
        let store = ClientStore::open(fs, root)?;
        let ip = match cfg.scope {
            Scope::Lan => Ipv4Addr::UNSPECIFIED,
            Scope::Local => Ipv4Addr::LOCALHOST,
        };
        let listen = || {
            let l = TcpListener::bind((ip, cfg.port))?;
            l.set_nonblocking(true)?;
            let addr = l.local_addr()?;
            Ok((l, addr))
        };
        let (listener, addr) = listen().map_err(|e: std::io::Error| {
            let why = match e.kind() {
                std::io::ErrorKind::AddrInUse => "端口已经被别的程序占用，换一个端口再试".to_owned(),
                std::io::ErrorKind::PermissionDenied => "系统不允许使用这个端口，换一个端口再试".to_owned(),
                k => format!("打不开端口：{k}"),
            };
            RemoteError::new(ErrorCode::Internal, why)
        })?;
        audit.record(Note::new(Event::ServiceStarted, Outcome::Ok))?;
        let shared = Arc::new(Shared {
            device,
            store,
            audit,
            level: cfg.level,
            limits: cfg.limits,
            stop: AtomicBool::new(false),
            pairing: Mutex::new(Pairing::Closed(PairingClosed::Used)),
            generation: AtomicU64::new(0),
            conns: Mutex::default(),
            next_conn: AtomicU64::new(0),
            quotas: Mutex::default(),
            started: Mutex::default(),
        });
        shared.new_code()?;
        let accept = std::thread::Builder::new()
            .name("remote-accept".into())
            .spawn({
                let shared = shared.clone();
                move || accept_loop(listener, shared)
            })
            .map_err(|e| RemoteError::new(ErrorCode::Internal, format!("开不了线程：{}", e.kind())))?;
        log::info!("远程调试：已打开");
        let addresses = match cfg.scope {
            Scope::Lan => net::local_addresses(),
            Scope::Local => vec![Ipv4Addr::LOCALHOST],
        };
        Ok(Self { shared, addr, scope: cfg.scope, addresses, accept: Some(accept) })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn view(&self) -> ServerView {
        let connected = lock(&self.shared.conns).values().filter_map(|c| c.client.clone()).collect();
        ServerView {
            port: self.port(),
            scope: self.scope,
            level: self.shared.level,
            addresses: self.addresses.clone(),
            pairing: self.shared.pairing_view(),
            clients: self.shared.store.list(),
            connected,
            running: self.shared.device.running(),
        }
    }

    /// 换一个新的配对码，旧的立刻作废。
    pub fn new_code(&self) -> Result<(), RemoteError> {
        self.shared.new_code()
    }

    /// 撤销一个客户端：删掉它的密钥，正连着的立刻断开，它启动的测试也停下。
    pub fn revoke(&self, id: &str) -> Result<bool, RemoteError> {
        let removed = self.shared.store.remove(id)?;
        self.shared.close_conns(|c| c.client.as_deref() == Some(id));
        self.shared.cancel_test_of(id);
        if let Some(c) = &removed {
            self.shared.audit.record(Note::new(Event::Revoked, Outcome::Ok).client(Some(who(c))))?;
        }
        Ok(removed.is_some())
    }

    pub fn audit(&self, max: usize) -> Result<Vec<audit::Entry>, RemoteError> {
        self.shared.audit.recent(max)
    }

    /// 关闭：断开全部连接，释放端口，停下正在跑的测试。返回时端口已经不在监听。
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        let Some(accept) = self.accept.take() else { return };
        self.shared.stop.store(true, Ordering::SeqCst);
        let _ = accept.join();
        // 接受线程已经结束，不会再有新连接进来
        self.shared.close_conns(|_| true);
        self.shared.device.stopped();
        self.shared.flush(true);
        let _ = self.shared.audit.record(Note::new(Event::ServiceStopped, Outcome::Ok));
        log::info!("远程调试：已关闭");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn who(c: &ClientView) -> audit::Client {
    audit::Client { id: c.id.clone(), name: c.name.clone() }
}

impl Shared {
    fn new_code(&self) -> Result<(), RemoteError> {
        let code = crypto::new_code();
        let opaque = Arc::new(PairingCode::new(&code));
        self.audit.record(Note::new(Event::CodeIssued, Outcome::Ok))?;
        *lock(&self.pairing) = Pairing::Open(OpenCode {
            opaque,
            code,
            expires: Instant::now() + self.limits.code_lifetime,
            left: self.limits.code_attempts,
            generation: self.generation.fetch_add(1, Ordering::Relaxed),
        });
        Ok(())
    }

    /// 过期的收掉。每次用配对状态之前都先调它。
    fn expire(&self, p: &mut Pairing) {
        if matches!(p, Pairing::Open(o) if Instant::now() >= o.expires) {
            *p = Pairing::Closed(PairingClosed::Expired);
            let _ = self.audit.record(Note::new(Event::CodeVoided, Outcome::Ok).code(ErrorCode::CodeExpired));
        }
    }

    fn pairing_view(&self) -> PairingView {
        let mut p = lock(&self.pairing);
        self.expire(&mut p);
        match &*p {
            Pairing::Closed(reason) => PairingView::Closed { reason: *reason },
            Pairing::Open(o) => PairingView::Open {
                code: o.code.to_string(),
                seconds_left: o.expires.saturating_duration_since(Instant::now()).as_secs(),
                attempts_left: o.left,
            },
        }
    }

    /// 用掉一次机会，返回配对码的状态和它的代号。**给对方任何应答之前先扣**（见 [`PairingCode::respond`]）。
    fn take_attempt(&self) -> Result<(Arc<PairingCode>, u64), ErrorCode> {
        let mut p = lock(&self.pairing);
        self.expire(&mut p);
        match &mut *p {
            Pairing::Closed(reason) => Err(reason.code()),
            Pairing::Open(o) if o.left == 0 => Err(ErrorCode::CodeVoided),
            Pairing::Open(o) => {
                o.left -= 1;
                Ok((o.opaque.clone(), o.generation))
            }
        }
    }

    /// 一次没成功的尝试结束了；机会用完就作废。
    fn attempt_failed(&self, generation: u64) {
        let mut p = lock(&self.pairing);
        if matches!(&*p, Pairing::Open(o) if o.generation == generation && o.left == 0) {
            *p = Pairing::Closed(PairingClosed::Voided);
            let _ = self.audit.record(Note::new(Event::CodeVoided, Outcome::Ok).code(ErrorCode::CodeVoided));
        }
    }

    /// 配对成功：配对码只能用一次。两个人同时拿着对的码时，只有第一个算数。
    fn consume(&self, generation: u64) -> bool {
        let mut p = lock(&self.pairing);
        self.expire(&mut p);
        let mine = matches!(&*p, Pairing::Open(o) if o.generation == generation);
        if mine {
            *p = Pairing::Closed(PairingClosed::Used);
        }
        mine
    }

    fn close_conns(&self, which: impl Fn(&Conn) -> bool) {
        for c in lock(&self.conns).values().filter(|c| which(c)) {
            c.closed.store(true, Ordering::SeqCst);
            let _ = c.stream.shutdown(Shutdown::Both);
        }
    }

    /// 停下这个客户端启动的测试。已经跑完的再取消一次没有影响。
    fn cancel_test_of(&self, client: &str) {
        let mine = lock(&self.started).take_if(|(_, by)| by.as_str() == client);
        if let Some((run, _)) = mine {
            let _ = catch_unwind(AssertUnwindSafe(|| self.device.call(Call::TestCancel(RunArgs { run }))));
        }
    }

    /// 这个客户端的请求是不是太频繁了。超过的不逐条记，一分钟并成一条。
    fn too_fast(&self, client: &audit::Client) -> bool {
        let note = Note::new(Event::Request, Outcome::Denied).client(Some(client.clone())).code(ErrorCode::Busy);
        let mut quotas = lock(&self.quotas);
        let w = quotas.entry(client.id.clone()).or_default();
        let merged = w.roll(false);
        let ok = w.admit(self.limits.requests_per_minute, note).is_some();
        drop(quotas);
        if let Some(n) = merged {
            let _ = self.audit.record(n);
        }
        !ok
    }

    /// 写出合并的记录。
    fn flush(&self, now: bool) {
        self.audit.flush(now);
        let mut merged = Vec::new();
        lock(&self.quotas).retain(|_, w| {
            let done = now || w.over();
            merged.extend(w.roll(now));
            !done
        });
        for n in merged {
            let _ = self.audit.record(n);
        }
    }

    fn status(&self, session_ends: Instant) -> StatusInfo {
        StatusInfo {
            protocol: VERSION,
            level: self.level,
            session_seconds_left: session_ends.saturating_duration_since(Instant::now()).as_secs(),
            sessions: lock(&self.conns).values().filter(|c| c.client.is_some()).count() as u32,
            paired_clients: self.store.list().len() as u32,
            running: self.device.running(),
        }
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    let mut flushed = Instant::now();
    while !shared.stop.load(Ordering::SeqCst) {
        if flushed.elapsed() > Duration::from_secs(1) {
            shared.flush(false);
            flushed = Instant::now();
        }
        let (stream, peer) = match listener.accept() {
            Ok(x) => x,
            Err(_) => {
                // 没有新连接，或者对方刚连上就断了。关闭时最多等这么久
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if !net::is_lan_peer(peer.ip()) {
            reject(&shared, Event::ConnectRejected, None);
            continue;
        }
        let Some((id, closed)) = register(&shared, &stream) else {
            reject(&shared, Event::ConnectRejected, Some(ErrorCode::TooManyConnections));
            continue;
        };
        let task = {
            let shared = shared.clone();
            move || {
                // 一个连接出任何岔子都不影响别的连接和程序本身
                let r = catch_unwind(AssertUnwindSafe(|| {
                    Connection { shared: &shared, stream, closed, id, peer: peer.ip() }.run()
                }));
                lock(&shared.conns).remove(&id);
                if r.is_err() {
                    log::error!("远程调试：处理连接时出错，已断开这个连接");
                }
            }
        };
        if std::thread::Builder::new().name("remote-conn".into()).spawn(task).is_err() {
            lock(&shared.conns).remove(&id);
        }
    }
}

fn reject(shared: &Shared, event: Event, code: Option<ErrorCode>) {
    let mut n = Note::new(event, Outcome::Denied);
    n.code = code;
    shared.audit.record_noise(n);
}

fn register(shared: &Shared, stream: &TcpStream) -> Option<(u64, Arc<AtomicBool>)> {
    // Windows 上接受到的连接会继承监听套接字的非阻塞设置
    stream.set_nonblocking(false).ok()?;
    let _ = stream.set_nodelay(true);
    let copy = stream.try_clone().ok()?;
    let mut conns = lock(&shared.conns);
    if conns.len() >= shared.limits.connections {
        return None;
    }
    let id = shared.next_conn.fetch_add(1, Ordering::Relaxed);
    let closed = Arc::new(AtomicBool::new(false));
    conns.insert(id, Conn { stream: copy, closed: closed.clone(), client: None });
    Some((id, closed))
}

struct Connection<'a> {
    shared: &'a Shared,
    stream: TcpStream,
    closed: Arc<AtomicBool>,
    id: u64,
    peer: IpAddr,
}

fn b64<const N: usize>(s: &str) -> Option<[u8; N]> {
    BASE64_STANDARD.decode(s).ok()?.try_into().ok()
}

impl Connection<'_> {
    fn run(mut self) {
        debug_assert!(net::is_lan_peer(self.peer));
        let deadline = Instant::now() + self.shared.limits.handshake;
        let Some(hello_bytes) = self.read_plain(deadline) else { return };
        // 先只看协议名和版本：别的主版本可能有这个版本不认识的字段
        #[derive(Deserialize)]
        struct Head {
            magic: String,
            version: Version,
        }
        let Ok(head) = serde_json::from_slice::<Head>(&hello_bytes) else {
            return reject(self.shared, Event::ConnectRejected, Some(ErrorCode::BadMessage));
        };
        // black_box：不让编译器把这个短字符串拆成几个立即数，否则在程序文件里搜不到它，发布版的检查就失去意义
        if head.magic != std::hint::black_box(MAGIC) {
            return reject(self.shared, Event::ConnectRejected, Some(ErrorCode::BadMessage));
        }
        if !head.version.compatible(VERSION) {
            return self.refuse(Event::ConnectRejected, ErrorCode::UnsupportedVersion);
        }
        let Ok(hello) = serde_json::from_slice::<Hello>(&hello_bytes) else {
            return self.refuse(Event::ConnectRejected, ErrorCode::BadMessage);
        };
        match hello.open {
            Open::Pair { opaque } => self.pair(&opaque, hello.version, deadline),
            Open::Connect { client_id, ephemeral, nonce } => {
                let (Some(ephemeral), Some(nonce)) = (b64(&ephemeral), b64(&nonce)) else {
                    return self.refuse(Event::ConnectRejected, ErrorCode::BadMessage);
                };
                self.connect(&client_id, Share { ephemeral, nonce }, &hello_bytes, deadline);
            }
        }
    }

    /// 握手阶段收一条。期限按整个握手算，慢慢发的占不了多久。
    fn read_plain(&mut self, deadline: Instant) -> Option<Vec<u8>> {
        wire::read_frame_by(&mut self.stream, wire::MAX_HANDSHAKE, deadline).ok()
    }

    fn write_plain(&mut self, v: &impl Serialize) -> bool {
        serde_json::to_vec(v).is_ok_and(|b| wire::write_frame(&mut self.stream, &b, self.shared.limits.message).is_ok())
    }

    /// 给对方一个看得懂的原因，然后断开。
    fn refuse(&mut self, event: Event, code: ErrorCode) {
        reject(self.shared, event, Some(code));
        self.write_plain(&HelloReply::Refused { version: VERSION, code });
    }

    fn finish_message<T: DeserializeOwned>(&mut self, deadline: Instant) -> Option<T> {
        serde_json::from_slice(&self.read_plain(deadline)?).ok()
    }

    fn pair(&mut self, opaque: &str, version: Version, deadline: Instant) {
        // 先核对格式，格式不对的不算一次尝试也不给任何应答内容
        let Ok(message) = BASE64_STANDARD.decode(opaque) else {
            return self.refuse(Event::PairFailed, ErrorCode::BadMessage);
        };
        let (code, generation) = match self.shared.take_attempt() {
            Ok(x) => x,
            Err(e) => return self.refuse(Event::PairFailed, e),
        };
        let r = self.pair_attempt(&code, generation, &message, version, deadline);
        if let Err(e) = r {
            self.shared.attempt_failed(generation);
            reject(self.shared, Event::PairFailed, Some(e));
        }
    }

    fn pair_attempt(
        &mut self,
        code: &PairingCode,
        generation: u64,
        message: &[u8],
        version: Version,
        deadline: Instant,
    ) -> Result<(), ErrorCode> {
        let (reply, pending) = code.respond(message, version).map_err(|_| ErrorCode::BadMessage)?;
        if !self.write_plain(&HelloReply::Pair { version: VERSION, opaque: BASE64_STANDARD.encode(reply) }) {
            return Err(ErrorCode::WrongCode);
        }
        // 码不对的客户端在这里就走了，不会有第三条
        let Some(Finish::Pair { opaque }) = self.finish_message(deadline) else { return Err(ErrorCode::WrongCode) };
        let proof = BASE64_STANDARD.decode(opaque).map_err(|_| ErrorCode::BadMessage)?;
        let mut paired = pending.finish(&proof).map_err(|_| ErrorCode::WrongCode)?;
        if !self.shared.consume(generation) {
            return Err(ErrorCode::PairingClosed);
        }
        // 到这里对方已经证明知道配对码，下面都走加密通道
        let sealed =
            wire::read_frame_by(&mut self.stream, wire::MAX_HANDSHAKE, deadline).map_err(|_| ErrorCode::BadMessage)?;
        let info: PairInfo = paired
            .channel
            .open(&sealed)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or(ErrorCode::BadMessage)?;
        if self.closed.load(Ordering::SeqCst) {
            return Err(ErrorCode::PairingClosed);
        }
        let added = self.shared.store.add(&info.name, &paired.key);
        let client = added.as_ref().ok().map(who);
        // 记不进审计日志就不算配对成功
        let logged = match &client {
            Some(c) => self
                .shared
                .audit
                .record(Note::new(Event::Paired, Outcome::Ok).client(Some(c.clone())))
                .inspect_err(|_| drop(self.shared.store.remove(&c.id))),
            None => Ok(0),
        };
        let result = match (added, logged) {
            (Ok(c), Ok(_)) => serde_json::to_value(Paired { client_id: c.id, level: self.shared.level })
                .map_err(|_| RemoteError::new(ErrorCode::Internal, "内部错误")),
            (Err(e), _) | (_, Err(e)) => Err(e),
        };
        let failed = result.as_ref().err().map(|e| e.code);
        let response = Response { id: 0, error: result.as_ref().err().cloned(), result: result.ok() };
        self.send(&mut paired.channel, &response);
        failed.map_or(Ok(()), Err)
    }

    fn connect(&mut self, client_id: &str, theirs: Share, hello: &[u8], deadline: Instant) {
        let shared = self.shared;
        let Some((client, key)) = shared.store.find(client_id) else {
            return self.refuse(Event::ConnectRejected, ErrorCode::NotPaired);
        };
        let mine = Ephemeral::new();
        let share = mine.share;
        let Ok(keys) = crypto::connect_keys(mine, theirs, Side::Device, &key, hello, VERSION) else {
            return self.refuse(Event::ConnectRejected, ErrorCode::AuthFailed);
        };
        drop(key);
        let reply = HelloReply::Connect {
            version: VERSION,
            ephemeral: BASE64_STANDARD.encode(share.ephemeral),
            nonce: BASE64_STANDARD.encode(share.nonce),
            confirm: BASE64_STANDARD.encode(keys.device_confirm.as_bytes()),
        };
        if !self.write_plain(&reply) {
            return;
        }
        let proved = matches!(self.finish_message(deadline), Some(Finish::Connect { confirm })
            if BASE64_STANDARD.decode(&confirm).is_ok_and(|c| crypto::confirm_matches(&keys.client_confirm, &c)));
        if !proved {
            // 编号对、密钥不对。只记编号对应的名字，方便主人决定要不要撤销
            let n = Note::new(Event::ConnectRejected, Outcome::Denied).code(ErrorCode::AuthFailed);
            return shared.audit.record_noise(n.client(Some(who(&client))));
        }
        // 先登记为"这个客户端的连接"，再核对它还没被撤销：撤销是先删记录再断开连接，两边交错也漏不掉
        if let Some(c) = lock(&shared.conns).get_mut(&self.id) {
            c.client = Some(client.id.clone());
        }
        if !shared.store.contains(&client.id) {
            return reject(shared, Event::ConnectRejected, Some(ErrorCode::NotPaired));
        }
        let me = who(&client);
        if shared.too_fast(&me) {
            return;
        }
        if shared.audit.record(Note::new(Event::Connected, Outcome::Ok).client(Some(me.clone()))).is_err() {
            return;
        }
        let _ = shared.store.touch(&client.id);
        self.session(keys.channel, &me);
        let _ = shared.audit.record(Note::new(Event::Disconnected, Outcome::Ok).client(Some(me)));
    }

    fn send(&mut self, channel: &mut Channel, r: &Response) -> bool {
        let Ok(mut plain) = serde_json::to_vec(r) else { return false };
        if plain.len() + crypto::TAG_BYTES > wire::MAX_RESPONSE {
            let e = RemoteError::new(ErrorCode::Internal, "结果太大，没有发出");
            plain = serde_json::to_vec(&Response { id: r.id, result: None, error: Some(e) }).unwrap_or_default();
        }
        channel.seal(&plain).is_ok_and(|s| wire::write_frame(&mut self.stream, &s, self.shared.limits.message).is_ok())
    }

    fn session(&mut self, mut channel: Channel, client: &audit::Client) {
        let shared = self.shared;
        let ends = Instant::now() + shared.limits.session;
        loop {
            let idle = Instant::now() + shared.limits.idle;
            let sealed = match wire::read_frame(&mut self.stream, wire::MAX_REQUEST, idle, shared.limits.message) {
                Ok(b) => b,
                Err(WireError::TooLong) => {
                    let n = Note::new(Event::Tampered, Outcome::Denied).code(ErrorCode::BadMessage);
                    let _ = shared.audit.record(n.client(Some(client.clone())));
                    return;
                }
                Err(_) => return,
            };
            // 等报文的时候可能已经被撤销或关了服务
            if self.closed.load(Ordering::SeqCst) || shared.stop.load(Ordering::SeqCst) {
                return;
            }
            let Ok(plain) = channel.open(&sealed) else {
                let n = Note::new(Event::Tampered, Outcome::Denied).code(ErrorCode::AuthFailed);
                let _ = shared.audit.record(n.client(Some(client.clone())));
                return;
            };
            let request = serde_json::from_slice::<Request>(&plain);
            crypto::wipe(plain);
            let expired = Instant::now() >= ends;
            let (id, result) = match request {
                Ok(_) if expired => {
                    let n = Note::new(Event::Request, Outcome::Denied).code(ErrorCode::SessionExpired);
                    let _ = shared.audit.record(n.client(Some(client.clone())));
                    let e = RemoteError::new(ErrorCode::SessionExpired, "会话到期，请重新连接");
                    self.send(&mut channel, &Response { id: 0, result: None, error: Some(e) });
                    return;
                }
                r if shared.too_fast(client) => {
                    let e = RemoteError::new(ErrorCode::Busy, "请求太频繁，过一分钟再试");
                    (r.map_or(0, |r| r.id), Err(e))
                }
                Ok(r) => (r.id, self.execute(r, ends, client)),
                Err(_) => {
                    let n = Note::new(Event::Request, Outcome::Denied).code(ErrorCode::BadMessage);
                    let _ = shared.audit.record(n.client(Some(client.clone())));
                    (0, Err(RemoteError::new(ErrorCode::BadMessage, "请求的格式不对")))
                }
            };
            let response = match result {
                Ok(v) => Response { id, result: Some(v), error: None },
                Err(e) => Response { id, result: None, error: Some(e) },
            };
            if !self.send(&mut channel, &response) {
                return;
            }
        }
    }

    /// 核对、记"开始"、执行、记结果。
    fn execute(&self, r: Request, ends: Instant, client: &audit::Client) -> Result<Value, RemoteError> {
        let audit = &self.shared.audit;
        // 没登记的命令名是对方随便写的，不进审计日志
        let name = COMMANDS.iter().find(|c| c.name == r.cmd).map_or("?", |c| c.name);
        let note = |o| Note::new(Event::Request, o).client(Some(client.clone())).cmd(name);
        let call = match authorize(&r.cmd, r.args, self.shared.level) {
            Ok(c) => c,
            Err(e) => {
                audit.record(note(Outcome::Denied).code(e.code))?;
                return Err(e);
            }
        };
        let name = match &call {
            Call::TestStart(spec) => format!("{name} {}", spec.suite()),
            _ => name.to_owned(),
        };
        let note = |o| Note::new(Event::Request, o).client(Some(client.clone())).cmd(name.clone());
        let is_start = matches!(call, Call::TestStart(_));
        let seq = audit.record(note(Outcome::Started))?;
        let result = match call {
            Call::Status => serde_json::to_value(self.shared.status(ends))
                .map_err(|_| RemoteError::new(ErrorCode::Internal, "内部错误")),
            call => catch_unwind(AssertUnwindSafe(|| self.shared.device.call(call)))
                .unwrap_or_else(|_| Err(RemoteError::new(ErrorCode::Internal, "设备上执行时出错"))),
        };
        if let (Ok(v), true) = (&result, is_start)
            && let Some(run) = v["run"].as_str()
        {
            *lock(&self.shared.started) = Some((run.to_owned(), client.id.clone()));
            // 正好这时被撤销：撤销是先删记录再停测试，两边交错也漏不掉
            if !self.shared.store.contains(&client.id) {
                self.shared.cancel_test_of(&client.id);
            }
        }
        let done = match &result {
            Ok(_) => note(Outcome::Ok),
            Err(e) => note(Outcome::Failed).code(e.code),
        };
        audit.finish(seq, done)?;
        result
    }
}
