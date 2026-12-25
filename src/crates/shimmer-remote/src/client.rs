//! 开发机一侧：配对，连接，发请求。
use crate::{
    crypto::{self, Channel, Ephemeral, Key, PairingClient, Share, Side},
    proto::*,
    wire::{self, WireError},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    net::{TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

const CONNECT: Duration = Duration::from_secs(10);
const HANDSHAKE: Duration = Duration::from_secs(10);
const MESSAGE: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum ClientError {
    /// 连不上、断了、超时
    Network(String),
    /// 对方没能证明自己是那台设备（或者配对码不对）
    NotVerified(String),
    /// 设备给出的错误
    Device(RemoteError),
    /// 看不懂对方发来的内容
    Protocol(String),
}

impl ClientError {
    /// 稳定的代码，给命令行工具的 JSON 输出用
    pub fn code(&self) -> String {
        match self {
            Self::Network(_) => "network".into(),
            Self::NotVerified(_) => "notVerified".into(),
            Self::Protocol(_) => "protocol".into(),
            Self::Device(e) => {
                serde_json::to_value(e.code).ok().and_then(|v| Some(v.as_str()?.to_owned())).unwrap_or_default()
            }
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(m) | Self::NotVerified(m) | Self::Protocol(m) => f.write_str(m),
            Self::Device(e) => f.write_str(&e.message),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<WireError> for ClientError {
    fn from(e: WireError) -> Self {
        Self::Network(e.to_string())
    }
}

type Result<T> = std::result::Result<T, ClientError>;

fn refused(version: Version, code: ErrorCode) -> ClientError {
    let m = match code {
        ErrorCode::UnsupportedVersion => {
            format!("设备用的是协议 {version}，这个客户端是 {VERSION}，请把两边更新到同一版")
        }
        ErrorCode::PairingClosed => "设备上没有可用的配对码，请在设备上重新生成".into(),
        ErrorCode::CodeExpired => "配对码过期了，请在设备上重新生成".into(),
        ErrorCode::CodeVoided => "配对码因为猜错次数太多已经作废，请在设备上重新生成".into(),
        ErrorCode::NotPaired => "这台设备上没有这个客户端的配对（可能被撤销了），请重新配对".into(),
        c => format!("设备拒绝了连接（{c:?}）"),
    };
    ClientError::Device(RemoteError::new(code, m))
}

fn open(address: &str) -> Result<TcpStream> {
    let net = |e: std::io::Error| ClientError::Network(format!("连不上设备：{}", e.kind()));
    let mut last = None;
    for a in address.to_socket_addrs().map_err(net)? {
        match TcpStream::connect_timeout(&a, CONNECT) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last = Some(net(e)),
        }
    }
    Err(last.unwrap_or_else(|| ClientError::Network("设备地址不对".into())))
}

fn send_plain(s: &mut TcpStream, v: &impl serde::Serialize) -> Result<Vec<u8>> {
    let b = serde_json::to_vec(v).map_err(|e| ClientError::Protocol(e.to_string()))?;
    wire::write_frame(s, &b, HANDSHAKE)?;
    Ok(b)
}

fn read_reply(s: &mut TcpStream) -> Result<HelloReply> {
    let b = wire::read_frame(s, wire::MAX_HANDSHAKE, Instant::now() + HANDSHAKE, HANDSHAKE)?;
    serde_json::from_slice(&b).map_err(|_| ClientError::Protocol("对方不是浮光的调试服务，或者版本不对".into()))
}

fn decode(s: &str) -> Result<Vec<u8>> {
    BASE64_STANDARD.decode(s).map_err(|_| ClientError::Protocol("报文格式不对".into()))
}

fn decode32(s: &str) -> Result<[u8; 32]> {
    decode(s)?.try_into().map_err(|_| ClientError::Protocol("报文格式不对".into()))
}

/// 一份产物最多收这么大。现在最大的是一张 256 像素的 16 位 PNG，不到 0.5 MB；留够以后放大图的余地
pub const MAX_ARTIFACT: u64 = 16 << 20;

/// 配对得到的东西，要存起来
pub struct NewPairing {
    pub client_id: String,
    pub key: Key,
    pub level: Level,
}

/// 用设备上显示的配对码配对。`name` 是给设备主人看的名字。
pub fn pair(address: &str, code: &str, name: &str) -> Result<NewPairing> {
    let bad = || ClientError::Protocol(format!("配对码应该是 {CODE_DIGITS} 位数字"));
    let code = crypto::normalize_code(code).ok_or_else(bad)?;
    let (m1, state) = PairingClient::start(&code).map_err(|_| bad())?;
    let mut s = open(address)?;
    let open = Open::Pair { opaque: BASE64_STANDARD.encode(m1) };
    send_plain(&mut s, &Hello { magic: MAGIC.into(), version: VERSION, open })?;
    let m2 = match read_reply(&mut s)? {
        HelloReply::Pair { version, opaque } if version.compatible(VERSION) => decode(&opaque)?,
        HelloReply::Refused { version, code } => return Err(refused(version, code)),
        _ => return Err(ClientError::Protocol("设备的应答不对".into())),
    };
    let wrong = "配对码不对，或者对方不是显示这个配对码的设备";
    // 码不对时就此断开，不发第三条
    let (m3, mut paired) = state.finish(&m2, VERSION).map_err(|_| ClientError::NotVerified(wrong.into()))?;
    send_plain(&mut s, &Finish::Pair { opaque: BASE64_STANDARD.encode(m3) })?;
    let info = serde_json::to_vec(&PairInfo { name: name.into() }).map_err(|_| bad())?;
    let sealed = paired.channel.seal(&info).map_err(|_| ClientError::Protocol("加密失败".into()))?;
    wire::write_frame(&mut s, &sealed, HANDSHAKE)?;
    let sealed = wire::read_frame(&mut s, wire::MAX_HANDSHAKE, Instant::now() + HANDSHAKE, HANDSHAKE)?;
    let plain = paired.channel.open(&sealed).map_err(|_| ClientError::NotVerified("设备的应答没有通过验证".into()))?;
    let done: Paired = take(serde_json::from_slice(&plain).ok(), 0)?;
    Ok(NewPairing { client_id: done.client_id, key: paired.key, level: done.level })
}

fn take<T: DeserializeOwned>(r: Option<Response>, id: u64) -> Result<T> {
    let r = r.ok_or_else(|| ClientError::Protocol("应答的格式不对".into()))?;
    if let Some(e) = r.error {
        return Err(ClientError::Device(e));
    }
    if r.id != id {
        return Err(ClientError::Protocol("应答对不上请求".into()));
    }
    serde_json::from_value(r.result.unwrap_or(Value::Null))
        .map_err(|e| ClientError::Protocol(format!("看不懂设备的结果：{e}")))
}

/// 一次已经验证过的连接。
pub struct Session {
    stream: TcpStream,
    channel: Channel,
    next: u64,
}

impl Session {
    pub fn connect(address: &str, client_id: &str, key: &Key) -> Result<Self> {
        let mut s = open(address)?;
        let mine = Ephemeral::new();
        let open = Open::Connect {
            client_id: client_id.into(),
            ephemeral: BASE64_STANDARD.encode(mine.share.ephemeral),
            nonce: BASE64_STANDARD.encode(mine.share.nonce),
        };
        let hello = send_plain(&mut s, &Hello { magic: MAGIC.into(), version: VERSION, open })?;
        let (version, theirs, confirm) = match read_reply(&mut s)? {
            HelloReply::Connect { version, ephemeral, nonce, confirm } if version.compatible(VERSION) => {
                let share = Share { ephemeral: decode32(&ephemeral)?, nonce: decode32(&nonce)? };
                (version, share, decode(&confirm)?)
            }
            HelloReply::Refused { version, code } => return Err(refused(version, code)),
            _ => return Err(ClientError::Protocol("设备的应答不对".into())),
        };
        let fake = || ClientError::NotVerified("对方没有证明自己是配对过的那台设备，已断开".into());
        let keys = crypto::connect_keys(mine, theirs, Side::Client, key, &hello, version).map_err(|_| fake())?;
        // 先验对方，再给出自己的证明
        if !crypto::confirm_matches(&keys.device_confirm, &confirm) {
            return Err(fake());
        }
        let proof = BASE64_STANDARD.encode(keys.client_confirm.as_bytes());
        send_plain(&mut s, &Finish::Connect { confirm: proof })?;
        Ok(Self { stream: s, channel: keys.channel, next: 1 })
    }

    /// 发一条请求并等应答。
    pub fn call<T: DeserializeOwned>(&mut self, cmd: &str, args: Value) -> Result<T> {
        let id = self.next;
        self.next += 1;
        let plain = serde_json::to_vec(&Request { id, cmd: cmd.into(), args })
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let sealed = self.channel.seal(&plain).map_err(|_| ClientError::Protocol("加密失败".into()))?;
        wire::write_frame(&mut self.stream, &sealed, MESSAGE)?;
        let sealed = wire::read_frame(&mut self.stream, wire::MAX_RESPONSE, Instant::now() + MESSAGE, MESSAGE)?;
        let plain = self
            .channel
            .open(&sealed)
            .map_err(|_| ClientError::NotVerified("设备的应答没有通过验证，已断开".into()))?;
        take(serde_json::from_slice(&plain).ok(), id)
    }

    /// 取一份产物的全部内容，并核对长度和 SHA-256。
    ///
    /// 长度由设备说了算，所以先看上限，再逐段核对没有多给：设备是恶意的也耗不尽开发机的内存。
    pub fn artifact(&mut self, run: &str, info: &ArtifactInfo) -> Result<Vec<u8>> {
        if info.bytes > MAX_ARTIFACT {
            return Err(ClientError::Protocol(format!("产物太大（{} 字节），没有取", info.bytes)));
        }
        let mut out = Vec::new();
        while (out.len() as u64) < info.bytes {
            let args = serde_json::json!({"run": run, "name": info.name, "offset": out.len()});
            let c: ArtifactChunk = self.call("testArtifact", args)?;
            let data = decode(&c.data)?;
            if data.is_empty() || c.offset != out.len() as u64 {
                return Err(ClientError::Protocol("产物没有取全".into()));
            }
            if (out.len() + data.len()) as u64 > info.bytes {
                return Err(ClientError::Protocol("产物比说的多".into()));
            }
            out.extend(data);
        }
        use sha2::Digest;
        if crate::store::hex(&sha2::Sha256::digest(&out)) != info.sha256 {
            return Err(ClientError::Protocol("产物的校验值不对".into()));
        }
        Ok(out)
    }
}
