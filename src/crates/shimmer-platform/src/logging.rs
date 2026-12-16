//! 日志：写到用户数据目录，有大小上限；不记照片内容和密钥（铁律 7）。
//!
//! - 两个文件轮换：`shimmer.log` 写满 [`MAX_FILE_BYTES`] 后改名为 `shimmer.1.log`（覆盖旧的），总量不超过两倍。
//! - 每条消息最长 [`MAX_MESSAGE_CHARS`] 个字符，超出截断：防止把大块数据（例如像素）整段写进日志。
//! - 每条消息先经过 [`redact`]：像密钥的字符串一律替换。
//! - 本包的消息记 info 及以上，第三方库只记 warn 及以上。
//! - 日志目录不可写时只写标准错误，程序照常运行。
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub const FILE_NAME: &str = "shimmer.log";
pub const OLD_FILE_NAME: &str = "shimmer.1.log";
pub const MAX_FILE_BYTES: u64 = 1 << 20;
pub const MAX_MESSAGE_CHARS: usize = 2000;
const REDACTED: &str = "[已隐去]";

struct Logger {
    state: Mutex<State>,
    echo: bool,
}

struct State {
    dir: Option<PathBuf>,
    file: Option<File>,
    size: u64,
    max_bytes: u64,
}

/// 初始化全局日志。返回日志文件路径；目录不可写时返回 Err（日志仍会写到标准错误）。
/// 只能调用一次，再次调用返回 Err。
pub fn init(dir: Option<&Path>, echo_stderr: bool) -> Result<PathBuf, String> {
    let mut state = State { dir: dir.map(Path::to_path_buf), file: None, size: 0, max_bytes: MAX_FILE_BYTES };
    let opened = state.open();
    let logger = Box::new(Logger { state: Mutex::new(state), echo: echo_stderr || opened.is_err() });
    log::set_boxed_logger(logger).map_err(|e| format!("日志已经初始化过：{e}"))?;
    log::set_max_level(log::LevelFilter::Info);
    opened
}

impl State {
    fn open(&mut self) -> Result<PathBuf, String> {
        let dir = self.dir.as_ref().ok_or("没有日志目录")?;
        let path = dir.join(FILE_NAME);
        let result =
            std::fs::create_dir_all(dir).and_then(|()| OpenOptions::new().create(true).append(true).open(&path));
        match result {
            Ok(file) => {
                self.size = file.metadata().map(|m| m.len()).unwrap_or(0);
                self.file = Some(file);
                Ok(path)
            }
            Err(e) => {
                self.file = None;
                Err(format!("日志目录不可写，只写标准错误：{e}"))
            }
        }
    }

    fn write(&mut self, line: &str) {
        let len = line.len() as u64;
        if self.file.is_some() && self.size + len > self.max_bytes {
            self.file = None;
            if let Some(dir) = &self.dir {
                let _ = std::fs::rename(dir.join(FILE_NAME), dir.join(OLD_FILE_NAME));
            }
            let _ = self.open();
        }
        if let Some(file) = &mut self.file
            && file.write_all(line.as_bytes()).is_ok()
        {
            self.size += len;
        }
    }
}

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        let ours = m.target().starts_with("shimmer");
        m.level() <= if ours { log::Level::Info } else { log::Level::Warn }
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format_line(record.level(), record.target(), &record.args().to_string(), SystemTime::now());
        if self.echo {
            eprint!("{line}");
        }
        if let Ok(mut s) = self.state.lock() {
            s.write(&line);
        }
    }

    fn flush(&self) {
        if let Ok(mut s) = self.state.lock()
            && let Some(f) = &mut s.file
        {
            let _ = f.flush();
        }
    }
}

/// 一行日志：UTC 时间、级别、来源、消息。消息先截断再隐去密钥，换行写成 `\n`，保证一条一行。
fn format_line(level: log::Level, target: &str, message: &str, now: SystemTime) -> String {
    let mut text: String = message.chars().take(MAX_MESSAGE_CHARS).collect();
    if message.chars().nth(MAX_MESSAGE_CHARS).is_some() {
        text.push_str("…（已截断）");
    }
    let text = redact(&text).replace('\r', "").replace('\n', "\\n");
    format!("{} {level:<5} {target}: {text}\n", timestamp(now))
}

