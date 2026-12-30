//! 配对、连接密钥、报文加密的封装。
//!
//! **这里不实现任何密码算法**，只按协议把现成的库拼起来：
//! - 配对：OPAQUE（RFC 9807，`opaque-ke`，Ristretto255 + SHA-512）。每次交互只能试一个配对码；旁听到全部报文、
//!   甚至事后知道了配对码，也算不出密钥。
//! - 连接：双方各出一个临时 X25519 公钥，共享结果和配对得到的长期密钥一起进 HKDF-SHA256，导出本次连接的
//!   四把密钥（两个方向的加密、两边的身份确认）。长期密钥以后泄露，旧的录音也解不开；没有长期密钥的中间人
//!   算不出确认值。
//! - 报文：ChaCha20-Poly1305，每个方向一把密钥、一个从 0 起的计数器当随机数。改一位、丢一条、重放、乱序，
//!   都会让下一条解不开。
//!
//! 协议的逐步说明和威胁分析见 `docs/02-设计/ARCH-远程调试通道.md`。
use crate::proto::{CODE_DIGITS, VERSION, Version};
use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use hkdf::Hkdf;
use opaque_ke::{
    CipherSuite, ClientLogin, ClientLoginFinishParameters, ClientRegistration, ClientRegistrationFinishParameters,
    CredentialFinalization, CredentialRequest, CredentialResponse, Identifiers, Ristretto255, ServerLogin,
    ServerLoginParameters, ServerRegistration, ServerSetup, TripleDh,
    rand::{CryptoRng, Error as RandError, RngCore},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use x25519_dalek::{EphemeralSecret, PublicKey};
use zeroize::{Zeroize, Zeroizing};

pub const KEY_BYTES: usize = 32;

/// 加密之后每条报文多出来的字节
pub const TAG_BYTES: usize = 16;

/// 出错时只说"不对"，不说哪里不对：细节对攻击者有用，对用户没用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CryptoError;

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("验证没有通过")
    }
}

impl std::error::Error for CryptoError {}

type Result<T> = std::result::Result<T, CryptoError>;

/// 32 字节的密钥。用完清零，打印时不显示内容。
#[derive(Clone)]
pub struct Key(Zeroizing<[u8; KEY_BYTES]>);

impl Key {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut k = Zeroizing::new([0; KEY_BYTES]);
        if bytes.len() != KEY_BYTES {
            return Err(CryptoError);
        }
        k.copy_from_slice(bytes);
        Ok(Self(k))
    }

    pub fn as_bytes(&self) -> &[u8; KEY_BYTES] {
        &self.0
    }

    /// 固定时间比较
    pub fn same(&self, other: &Self) -> bool {
        (*self.0).ct_eq(&*other.0).into()
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

/// 系统的安全随机数。取不到时宁可停下，也不用别的来源凑。
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("系统的安全随机数不可用");
    b
}

/// 把系统的安全随机数接到 `opaque-ke` 要的旧接口上（它用的 rand 0.8）。只转交，不加工。
struct OsRng;

impl RngCore for OsRng {
    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes(random())
    }
    fn next_u64(&mut self) -> u64 {
        u64::from_le_bytes(random())
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        getrandom::fill(dest).expect("系统的安全随机数不可用");
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> std::result::Result<(), RandError> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl CryptoRng for OsRng {}

/// 新的配对码：[`CODE_DIGITS`] 位数字，每个取值的概率相同。
pub fn new_code() -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(CODE_DIGITS));
    while out.len() < CODE_DIGITS {
        // 250 以上丢掉重取，否则 0～5 会比别的数字多一点
        let [b] = random::<1>();
        if b < 250 {
            out.push(char::from(b'0' + b % 10));
        }
    }
    out
}

