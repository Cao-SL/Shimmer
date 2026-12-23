//! 解码缓存（CORE-20261216-02，计划 2.4）：解码后的照片和各级缩小图存在本机缓存目录里，
//! 同一张照片第二次打开时直接读缓存，不再解码。
//!
//! - **位置**：应用给的目录（`DataDirs::cache` 下的 `decoded`），可以随时整个删掉，下次自动重建。
//! - **键**：照片的完整路径、文件大小、修改时间、开头和末尾各 64 KiB 的内容、解码选项，一起算 SHA-256；
//!   文件名是这个哈希（64 位十六进制），缓存文件和目录里没有照片的路径和文件名。
//! - **版本**：文件头里有缓存格式版本，以及由 [`DECODE_VERSION`](crate::DECODE_VERSION)、协议版本、应用版本号、
//!   缩小图的级数和算法（用一张程序生成的小图实算一次缩小图取指纹）算出的指纹；不符就删掉重建。
//! - **内容**：解码后的整图（只读映射给内核，不占私有内存）、各级缩小图、色彩信息（二进制，逐位保存）、
//!   解码说明（格式、提示等，JSON）。命中和不命中得到的照片逐字节相同。
//! - **校验**：文件头（含说明）有 SHA-256；各级缩小图有 64 位校验和（读进内存时顺便核对）；文件长度要和头里
//!   记的一致（能发现截断）。整图像素不校验：校验要把几百 MB 全读一遍，命中就不快了。写入时先写临时文件、
//!   刷到磁盘再改名，所以正常情况下不会出现写了一半的缓存文件。
//! - **上限**：默认 [`DEFAULT_MAX_BYTES`]，超过时删最久没用的（命中时更新文件的修改时间）；
//!   单张超过上限的不缓存。正在被映射的条目删不掉时跳过，下次再删。
//! - **失败**：任何缓存故障都只返回错误，由调用方记一条不含路径的警告、改为直接解码；坏的缓存文件当场删掉。
//! - **原图只读**：算键时只读方式打开照片、读开头和末尾；缓存目录就是照片所在目录时不写。
//!
//! 这里不记日志，结果和错误码交给调用方记（日志只记代码，不记路径）。

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use shimmer_core::source::{PYRAMID_LEVELS, PixelBytes, Plane, Pyramid, SourceColor, SourceImage, SourceLayout};

use crate::proto::{Format, Meta, Options, RawColor};

/// 缓存文件格式的版本。文件布局变化时加一。
pub const CACHE_FORMAT: u32 = 1;
/// 默认上限 2 GiB（开发机磁盘紧张，不定大；以后在设置里可调，N08）
pub const DEFAULT_MAX_BYTES: u64 = 2 << 30;

const MAGIC: [u8; 8] = *b"SHMDCAC\x01";
const ENTRY_EXT: &str = "sdc";
const TMP_EXT: &str = "sdctmp";
/// 算键时读照片开头和末尾各多少字节
const KEY_SAMPLE: u64 = 64 << 10;
/// 文件头（含解码说明）最大多少字节
const MAX_HEADER: usize = 1 << 20;
/// 整图像素从按页对齐的位置开始
const PAGE: u64 = 4096;
/// 别的进程留下的临时文件，超过这么久一律当作废弃
const STALE_TMP: Duration = Duration::from_secs(24 * 3600);
/// 文件头里固定部分的长度（见 [`Header`]）
const FIXED: usize = 212;
/// 每级缩小图在文件头里占的字节：宽、高、位置、校验和
const LEVEL_ENTRY: usize = 24;
const MAX_LEVELS: usize = 16;

/// 缓存出的问题。只有代码（和系统错误的种类），不含路径，可以直接写日志。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheError {
    pub code: &'static str,
    pub io: Option<io::ErrorKind>,
}

impl CacheError {
    fn new(code: &'static str) -> Self {
        Self { code, io: None }
    }

    fn io(code: &'static str) -> impl Fn(io::Error) -> Self {
        move |e| Self { code, io: Some(e.kind()) }
    }
}

impl std::fmt::Display for CacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.io {
            Some(kind) => write!(f, "{}（{kind:?}）", self.code),
            None => f.write_str(self.code),
        }
    }
}

impl std::error::Error for CacheError {}

/// 一张照片在缓存里的键。只在内存里带着照片所在目录（判断"不写进照片所在目录"用），不写进任何文件。
#[derive(Clone, PartialEq)]
pub struct Key {
    hash: [u8; 32],
    photo_dir: Option<PathBuf>,
    options: Options,
}

