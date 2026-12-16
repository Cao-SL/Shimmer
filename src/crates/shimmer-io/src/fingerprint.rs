//! 照片指纹：照片的身份靠它而不是路径（`IO-20261216-01` 5.3）。
//!
//! - 快速指纹：文件大小 + 修改时间 + 头尾各一段（各 [`QUICK_SPAN`] 字节）的 XXH3-128。只读两小段，网络上也快。
//! - 完整哈希：整个文件的 XXH3-128，在后台算，可取消。
//! - 拍摄信息（拍摄时间、机型、尺寸）由解码器（N06）读出后补进来，本模块只负责比较。
//!
//! 比较的规则见 [`compare`]。照片状态（在线、离线、被替换）见 [`Fs::check_photo`]。
use crate::{
    error::{ErrorKind, IoError, Op},
    fs::{CHUNK, Fs, Opts, read_span},
    location::{Readable, SourcePath},
};
use serde::{Deserialize, Serialize};
use std::{io, time::UNIX_EPOCH};
use twox_hash::XxHash3_128;

/// 快速指纹读取的头、尾各多少字节。
pub const QUICK_SPAN: u64 = 64 * 1024;

/// 拍摄信息。由解码器提供，拿不到的字段为 None。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureInfo {
    /// 拍摄时间，按照片里记录的原样（通常没有时区）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// 照片指纹。
///
/// 注意：项目描述里照片条目的字段由契约（N05）定，这里的结构在接入契约时可能改名，比较规则不变。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub size: u64,
    /// 修改时间，Unix 毫秒；拿不到时为 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<i64>,
    /// 快速哈希，32 个十六进制字符
    pub quick: String,
    /// 完整哈希，32 个十六进制字符；还没算时为 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<CaptureInfo>,
}

/// 两个指纹比较的结论。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Identity {
    /// 是同一张：完整哈希相同，或大小、修改时间、快速哈希都相同
    Same,
    /// 很可能是同一张：大小和快速哈希相同，但修改时间不同（复制、移动到别的盘常会这样），也没有完整哈希可比
    Likely,
    /// 不是同一张
    Different,
}

/// 比较两个指纹。
///
/// 1. 大小不同，或快速哈希不同 → 不同；
/// 2. 两边都有完整哈希 → 以它为准；
/// 3. 两边都有拍摄信息，且同一字段有值却不相等 → 不同；
/// 4. 修改时间相同（或有一边没有）→ 相同；否则 → 很可能相同。
pub fn compare(a: &Fingerprint, b: &Fingerprint) -> Identity {
    if a.size != b.size || a.quick != b.quick {
        return Identity::Different;
    }
    if let (Some(x), Some(y)) = (&a.full, &b.full) {
        return if x == y { Identity::Same } else { Identity::Different };
    }
    if let (Some(x), Some(y)) = (&a.capture, &b.capture) {
        let conflict = conflict(&x.taken_at, &y.taken_at)
            || conflict(&x.camera, &y.camera)
            || conflict(&x.width, &y.width)
            || conflict(&x.height, &y.height);
        if conflict {
            return Identity::Different;
        }
    }
    match (a.modified_ms, b.modified_ms) {
        (Some(x), Some(y)) if x != y => Identity::Likely,
        _ => Identity::Same,
    }
}

fn conflict<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
    matches!((a, b), (Some(x), Some(y)) if x != y)
}

fn hex128(v: u128) -> String {
    format!("{v:032x}")
}

/// 照片现在的状态。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum PhotoState {
    /// 在原处，内容没变（`identity` 为 Same 或 Likely）
    Online { identity: Identity },
    /// 文件不见了，或者所在的位置连不上（离线、超时）。编辑记录还在
    Offline { reason: ErrorKind },
    /// 同一路径上的文件内容换了：提示用户，不自动套用原来的编辑
    Replaced,
    /// 文件在，但读不了（无权限、被占用等）
    Unreadable { reason: ErrorKind },
}

/// 检查结果：状态，以及能读到时的当前指纹（用来更新修改时间等）。
#[derive(Clone, Debug)]
pub struct PhotoCheck {
    pub state: PhotoState,
    pub current: Option<Fingerprint>,
}

