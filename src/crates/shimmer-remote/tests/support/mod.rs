//! 测试公用：一台假设备、临时目录、直接操作报文的客户端、能改报文的中间人。
#![allow(dead_code)]
use serde_json::{Value, json};
use shimmer_io::{Fs, FsConfig, WritableRoot};
use shimmer_remote::{
    audit::{Entry, Event, Outcome},
    client::{NewPairing, Session, pair},
    proto::*,
    server::{Config, Device, Limits, PairingView, Scope, Server},
    wire,
};
use std::{
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new() -> Self {
        let p = std::env::temp_dir().join(format!("shimmer-remote-it-{}", shimmer_io::random_id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 假设备：记下收到了哪些调用。
#[derive(Default)]
pub struct Fake {
    pub calls: Mutex<Vec<Call>>,
    pub stopped: AtomicU32,
}

pub const ARTIFACT: &[u8] = &[7; 700_000];

impl Device for Fake {
    fn call(&self, call: Call) -> Result<Value, RemoteError> {
        self.calls.lock().unwrap().push(call.clone());
        match call {
            Call::Logs(_) => Ok(json!(LogsInfo { lines: vec!["一行".into()] })),
            Call::DeviceInfo => panic!("测试：设备处理请求时崩溃"),
            Call::AppInfo => Err(RemoteError::new(ErrorCode::Internal, "测试：取不到")),
            Call::RendererInfo => Ok(json!(RendererInfo { renderer: "cpu".into(), reason: Some("noGpu".into()) })),
            Call::TestStart(s) => Ok(json!(RunInfo {
                run: "r1".into(),
                suite: s.suite().into(),
                state: RunState::Running,
                done: 0,
                total: 1
            })),
            Call::TestArtifact(a) if a.name == "a.png" => {
                let from = (a.offset as usize).min(ARTIFACT.len());
                let part = &ARTIFACT[from..(from + ARTIFACT_CHUNK).min(ARTIFACT.len())];
                use base64::{Engine, prelude::BASE64_STANDARD};
                Ok(json!(ArtifactChunk {
                    name: a.name,
                    offset: a.offset,
                    total: ARTIFACT.len() as u64,
                    data: BASE64_STANDARD.encode(part)
                }))
            }
            Call::TestArtifact(_) => Err(RemoteError::new(ErrorCode::UnknownArtifact, "没有")),
            _ => Ok(Value::Null),
        }
    }
    fn running(&self) -> Option<RunInfo> {
        None
    }
    fn stopped(&self) {
        self.stopped.fetch_add(1, Ordering::SeqCst);
    }
}

/// 一台开着调试服务的设备，只监听本机回环地址。
pub struct Rig {
    pub server: Option<Server>,
    pub device: Arc<Fake>,
    pub dir: Dir,
}

pub fn fs() -> Fs {
    Fs::new(FsConfig::default())
}

impl Rig {
    pub fn new(level: Level, change: impl FnOnce(&mut Limits)) -> Self {
        let dir = Dir::new();
        let device = Arc::new(Fake::default());
        let server = start(&dir, &device, 0, level, change).unwrap();
        Self { server: Some(server), device, dir }
    }
    pub fn s(&self) -> &Server {
        self.server.as_ref().unwrap()
    }
    pub fn addr(&self) -> String {
        format!("127.0.0.1:{}", self.s().port())
    }
    pub fn code(&self) -> String {
        match self.s().view().pairing {
            PairingView::Open { code, .. } => code,
            PairingView::Closed { reason } => panic!("没有可用的配对码：{reason:?}"),
        }
    }
    /// 和现在的配对码不同的码
    pub fn wrong(&self, n: u32) -> String {
        let real: u32 = self.code().parse().unwrap();
        format!("{:08}", (real + 1 + n) % 100_000_000)
    }
    pub fn pair(&self) -> NewPairing {
        pair(&self.addr(), &self.code(), "测试客户端").unwrap()
    }
    pub fn connect(&self, p: &NewPairing) -> Session {
        Session::connect(&self.addr(), &p.client_id, &p.key).unwrap()
    }
    pub fn audit(&self) -> Vec<Entry> {
        self.s().audit(10_000).unwrap()
    }
    pub fn count(&self, event: Event, outcome: Outcome) -> usize {
        self.audit().iter().filter(|e| e.event == event && e.outcome == outcome).count()
    }
    /// 等到条件成立（连接线程记日志比客户端看到断开要晚一点）
    pub fn eventually(&self, what: &str, f: impl Fn(&Self) -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !f(self) {
            assert!(Instant::now() < until, "等不到：{what}。{}", self.trail());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// 审计记录，从旧到新，放进失败信息：偶发的失败只看得到这一段，要能看出连接是被接受了还是为什么被拒绝。
    pub fn trail(&self) -> String {
        let mut out = "审计记录：".to_owned();
        for e in self.server.iter().flat_map(|s| s.audit(200)).flatten().rev() {
            out += &format!("\n  {} {:?} {:?} {:?} {:?}", e.time, e.event, e.outcome, e.cmd, e.code);
        }
        out
    }
    /// 关掉再用别的上限打开，配对过的还在。新服务从零开始数连接，之前的（比如配对用的那个）不占名额。
    pub fn restart(&mut self, level: Level, change: impl FnOnce(&mut Limits)) {
        self.server.take().unwrap().stop();
        self.server = Some(start(&self.dir, &self.device, 0, level, change).unwrap());
    }
}

pub fn start(
    dir: &Dir,
    device: &Arc<Fake>,
    port: u16,
    level: Level,
    change: impl FnOnce(&mut Limits),
) -> Result<Server, RemoteError> {
    let mut limits = Limits::default();
    change(&mut limits);
    let cfg = Config { scope: Scope::Local, port, level, limits };
    Server::start(cfg, device.clone(), fs(), &WritableRoot::cache(dir.0.join("remote")))
}

const T: Duration = Duration::from_secs(10);

pub fn read(s: &mut TcpStream) -> Result<Vec<u8>, wire::WireError> {
    wire::read_frame(s, wire::MAX_RESPONSE, Instant::now() + T, T)
}
pub fn write(s: &mut TcpStream, b: &[u8]) {
    wire::write_frame(s, b, T).unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    ToDevice,
    ToClient,
}

/// 中间人看到的报文，按先后
pub type Seen = Arc<Mutex<Vec<(Way, Vec<u8>)>>>;

/// 中间人：逐条转发，每条先交给 `f`；`f` 返回实际发出去的若干条。录下看到的全部报文。
pub struct Mitm {
    pub addr: String,
    pub seen: Seen,
}

type Mutate = dyn Fn(Way, usize, Vec<u8>) -> Vec<Vec<u8>> + Send + Sync;

pub fn mitm(target: String, f: impl Fn(Way, usize, Vec<u8>) -> Vec<Vec<u8>> + Send + Sync + 'static) -> Mitm {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let seen: Seen = Arc::default();
    let f: Arc<Mutate> = Arc::new(f);
    let log = seen.clone();
    std::thread::spawn(move || {
        while let Ok((client, _)) = l.accept() {
            let device = TcpStream::connect(&target).unwrap();
            for (mut from, mut to, way) in [
                (client.try_clone().unwrap(), device.try_clone().unwrap(), Way::ToDevice),
                (device, client, Way::ToClient),
            ] {
                let (f, log) = (f.clone(), log.clone());
                std::thread::spawn(move || {
                    let mut n = 0;
                    while let Ok(m) = read(&mut from) {
                        log.lock().unwrap().push((way, m.clone()));
                        for out in f(way, n, m) {
                            if wire::write_frame(&mut to, &out, T).is_err() {
                                return;
                            }
                        }
                        n += 1;
                    }
                    let _ = to.shutdown(std::net::Shutdown::Both);
                });
            }
        }
    });
    Mitm { addr, seen }
}