impl std::fmt::Debug for Key {
    /// 只显示哈希，不显示路径
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({})", self.hex())
    }
}

impl Key {
    /// 只读方式打开照片，取大小、修改时间、开头和末尾各 64 KiB。照片不会被改动（访问时间除外）。
    pub fn of(photo: &Path, options: &Options) -> Result<Self, CacheError> {
        let mut file = File::open(photo).map_err(CacheError::io("keyOpen"))?;
        let meta = file.metadata().map_err(CacheError::io("keyStat"))?;
        if !meta.is_file() {
            return Err(CacheError::new("notFile"));
        }
        let len = meta.len();
        let modified = meta.modified().map_err(CacheError::io("keyTime"))?;
        let nanos: i128 = match modified.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        };
        let head = read_at(&mut file, 0, KEY_SAMPLE.min(len)).map_err(CacheError::io("keyRead"))?;
        let tail_start = len.saturating_sub(KEY_SAMPLE);
        let tail = read_at(&mut file, tail_start, len - tail_start).map_err(CacheError::io("keyRead"))?;
        drop(file);
        let full =
            fs::canonicalize(photo).or_else(|_| std::path::absolute(photo)).map_err(CacheError::io("keyPath"))?;
        let options_json = serde_json::to_vec(options).map_err(|_| CacheError::new("keyOptions"))?;
        let mut h = Sha256::new();
        h.update(b"shimmer-decode-cache-key\0");
        let mut field = |bytes: &[u8]| {
            h.update((bytes.len() as u64).to_le_bytes());
            h.update(bytes);
        };
        field(full.as_os_str().as_encoded_bytes());
        field(&len.to_le_bytes());
        field(&nanos.to_le_bytes());
        field(&head);
        field(&tail);
        field(&options_json);
        Ok(Self { hash: digest(h), photo_dir: full.parent().map(Path::to_path_buf), options: *options })
    }

    pub fn hex(&self) -> String {
        hex(&self.hash)
    }
}

fn read_at(file: &mut File, offset: u64, len: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn digest(h: Sha256) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&h.finalize());
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 缓存的版本指纹：格式、解码算法、协议、应用版本、缩小图的级数和算法、字节序。
pub fn version() -> &'static [u8; 32] {
    static VERSION: OnceLock<[u8; 32]> = OnceLock::new();
    VERSION.get_or_init(|| {
        let mut h = Sha256::new();
        h.update(b"shimmer-decode-cache-version\0");
        h.update(CACHE_FORMAT.to_le_bytes());
        h.update(crate::DECODE_VERSION.to_le_bytes());
        h.update(crate::proto::PROTOCOL.to_le_bytes());
        h.update(env!("CARGO_PKG_VERSION").as_bytes());
        h.update([0, u8::from(cfg!(target_endian = "little"))]);
        for edge in PYRAMID_LEVELS {
            h.update(edge.to_le_bytes());
        }
        h.update(pyramid_probe());
        digest(h)
    })
}

/// 缩小图算法的指纹：用两张程序生成的小图（两种像素排列各一）实际建一次金字塔，对结果取哈希。
/// `Pyramid::build` 的算法有任何会改变结果的改动，指纹就变，旧缓存随之失效，不靠人记得改版本号。
fn pyramid_probe() -> [u8; 32] {
    let edge = PYRAMID_LEVELS.iter().copied().max().unwrap_or(0);
    let (w, h) = (edge + 37, 29);
    let n = (w * h) as usize;
    let noise = |i: usize| (i as u32).wrapping_mul(2_654_435_761) >> 8;
    let float: Vec<f32> = (0..n * 4).map(|i| noise(i) as f32 / 16_777_216.0 * 1.25 - 0.05).collect();
    let words: Vec<u16> = (0..n * 3).map(|i| (noise(i + 7) >> 8) as u16).collect();
    let sources = [
        SourceImage::from_rgba_f32(w, h, float),
        SourceImage::new(w, h, SourceLayout::Rgb16, SourceColor::Rendered, Arc::new(words)),
    ];
    let mut hasher = Sha256::new();
    for source in sources {
        match source.and_then(|s| Pyramid::build(Arc::new(s))) {
            Ok(p) => {
                for level in &p.levels {
                    hasher.update(level.width.to_le_bytes());
                    hasher.update(level.height.to_le_bytes());
                    hasher.update(bytemuck::cast_slice::<[f32; 4], u8>(&level.data));
                }
            }
            Err(_) => hasher.update(b"error"),
        }
    }
    digest(hasher)
}