impl Fs {
    /// 算快速指纹：读元数据和头尾两段。
    pub fn quick_fingerprint(&self, p: &impl Readable, o: Opts) -> IoTask<Fingerprint> {
        let path = p.path().to_path_buf();
        self.run(Op::Fingerprint, Some(path.clone()), o, move |i, ctx| {
            let err = |e: &io::Error| i.err(Op::Fingerprint, &path, e);
            let meta = i.backend.metadata(&path).map_err(|e| err(&e))?;
            if meta.kind != crate::backend::RawKind::File {
                return Err(IoError::new(ErrorKind::Other, Op::Fingerprint, Some(path.clone()), "不是文件"));
            }
            let mut h = i.backend.open_read(&path).map_err(|e| err(&e))?;
            let size = h.size().map_err(|e| err(&e))?;
            let mut buf = Vec::with_capacity((2 * QUICK_SPAN + 8) as usize);
            buf.extend_from_slice(&size.to_le_bytes());
            if size <= 2 * QUICK_SPAN {
                buf.extend(read_span(&mut *h, 0, size as usize, ctx).map_err(|e| err(&e))?);
            } else {
                buf.extend(read_span(&mut *h, 0, QUICK_SPAN as usize, ctx).map_err(|e| err(&e))?);
                buf.extend(read_span(&mut *h, size - QUICK_SPAN, QUICK_SPAN as usize, ctx).map_err(|e| err(&e))?);
            }
            if buf.len() as u64 != 8 + size.min(2 * QUICK_SPAN) {
                return Err(IoError::new(
                    ErrorKind::Corrupt,
                    Op::Fingerprint,
                    Some(path.clone()),
                    "读到的长度与文件大小不符（文件可能正在被改写）",
                ));
            }
            let modified_ms =
                meta.modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64);
            Ok(Fingerprint { size, modified_ms, quick: hex128(XxHash3_128::oneshot(&buf)), full: None, capture: None })
        })
    }

    /// 算完整哈希（整个文件），分块读，可取消。大文件请给足期限。
    pub fn full_hash(&self, p: &impl Readable, o: Opts) -> IoTask<String> {
        let path = p.path().to_path_buf();
        self.run(Op::Fingerprint, Some(path.clone()), o, move |i, ctx| {
            let err = |e: &io::Error| i.err(Op::Fingerprint, &path, e);
            let mut h = i.backend.open_read(&path).map_err(|e| err(&e))?;
            let mut hasher = XxHash3_128::new();
            let mut buf = vec![0u8; CHUNK];
            let mut pos = 0u64;
            loop {
                if ctx.should_stop() {
                    return Err(IoError::new(ErrorKind::Cancelled, Op::Fingerprint, Some(path.clone()), ""));
                }
                let n = h.read_at(pos, &mut buf).map_err(|e| err(&e))?;
                if n == 0 {
                    break;
                }
                hasher.write(&buf[..n]);
                pos += n as u64;
            }
            Ok(hex128(hasher.finish_128()))
        })
    }

    /// 检查一张照片现在的状态：在不在、内容换没换。`stored` 是加入项目时记下的指纹。
    ///
    /// 只算快速指纹；`stored` 有完整哈希而快速比较的结论是"很可能"时，再算一次完整哈希确认。
    pub fn check_photo(&self, p: &SourcePath, stored: &Fingerprint, o: Opts) -> IoTask<PhotoCheck> {
        let fs = self.clone();
        let src = p.clone();
        let stored = stored.clone();
        // 里面的读取比整体早一点到期，这样"连不上"能报成"离线"状态，而不是整个检查超时
        let total = o.timeout.unwrap_or(self.config().default_timeout);
        let inner_opts = Opts {
            timeout: Some(total.saturating_sub(total / 5).max(std::time::Duration::from_millis(50))),
            cancel: o.cancel.clone(),
        };
        self.run(Op::Fingerprint, Some(p.as_path().to_path_buf()), o, move |_, _| {
            let current = match fs.quick_fingerprint(&src, inner_opts.clone()).wait() {
                Ok(fp) => fp,
                Err(e) => {
                    let state = match e.kind() {
                        ErrorKind::NotFound | ErrorKind::Offline | ErrorKind::Timeout => {
                            PhotoState::Offline { reason: e.kind() }
                        }
                        ErrorKind::Cancelled => return Err(e),
                        k => PhotoState::Unreadable { reason: k },
                    };
                    return Ok(PhotoCheck { state, current: None });
                }
            };
            let mut identity = compare(&stored, &current);
            let mut current = current;
            if identity == Identity::Likely
                && stored.full.is_some()
                && let Ok(full) = fs.full_hash(&src, inner_opts).wait()
            {
                current.full = Some(full);
                identity = compare(&stored, &current);
            }
            let state =
                if identity == Identity::Different { PhotoState::Replaced } else { PhotoState::Online { identity } };
            Ok(PhotoCheck { state, current: Some(current) })
        })
    }
}

use crate::task::IoTask;

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(size: u64, m: Option<i64>, q: &str) -> Fingerprint {
        Fingerprint { size, modified_ms: m, quick: q.into(), full: None, capture: None }
    }

    #[test]
    fn 比较规则() {
        assert_eq!(compare(&fp(10, Some(1), "a"), &fp(10, Some(1), "a")), Identity::Same);
        assert_eq!(compare(&fp(10, Some(1), "a"), &fp(10, Some(2), "a")), Identity::Likely);
        assert_eq!(compare(&fp(10, None, "a"), &fp(10, Some(2), "a")), Identity::Same);
        assert_eq!(compare(&fp(10, Some(1), "a"), &fp(11, Some(1), "a")), Identity::Different);
        assert_eq!(compare(&fp(10, Some(1), "a"), &fp(10, Some(1), "b")), Identity::Different);
        let mut a = fp(10, Some(1), "a");
        let mut b = fp(10, Some(2), "a");
        a.full = Some("x".into());
        b.full = Some("x".into());
        assert_eq!(compare(&a, &b), Identity::Same);
        b.full = Some("y".into());
        assert_eq!(compare(&a, &b), Identity::Different);
        let mut a = fp(10, Some(1), "a");
        let mut b = fp(10, Some(1), "a");
        a.capture = Some(CaptureInfo { camera: Some("A".into()), ..Default::default() });
        b.capture = Some(CaptureInfo { camera: Some("B".into()), ..Default::default() });
        assert_eq!(compare(&a, &b), Identity::Different);
        b.capture = Some(CaptureInfo { camera: None, width: Some(3), ..Default::default() });
        assert_eq!(compare(&a, &b), Identity::Same);
    }
}