/// 用户输入的配对码去掉空格和连字符。不是正好 [`CODE_DIGITS`] 位数字时返回 None。
pub fn normalize_code(s: &str) -> Option<Zeroizing<String>> {
    let digits = Zeroizing::new(s.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>());
    (digits.len() == CODE_DIGITS && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

fn expand(prk: &Hkdf<Sha256>, label: &str) -> Key {
    let mut k = Zeroizing::new([0; KEY_BYTES]);
    // 标签里带协议名和主版本：别的用途、别的版本导不出同样的密钥
    prk.expand_multi_info(&[b"shimmer-remote/", &VERSION.major.to_be_bytes(), b"/", label.as_bytes()], &mut *k)
        .expect("32 字节在 HKDF 的输出上限之内");
    Key(k)
}

// ---------------------------------------------------------------- 配对

struct Suite;

impl CipherSuite for Suite {
    type OprfCs = Ristretto255;
    type KeyExchange = TripleDh<Ristretto255, sha2_for_opaque::Sha512>;
    /// 不加慢哈希：慢哈希防的是"服务器上存的口令文件被偷走后离线穷举"。这里的口令文件只在内存里存 10 分钟，
    /// 能读到这块内存的人也能直接读到屏幕上的配对码。
    type Ksf = opaque_ke::ksf::Identity;
}

const CREDENTIAL_ID: &[u8] = b"pairing-code";
const IDS: Identifiers<'static> =
    Identifiers { client: Some(b"shimmer-remote client"), server: Some(b"shimmer-remote device") };

/// 绑进密钥的上下文：协议名和双方谈的版本。中间人改了明文里的版本号，两边算出的密钥就不同。
fn pair_context(version: Version) -> Vec<u8> {
    let mut c = b"shimmer-remote pairing ".to_vec();
    c.extend(version.major.to_be_bytes());
    c.extend(version.minor.to_be_bytes());
    c
}

/// 配对得到的东西：长期密钥，和配对这次连接接着用的加密通道。
pub struct PairingResult {
    pub key: Key,
    pub channel: Channel,
}

fn pairing_result(session_key: &[u8], side: Side) -> PairingResult {
    let prk = Hkdf::<Sha256>::new(Some(b"shimmer-remote pairing keys"), session_key);
    PairingResult { key: expand(&prk, "long-term key"), channel: Channel::derive(&prk, side) }
}

/// 设备一侧、一个配对码对应的状态。只在内存里。
pub struct PairingCode {
    setup: ServerSetup<Suite>,
    file: ServerRegistration<Suite>,
}

/// 设备等着客户端的第三条消息
pub struct PairingPending(Box<ServerLogin<Suite>>, Version);

impl PairingCode {
    /// OPAQUE 的"注册"本来在两台机器之间做，这里设备自己拿着配对码，两边的步骤都在本地走完。
    pub fn new(code: &str) -> Self {
        let mut rng = OsRng;
        let setup = ServerSetup::<Suite>::new(&mut rng);
        let start = ClientRegistration::<Suite>::start(&mut rng, code.as_bytes()).expect("配对码长度固定");
        let response =
            ServerRegistration::<Suite>::start(&setup, start.message, CREDENTIAL_ID).expect("自己产生的消息");
        let finish = start
            .state
            .finish(&mut rng, code.as_bytes(), response.message, ClientRegistrationFinishParameters::new(IDS, None))
            .expect("自己产生的消息");
        Self { setup, file: ServerRegistration::finish(finish.message) }
    }

    /// 收到第一条，给出第二条。**给出第二条就等于让对方试了一次码**：拿着错码的人从第二条就能看出码不对，
    /// 不必再发第三条，所以次数要在调用这里之前扣。
    pub fn respond(&self, message: &[u8], version: Version) -> Result<(Vec<u8>, PairingPending)> {
        let request = CredentialRequest::<Suite>::deserialize(message).map_err(|_| CryptoError)?;
        let context = pair_context(version);
        let start = ServerLogin::<Suite>::start(
            &mut OsRng,
            &self.setup,
            Some(self.file.clone()),
            request,
            CREDENTIAL_ID,
            ServerLoginParameters { context: Some(&context), identifiers: IDS },
        )
        .map_err(|_| CryptoError)?;
        Ok((start.message.serialize().to_vec(), PairingPending(Box::new(start.state), version)))
    }
}

impl PairingPending {
    /// 收到第三条：对方确实知道配对码时得到密钥。
    pub fn finish(self, message: &[u8]) -> Result<PairingResult> {
        let m = CredentialFinalization::<Suite>::deserialize(message).map_err(|_| CryptoError)?;
        let context = pair_context(self.1);
        let r = self
            .0
            .finish(m, ServerLoginParameters { context: Some(&context), identifiers: IDS })
            .map_err(|_| CryptoError)?;
        Ok(pairing_result(&r.session_key, Side::Device))
    }
}

/// 客户端一侧
pub struct PairingClient {
    state: ClientLogin<Suite>,
    code: Zeroizing<String>,
}

impl PairingClient {
    pub fn start(code: &str) -> Result<(Vec<u8>, Self)> {
        let start = ClientLogin::<Suite>::start(&mut OsRng, code.as_bytes()).map_err(|_| CryptoError)?;
        let me = Self { state: start.state, code: Zeroizing::new(code.to_owned()) };
        Ok((start.message.serialize().to_vec(), me))
    }

    /// 收到第二条：配对码不对，或对方不是显示这个配对码的设备时，返回错误，不发第三条。
    pub fn finish(self, message: &[u8], version: Version) -> Result<(Vec<u8>, PairingResult)> {
        let m = CredentialResponse::<Suite>::deserialize(message).map_err(|_| CryptoError)?;
        let context = pair_context(version);
        let r = self
            .state
            .finish(&mut OsRng, self.code.as_bytes(), m, ClientLoginFinishParameters::new(Some(&context), IDS, None))
            .map_err(|_| CryptoError)?;
        Ok((r.message.serialize().to_vec(), pairing_result(&r.session_key, Side::Client)))
    }
}

// ---------------------------------------------------------------- 连接

/// 一边出的临时公钥和随机数
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Share {
    pub ephemeral: [u8; 32],
    pub nonce: [u8; 32],
}

/// 自己这边的临时私钥。只用一次，用完清零。
pub struct Ephemeral {
    secret: EphemeralSecret,
    pub share: Share,
}

impl Ephemeral {
    pub fn new() -> Self {
        let secret = EphemeralSecret::random();
        let share = Share { ephemeral: PublicKey::from(&secret).to_bytes(), nonce: random() };
        Self { secret, share }
    }
}

impl Default for Ephemeral {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Device,
    Client,
}

/// 一次连接的密钥：双方的确认值和加密通道。
pub struct ConnectKeys {
    pub device_confirm: Key,
    pub client_confirm: Key,
    pub channel: Channel,
}

/// 由两边的临时公钥和长期密钥算出本次连接的密钥。`hello` 是客户端第一条报文的原始字节：它和设备的版本、
/// 临时公钥、随机数一起进 HKDF 的盐，任何一处被改，两边的确认值就对不上。
pub fn connect_keys(
    mine: Ephemeral,
    theirs: Share,
    side: Side,
    long_term: &Key,
    hello: &[u8],
    device_version: Version,
) -> Result<ConnectKeys> {
    let device = match side {
        Side::Device => mine.share,
        Side::Client => theirs,
    };
    let shared = mine.secret.diffie_hellman(&PublicKey::from(theirs.ephemeral));
    // 对方给的公钥让结果恒定（小阶点）时拒绝
    if !shared.was_contributory() {
        return Err(CryptoError);
    }
    let mut h = Sha256::new();
    h.update(b"shimmer-remote connect transcript");
    h.update((hello.len() as u64).to_be_bytes());
    h.update(hello);
    h.update(device_version.major.to_be_bytes());
    h.update(device_version.minor.to_be_bytes());
    h.update(device.ephemeral);
    h.update(device.nonce);
    let transcript = h.finalize();

    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(long_term.as_bytes());
    ikm[32..].copy_from_slice(shared.as_bytes());
    let prk = Hkdf::<Sha256>::new(Some(&transcript), &*ikm);
    Ok(ConnectKeys {
        device_confirm: expand(&prk, "device confirm"),
        client_confirm: expand(&prk, "client confirm"),
        channel: Channel::derive(&prk, side),
    })
}

// ---------------------------------------------------------------- 加密通道

/// 一个方向：密钥和下一条的序号
struct Direction {
    cipher: ChaCha20Poly1305,
    next: u64,
}

impl Direction {
    fn new(key: &Key) -> Self {
        Self { cipher: ChaCha20Poly1305::new(key.as_bytes().into()), next: 0 }
    }

    /// 取这一条的随机数，序号加一。同一把密钥下绝不重复：序号只增不减，用完就停。
    fn nonce(&mut self) -> Result<Nonce> {
        let n = self.next;
        self.next = n.checked_add(1).ok_or(CryptoError)?;
        let mut b = [0u8; 12];
        b[4..].copy_from_slice(&n.to_be_bytes());
        Ok(b.into())
    }
}

/// 建好密钥之后的加密通道。一条解不开就作废，不再接受后面的。
pub struct Channel {
    send: Direction,
    receive: Direction,
    broken: bool,
}

const AAD: &[u8] = b"shimmer-remote message";

impl Channel {
    fn derive(prk: &Hkdf<Sha256>, side: Side) -> Self {
        let to_device = Direction::new(&expand(prk, "client to device"));
        let to_client = Direction::new(&expand(prk, "device to client"));
        let (send, receive) = match side {
            Side::Device => (to_client, to_device),
            Side::Client => (to_device, to_client),
        };
        Self { send, receive, broken: false }
    }

    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.send.nonce()?;
        self.send.cipher.encrypt(&nonce, Payload { msg: plain, aad: AAD }).map_err(|_| CryptoError)
    }

    pub fn open(&mut self, sealed: &[u8]) -> Result<Vec<u8>> {
        if self.broken {
            return Err(CryptoError);
        }
        let opened = self
            .receive
            .nonce()
            .and_then(|n| self.receive.cipher.decrypt(&n, Payload { msg: sealed, aad: AAD }).map_err(|_| CryptoError));
        self.broken = opened.is_err();
        opened
    }
}

/// 收到的确认值对不对，固定时间比较。
pub fn confirm_matches(expected: &Key, got: &[u8]) -> bool {
    got.len() == KEY_BYTES && expected.0[..].ct_eq(got).into()
}

/// 解析出来的请求用完后清掉明文（里面可能有客户端报上来的名字之类，不留在内存里）
pub fn wipe(mut v: Vec<u8>) {
    v.zeroize();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(real: &str, guess: &str) -> Result<(PairingResult, PairingResult)> {
        let code = PairingCode::new(real);
        let (m1, client) = PairingClient::start(guess)?;
        let (m2, pending) = code.respond(&m1, VERSION)?;
        let (m3, c) = client.finish(&m2, VERSION)?;
        Ok((pending.finish(&m3)?, c))
    }

    #[test]
    fn 码对时两边得到同样的长期密钥_每次配对都不同() {
        let (d1, c1) = pair("12345678", "12345678").unwrap();
        let (d2, c2) = pair("12345678", "12345678").unwrap();
        assert!(d1.key.same(&c1.key) && d2.key.same(&c2.key));
        assert!(!d1.key.same(&d2.key), "同一个配对码两次配对，密钥也不同");
    }

    #[test]
    fn 码错时客户端在第二条就停下_拿不到密钥() {
        assert!(pair("12345678", "12345679").is_err());
    }

    #[test]
    fn 码错的一方硬凑第三条_设备也不认() {
        let code = PairingCode::new("12345678");
        let (m1, _) = PairingClient::start("00000000").unwrap();
        let (_, pending) = code.respond(&m1, VERSION).unwrap();
        // 第三条是 64 字节的认证码；对的码才算得出
        assert!(pending.finish(&[0x5a; 64]).is_err());
        let (_, pending) = code.respond(&m1, VERSION).unwrap();
        assert!(pending.finish(b"").is_err());
    }

    /// V2：旁听者拿到全部三条报文，事后又知道了配对码，仍然接不上：报文里没有能离线核对配对码的东西。
    #[test]
    fn 旁听到全部报文又知道配对码_也算不出密钥() {
        let code = PairingCode::new("12345678");
        let (m1, client) = PairingClient::start("12345678").unwrap();
        let (m2, pending) = code.respond(&m1, VERSION).unwrap();
        let (m3, c) = client.finish(&m2, VERSION).unwrap();
        let d = pending.finish(&m3).unwrap();
        assert!(d.key.same(&c.key));

        // 旁听者用正确的码自己起一个客户端，把录到的第二条喂进去：它的盲化因子和临时私钥与原来那次不同，解不开。
        // 也就是说，对一段录音，"码是对的"和"码是错的"看上去一样，没法逐个试
        for guess in ["12345678", "00000000"] {
            let (_, eavesdropper) = PairingClient::start(guess).unwrap();
            assert!(eavesdropper.finish(&m2, VERSION).is_err(), "{guess}");
        }
        // 三条报文里也搜不到配对码
        for m in [&m1, &m2, &m3] {
            assert!(!m.windows(8).any(|w| w == b"12345678"));
        }
    }

    /// 假设备不知道配对码：客户端在第二条就能发现，不会把任何能验证的东西交出去
    #[test]
    fn 冒充的设备过不了客户端这一关() {
        let fake = PairingCode::new("00000000");
        let (m1, client) = PairingClient::start("12345678").unwrap();
        let (m2, _) = fake.respond(&m1, VERSION).unwrap();
        assert!(client.finish(&m2, VERSION).is_err());
    }

    #[test]
    fn 配对报文改任何一处都失败() {
        let code = PairingCode::new("12345678");
        for (which, step) in [(1, 7), (2, 37), (3, 5)] {
            let (len, _) = {
                let (m1, c) = PairingClient::start("12345678").unwrap();
                let (m2, _) = code.respond(&m1, VERSION).unwrap();
                let (m3, _) = c.finish(&m2, VERSION).unwrap();
                ([m1.len(), m2.len(), m3.len()][which - 1], ())
            };
            for at in (0..len).step_by(step) {
                let run = || -> Result<()> {
                    let (mut m1, c) = PairingClient::start("12345678")?;
                    if which == 1 {
                        m1[at] ^= 1;
                    }
                    let (mut m2, pending) = code.respond(&m1, VERSION)?;
                    if which == 2 {
                        m2[at] ^= 1;
                    }
                    let (mut m3, _) = c.finish(&m2, VERSION)?;
                    if which == 3 {
                        m3[at] ^= 1;
                    }
                    pending.finish(&m3).map(|_| ())
                };
                assert!(run().is_err(), "第 {which} 条第 {at} 字节改了一位，居然配对成功");
            }
        }
    }

    #[test]
    fn 两边认的版本不同就配对不成() {
        let code = PairingCode::new("12345678");
        let (m1, client) = PairingClient::start("12345678").unwrap();
        let (m2, _) = code.respond(&m1, Version { major: 1, minor: 9 }).unwrap();
        assert!(client.finish(&m2, VERSION).is_err());
    }

    fn connect(device_key: &Key, client_key: &Key) -> (ConnectKeys, ConnectKeys) {
        let (c, d) = (Ephemeral::new(), Ephemeral::new());
        let (cs, ds) = (c.share, d.share);
        let device = connect_keys(d, cs, Side::Device, device_key, b"hello", VERSION).unwrap();
        let client = connect_keys(c, ds, Side::Client, client_key, b"hello", VERSION).unwrap();
        (device, client)
    }

    #[test]
    fn 同一把长期密钥_每次连接的密钥都不同() {
        let k = Key(Zeroizing::new(random()));
        let (d1, c1) = connect(&k, &k);
        let (d2, _) = connect(&k, &k);
        assert!(d1.device_confirm.same(&c1.device_confirm) && d1.client_confirm.same(&c1.client_confirm));
        assert!(!d1.device_confirm.same(&d1.client_confirm), "两边的确认值不同，不能把对方的原样发回去");
        assert!(!d1.device_confirm.same(&d2.device_confirm));
        let (mut c1, mut d2) = (c1.channel, d2.channel);
        let sealed = c1.seal(b"x").unwrap();
        assert!(d2.open(&sealed).is_err(), "一次连接的报文在另一次连接里解不开");
    }

    #[test]
    fn 长期密钥不同就对不上() {
        let (a, b) = (Key(Zeroizing::new(random())), Key(Zeroizing::new(random())));
        let (d, c) = connect(&a, &b);
        assert!(!d.device_confirm.same(&c.device_confirm) && !d.client_confirm.same(&c.client_confirm));
    }

    #[test]
    fn 握手内容被改_密钥就不同() {
        let k = Key(Zeroizing::new(random()));
        let make = |hello: &[u8], version, tweak: bool| {
            let (c, d) = (Ephemeral::new(), Ephemeral::new());
            let (cs, mut ds) = (c.share, d.share);
            let device = connect_keys(d, cs, Side::Device, &k, b"hello", VERSION).unwrap();
            if tweak {
                ds.nonce[3] ^= 1;
            }
            let client = connect_keys(c, ds, Side::Client, &k, hello, version).unwrap();
            device.device_confirm.same(&client.device_confirm)
        };
        assert!(make(b"hello", VERSION, false));
        assert!(!make(b"hellp", VERSION, false));
        assert!(!make(b"hello", Version { major: 1, minor: 1 }, false));
        assert!(!make(b"hello", VERSION, true));
    }

    #[test]
    fn 小阶公钥被拒绝() {
        let k = Key(Zeroizing::new(random()));
        for bad in [[0u8; 32], {
            let mut one = [0u8; 32];
            one[0] = 1;
            one
        }] {
            let r = connect_keys(
                Ephemeral::new(),
                Share { ephemeral: bad, nonce: [0; 32] },
                Side::Device,
                &k,
                b"hello",
                VERSION,
            );
            assert!(r.is_err());
        }
    }

    fn channels() -> (Channel, Channel) {
        let k = Key(Zeroizing::new(random()));
        let (d, c) = connect(&k, &k);
        (d.channel, c.channel)
    }

    #[test]
    fn 正常收发_两个方向互不影响() {
        let (mut d, mut c) = channels();
        for i in 0..5u8 {
            let s = c.seal(&[i; 100]).unwrap();
            assert!(!s.windows(8).any(|w| w == [i; 8]), "密文里看不到明文");
            assert_eq!(d.open(&s).unwrap(), [i; 100]);
            let s = d.seal(&[i, 1]).unwrap();
            assert_eq!(c.open(&s).unwrap(), [i, 1]);
        }
    }

    #[test]
    fn 改一位_重放_乱序_掉包_反射都解不开_之后整条通道作废() {
        type Attack = fn(&mut Channel, &mut Channel) -> Vec<u8>;
        let attacks: [(&str, Attack); 6] = [
            ("改密文", |c, _| {
                let mut s = c.seal(b"message").unwrap();
                s[2] ^= 1;
                s
            }),
            ("改认证码", |c, _| {
                let mut s = c.seal(b"message").unwrap();
                *s.last_mut().unwrap() ^= 0x80;
                s
            }),
            ("截短", |c, _| {
                let mut s = c.seal(b"message").unwrap();
                s.pop();
                s
            }),
            ("重放", |c, d| {
                let s = c.seal(b"first").unwrap();
                d.open(&s).unwrap();
                s
            }),
            ("乱序或掉了一条", |c, _| {
                let _lost = c.seal(b"first").unwrap();
                c.seal(b"second").unwrap()
            }),
            ("把设备自己发的原样发回去", |_, d| d.seal(b"message").unwrap()),
        ];
        for (name, attack) in attacks {
            let (mut d, mut c) = channels();
            let bad = attack(&mut c, &mut d);
            assert!(d.open(&bad).is_err(), "{name}");
            let good = c.seal(b"after").unwrap();
            assert!(d.open(&good).is_err(), "{name}：出过错的通道不再接受任何报文");
        }
        let (mut d, _) = channels();
        assert!(d.open(b"").is_err() && d.open(&[0; TAG_BYTES]).is_err());
    }

    #[test]
    fn 配对码的格式() {
        let codes: std::collections::HashSet<String> = (0..200).map(|_| new_code().to_string()).collect();
        assert!(codes.len() > 195, "每次都是新的");
        assert!(codes.iter().all(|c| c.len() == CODE_DIGITS && c.bytes().all(|b| b.is_ascii_digit())));
        assert_eq!(&*normalize_code(" 1234 5678 ").unwrap(), "12345678");
        assert_eq!(&*normalize_code("1234-5678").unwrap(), "12345678");
        for bad in ["", "1234567", "123456789", "1234567a", "１２３４５６７８"] {
            assert!(normalize_code(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn 打印密钥不显示内容() {
        assert_eq!(format!("{:?}", Key(Zeroizing::new([7; 32]))), "Key(…)");
    }
}