/// 读出的缓存：照片（整图是只读映射）和缩小图，加上解码说明
pub struct Cached {
    pub meta: Meta,
    pub pyramid: Pyramid,
    /// 缓存文件的字节数
    pub bytes: u64,
}

/// 写缓存的结果
#[derive(Debug, Clone, PartialEq)]
pub enum Stored {
    Written {
        bytes: u64,
        elapsed: Duration,
        evicted: Eviction,
    },
    /// 没写，原因代码："format"（这种格式不进缓存）、"changed"（解码期间照片变了）、
    /// "photoDir"（缓存目录就是照片所在目录）、"tooLarge"（单张超过上限）
    Skipped(&'static str),
}

/// 删旧条目的结果
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Eviction {
    /// 删掉的条目数
    pub removed: u32,
    /// 删不掉的条目数（正在被映射使用等），下次再删
    pub busy: u32,
    /// 删掉的废弃临时文件数
    pub stale_temp: u32,
}

struct Inner {
    dir: PathBuf,
    max_bytes: u64,
    formats: Vec<Format>,
    /// 同一进程里删旧条目、清空不同时进行
    maintenance: Mutex<()>,
}

/// 解码缓存。可以随意复制（共用同一份设置）。
#[derive(Clone)]
pub struct DecodeCache {
    inner: Arc<Inner>,
}

/// 默认四种格式都缓存。实测（2026-12-20，本机优化构建、子进程已启动）3000×2000 的 JPEG 打开一次
/// 约 0.85～0.94 秒，其中解码只要 10～80 毫秒，转到工作空间（色彩转换）要 0.83～0.86 秒，
/// 不是"远小于 1 秒"，所以 JPEG、PNG、TIFF 也缓存（它们走同一条色彩转换）。
/// 代价：已成像的图每像素 16 字节，缓存比原文件大得多（这张 JPEG 的缓存文件约 179 MB），
/// 靠上限和按最久没用的删来控制。
pub const DEFAULT_FORMATS: [Format; 4] = [Format::Raw, Format::Jpeg, Format::Png, Format::Tiff];

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

impl DecodeCache {
    /// 默认上限、默认格式（[`DEFAULT_FORMATS`]）
    pub fn new(dir: PathBuf) -> Self {
        Self::with_limits(dir, DEFAULT_MAX_BYTES, &DEFAULT_FORMATS)
    }

    pub fn with_limits(dir: PathBuf, max_bytes: u64, formats: &[Format]) -> Self {
        Self { inner: Arc::new(Inner { dir, max_bytes, formats: formats.to_vec(), maintenance: Mutex::new(()) }) }
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.inner.max_bytes
    }

    /// 这种格式进不进缓存
    pub fn wants(&self, format: Format) -> bool {
        self.inner.formats.contains(&format)
    }

    fn entry_path(&self, key: &Key) -> PathBuf {
        self.inner.dir.join(format!("{}.{ENTRY_EXT}", key.hex()))
    }

    /// 查缓存。没有这一条时是 `Ok(None)`；缓存文件坏了、版本不符时删掉它并返回错误（调用方改为直接解码）。
    pub fn load(&self, key: &Key) -> Result<Option<Cached>, CacheError> {
        let path = self.entry_path(key);
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(CacheError::io("open")(e)),
        };
        let result = (|| {
            let len = file.metadata().map_err(CacheError::io("stat"))?.len();
            if len == 0 {
                return Err(CacheError::new("empty"));
            }
            let map = Mapping::new(&file, len).map_err(CacheError::io("map"))?;
            parse(map, key)
        })();
        drop(file);
        match result {
            Ok(cached) => {
                touch(&path);
                Ok(Some(cached))
            }
            Err(e) => {
                // 坏的、旧版本的条目当场删掉（删不掉就算了，下次再试），之后重新解码会写一份新的
                let _ = fs::remove_file(&path);
                Err(e)
            }
        }
    }

