//! 审计日志：设备上的 `remote/audit.jsonl`，一行一条，只追加。
//!
//! 每条远程请求记两行：执行之前记"开始"，执行完记结果；"开始"写不进去就不执行。两行用同一个编号，
//! 只有开始没有结果说明程序中途没了。没通过验证的连接也记，但有频率上限，免得有人用垃圾连接把真正的记录冲掉。
//!
//! 文件写满就换，只留上一个。更早的里面，关键记录（见 [`group`]）挑出来放进 `audit.keep.jsonl`，
//! 所以灌再多只读请求也冲不掉"谁配对过、谁连过、跑过什么测试"。
//!
//! 不记：配对码、密钥、照片名、路径、对方的地址、请求的参数原文（只记命令名和测试的种类）。
use crate::proto::{ErrorCode, RemoteError};
use serde::{Deserialize, Serialize};
use shimmer_io::{ErrorKind, Fs, Opts, WritablePath, WritableRoot, time::now_rfc3339};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    sync::Mutex,
    time::{Duration, Instant},
};

const FORMAT: &str = "shimmer-remote-audit";
const FORMAT_VERSION: u32 = 1;
/// 写到这么大就换一个文件，只留上一个。大约 5000 条请求
const MAX_BYTES: u64 = 2 << 20;
/// 没通过验证的连接，每一类每分钟最多记这么多行
const NOISE_PER_MINUTE: u32 = 30;
/// 换文件时，每一类关键记录最多留最近的这么多行
const KEEP_PER_GROUP: usize = 200;
/// 关键记录总共最多留这么多行（一行不到 500 字节，读的时候不会超过上限）
const KEEP_TOTAL: usize = 4000;

/// 记的是什么事
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Event {
    ServiceStarted,
    ServiceStopped,
    /// 新生成了配对码（不记码本身）
    CodeIssued,
    /// 配对码作废：过期或猜错太多
    CodeVoided,
    Paired,
    /// 有人试配对码没有成功
    PairFailed,
    Revoked,
    Connected,
    /// 没通过验证的连接
    ConnectRejected,
    /// 连着的时候收到解不开的报文（被改、重放、乱序），已断开
    Tampered,
    Disconnected,
    Request,
    /// 太频繁，合并成一条的：没通过验证的连接、超过频率上限的请求。条数在 `count`，`code` 是其中最后一条的
    Suppressed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// 开始执行
    Started,
    Ok,
    /// 被拒绝，没有执行
    Denied,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    pub seq: u64,
    pub time: String,
    pub event: Event,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Client>,
    /// 命令名；没登记的命令不照抄对方发来的内容，记成 `?`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ErrorCode>,
    /// 合并了几条，只有 `suppressed` 有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Client {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
}

/// 要记的内容，编号和时间由 [`Audit`] 填。
#[derive(Clone, Debug)]
pub struct Note {
    pub event: Event,
    pub outcome: Outcome,
    pub client: Option<Client>,
    pub cmd: Option<String>,
    pub code: Option<ErrorCode>,
    pub count: Option<u32>,
}

impl Note {
    pub fn new(event: Event, outcome: Outcome) -> Self {
        Self { event, outcome, client: None, cmd: None, code: None, count: None }
    }
    pub fn client(mut self, c: Option<Client>) -> Self {
        self.client = c;
        self
    }
    pub fn cmd(mut self, c: impl Into<String>) -> Self {
        self.cmd = Some(c.into());
        self
    }
    pub fn code(mut self, c: ErrorCode) -> Self {
        self.code = Some(c);
        self
    }
}

struct State {
    next: u64,
    bytes: u64,
    noise: [Window; 4],
}

/// 一分钟一算的额度，超过的只数数。
pub(crate) struct Window {
    since: Instant,
    used: u32,
    dropped: u32,
    last: Option<Note>,
}

impl Default for Window {
    fn default() -> Self {
        Self { since: Instant::now(), used: 0, dropped: 0, last: None }
    }
}

impl Window {
    /// 用掉一次。额度内原样还回来，超过了就并进合并的那一条。
    pub(crate) fn admit(&mut self, max: u32, note: Note) -> Option<Note> {
        if self.used < max {
            self.used += 1;
            return Some(note);
        }
        self.dropped = self.dropped.saturating_add(1);
        self.last = Some(note);
        None
    }

    pub(crate) fn over(&self) -> bool {
        self.since.elapsed() >= Duration::from_secs(60)
    }