/// `2026-12-16T08:30:05.123Z`
fn timestamp(now: SystemTime) -> String {
    let d = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (days, rem) = ((secs / 86400) as i64, secs % 86400);
    // 公历日期，算法见 Howard Hinnant《chrono-Compatible Low-Level Date Algorithms》
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// 把像密钥的内容换成"[已隐去]"：
/// - 连续 32 个以上的字母、数字或 `+/=_-`（API Key、Token、长哈希都是这种形状）；
/// - `sk-` 开头、20 个字符以上的（常见大模型服务的密钥）；`AKIA` 开头的 20 个字符；
/// - `api_key=…`、`token: …`、`password=…`、`Bearer …` 这类写法后面的值。
pub fn redact(text: &str) -> String {
    const KEYS: [&str; 9] =
        ["api_key", "api-key", "apikey", "token", "secret", "password", "passwd", "authorization", "bearer"];
    let is_key_char = |c: char| c.is_ascii_alphanumeric() || "+/=_-".contains(c);
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_ascii_lowercase()).collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    // 上一个关键字之后，下一个值要隐去
    let mut hide_next = false;
    while i < chars.len() {
        if !is_key_char(chars[i]) {
            if !(chars[i].is_whitespace() || chars[i] == ':' || chars[i] == '"' || chars[i] == '\'') {
                hide_next = false;
            }
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && is_key_char(chars[i]) {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        let word_lower: String = lower[start..i].iter().collect();
        // "api_key=abc" 整体是一个词：拆成关键字和值
        if let Some(key) = KEYS.iter().find(|k| word_lower.starts_with(*k) && word_lower[k.len()..].starts_with('=')) {
            out.push_str(&word[..key.len() + 1]);
            if word.len() > key.len() + 1 {
                out.push_str(REDACTED);
            } else {
                hide_next = true;
            }
            continue;
        }
        // "api_key = abc" 中单独的等号
        if word.chars().all(|c| c == '=') {
            out.push_str(&word);
            continue;
        }
        // "Authorization: Bearer abc" 中关键字后面又是关键字
        if KEYS.iter().any(|k| word_lower == *k || word_lower.ends_with(&format!("_{k}"))) {
            out.push_str(&word);
            hide_next = true;
            continue;
        }
        let looks_secret = word.len() >= 32
            || (word_lower.starts_with("sk-") && word.len() >= 20)
            || (word.starts_with("AKIA") && word.len() == 20);
        out.push_str(if hide_next || looks_secret { REDACTED } else { &word });
        hide_next = false;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // 测试用的假密钥在运行时拼出来，免得仓库的敏感信息扫描把它们当成真的
    fn fake(prefix: &str, n: usize) -> String {
        format!("{prefix}{}", "Ab3".repeat(n).chars().take(n).collect::<String>())
    }

    #[test]
    fn 隐去像密钥的内容() {
        let key = fake("sk-", 40);
        let out = redact(&format!("连接失败 key {key} 结束"));
        assert!(!out.contains(&key) && out.contains(REDACTED), "{out}");

        for text in [
            format!("api_key={}", fake("", 12)),
            format!("api_key = {}", fake("", 12)),
            format!("token: {}", fake("", 8)),
            format!("Authorization: Bearer {}", fake("", 10)),
            format!("password=\"{}\"", fake("", 6)),
            format!("aws {}", fake("AKIA", 16)),
            format!("hash {}", fake("", 40)),
        ] {
            let out = redact(&text);
            assert!(out.contains(REDACTED), "{text} → {out}");
            assert!(!out.contains(&fake("", 6)), "{text} → {out}");
        }
    }

    #[test]
    fn 普通内容原样保留() {
        for text in [
            "渲染改用 GPU：Microsoft Basic Render Driver（Direct3D 12）",
            "预览 1280x853，渲染 12.5 毫秒",
            r"日志目录 D:\data\logs\shimmer.log",
            "token 数量 12",
        ] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn 超长消息截断且一条一行() {
        let long = "1,2,3,".repeat(2000);
        let line = format_line(log::Level::Info, "shimmer_app", &format!("{long}\n第二行"), UNIX_EPOCH);
        assert!(line.chars().count() < MAX_MESSAGE_CHARS + 100);
        assert_eq!(line.matches('\n').count(), 1);
        assert!(line.contains("已截断"));
    }

    #[test]
    fn 时间格式() {
        let t = UNIX_EPOCH + Duration::from_millis(1_797_408_000_123);
        assert_eq!(timestamp(t), "2026-12-16T08:00:00.123Z");
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn 写满后轮换且总量有上限() {
        let dir = std::env::temp_dir().join(format!("shimmer-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = State { dir: Some(dir.clone()), file: None, size: 0, max_bytes: 1000 };
        s.open().unwrap();
        for i in 0..100 {
            s.write(&format!("第 {i} 行，用来填满文件的一些文字\n"));
        }
        let size = |name| std::fs::metadata(dir.join(name)).map(|m| m.len()).unwrap_or(0);
        assert!(size(FILE_NAME) <= 1000 && size(OLD_FILE_NAME) <= 1000);
        assert!(size(OLD_FILE_NAME) > 0);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 目录不可写时报错而不是崩溃() {
        // 用一个文件当目录
        let file = std::env::temp_dir().join(format!("shimmer-log-test-file-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        let mut s = State { dir: Some(file.join("logs")), file: None, size: 0, max_bytes: 1000 };
        assert!(s.open().is_err());
        s.write("不会崩溃\n");
        std::fs::remove_file(&file).unwrap();
    }
}