    /// 解码之后要写缓存时，先把要写的东西备好；这种格式不进缓存时为 None。真正的写入在 [`PendingWrite::write`]，
    /// 可以放到后台线程。
    pub fn prepare(&self, key: Key, photo: &Path, meta: &Meta, pyramid: Arc<Pyramid>) -> Option<PendingWrite> {
        self.wants(meta.format).then(|| PendingWrite {
            cache: self.clone(),
            key,
            photo: photo.to_path_buf(),
            meta: meta.clone(),
            pyramid,
        })
    }

    /// 写一条缓存（同步）。先写临时文件、刷到磁盘再改名；之后按上限删旧条目。
    pub fn store(&self, key: &Key, photo: &Path, meta: &Meta, pyramid: &Pyramid) -> Result<Stored, CacheError> {
        let started = Instant::now();
        if !self.wants(meta.format) {
            return Ok(Stored::Skipped("format"));
        }
        // 解码期间照片被改过：这份结果不一定对应现在的文件，不写
        if Key::of(photo, &key.options)?.hash != key.hash {
            return Ok(Stored::Skipped("changed"));
        }
        let plan = Plan::new(key, meta, pyramid)?;
        if plan.file_len > self.inner.max_bytes {
            return Ok(Stored::Skipped("tooLarge"));
        }
        let dir = &self.inner.dir;
        fs::create_dir_all(dir).map_err(CacheError::io("mkdir"))?;
        // 原图只读：缓存绝不写进照片所在的目录
        let canonical = fs::canonicalize(dir).map_err(CacheError::io("mkdir"))?;
        if key.photo_dir.as_deref() == Some(canonical.as_path()) {
            return Ok(Stored::Skipped("photoDir"));
        }
        let final_path = self.entry_path(key);
        let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{}.{}.{n}.{TMP_EXT}", key.hex(), std::process::id()));
        let written = (|| -> io::Result<()> {
            let file = File::options().write(true).create_new(true).open(&tmp)?;
            let mut w = BufWriter::with_capacity(1 << 20, file);
            plan.write(&mut w, pyramid)?;
            let file = w.into_inner().map_err(|e| e.into_error())?;
            // 先刷到磁盘再改名：断电后不会出现长度对、内容却是空的缓存文件
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &final_path)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(CacheError::io("write")(e));
        }
        let evicted = self.evict();
        Ok(Stored::Written { bytes: plan.file_len, elapsed: started.elapsed(), evicted })
    }

    /// 缓存条目一共多少字节（不含临时文件）。目录不存在时为 0。
    pub fn usage(&self) -> u64 {
        self.scan().map(|(entries, _)| entries.iter().map(|e| e.1).sum()).unwrap_or(0)
    }

    /// 超过上限时删最久没用的条目，顺带清掉别的进程留下的废弃临时文件。删不掉的跳过，不报错。
    pub fn evict(&self) -> Eviction {
        let _guard = self.inner.maintenance.lock().unwrap_or_else(|e| e.into_inner());
        let mut result = Eviction::default();
        let Ok((mut entries, stale)) = self.scan() else { return result };
        result.stale_temp = remove_all(&stale).0;
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        entries.sort_by_key(|e| e.2);
        for (path, len, _) in entries {
            if total <= self.inner.max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= len;
                result.removed += 1;
            } else {
                result.busy += 1;
            }
        }
        result
    }

    /// 清空缓存：删掉全部条目和废弃的临时文件。正在被映射使用的删不掉，跳过（下次再删），不报错。
    /// 只删本缓存自己命名的文件，目录里别的文件不碰。
    pub fn clear(&self) -> Eviction {
        let _guard = self.inner.maintenance.lock().unwrap_or_else(|e| e.into_inner());
        let Ok((entries, stale)) = self.scan() else { return Eviction::default() };
        let paths: Vec<PathBuf> = entries.into_iter().map(|e| e.0).collect();
        let (removed, busy) = remove_all(&paths);
        Eviction { removed, busy, stale_temp: remove_all(&stale).0 }
    }

    /// 列出条目（路径、大小、最近使用时间）和可以删的废弃临时文件
    #[allow(clippy::type_complexity)]
    fn scan(&self) -> io::Result<(Vec<(PathBuf, u64, SystemTime)>, Vec<PathBuf>)> {
        let mut entries = Vec::new();
        let mut stale = Vec::new();
        let now = SystemTime::now();
        for item in fs::read_dir(&self.inner.dir)? {
            let Ok(item) = item else { continue };
            let name = item.file_name();
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            if is_entry_name(&name) {
                entries.push((item.path(), meta.len(), modified));
            } else if let Some(pid) = tmp_owner(&name) {
                let old = now.duration_since(modified).is_ok_and(|age| age > STALE_TMP);
                let orphan = pid != std::process::id() && !crate::os::process_alive(pid);
                if old || orphan {
                    stale.push(item.path());
                }
            }
        }
        Ok((entries, stale))
    }
}

