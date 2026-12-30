//! 缩略图缓存的存取和失效规则。像素由解码器生成（内核 N06 实现 [`ThumbnailDecoder`]），这里不解码。
//!
//! - 放在本机缓存目录（[`RootKind::Cache`]）的 `thumbs/v1/` 下，可以随时整个删掉重建。
//! - 键由照片的指纹（大小、修改时间、快速哈希）、缩略图边长、解码器版本、缓存格式版本算出：
//!   照片内容变了、解码器升级了，键就变了，旧的自然失效；旧条目按最近使用时间清理（[`ThumbCache::prune`]）。
//! - 文件格式：`SHTB` + 格式版本 + 图像格式 + 宽 + 高 + 图像数据。头坏了按"没有"处理并删掉。
//! - 视频和其他文件不生成缩略图，也不读它们的内容。
use crate::{
    backend::RawKind,
    error::{ErrorKind, IoError, Op},
    fingerprint::Fingerprint,
    fs::{Fs, Inner, Opts, read_span},
    location::{RootKind, SourcePath, WritableRoot},
    scan::{EntryKind, classify_name},
    task::{Ctx, IoTask},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

/// 缓存格式版本。改了文件格式就加一，旧目录整个作废。
pub const CACHE_FORMAT_VERSION: u32 = 1;
/// 清理一次最多用多久；没清完的下次再清
const PRUNE_TIMEOUT: Duration = Duration::from_secs(120);
const MAGIC: &[u8; 4] = b"SHTB";
const HEADER_LEN: usize = 4 + 1 + 1 + 4 + 4;
/// 一张缩略图最大多少字节（防止坏文件把内存撑爆）。
pub const MAX_THUMB_BYTES: u64 = 16 << 20;

/// 缩略图的编码格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbFormat {
    Jpeg = 1,
    Png = 2,
    Webp = 3,
}

impl ThumbFormat {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Jpeg),
            2 => Some(Self::Png),
            3 => Some(Self::Webp),
            _ => None,
        }
    }
}

/// 一张已编码的缩略图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub format: ThumbFormat,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// 解码器读原图用的接口：按偏移量分段读（RAW 的内嵌预览图通常只需要读文件的一小部分）。
pub trait SourceReader {
    fn size(&self) -> u64;
    fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, IoError>;
}

/// 生成缩略图的解码器。由内核（N06）实现；测试里用假的。
pub trait ThumbnailDecoder: Send + Sync {
    /// 解码器的版本：生成结果会变时加一，让旧缓存失效。
    fn version(&self) -> u32;
    /// 生成长边不超过 `max_edge` 的缩略图。原图坏了返回 Err（会被报成"内容损坏"）。
    fn make_thumbnail(&self, src: &mut dyn SourceReader, max_edge: u32) -> Result<Thumbnail, String>;
}

struct Reader<'a> {
    i: &'a Inner,
    ctx: &'a Ctx,
    h: Box<dyn crate::backend::ReadHandle>,
    size: u64,
    path: &'a Path,
    /// 读原图时出的错。解码器只会转述一句话，真正的原因（离线、超时、无权限……）从这里取
    failed: Option<IoError>,
}

impl SourceReader for Reader<'_> {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, IoError> {
        read_span(&mut *self.h, offset, len, self.ctx).map_err(|e| {
            let e = self.i.err(Op::Thumbnail, self.path, &e);
            self.failed.get_or_insert(e.clone());
            e
        })
    }
}

/// 缩略图缓存。
#[derive(Clone)]
pub struct ThumbCache {
    fs: Fs,
    root: WritableRoot,
    limit: Option<Arc<Limit>>,
}

/// 自动清理：存进去的攒够一定数量就在后台清一次，总量大致不超过 `max`。
struct Limit {
    max: u64,
    /// 上一次清理以后又存了多少
    since: AtomicU64,
    busy: AtomicBool,
}

/// 应用里缩略图缓存的上限：一张几十 KB，够放几万张。
pub const DEFAULT_MAX_BYTES: u64 = 2 << 30;

