//! 导出的错误：给界面看的原因分类，加上写日志用的说明（不带路径和文件名）。
use serde::{Deserialize, Serialize};
use shimmer_io::{ErrorKind, IoError};
use std::fmt;

/// 一张照片导出失败的原因。界面按它显示文字。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// 用户取消
    Cancelled,
    /// 原图不在或连不上
    OriginalMissing,
    /// 照片已经不在项目里
    NotInProject,
    /// 原图打不开（解不了码）
    CannotOpen,
    /// 这张照片的编辑记录读不出来（不能当作没改过导出去）
    EditsUnreadable,
    /// 磁盘空间不够
    NoSpace,
    /// 目标位置不许写
    PermissionDenied,
    /// 目标位置做不到"不覆盖地写入新文件"（有的移动硬盘格式和网络共享）
    UnsupportedFolder,
    /// 目标位置断开了
    Offline,
    /// 写入超时
    Timeout,
    /// 目标文件夹不存在，也建不出来
    FolderMissing,
    /// 路径太长或文件名不合法
    BadPath,
    /// 这个尺寸超过了格式的上限
    TooLarge,
    /// 内存不够
    OutOfMemory,
    /// 其他
    Other,
}

#[derive(Clone, Debug)]
pub struct ExportError {
    pub reason: Reason,
    /// 写日志用，不含路径、文件名和拍摄信息
    pub detail: String,
}

pub type Result<T> = std::result::Result<T, ExportError>;

impl ExportError {
    pub fn new(reason: Reason, detail: impl Into<String>) -> Self {
        Self { reason, detail: detail.into() }
    }
    pub fn cancelled() -> Self {
        Self::new(Reason::Cancelled, "")
    }
    pub fn is_cancelled(&self) -> bool {
        self.reason == Reason::Cancelled
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.reason)?;
        if !self.detail.is_empty() {
            write!(f, "：{}", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for ExportError {}

/// 写目标位置时的错误
impl From<&IoError> for ExportError {
    fn from(e: &IoError) -> Self {
        use std::io::ErrorKind as K;
        let reason = match e.kind() {
            ErrorKind::Cancelled => Reason::Cancelled,
            ErrorKind::DiskFull => Reason::NoSpace,
            ErrorKind::PermissionDenied | ErrorKind::Busy => Reason::PermissionDenied,
            ErrorKind::Offline => Reason::Offline,
            ErrorKind::Timeout => Reason::Timeout,
            ErrorKind::NotFound => Reason::FolderMissing,
            _ if e.io_kind() == Some(K::Unsupported) => Reason::UnsupportedFolder,
            // Windows：123 文件名语法不对，206 路径太长；macOS：63 文件名太长
            _ if matches!(e.io_kind(), Some(K::InvalidFilename | K::InvalidInput)) => Reason::BadPath,
            _ => Reason::Other,
        };
        // IoError 的显示形式只带路径的短标识
        Self::new(reason, e.to_string())
    }
}

impl From<IoError> for ExportError {
    fn from(e: IoError) -> Self {
        Self::from(&e)
    }
}
