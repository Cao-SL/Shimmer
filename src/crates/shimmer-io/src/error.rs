//! 错误分类。分类表是对界面和其他模块的接口（计划 2.4），新增分类要走变更单。
//!
//! 每个错误都带：分类、哪种操作、出错的路径（给界面用）、底层的错误种类和系统错误码。
//! `Display` 和 `Debug` 只输出路径的短标识（[`PathTag`]），不输出完整路径，可以直接写日志。
use crate::pathtag::PathTag;
use serde::Serialize;
use std::{fmt, io, path::PathBuf};

/// 文件访问错误的分类。界面按它决定显示什么状态、给不给"重试"。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    /// 离线：网络断开、共享目录不可达、驱动器未就绪
    Offline,
    /// 超时：在规定时间内没有完成。底层的操作可能还在后台进行，结果会被丢弃
    Timeout,
    /// 无权限：系统拒绝访问；或访问层拒绝了一次写入（例如目标在照片目录里）
    PermissionDenied,
    /// 不存在：文件或目录不在了
    NotFound,
    /// 被占用：别的程序正以独占方式打开或锁住了它
    Busy,
    /// 已取消：调用方取消了
    Cancelled,
    /// 磁盘满（含配额用尽）
    DiskFull,
    /// 内容损坏：读到的内容不完整或格式不对
    Corrupt,
    /// 其他
    Other,
}

impl ErrorKind {
    /// 稍后重试可能成功的分类。
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::Offline | Self::Timeout | Self::Busy)
    }

    /// 中文名称，写日志和测试输出用；界面文案由界面自己翻译。
    pub fn label(self) -> &'static str {
        match self {
            Self::Offline => "离线",
            Self::Timeout => "超时",
            Self::PermissionDenied => "无权限",
            Self::NotFound => "不存在",
            Self::Busy => "被占用",
            Self::Cancelled => "已取消",
            Self::DiskFull => "磁盘满",
            Self::Corrupt => "内容损坏",
            Self::Other => "其他",
        }
    }
}

/// 出错的是哪种操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    Metadata,
    ListDir,
    Read,
    Write,
    Rename,
    Remove,
    CreateDir,
    Scan,
    Fingerprint,
    Lock,
    Thumbnail,
    Cleanup,
}

/// 把系统错误码翻译成分类。平台各自的错误码表在 `shimmer-platform` 里，由应用在启动时装上；
/// 返回 None 表示不认识，按标准库的错误种类判断。
pub type OsErrorClassifier = fn(i32) -> Option<ErrorKind>;

/// 文件访问错误。
#[derive(Clone)]
pub struct IoError {
    kind: ErrorKind,
    op: Op,
    path: Option<PathBuf>,
    io_kind: Option<io::ErrorKind>,
    os_code: Option<i32>,
    detail: String,
}

impl IoError {
    pub fn new(kind: ErrorKind, op: Op, path: Option<PathBuf>, detail: impl Into<String>) -> Self {
        Self { kind, op, path, io_kind: None, os_code: None, detail: detail.into() }
    }

    /// 从标准库的错误生成。`classifier` 先看系统错误码，不认识再看错误种类。
    pub fn from_io(op: Op, path: Option<PathBuf>, e: &io::Error, classifier: Option<OsErrorClassifier>) -> Self {
        let os_code = e.raw_os_error();
        let kind = os_code.and_then(|c| classifier.and_then(|f| f(c))).unwrap_or_else(|| classify_io_kind(e.kind()));
        // 底层错误的文字里可能带完整路径（例如标准库的某些错误），只保留错误种类
        Self { kind, op, path, io_kind: Some(e.kind()), os_code, detail: String::new() }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }
    pub fn op(&self) -> Op {
        self.op
    }
    /// 出错的路径。只给界面显示用；写日志请直接用 `Display`，它只带短标识。
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }
    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        self.io_kind
    }
    pub fn os_code(&self) -> Option<i32> {
        self.os_code
    }
    pub fn detail(&self) -> &str {
        &self.detail
    }
    /// 目标已存在（只在"不覆盖"的写入里出现，分类为"其他"）。
    pub fn is_already_exists(&self) -> bool {
        self.io_kind == Some(io::ErrorKind::AlreadyExists)
    }

    pub(crate) fn with_kind(mut self, kind: ErrorKind) -> Self {
        self.kind = kind;
        self
    }

    pub(crate) fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
}