fn remove_all(paths: &[PathBuf]) -> (u32, u32) {
    let (mut removed, mut busy) = (0, 0);
    for p in paths {
        match fs::remove_file(p) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => busy += 1,
        }
    }
    (removed, busy)
}

/// 命中时把修改时间当作"最近使用时间"更新，删旧条目时按它排序。失败无所谓。
fn touch(path: &Path) {
    if let Ok(f) = File::options().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `<64 位十六进制>.sdc`
fn is_entry_name(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else { return false };
    name.strip_suffix(&format!(".{ENTRY_EXT}")).is_some_and(is_hex64)
}

/// `<64 位十六进制>.<进程号>.<序号>.sdctmp` → 进程号
fn tmp_owner(name: &OsStr) -> Option<u32> {
    let rest = name.to_str()?.strip_suffix(&format!(".{TMP_EXT}"))?;
    let mut parts = rest.split('.');
    let (hash, pid, n) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || !is_hex64(hash) || n.parse::<u64>().is_err() {
        return None;
    }
    pid.parse().ok()
}

/// 要写的一条缓存：键、照片路径（只在内存里，用来核对照片在解码期间没有变）、解码说明、照片和缩小图。
pub struct PendingWrite {
    cache: DecodeCache,
    key: Key,
    photo: PathBuf,
    meta: Meta,
    pyramid: Arc<Pyramid>,
}

impl PendingWrite {
    pub fn write(self) -> Result<Stored, CacheError> {
        self.cache.store(&self.key, &self.photo, &self.meta, &self.pyramid)
    }
}

fn layout_code(layout: SourceLayout) -> u32 {
    match layout {
        SourceLayout::Rgb16 => 1,
        SourceLayout::RgbaF32 => 2,
    }
}

fn align(v: u64, to: u64) -> u64 {
    v.div_ceil(to) * to
}

fn level_bytes(level: &Plane) -> &[u8] {
    bytemuck::cast_slice(&level.data)
}

/// 64 位校验和（四路乘法混合，内存带宽级的速度），只用来发现缩小图数据损坏
fn checksum(bytes: &[u8]) -> u64 {
    const P1: u64 = 0x9E37_79B1_85EB_CA87;
    const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
    let mut acc = [P1, P2, P1 ^ P2, !P1];
    let (chunks, rest) = bytes.as_chunks::<32>();
    for c in chunks {
        for (i, a) in acc.iter_mut().enumerate() {
            let w = u64::from_le_bytes(c[i * 8..i * 8 + 8].try_into().expect("8 字节"));
            *a = a.wrapping_add(w.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1);
        }
    }
    let mut h = acc[0].rotate_left(1) ^ acc[1].rotate_left(7) ^ acc[2].rotate_left(12) ^ acc[3].rotate_left(18);
    h ^= bytes.len() as u64;
    for &b in rest {
        h = (h ^ u64::from(b)).wrapping_mul(P1).rotate_left(11);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P1);
    h ^ (h >> 32)
}

/// 文件布局（数值一律小端）：
///
/// | 位置 | 内容 |
/// |---|---|
/// | 0 | 魔数 8 字节 |
/// | 8 | 格式版本 u32、文件头长度 u32（校验和覆盖的范围） |
/// | 16 | 版本指纹 32 字节、键 32 字节 |
/// | 80 | 文件总长 u64、整图位置 u64 |
/// | 96 | 宽 u32、高 u32、像素排列 u32（1 = 16 位 RGB，2 = 浮点 RGBA）、缩小图级数 u32、说明长度 u32 |
/// | 116 | 有无 RAW 色彩 u32、拍摄白平衡 3×f32、相机→工作空间 9×f32、有无 XYZ→相机 u32、XYZ→相机 9×f32、单色 u32 |
/// | 212 | 每级缩小图：宽 u32、高 u32、位置 u64、校验和 u64 |
/// | … | 解码说明（JSON），到文件头长度为止；然后是文件头的 SHA-256 |
/// | 按 4096 对齐 | 整图像素（与内存里的排列相同）；之后各级缩小图（按 16 字节对齐） |
struct Plan {
    header: Vec<u8>,
    source_offset: u64,
    level_offsets: Vec<u64>,
    file_len: u64,
}

impl Plan {
    fn new(key: &Key, meta: &Meta, pyramid: &Pyramid) -> Result<Self, CacheError> {
        let s = &pyramid.source;
        let json = serde_json::to_vec(meta).map_err(|_| CacheError::new("meta"))?;
        let levels = &pyramid.levels;
        if levels.len() > MAX_LEVELS {
            return Err(CacheError::new("levels"));
        }
        let header_len = FIXED + levels.len() * LEVEL_ENTRY + json.len();
        if header_len > MAX_HEADER {
            return Err(CacheError::new("meta"));
        }
        let source_offset = align(header_len as u64 + 32, PAGE);
        let mut end = source_offset + s.bytes().len() as u64;
        let mut level_offsets = Vec::with_capacity(levels.len());
        for level in levels {
            let offset = align(end, 16);
            level_offsets.push(offset);
            end = offset + level_bytes(level).len() as u64;
        }
        let file_len = end;

        let mut h = Vec::with_capacity(header_len + 32);
        h.extend_from_slice(&MAGIC);
        h.extend_from_slice(&CACHE_FORMAT.to_le_bytes());
        h.extend_from_slice(&(header_len as u32).to_le_bytes());
        h.extend_from_slice(version());
        h.extend_from_slice(&key.hash);
        h.extend_from_slice(&file_len.to_le_bytes());
        h.extend_from_slice(&source_offset.to_le_bytes());
        for v in [s.width, s.height, layout_code(s.layout), levels.len() as u32, json.len() as u32] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        put_raw(&mut h, meta.raw.as_ref());
        debug_assert_eq!(h.len(), FIXED);
        for (level, offset) in levels.iter().zip(&level_offsets) {
            h.extend_from_slice(&level.width.to_le_bytes());
            h.extend_from_slice(&level.height.to_le_bytes());
            h.extend_from_slice(&offset.to_le_bytes());
            h.extend_from_slice(&checksum(level_bytes(level)).to_le_bytes());
        }
        h.extend_from_slice(&json);
        debug_assert_eq!(h.len(), header_len);
        let sum = digest(Sha256::new_with_prefix(&h));
        h.extend_from_slice(&sum);
        Ok(Self { header: h, source_offset, level_offsets, file_len })
    }

    fn write(&self, w: &mut impl Write, pyramid: &Pyramid) -> io::Result<()> {
        let mut at = 0u64;
        let mut put = |w: &mut dyn Write, offset: u64, bytes: &[u8]| -> io::Result<()> {
            debug_assert!(offset >= at);
            let zeros = [0u8; 4096];
            let mut gap = offset - at;
            while gap > 0 {
                let n = gap.min(zeros.len() as u64) as usize;
                w.write_all(&zeros[..n])?;
                gap -= n as u64;
            }
            w.write_all(bytes)?;
            at = offset + bytes.len() as u64;
            Ok(())
        };
        put(w, 0, &self.header)?;
        put(w, self.source_offset, pyramid.source.bytes())?;
        for (level, &offset) in pyramid.levels.iter().zip(&self.level_offsets) {
            put(w, offset, level_bytes(level))?;
        }
        debug_assert_eq!(at, self.file_len);
        Ok(())
    }
}

fn put_raw(h: &mut Vec<u8>, raw: Option<&RawColor>) {
    let f = |h: &mut Vec<u8>, v: f32| h.extend_from_slice(&v.to_bits().to_le_bytes());
    let u = |h: &mut Vec<u8>, v: u32| h.extend_from_slice(&v.to_le_bytes());
    let empty = RawColor::default();
    let r = raw.unwrap_or(&empty);
    u(h, u32::from(raw.is_some()));
    r.as_shot_mul.iter().for_each(|&v| f(h, v));
    r.cam_to_working.iter().flatten().for_each(|&v| f(h, v));
    u(h, u32::from(r.xyz_to_cam.is_some()));
    r.xyz_to_cam.unwrap_or_default().iter().flatten().for_each(|&v| f(h, v));
    u(h, u32::from(r.monochrome));
}

/// 按位置读小端数值
struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], CacheError> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len()).ok_or(CacheError::new("badHeader"))?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, CacheError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 字节")))
    }
    fn u64(&mut self) -> Result<u64, CacheError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 字节")))
    }
    fn f32(&mut self) -> Result<f32, CacheError> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn mat(&mut self) -> Result<[[f32; 3]; 3], CacheError> {
        let mut m = [[0.0; 3]; 3];
        for v in m.iter_mut().flatten() {
            *v = self.f32()?;
        }
        Ok(m)
    }
    fn flag(&mut self) -> Result<bool, CacheError> {
        match self.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CacheError::new("badHeader")),
        }
    }
}