/// 清理的结果。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub kept: usize,
    pub removed: usize,
    pub kept_bytes: u64,
}

impl ThumbCache {
    /// `root` 必须是缓存目录。
    pub fn new(fs: Fs, root: WritableRoot) -> Result<Self, IoError> {
        if root.kind() != RootKind::Cache {
            return Err(IoError::new(
                ErrorKind::Other,
                Op::Thumbnail,
                Some(root.path().to_path_buf()),
                "缩略图只能放在缓存目录",
            ));
        }
        // 缓存目录是程序自己的：用户打开包含它的文件夹（主目录、盘根）后，缓存照样能写
        fs.own_dir(root.path());
        Ok(Self { fs, root, limit: None })
    }

    /// 总量大致不超过 `max` 字节：以后每存进去上限的二十分之一就在后台清一次最久没用的（第一次存时也清一次，
    /// 收拾上次运行留下的）。
    pub fn with_limit(mut self, max: u64) -> Self {
        self.limit = Some(Arc::new(Limit { max, since: AtomicU64::new(max), busy: AtomicBool::new(false) }));
        self
    }

    /// 又存了 `bytes` 字节；该清了就在后台清，不耽误调用的人。
    fn stored(&self, bytes: u64) {
        let Some(limit) = &self.limit else { return };
        let step = (limit.max / 20).max(1);
        if limit.since.fetch_add(bytes, Ordering::Relaxed) + bytes < step || limit.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        limit.since.store(0, Ordering::Relaxed);
        let (this, limit) = (self.clone(), limit.clone());
        let clean = move || {
            // 清到上限的九成五，两次清理之间再存的也不会超
            match this.prune(limit.max - step, Opts::default().timeout(PRUNE_TIMEOUT)).wait() {
                Ok(r) if r.removed > 0 => log::info!("缩略图缓存到了上限，删掉最久没用的 {} 张", r.removed),
                Ok(_) => {}
                Err(e) => log::warn!("清理缩略图缓存失败：{:?}", e.kind()),
            }
            limit.busy.store(false, Ordering::Release);
        };
        if std::thread::Builder::new().name("shimmer-thumb-prune".into()).spawn(clean).is_err()
            && let Some(l) = &self.limit
        {
            l.busy.store(false, Ordering::Release);
        }
    }

    /// 缓存的键：32 个十六进制字符。指纹要有快速哈希（[`crate::fingerprint::is_pending`] 为假），否则大小和修改时间相同的两张照片会撞键。
    pub fn key(fp: &Fingerprint, max_edge: u32, decoder_version: u32) -> String {
        let text = format!(
            "{CACHE_FORMAT_VERSION}|{}|{}|{:?}|{max_edge}|{decoder_version}",
            fp.quick_hash, fp.size, fp.modified_at
        );
        format!("{:032x}", twox_hash::XxHash3_128::oneshot(text.as_bytes()))
    }

    fn dir(&self) -> PathBuf {
        self.root.path().join("thumbs").join(format!("v{CACHE_FORMAT_VERSION}"))
    }

    fn file_rel(key: &str) -> PathBuf {
        PathBuf::from("thumbs")
            .join(format!("v{CACHE_FORMAT_VERSION}"))
            .join(&key[..2.min(key.len())])
            .join(format!("{key}.thumb"))
    }

    /// 取缓存。没有、或者文件坏了，返回 None（坏文件顺手删掉）。
    pub fn get(&self, key: &str, o: Opts) -> IoTask<Option<Thumbnail>> {
        let p = match self.root.join(Self::file_rel(key)) {
            Ok(p) => p,
            Err(e) => return IoTask::ready(Err(e)),
        };
        let path = p.as_path().to_path_buf();
        self.fs.run(Op::Thumbnail, Some(path.clone()), o, move |i, ctx| get_inner(i, ctx, &path))
    }