/// 只看标准库的错误种类做分类（与平台无关的部分）。
pub fn classify_io_kind(k: io::ErrorKind) -> ErrorKind {
    use io::ErrorKind as K;
    match k {
        K::NotFound | K::NotADirectory => ErrorKind::NotFound,
        K::PermissionDenied | K::ReadOnlyFilesystem => ErrorKind::PermissionDenied,
        K::TimedOut => ErrorKind::Timeout,
        K::NetworkDown
        | K::NetworkUnreachable
        | K::HostUnreachable
        | K::NotConnected
        | K::ConnectionReset
        | K::ConnectionAborted
        | K::ConnectionRefused
        | K::BrokenPipe
        | K::StaleNetworkFileHandle => ErrorKind::Offline,
        K::ResourceBusy | K::ExecutableFileBusy | K::Deadlock | K::WouldBlock => ErrorKind::Busy,
        K::StorageFull | K::QuotaExceeded | K::FileTooLarge => ErrorKind::DiskFull,
        K::InvalidData | K::UnexpectedEof => ErrorKind::Corrupt,
        _ => ErrorKind::Other,
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}（{:?}", self.kind.label(), self.op)?;
        if let Some(p) = &self.path {
            write!(f, "，{}", PathTag::of(p))?;
        }
        if let Some(k) = self.io_kind {
            write!(f, "，{k:?}")?;
        }
        if let Some(c) = self.os_code {
            write!(f, "，系统错误码 {c}")?;
        }
        if !self.detail.is_empty() {
            write!(f, "，{}", self.detail)?;
        }
        f.write_str("）")
    }
}

impl fmt::Debug for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for IoError {}

/// 给界面的可序列化形式。路径是用户自己选的，界面要显示出来。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IoErrorView {
    pub kind: ErrorKind,
    pub op: Op,
    pub path: Option<String>,
    pub retryable: bool,
}

impl From<&IoError> for IoErrorView {
    fn from(e: &IoError) -> Self {
        Self {
            kind: e.kind,
            op: e.op,
            path: e.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            retryable: e.kind.is_retryable(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 按错误种类分类() {
        assert_eq!(classify_io_kind(io::ErrorKind::NotFound), ErrorKind::NotFound);
        assert_eq!(classify_io_kind(io::ErrorKind::PermissionDenied), ErrorKind::PermissionDenied);
        assert_eq!(classify_io_kind(io::ErrorKind::TimedOut), ErrorKind::Timeout);
        assert_eq!(classify_io_kind(io::ErrorKind::ConnectionReset), ErrorKind::Offline);
        assert_eq!(classify_io_kind(io::ErrorKind::ResourceBusy), ErrorKind::Busy);
        assert_eq!(classify_io_kind(io::ErrorKind::StorageFull), ErrorKind::DiskFull);
        assert_eq!(classify_io_kind(io::ErrorKind::UnexpectedEof), ErrorKind::Corrupt);
        assert_eq!(classify_io_kind(io::ErrorKind::Other), ErrorKind::Other);
    }

    #[test]
    fn 系统错误码先于错误种类() {
        fn busy(c: i32) -> Option<ErrorKind> {
            (c == 32).then_some(ErrorKind::Busy)
        }
        let e = io::Error::from_raw_os_error(32);
        assert_eq!(IoError::from_io(Op::Read, None, &e, Some(busy)).kind(), ErrorKind::Busy);
        let e = io::Error::from_raw_os_error(2);
        assert_ne!(IoError::from_io(Op::Read, None, &e, Some(busy)).kind(), ErrorKind::Busy);
    }

    #[test]
    fn 显示时不带完整路径() {
        let p = PathBuf::from("/虚构/用户名/照片/IMG_0001.ARW");
        let e = IoError::from_io(Op::Read, Some(p), &io::Error::from(io::ErrorKind::NotFound), None);
        let text = format!("{e} {e:?}");
        assert!(!text.contains("用户名") && !text.contains("IMG_0001"), "{text}");
        assert!(text.contains("arw"), "{text}");
    }
}
