//! 照片指纹：照片的身份靠它而不是路径（`IO-20261216-01` 5.3）。
//!
//! 指纹的数据形状是契约里的 [`Fingerprint`]（`shimmer_contract::project`），本模块定各项的算法：
//! - 快速哈希 `quickHash`：文件大小（8 字节小端）+ 头尾各 [`QUICK_SPAN`] 字节，做 XXH3-128，32 个十六进制字符。
//!   文件不超过两段长时取整个文件。只读两小段，网络上也快。
//! - 修改时间 `modifiedAt`：RFC 3339（UTC，毫秒）；拿不到时为空字符串。
//! - 完整哈希 `fullHash`：整个文件的 XXH3-128，在后台算，可取消。
//! - 拍摄时间、机型、尺寸由解码器（N06）读出后补进来，本模块只负责比较。
//!
//! 比较的规则见 [`compare`]。照片状态（在线、离线、被替换）见 [`Fs::check_photo`]。
use crate::{
    error::{ErrorKind, IoError, Op},
    fs::{CHUNK, Fs, Opts, read_span},
    location::{Readable, SourcePath},
    time::rfc3339,
};
use serde::Serialize;
pub use shimmer_contract::project::Fingerprint;
use std::io;
use twox_hash::XxHash3_128;

/// 快速指纹读取的头、尾各多少字节。
pub const QUICK_SPAN: u64 = 64 * 1024;

/// 两个指纹比较的结论。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Identity {
    /// 是同一张：完整哈希相同，或大小、修改时间、快速哈希都相同
    Same,
    /// 很可能是同一张：大小和快速哈希相同，但修改时间不同（复制、移动到别的盘常会这样），也没有完整哈希可比
    Likely,
    /// 不是同一张
    Different,
}

/// 只有大小和修改时间、还没算快速哈希的指纹（扫描时先记下，后台再补哈希）。
pub fn pending(size: u64, modified_at: String) -> Fingerprint {
    Fingerprint {
        size,
        modified_at,
        quick_hash: String::new(),
        full_hash: None,
        capture_time: None,
        camera: None,
        width: None,
        height: None,
        extra: Default::default(),
    }
}

/// 快速哈希还没算（空字符串）。
pub fn is_pending(fp: &Fingerprint) -> bool {
    fp.quick_hash.is_empty()
}

/// 比较两个指纹。
///
/// 1. 大小不同 → 不同；
/// 2. 两边都有快速哈希且不同 → 不同；
/// 3. 两边都有完整哈希 → 以它为准；
/// 4. 两边的拍摄时间、机型、宽、高中，同一项都有值却不相等 → 不同；
/// 5. 修改时间相同（或有一边没有）→ 相同；否则 → 很可能相同。
///
/// 有一边的快速哈希还没算时只能按大小和修改时间判断：都一样算相同，修改时间不同算"很可能"。
pub fn compare(a: &Fingerprint, b: &Fingerprint) -> Identity {
    if a.size != b.size {
        return Identity::Different;
    }
    if !is_pending(a) && !is_pending(b) && a.quick_hash != b.quick_hash {
        return Identity::Different;
    }
    if let (Some(x), Some(y)) = (&a.full_hash, &b.full_hash) {
        return if x == y { Identity::Same } else { Identity::Different };
    }
    let conflict = conflict(&a.capture_time, &b.capture_time)
        || conflict(&a.camera, &b.camera)
        || conflict(&a.width, &b.width)
        || conflict(&a.height, &b.height);
    if conflict {
        return Identity::Different;
    }
    if a.modified_at.is_empty() || b.modified_at.is_empty() || a.modified_at == b.modified_at {
        Identity::Same
    } else {
        Identity::Likely
    }
}

fn conflict<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
    matches!((a, b), (Some(x), Some(y)) if x != y)
}

/// 边读边算快速哈希：按任意大小的块依次送进来，只留下头尾两段。结果与 [`Fs::quick_fingerprint`] 相同。
pub struct QuickHasher {
    size: u64,
    buf: Vec<u8>,
}

impl QuickHasher {
    pub fn new(size: u64) -> Self {
        let mut buf = Vec::with_capacity((size.min(2 * QUICK_SPAN) + 8) as usize);
        buf.extend_from_slice(&size.to_le_bytes());
        Self { size, buf }
    }

    /// 文件里从 `at` 开始的一段。要从头到尾依次送。
    pub fn update(&mut self, at: u64, data: &[u8]) {
        let end = at + data.len() as u64;
        // 头一段、尾一段；文件不超过两段长时就是整个文件
        let tail = self.size.saturating_sub(QUICK_SPAN).max(QUICK_SPAN);
        for (from, to) in [(0, QUICK_SPAN.min(self.size)), (tail, self.size)] {
            let (a, b) = (from.max(at), to.min(end));
            if a < b {
                self.buf.extend_from_slice(&data[(a - at) as usize..(b - at) as usize]);
            }
        }
    }

