//! 报文收发：4 字节大端长度 + 内容。每次读写都有期限和长度上限，对方慢慢发、发一半、声称超长都占不住我们。
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

/// 握手报文的上限（OPAQUE 最长的一条约 320 字节，Base64 之后不到 1 KB）
pub const MAX_HANDSHAKE: usize = 4 << 10;
/// 请求的上限
pub const MAX_REQUEST: usize = 16 << 10;
/// 应答的上限（最大的是一段产物，512 KB 的 Base64）
pub const MAX_RESPONSE: usize = 4 << 20;

#[derive(Debug)]
pub enum WireError {
    /// 对方关了连接
    Closed,
    /// 期限内没有收完
    Timeout,
    /// 声称的长度超过上限，或者是 0
    TooLong,
    Io(io::Error),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => f.write_str("连接已断开"),
            Self::Timeout => f.write_str("超时"),
            Self::TooLong => f.write_str("报文长度不合规"),
            Self::Io(e) => write!(f, "网络错误：{}", e.kind()),
        }
    }
}

impl std::error::Error for WireError {}

fn read_exact(s: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> Result<(), WireError> {
    let mut at = 0;
    while at < buf.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(WireError::Timeout);
        }
        s.set_read_timeout(Some(left)).map_err(WireError::Io)?;
        match s.read(&mut buf[at..]) {
            Ok(0) => return Err(WireError::Closed),
            Ok(n) => at += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                return Err(WireError::Timeout);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe
                ) =>
            {
                return Err(WireError::Closed);
            }
            Err(e) => return Err(WireError::Io(e)),
        }
    }
    Ok(())
}

/// 收一条。`idle` 是等第一个字节的期限，`whole` 是从看到第一个字节起收完整条的期限。
/// 期限按整条算，不按每次读算，所以一个字节一个字节地慢慢发也拖不长。
pub fn read_frame(s: &mut TcpStream, max: usize, idle: Instant, whole: Duration) -> Result<Vec<u8>, WireError> {
    let mut first = [0];
    read_exact(s, &mut first, idle)?;
    read_rest(s, max, first, Instant::now() + whole)
}

/// 收一条，等第一个字节和收完都算在同一个截止时刻里。握手用它：晚开口也不会多得时间。
pub fn read_frame_by(s: &mut TcpStream, max: usize, deadline: Instant) -> Result<Vec<u8>, WireError> {
    let mut first = [0];
    read_exact(s, &mut first, deadline)?;
    read_rest(s, max, first, deadline)
}

fn read_rest(s: &mut TcpStream, max: usize, first: [u8; 1], deadline: Instant) -> Result<Vec<u8>, WireError> {
    let mut head = [first[0], 0, 0, 0];
    read_exact(s, &mut head[1..], deadline)?;
    let len = u32::from_be_bytes(head) as usize;
    if len == 0 || len > max {
        return Err(WireError::TooLong);
    }
    let mut body = vec![0; len];
    read_exact(s, &mut body, deadline)?;
    Ok(body)
}

/// 发一条。
pub fn write_frame(s: &mut TcpStream, body: &[u8], limit: Duration) -> Result<(), WireError> {
    let deadline = Instant::now() + limit;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend(u32::try_from(body.len()).map_err(|_| WireError::TooLong)?.to_be_bytes());
    out.extend(body);
    let mut at = 0;
    while at < out.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(WireError::Timeout);
        }
        s.set_write_timeout(Some(left)).map_err(WireError::Io)?;
        match s.write(&out[at..]) {
            Ok(0) => return Err(WireError::Closed),
            Ok(n) => at += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                return Err(WireError::Timeout);
            }
            Err(e) => return Err(WireError::Io(e)),
        }
    }
    Ok(())
}