    /// 存缓存（原子写，已有则替换）。
    pub fn put(&self, key: &str, thumb: &Thumbnail, o: Opts) -> IoTask<()> {
        let p = match self.root.join(Self::file_rel(key)) {
            Ok(p) => p,
            Err(e) => return IoTask::ready(Err(e)),
        };
        let fs = self.fs.clone();
        let data = encode(thumb);
        let (this, bytes) = (self.clone(), data.len() as u64);
        self.fs.run(Op::Thumbnail, Some(p.as_path().to_path_buf()), o.clone(), move |_, _| {
            if let Some(parent) = p.parent() {
                fs.create_dir_all(&parent, o.clone()).wait()?;
            }
            fs.write_atomic(&p, data, o).wait()?;
            this.stored(bytes);
            Ok(())
        })
    }

    /// 取缓存，没有就用解码器生成并存起来。只给照片生成：视频和其他文件直接返回"其他"错误，不读内容。
    pub fn get_or_make(
        &self,
        src: &SourcePath,
        fp: &Fingerprint,
        max_edge: u32,
        decoder: Arc<dyn ThumbnailDecoder>,
        o: Opts,
    ) -> IoTask<Thumbnail> {
        let path = src.as_path().to_path_buf();
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !matches!(classify_name(&name, false), Some(EntryKind::Photo { .. })) {
            return IoTask::ready(Err(IoError::new(
                ErrorKind::Other,
                Op::Thumbnail,
                Some(path),
                "不是照片，不生成缩略图",
            )));
        }
        let key = Self::key(fp, max_edge, decoder.version());
        let this = self.clone();
        self.fs.protect_source(src);
        self.fs.run(Op::Thumbnail, Some(path.clone()), o.clone(), move |i, ctx| {
            let cached_path = this.root.path().join(Self::file_rel(&key));
            if let Some(t) = get_inner(i, ctx, &cached_path)? {
                return Ok(t);
            }
            let h = i.backend.open_read(&path).map_err(|e| i.err(Op::Thumbnail, &path, &e))?;
            let mut reader = Reader { i, ctx, h, size: fp_size(i, &path)?, path: &path, failed: None };
            let made = decoder.make_thumbnail(&mut reader, max_edge);
            let failed = reader.failed.take();
            let thumb = made.map_err(|why| {
                failed.unwrap_or_else(|| IoError::new(ErrorKind::Corrupt, Op::Thumbnail, Some(path.clone()), why))
            })?;
            // 存不进缓存不影响这次的结果
            if let Err(e) = this.put(&key, &thumb, o).wait() {
                log::warn!("缩略图存不进缓存：{e}");
            }
            Ok(thumb)
        })
    }

    /// 按最近使用时间清理，留下总量不超过 `max_bytes` 的最新条目；顺手删掉旧格式版本的目录。
    pub fn prune(&self, max_bytes: u64, o: Opts) -> IoTask<PruneReport> {
        let dir = self.dir();
        let thumbs = self.root.path().join("thumbs");
        let fs = self.fs.clone();
        let root = self.root.clone();
        self.fs.run(Op::Cleanup, Some(dir.clone()), o.clone(), move |i, ctx| {
            // 旧版本目录
            if let Ok(it) = i.backend.read_dir(&thumbs) {
                for e in it.flatten() {
                    let name = e.name.to_string_lossy().into_owned();
                    if e.kind == RawKind::Dir
                        && name.starts_with('v')
                        && name != format!("v{CACHE_FORMAT_VERSION}")
                        && let Ok(p) = root.join(Path::new("thumbs").join(&name))
                    {
                        let _ = fs.remove_tree(&p, o.clone()).wait();
                    }
                }
            }
            let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
            let subdirs = match i.backend.read_dir(&dir) {
                Ok(it) => it,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(PruneReport::default()),
                Err(e) => return Err(i.err(Op::Cleanup, &dir, &e)),
            };
            for sub in subdirs.flatten().filter(|e| e.kind == RawKind::Dir) {
                let subdir = dir.join(&sub.name);
                let Ok(it) = i.backend.read_dir(&subdir) else { continue };
                for e in it.flatten().filter(|e| e.kind == RawKind::File) {
                    if ctx.should_stop() {
                        return Err(IoError::new(ErrorKind::Cancelled, Op::Cleanup, Some(dir.clone()), ""));
                    }
                    files.push((
                        e.modified.unwrap_or(SystemTime::UNIX_EPOCH),
                        e.size.unwrap_or(0),
                        subdir.join(&e.name),
                    ));
                }
            }
            files.sort_by_key(|f| std::cmp::Reverse(f.0));
            let mut report = PruneReport::default();
            for (_, size, path) in files {
                if report.kept_bytes + size <= max_bytes {
                    report.kept_bytes += size;
                    report.kept += 1;
                } else if i.backend.remove_file(&path).is_ok() {
                    report.removed += 1;
                }
            }
            Ok(report)
        })
    }
}