/// 核对并取出缓存内容。任何一项不对都返回错误，不会返回半对的结果。
fn parse(map: Mapping, key: &Key) -> Result<Cached, CacheError> {
    let map = Arc::new(map);
    let b = map.bytes();
    let bad = CacheError::new;
    if b.len() < FIXED + 32 {
        return Err(bad("truncated"));
    }
    if b[..8] != MAGIC {
        return Err(bad("badMagic"));
    }
    let mut r = Reader { b, at: 8 };
    if r.u32()? != CACHE_FORMAT {
        return Err(bad("version"));
    }
    let header_len = r.u32()? as usize;
    if !(FIXED..=MAX_HEADER).contains(&header_len) {
        return Err(bad("badHeader"));
    }
    if header_len + 32 > b.len() {
        return Err(bad("truncated"));
    }
    if digest(Sha256::new_with_prefix(&b[..header_len])) != b[header_len..header_len + 32] {
        return Err(bad("checksum"));
    }
    // 下面读的都在已经核对过的文件头里
    let mut r = Reader { b: &b[..header_len], at: 16 };
    if r.take(32)? != version() {
        return Err(bad("version"));
    }
    if r.take(32)? != key.hash {
        return Err(bad("wrongKey"));
    }
    let file_len = r.u64()?;
    if file_len != b.len() as u64 {
        return Err(bad("truncated"));
    }
    let source_offset = r.u64()?;
    let (width, height) = (r.u32()?, r.u32()?);
    let layout = match r.u32()? {
        1 => SourceLayout::Rgb16,
        2 => SourceLayout::RgbaF32,
        _ => return Err(bad("badHeader")),
    };
    let level_count = r.u32()? as usize;
    let meta_len = r.u32()? as usize;
    let has_raw = r.flag()?;
    let as_shot_mul = [r.f32()?, r.f32()?, r.f32()?];
    let cam_to_working = r.mat()?;
    let has_xyz = r.flag()?;
    let xyz = r.mat()?;
    let monochrome = r.flag()?;
    let raw =
        has_raw.then_some(RawColor { as_shot_mul, cam_to_working, xyz_to_cam: has_xyz.then_some(xyz), monochrome });
    if level_count > MAX_LEVELS || FIXED + level_count * LEVEL_ENTRY + meta_len != header_len {
        return Err(bad("badHeader"));
    }

    // 缩小图的级数和尺寸必须正是 Pyramid::build 对这个尺寸会建出的
    let expected: Vec<(u32, u32)> = PYRAMID_LEVELS
        .iter()
        .filter(|&&edge| width.max(height) > edge)
        .map(|&edge| shimmer_core::fit_size(width, height, edge))
        .collect();
    if expected.len() != level_count {
        return Err(bad("badLevels"));
    }
    let mut level_specs = Vec::with_capacity(level_count);
    for &(ew, eh) in &expected {
        let (w, h, offset, sum) = (r.u32()?, r.u32()?, r.u64()?, r.u64()?);
        if (w, h) != (ew, eh) {
            return Err(bad("badLevels"));
        }
        level_specs.push((w, h, offset, sum));
    }
    let mut meta: Meta = serde_json::from_slice(r.take(meta_len)?).map_err(|_| bad("badMeta"))?;
    // 色彩信息用二进制里逐位保存的值（JSON 里的浮点数读回来不保证逐位相同）
    meta.raw = raw;
    // 和解码结果一样截短（写进去的本来就截短过，这里防的是被改过的文件）
    crate::decoder::sanitize_meta(&mut meta);

    let range = |offset: u64, len: u64| -> Result<std::ops::Range<usize>, CacheError> {
        let end = offset.checked_add(len).filter(|&e| e <= file_len).ok_or(bad("truncated"))?;
        Ok(offset as usize..end as usize)
    };
    let source_len = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|n| n.checked_mul(layout.bytes_per_pixel() as u64))
        .ok_or(bad("badHeader"))?;
    if source_offset % PAGE != 0 || source_offset < header_len as u64 + 32 {
        return Err(bad("badHeader"));
    }
    let source_range = range(source_offset, source_len)?;

    let mut levels = Vec::with_capacity(level_count);
    for (w, h, offset, sum) in level_specs {
        let bytes = &b[range(offset, u64::from(w) * u64::from(h) * 16)?];
        if checksum(bytes) != sum {
            return Err(bad("checksum"));
        }
        let pixels: &[[f32; 4]] = bytemuck::try_cast_slice(bytes).map_err(|_| bad("badLevels"))?;
        let mut data = Vec::new();
        data.try_reserve_exact(pixels.len()).map_err(|_| bad("memory"))?;
        data.extend_from_slice(pixels);
        levels.push(Plane { width: w, height: h, data });
    }

    let pixels: Arc<dyn PixelBytes> = Arc::new(Mapped { start: source_range.start, end: source_range.end, map });
    let source =
        SourceImage::new(width, height, layout, crate::source_color(&meta), pixels).map_err(|_| bad("badSource"))?;
    Ok(Cached { meta, pyramid: Pyramid { source: Arc::new(source), levels }, bytes: file_len })
}