    pub fn finish(self) -> String {
        hex128(XxHash3_128::oneshot(&self.buf))
    }
}

/// 整个文件的内容已经在内存里时，它的快速哈希。
pub fn quick_hash_of(data: &[u8]) -> String {
    let mut h = QuickHasher::new(data.len() as u64);
    h.update(0, data);
    h.finish()
}

fn hex128(v: u128) -> String {
    format!("{v:032x}")
}

/// 照片现在的状态。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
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

/// 检查结果：状态，以及当前指纹（用来更新修改时间等）。读不全、说不准时没有当前指纹，调用方不要改动记下的指纹。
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
            let mut fp = pending(size, meta.modified.map(rfc3339).unwrap_or_default());
            fp.quick_hash = hex128(XxHash3_128::oneshot(&buf));
            Ok(fp)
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
            if identity == Identity::Likely && stored.full_hash.is_some() {
                match fs.full_hash(&src, inner_opts).wait() {
                    Ok(full) => {
                        current.full_hash = Some(full);
                        identity = compare(&stored, &current);
                    }
                    Err(e) if e.kind() == ErrorKind::Cancelled => return Err(e),
                    // 没能确认：结论停在"很可能"，也不给当前指纹。给了的话调用方会记下新的修改时间、
                    // 丢掉原来的完整哈希，以后就再也认不出内容换过
                    Err(_) => return Ok(PhotoCheck { state: PhotoState::Online { identity }, current: None }),
                }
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

    fn fp(size: u64, m: &str, q: &str) -> Fingerprint {
        let mut f = pending(size, m.into());
        f.quick_hash = q.into();
        f
    }

    #[test]
    fn 边读边算的快速哈希与直接算的相同() {
        let dir = std::env::var_os("SHIMMER_TEST_TMP").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let file = dir.join(format!("shimmer-io-quick-{}", crate::random_id()));
        let fs = Fs::new(crate::FsConfig::default());
        let span = QUICK_SPAN as usize;
        for len in [1, 1000, span, span + 1, 2 * span, 2 * span + 1, 5 * span + 77] {
            let data: Vec<u8> = (0..len as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
            std::fs::write(&file, &data).unwrap();
            let want = fs.quick_fingerprint(&SourcePath::new(&file), Opts::default()).wait().unwrap().quick_hash;
            assert_eq!(quick_hash_of(&data), want, "{len}");
            for chunk in [1000, span, span + 13, 1 << 20] {
                let mut h = QuickHasher::new(len as u64);
                for (n, c) in data.chunks(chunk).enumerate() {
                    h.update((n * chunk) as u64, c);
                }
                assert_eq!(h.finish(), want, "{len} 每块 {chunk}");
            }
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn 比较规则() {
        assert_eq!(compare(&fp(10, "1", "a"), &fp(10, "1", "a")), Identity::Same);
        assert_eq!(compare(&fp(10, "1", "a"), &fp(10, "2", "a")), Identity::Likely);
        assert_eq!(compare(&fp(10, "", "a"), &fp(10, "2", "a")), Identity::Same);
        assert_eq!(compare(&fp(10, "1", "a"), &fp(11, "1", "a")), Identity::Different);
        assert_eq!(compare(&fp(10, "1", "a"), &fp(10, "1", "b")), Identity::Different);
        // 快速哈希还没算：按大小和修改时间
        assert_eq!(compare(&fp(10, "1", ""), &fp(10, "1", "b")), Identity::Same);
        assert_eq!(compare(&fp(10, "1", ""), &fp(10, "2", "b")), Identity::Likely);
        assert_eq!(compare(&fp(10, "1", ""), &fp(9, "1", "b")), Identity::Different);
        let mut a = fp(10, "1", "a");
        let mut b = fp(10, "2", "a");
        a.full_hash = Some("x".into());
        b.full_hash = Some("x".into());
        assert_eq!(compare(&a, &b), Identity::Same);
        b.full_hash = Some("y".into());
        assert_eq!(compare(&a, &b), Identity::Different);
        let mut a = fp(10, "1", "a");
        let mut b = fp(10, "1", "a");
        a.camera = Some("A".into());
        b.camera = Some("B".into());
        assert_eq!(compare(&a, &b), Identity::Different);
        b.camera = None;
        b.width = Some(3);
        assert_eq!(compare(&a, &b), Identity::Same);
    }
}