    /// 满一分钟（`now` 为真时不等）就重新算。有合并掉的就返回要记的那一条。
    pub(crate) fn roll(&mut self, now: bool) -> Option<Note> {
        if !now && !self.over() {
            return None;
        }
        let was = std::mem::take(self);
        let last = was.last?;
        Some(Note { event: Event::Suppressed, outcome: Outcome::Denied, count: Some(was.dropped), ..last })
    }
}

/// 没通过验证的连接分几类，各算各的额度：随手就能灌的不能挤掉有用的。
fn noise_kind(n: &Note) -> usize {
    match (n.event, &n.client, n.code) {
        // 编号对、密钥不对
        (_, Some(_), _) => 3,
        // 真的猜了一次码
        (Event::PairFailed, _, Some(ErrorCode::WrongCode)) => 2,
        (Event::PairFailed, ..) => 1,
        _ => 0,
    }
}

/// 关键记录归到哪一类；只读的请求、断开、被拒绝的垃圾连接不算，返回空。
/// 按"什么事、哪个客户端"分，所以一个客户端反复做同一件事，冲不掉别的事和别的客户端的记录。
fn group(e: &Entry) -> Option<String> {
    let what = match e.event {
        Event::Request => e.cmd.as_deref()?.split(' ').next().filter(|c| ["testStart", "testCancel"].contains(c))?,
        Event::PairFailed if e.code == Some(ErrorCode::WrongCode) => "",
        Event::PairFailed | Event::ConnectRejected | Event::Disconnected | Event::Suppressed => return None,
        _ => "",
    };
    let client = e.client.as_ref().map_or("", |c| &c.id);
    Some(format!("{:?} {what} {} {client}", e.event, e.outcome == Outcome::Denied))
}

/// 从旧到新的一串里挑出要一直留着的。
fn select(all: Vec<Entry>) -> Vec<Entry> {
    let mut have: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Entry> = all
        .into_iter()
        .rev()
        .filter(|e| {
            group(e).is_some_and(|g| {
                let n = have.entry(g).or_default();
                *n += 1;
                *n <= KEEP_PER_GROUP
            })
        })
        .take(KEEP_TOTAL)
        .collect();
    out.reverse();
    out
}

fn line(v: &impl Serialize) -> Result<String, RemoteError> {
    serde_json::to_string(v).map_err(unavailable)
}

fn header() -> Result<String, RemoteError> {
    line(&Header { format: FORMAT.into(), version: FORMAT_VERSION })
}

pub struct Audit {
    fs: Fs,
    path: WritablePath,
    old: WritablePath,
    keep: WritablePath,
    state: Mutex<State>,
}

fn unavailable(m: impl std::fmt::Display) -> RemoteError {
    RemoteError::new(ErrorCode::AuditUnavailable, format!("审计日志不可用：{m}"))
}

