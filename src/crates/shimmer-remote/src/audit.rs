//! 审计日志：设备上的 `remote/audit.jsonl`，一行一条，只追加。
//!
//! 每条远程请求记两行：执行之前记"开始"，执行完记结果；"开始"写不进去就不执行。两行用同一个编号，
//! 只有开始没有结果说明程序中途没了。没通过验证的连接也记，但有频率上限，免得有人用垃圾连接把真正的记录冲掉。
//!
//! 不记：配对码、密钥、照片名、路径、对方的地址、请求的参数原文（只记命令名和测试的种类）。
use crate::proto::{ErrorCode, RemoteError};
use serde::{Deserialize, Serialize};
use shimmer_io::{ErrorKind, Fs, Opts, WritablePath, WritableRoot, time::now_rfc3339};
use std::{
    io::Write,
    sync::Mutex,
    time::{Duration, Instant},
};

const FORMAT: &str = "shimmer-remote-audit";
const FORMAT_VERSION: u32 = 1;
/// 写到这么大就换一个文件，只留上一个。大约 5000 条请求
const MAX_BYTES: u64 = 2 << 20;
/// 没通过验证的连接，每分钟最多记这么多行
const NOISE_PER_MINUTE: u32 = 30;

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
    /// 这一分钟里还有更多没通过验证的连接，没有逐条记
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
}

impl Note {
    pub fn new(event: Event, outcome: Outcome) -> Self {
        Self { event, outcome, client: None, cmd: None, code: None }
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
    noise: Noise,
}

struct Noise {
    since: Instant,
    written: u32,
    dropped: u32,
}

pub struct Audit {
    fs: Fs,
    path: WritablePath,
    old: WritablePath,
    state: Mutex<State>,
}

fn unavailable(m: impl std::fmt::Display) -> RemoteError {
    RemoteError::new(ErrorCode::AuditUnavailable, format!("审计日志不可用：{m}"))
}

impl Audit {
    /// 打开或新建。格式版本不认识、内容读不懂时报错，不往里写。
    pub fn open(fs: Fs, root: &WritableRoot) -> Result<Self, RemoteError> {
        let join = |n| root.join(n).map_err(|_| unavailable("数据目录不可用"));
        let (path, old) = (join("audit.jsonl")?, join("audit.1.jsonl")?);
        fs.create_dir_all(&root.as_writable(), Opts::default()).wait().map_err(|e| unavailable(e.kind().label()))?;
        let me = Self {
            fs,
            path,
            old,
            state: Mutex::new(State {
                next: 1,
                bytes: 0,
                noise: Noise { since: Instant::now(), written: 0, dropped: 0 },
            }),
        };
        let last_old = me.read_file(&me.old)?.and_then(|(e, _)| e.iter().map(|e| e.seq).max());
        let now = me.read_file(&me.path)?;
        {
            let mut s = me.lock();
            let last = now.as_ref().and_then(|(e, _)| e.iter().map(|e| e.seq).max()).or(last_old);
            s.next = last.unwrap_or(0) + 1;
            s.bytes = now.map(|(_, n)| n).unwrap_or(0);
        }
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

    fn append(&self, s: &mut State, note: Note, seq: Option<u64>) -> Result<u64, RemoteError> {
        if s.bytes > MAX_BYTES {
            self.fs.rename(&self.path, &self.old, Opts::default()).wait().map_err(|e| unavailable(e.kind().label()))?;
            s.bytes = 0;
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
        };
        // 换行放在前面：上次如果只写了半行，也不会和这一行粘在一起
        let mut out = String::new();
        if s.bytes == 0 {
            let head = Header { format: FORMAT.into(), version: FORMAT_VERSION };
            out += &serde_json::to_string(&head).map_err(unavailable)?;
        }
        out += "\n";
        out += &serde_json::to_string(&e).map_err(unavailable)?;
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
        if s.noise.since.elapsed() > Duration::from_secs(60) {
            let dropped = std::mem::take(&mut s.noise.dropped);
            s.noise = Noise { since: Instant::now(), written: 0, dropped: 0 };
            if dropped > 0 {
                let _ = self.append(&mut s, Note::new(Event::Suppressed, Outcome::Denied), None);
            }
        }
        if s.noise.written >= NOISE_PER_MINUTE {
            s.noise.dropped += 1;
            return;
        }
        s.noise.written += 1;
        if self.append(&mut s, note, None).is_err() {
            log::warn!("远程调试：审计日志写不进去");
        }
    }

    /// 最近的若干条，新的在前；请求的开始和结果并成一条。
    pub fn recent(&self, max: usize) -> Result<Vec<Entry>, RemoteError> {
        let _s = self.lock();
        let mut all = self.read_file(&self.old)?.map(|(e, _)| e).unwrap_or_default();
        all.extend(self.read_file(&self.path)?.map(|(e, _)| e).unwrap_or_default());
        let mut out: Vec<Entry> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for e in all.into_iter().rev() {
            if e.outcome == Outcome::Started && seen.contains(&e.seq) {
                // 结果已经列过了，把时间换成开始的时间
                if let Some(done) = out.iter_mut().find(|d| d.seq == e.seq) {
                    done.time = e.time;
                }
                continue;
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