fn fp_size(i: &Inner, path: &Path) -> Result<u64, IoError> {
    i.backend.metadata(path).map(|m| m.size).map_err(|e| i.err(Op::Thumbnail, path, &e))
}

fn get_inner(i: &Inner, ctx: &Ctx, path: &Path) -> Result<Option<Thumbnail>, IoError> {
    let mut h = match i.backend.open_read(path) {
        Ok(h) => h,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(i.err(Op::Thumbnail, path, &e)),
    };
    let len = h.size().map_err(|e| i.err(Op::Thumbnail, path, &e))?;
    let data = if len > MAX_THUMB_BYTES { None } else { read_span(&mut *h, 0, len as usize, ctx).ok() };
    drop(h);
    match data.as_deref().and_then(decode) {
        Some(t) => {
            // 记下"最近用过"，清理时按它排序；失败无所谓
            let _ = i.backend.set_modified(path, SystemTime::now());
            Ok(Some(t))
        }
        None => {
            log::warn!("缩略图缓存文件损坏，已删除：{}", crate::pathtag::PathTag::of(path));
            let _ = i.backend.remove_file(path);
            Ok(None)
        }
    }
}

fn encode(t: &Thumbnail) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER_LEN + t.data.len());
    v.extend_from_slice(MAGIC);
    v.push(CACHE_FORMAT_VERSION as u8);
    v.push(t.format as u8);
    v.extend_from_slice(&t.width.to_le_bytes());
    v.extend_from_slice(&t.height.to_le_bytes());
    v.extend_from_slice(&t.data);
    v
}

fn decode(b: &[u8]) -> Option<Thumbnail> {
    if b.len() < HEADER_LEN || &b[..4] != MAGIC || b[4] != CACHE_FORMAT_VERSION as u8 {
        return None;
    }
    let format = ThumbFormat::from_u8(b[5])?;
    let width = u32::from_le_bytes(b[6..10].try_into().ok()?);
    let height = u32::from_le_bytes(b[10..14].try_into().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    Some(Thumbnail { format, width, height, data: b[HEADER_LEN..].to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 编码往返且坏头被拒() {
        let t = Thumbnail { format: ThumbFormat::Jpeg, width: 3, height: 2, data: vec![1, 2, 3] };
        assert_eq!(decode(&encode(&t)), Some(t.clone()));
        let mut bad = encode(&t);
        bad[4] = 99;
        assert_eq!(decode(&bad), None);
        assert_eq!(decode(b"SHT"), None);
    }

    #[test]
    fn 键随内容和版本变化() {
        let mut fp = crate::fingerprint::pending(1, "1".into());
        fp.quick_hash = "a".into();
        let k = ThumbCache::key(&fp, 256, 1);
        assert_eq!(k.len(), 32);
        assert_ne!(k, ThumbCache::key(&fp, 512, 1));
        assert_ne!(k, ThumbCache::key(&fp, 256, 2));
        let fp2 = Fingerprint { quick_hash: "b".into(), ..fp.clone() };
        assert_ne!(k, ThumbCache::key(&fp2, 256, 1));
    }
}