impl Audit {
    /// 打开或新建。格式版本不认识、内容读不懂时报错，不往里写。
    pub fn open(fs: Fs, root: &WritableRoot) -> Result<Self, RemoteError> {
        let join = |n| root.join(n).map_err(|_| unavailable("数据目录不可用"));
        let (path, old, keep) = (join("audit.jsonl")?, join("audit.1.jsonl")?, join("audit.keep.jsonl")?);
        fs.create_dir_all(&root.as_writable(), Opts::default()).wait().map_err(|e| unavailable(e.kind().label()))?;
        let me =
            Self { fs, path, old, keep, state: Mutex::new(State { next: 1, bytes: 0, noise: Default::default() }) };
        let mut last = 0;
        for p in [&me.keep, &me.old, &me.path] {
            let (entries, bytes) = me.read_file(p)?.unwrap_or_default();
            last = entries.iter().map(|e| e.seq).fold(last, u64::max);
            me.lock().bytes = bytes;
        }
        me.lock().next = last + 1;
        Ok(me)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read_file(&self, p: &WritablePath) -> Result<Option<(Vec<Entry>, u64)>, RemoteError> {
        let bytes = match self.fs.read_all(p, MAX_BYTES * 2, Opts::default()).wait() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(unavailable(e.kind().label())),
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = text.lines();
        let Some(head) = lines.next() else { return Ok(Some((vec![], 0))) };
        let head: Header = serde_json::from_str(head).map_err(|_| unavailable("文件读不懂，没有改动它"))?;
        if head.format != FORMAT || head.version != FORMAT_VERSION {
            return Err(unavailable("文件是别的版本写的，没有改动它"));
        }
        // 程序被强制结束时最后一行可能只写了一半，跳过读不懂的行，别的照样能看
        Ok(Some((lines.filter_map(|l| serde_json::from_str(l).ok()).collect(), bytes.len() as u64)))
    }

    /// 几个文件接起来，从旧到新。
    fn read_files(&self, files: &[&WritablePath]) -> Result<Vec<Entry>, RemoteError> {
        let mut all: Vec<Entry> = Vec::new();
        // 换文件换到一半程序没了的话，同一行会在两个文件里
        let mut seen = HashSet::new();
        for p in files {
            let entries = self.read_file(p)?.unwrap_or_default().0;
            all.extend(entries.into_iter().filter(|e| seen.insert((e.seq, e.outcome == Outcome::Started))));
        }
        Ok(all)
    }

    /// 写满了：上一个文件里的关键记录先挑出来存好，再让现在这个顶替它。
    fn rotate(&self, s: &mut State) -> Result<(), RemoteError> {
        let keep = select(self.read_files(&[&self.keep, &self.old])?);
        if !keep.is_empty() {
            let mut out = header()?;
            for e in &keep {
                out.push('\n');
                out += &line(e)?;
            }
            let w = self.fs.write_atomic(&self.keep, out.into_bytes(), Opts::default());
            w.wait().map_err(|e| unavailable(e.kind().label()))?;
        }
        self.fs.rename(&self.path, &self.old, Opts::default()).wait().map_err(|e| unavailable(e.kind().label()))?;
        s.bytes = 0;
        Ok(())
    }

    fn append(&self, s: &mut State, note: Note, seq: Option<u64>) -> Result<u64, RemoteError> {
        if s.bytes > MAX_BYTES {
            self.rotate(s)?;
        }
        let seq = seq.unwrap_or_else(|| {
            s.next += 1;
            s.next - 1
        });
        let e = Entry {
            seq,
            time: now_rfc3339(),
            event: note.event,
            outcome: note.outcome,
            client: note.client,
            cmd: note.cmd,
            code: note.code,
            count: note.count,
        };
        // 换行放在前面：上次如果只写了半行，也不会和这一行粘在一起
        let mut out = String::new();
        if s.bytes == 0 {
            out += &header()?;
        }
        out += "\n";
        out += &line(&e)?;
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.path.as_path())?;
            f.write_all(out.as_bytes())
        };
        write().map_err(|e| unavailable(e.kind()))?;
        s.bytes += out.len() as u64;
        Ok(seq)
    }

    /// 记一条，返回编号。
    pub fn record(&self, note: Note) -> Result<u64, RemoteError> {
        self.append(&mut self.lock(), note, None)
    }

    /// 用同一个编号记结果。
    pub fn finish(&self, seq: u64, note: Note) -> Result<(), RemoteError> {
        self.append(&mut self.lock(), note, Some(seq)).map(|_| ())
    }

    /// 记一条"没通过验证的连接"之类的，有频率上限。写不进去时不影响别的（反正这个连接已经被拒绝了）。
    pub fn record_noise(&self, note: Note) {
        let mut s = self.lock();
        let kind = noise_kind(&note);
        let merged = s.noise[kind].roll(false);
        let note = s.noise[kind].admit(NOISE_PER_MINUTE, note);
        for n in [merged, note].into_iter().flatten() {
            if self.append(&mut s, n, None).is_err() {
                log::warn!("远程调试：审计日志写不进去");
            }
        }
    }

    /// 把满一分钟的合并记录写出来；`now` 为真时不等满（要关服务了）。
    pub fn flush(&self, now: bool) {
        let mut s = self.lock();
        let merged: Vec<Note> = s.noise.iter_mut().filter_map(|w| w.roll(now)).collect();
        for n in merged {
            let _ = self.append(&mut s, n, None);
        }
    }

    /// 最近的若干条，新的在前；请求的开始和结果并成一条。
    /// 不是关键记录的最多占一半，所以刚灌过一大堆只读请求时，关键记录还看得到。
    pub fn recent(&self, max: usize) -> Result<Vec<Entry>, RemoteError> {
        let _s = self.lock();
        let all = self.read_files(&[&self.keep, &self.old, &self.path])?;
        let mut out: Vec<Entry> = Vec::new();
        let mut seen = HashSet::new();
        let mut routine = 0;
        for e in all.into_iter().rev() {
            if e.outcome == Outcome::Started && seen.contains(&e.seq) {
                // 结果已经列过了，把时间换成开始的时间
                if let Some(done) = out.iter_mut().find(|d| d.seq == e.seq) {
                    done.time = e.time;
                }
                continue;
            }
            if group(&e).is_none() {
                routine += 1;
                if routine > max.div_ceil(2) {
                    continue;
                }
            }
            if out.len() < max {
                seen.insert(e.seq);
                out.push(e);
            }
        }
        out.sort_by_key(|e| std::cmp::Reverse(e.seq));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::FsConfig;

    fn dir() -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("shimmer-audit-{}", shimmer_io::random_id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn open(p: &std::path::Path) -> Result<Audit, RemoteError> {
        Audit::open(Fs::new(FsConfig::default()), &WritableRoot::cache(p))
    }
    fn req(o: Outcome) -> Note {
        Note::new(Event::Request, o).cmd("status")
    }

    #[test]
    fn 开始和结果并成一条_重新打开编号接着往下() {
        let d = dir();
        let a = open(&d).unwrap();
        let one = a.record(req(Outcome::Started)).unwrap();
        let two = a.record(req(Outcome::Started)).unwrap();
        a.finish(one, req(Outcome::Ok)).unwrap();
        let seen: Vec<_> = a.recent(10).unwrap().iter().map(|e| (e.seq, e.outcome)).collect();
        assert_eq!(seen, [(two, Outcome::Started), (one, Outcome::Ok)]);
        assert!(open(&d).unwrap().record(req(Outcome::Ok)).unwrap() > two);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 半行不影响后面的() {
        let d = dir();
        let a = open(&d).unwrap();
        a.record(req(Outcome::Ok)).unwrap();
        let p = d.join("audit.jsonl");
        let mut t = std::fs::read_to_string(&p).unwrap();
        t += "\n{\"seq\":2,\"ti";
        std::fs::write(&p, t).unwrap();
        let a = open(&d).unwrap();
        a.record(req(Outcome::Failed)).unwrap();
        assert_eq!(a.recent(10).unwrap().len(), 2);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 不认识的版本不写入() {
        let d = dir();
        let p = d.join("audit.jsonl");
        let body = r#"{"format":"shimmer-remote-audit","version":9}"#;
        std::fs::write(&p, body).unwrap();
        assert_eq!(open(&d).err().unwrap().code, ErrorCode::AuditUnavailable);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), body);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 垃圾连接冲不掉真正的记录() {
        let d = dir();
        let a = open(&d).unwrap();
        a.record(req(Outcome::Ok)).unwrap();
        for _ in 0..500 {
            a.record_noise(Note::new(Event::ConnectRejected, Outcome::Denied));
        }
        assert_eq!(a.recent(1000).unwrap().len(), 1 + NOISE_PER_MINUTE as usize);
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 有人猜码、有人拿着错的密钥来连，这两种不能被随手就能灌的垃圾连接挤掉
    #[test]
    fn 猜码和密钥不对的记录不被垃圾连接挤掉() {
        let d = dir();
        let a = open(&d).unwrap();
        for _ in 0..500 {
            a.record_noise(Note::new(Event::ConnectRejected, Outcome::Denied));
            a.record_noise(Note::new(Event::PairFailed, Outcome::Denied).code(ErrorCode::PairingClosed));
        }
        let me = Some(Client { id: "0123456789abcdef0123456789abcdef".into(), name: "开发机".into() });
        a.record_noise(Note::new(Event::PairFailed, Outcome::Denied).code(ErrorCode::WrongCode));
        a.record_noise(Note::new(Event::ConnectRejected, Outcome::Denied).code(ErrorCode::AuthFailed).client(me));
        let seen = a.recent(1000).unwrap();
        assert!(seen.iter().any(|e| e.code == Some(ErrorCode::WrongCode)));
        assert!(seen.iter().any(|e| e.code == Some(ErrorCode::AuthFailed)));
        // 合并的那一条写明合并了几条、最后一条是什么
        a.flush(false);
        assert!(!a.recent(1000).unwrap().iter().any(|e| e.event == Event::Suppressed), "还没满一分钟");
        a.flush(true);
        let merged: Vec<_> = a.recent(1000).unwrap().into_iter().filter(|e| e.event == Event::Suppressed).collect();
        let got: Vec<_> = merged.iter().map(|e| (e.count, e.code)).collect();
        assert_eq!(got, [(Some(470), Some(ErrorCode::PairingClosed)), (Some(470), None)]);
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 已配对的客户端先做事，再灌一万多条只读请求：做过的事还查得到
    #[test]
    fn 高频请求冲不掉关键记录() {
        let d = dir();
        let a = open(&d).unwrap();
        let me = Some(Client { id: "0123456789abcdef0123456789abcdef".into(), name: "开发机".into() });
        let key =
            [Event::CodeIssued, Event::Paired, Event::Connected, Event::CodeVoided, Event::Tampered, Event::Revoked];
        for e in key {
            a.record(Note::new(e, Outcome::Ok).client(me.clone())).unwrap();
        }
        let start = |o| Note::new(Event::Request, o).client(me.clone()).cmd("testStart golden");
        let seq = a.record(start(Outcome::Started)).unwrap();
        a.finish(seq, start(Outcome::Ok)).unwrap();
        for _ in 0..13_000 {
            let n = a.record(req(Outcome::Started).client(me.clone())).unwrap();
            a.finish(n, req(Outcome::Ok).client(me.clone())).unwrap();
        }
        let seen = a.recent(100_000).unwrap();
        for e in key {
            assert!(seen.iter().any(|x| x.event == e), "{e:?} 被冲掉了");
        }
        let test = seen.iter().find(|x| x.cmd.as_deref() == Some("testStart golden")).expect("开始测试的记录被冲掉了");
        assert_eq!((test.seq, test.outcome), (seq, Outcome::Ok));
        // 界面只看最近 200 条，也看得到
        let seen = a.recent(200).unwrap();
        assert!(key.iter().all(|k| seen.iter().any(|x| x.event == *k)));
        assert!(seen.iter().filter(|x| x.cmd.as_deref() == Some("status")).count() >= 50);
        // 重新打开后编号仍然接着往下
        let last = seen[0].seq;
        assert!(open(&d).unwrap().record(req(Outcome::Ok)).unwrap() > last);
        std::fs::remove_dir_all(d).unwrap();
    }

    /// 一个客户端反复开始、取消测试，也冲不掉别的记录；留着的行数有上限
    #[test]
    fn 关键记录按类留_有上限() {
        let entry = |seq, event, cmd: Option<&str>, id: &str| Entry {
            seq,
            time: String::new(),
            event,
            outcome: Outcome::Ok,
            client: Some(Client { id: id.into(), name: "x".into() }),
            cmd: cmd.map(Into::into),
            code: None,
            count: None,
        };
        let mut all = vec![entry(1, Event::Paired, None, "a"), entry(2, Event::Request, Some("testStart drag"), "a")];
        all.extend((3..9000).map(|n| entry(n, Event::Request, Some("testStart golden"), "b")));
        all.push(entry(9000, Event::Request, Some("logs"), "b"));
        let kept: Vec<u64> = select(all).iter().map(|e| e.seq).collect();
        assert_eq!(kept.len(), 2 + KEEP_PER_GROUP);
        assert_eq!((kept[0], kept[1], kept[2]), (1, 2, 9000 - KEEP_PER_GROUP as u64));
        let many = (0..9000).map(|n| entry(n, Event::Connected, None, &format!("{}", n % 100)));
        let kept = select(many.collect());
        assert_eq!((kept.len(), kept.last().unwrap().seq), (KEEP_TOTAL, 8999));
    }

    /// 换文件换到一半程序没了：同一条在两个文件里也只算一次
    #[test]
    fn 换文件中断后没有重复() {
        let d = dir();
        let a = open(&d).unwrap();
        a.record(Note::new(Event::Paired, Outcome::Ok)).unwrap();
        std::fs::copy(d.join("audit.jsonl"), d.join("audit.keep.jsonl")).unwrap();
        assert_eq!(a.recent(10).unwrap().len(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn 写满了换文件_上一个还能看到() {
        let d = dir();
        let a = open(&d).unwrap();
        a.record(req(Outcome::Ok)).unwrap();
        a.lock().bytes = MAX_BYTES + 1;
        a.record(req(Outcome::Failed)).unwrap();
        assert!(d.join("audit.1.jsonl").exists());
        assert_eq!(a.recent(10).unwrap().len(), 2);
        std::fs::remove_dir_all(d).unwrap();
    }
}