/// 缓存文件里整图像素那一段（只读映射）
struct Mapped {
    map: Arc<Mapping>,
    start: usize,
    end: usize,
}

impl PixelBytes for Mapped {
    fn bytes(&self) -> &[u8] {
        &self.map.bytes()[self.start..self.end]
    }
}

/// 整个文件的只读映射。映射建好之后文件句柄就关了；我们自己从不原地改缓存文件（只写新文件再改名），
/// 所以映射着的内容不会变。
struct Mapping {
    ptr: *const u8,
    len: usize,
}

// 只读的一段内存
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

#[cfg(windows)]
mod imp {
    use super::Mapping;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
    };

    impl Mapping {
        pub(super) fn new(file: &File, len: u64) -> io::Result<Self> {
            let len = usize::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            if len == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let section = unsafe {
                CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null())
            };
            if section.is_null() {
                return Err(io::Error::last_os_error());
            }
            let view = unsafe { MapViewOfFile(section, FILE_MAP_READ, 0, 0, len) };
            let error = io::Error::last_os_error();
            // 映射视图会自己引用这个对象，句柄可以先关
            unsafe { CloseHandle(section) };
            if view.Value.is_null() {
                return Err(error);
            }
            Ok(Self { ptr: view.Value.cast(), len })
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr.cast_mut().cast() }) };
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::Mapping;
    use std::fs::File;
    use std::io;
    use std::os::unix::io::AsRawFd;

    impl Mapping {
        pub(super) fn new(file: &File, len: u64) -> io::Result<Self> {
            let len = usize::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            if len == 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let ptr = unsafe {
                libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0)
            };
            if ptr == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { ptr: ptr.cast_const().cast(), len })
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe { libc::munmap(self.ptr.cast_mut().cast(), self.len) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 文件名的格式() {
        let h = "0123456789abcdef".repeat(4);
        assert!(is_entry_name(OsStr::new(&format!("{h}.sdc"))));
        assert!(!is_entry_name(OsStr::new(&format!("{}.sdc", h.to_uppercase()))));
        assert!(!is_entry_name(OsStr::new("photo.sdc")));
        assert!(!is_entry_name(OsStr::new(&format!("{h}.sdc.bak"))));
        assert_eq!(tmp_owner(OsStr::new(&format!("{h}.1234.7.sdctmp"))), Some(1234));
        assert_eq!(tmp_owner(OsStr::new(&format!("{h}.x.7.sdctmp"))), None);
        assert_eq!(tmp_owner(OsStr::new("a.1.2.sdctmp")), None);
    }

    #[test]
    fn 校验和能发现改动() {
        let data: Vec<u8> = (0..100_003u32).map(|i| (i.wrapping_mul(31) >> 3) as u8).collect();
        let base = checksum(&data);
        assert_eq!(base, checksum(&data));
        for i in [0, 7, 31, 32, 50_000, 100_002] {
            let mut d = data.clone();
            d[i] ^= 1;
            assert_ne!(checksum(&d), base, "{i}");
        }
        assert_ne!(checksum(&data[..100_000]), checksum(&data[..99_999]));
    }

    #[test]
    fn 版本指纹稳定() {
        assert_eq!(version(), version());
        assert_eq!(pyramid_probe(), pyramid_probe());
    }
}
