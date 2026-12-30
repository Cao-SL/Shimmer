//! 原图的本机副本（`IO-20261216-01` 第二段）：照片在网络位置或移动盘上时，打开之前先整个复制到本机缓存，
//! 之后解码、出图、导出都用副本，那个位置断了也不影响。
//!
//! - 放在缓存目录的 `originals/v1/` 下，文件名是 `<快速哈希>-<大小>-<原图的修改时间>-<随机编号>.orig`，
//!   不带原来的名字和路径；随时可以整个删掉重来。每次复制都是一个新名字，所以晚到的删除不会删错。
//! - 快速哈希只看头尾，看不出"大小没变、只改了中间"：原图够得着时修改时间也要相同才用（[`Originals::get`]），
//!   不同就重新复制；够不着时用修改时间最晚的一份（[`Originals::get_any`]）。
//! - 不要了的（[`Originals::discard`]）马上不再给人；还有人在用时文件留着，最后一处放手才删。
//! - 复制：边读边算完整哈希，写进临时文件、落盘，再把副本读一遍核对完整哈希，最后改名换上。
//!   原图在复制期间被改（大小或修改时间变了）时丢掉重来一次；中途断开、取消不留半截文件。
//! - 上限：超过时删最久没用的（副本自己的修改时间就是最近使用时间，所以没有单独的索引文件，
//!   程序异常退出后照目录里的内容重建）；正在用的（[`Lease`] 还在）不删。上限为 0 时不复制。
//! - 缓存这一侧出的问题（盘满、写不进去、放不下）都不算打不开照片：返回 None，由调用方直接读原图。
//!   原图那一侧出的问题照实返回错误分类。
//! - 本机硬盘上的照片不复制（[`Originals::wants`]）。
use crate::{
    backend::{RawKind, WriteHandle},
    error::{ErrorKind, IoError, Op},
    fingerprint::{Fingerprint, QuickHasher},
    fs::{Fs, Opts, TEMP_SUFFIX},
    ids,
    location::{RootKind, SourcePath, WritablePath, WritableRoot},
    task::CancelToken,
    time::rfc3339,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime},
};
use twox_hash::XxHash3_128;

/// 默认上限 20 GB（讨论稿第 9 节，负责人已确认）。
pub const DEFAULT_MAX_BYTES: u64 = 20 << 30;
const DIR: &str = "originals";
const VERSION: &str = "v1";
const EXT: &str = "orig";
/// 没写完的临时文件留多久才算废弃
const STALE_TEMP: Duration = Duration::from_secs(24 * 3600);
/// 等别处把同一张照片复制完时，隔多久看一次有没有取消
const POLL: Duration = Duration::from_millis(30);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy)]
struct Entry {
    size: u64,
    used: SystemTime,
}

#[derive(Default)]
struct State {
    /// 副本的文件名 → 大小、最近使用时间。None：还没看过目录
    entries: Option<HashMap<String, Entry>>,
    /// 正在用的副本和用它的处数
    in_use: HashMap<String, usize>,
    /// 正在复制的照片，同一张只复制一份
    copying: HashMap<PathBuf, Arc<Mutex<()>>>,
    max_bytes: u64,
    /// 正在复制、已经占了位置的字节数
    reserved: u64,
}

struct Inner {
    fs: Fs,
    root: WritableRoot,
    state: Mutex<State>,
}

/// 原图的本机缓存。可以克隆（共用同一份状态）。
#[derive(Clone)]
pub struct Originals(Arc<Inner>);

/// 占用情况。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OriginalsUsage {
    pub files: usize,
    pub bytes: u64,
}

/// 一份正在用的副本：还拿着它时不会被淘汰、不会被清空。
pub struct Lease {
    owner: Arc<Inner>,
    name: String,
    path: WritablePath,
    size: u64,
    modified: String,
}

impl Lease {
    /// 副本的位置（只拿来读）。
    pub fn path(&self) -> &WritablePath {
        &self.path
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    /// 复制时原图的修改时间（和指纹里的写法一样）。
    pub fn modified(&self) -> &str {
        &self.modified
    }
    /// 读到的内容是不是这份副本该有的（比较大小和头尾的快速哈希；整个文件的哈希在复制时核对过）。
    pub fn holds(&self, data: &[u8]) -> bool {
        data.len() as u64 == self.size && self.name.starts_with(&crate::fingerprint::quick_hash_of(data))
    }
}

/// 又多一处在用同一份副本。
impl Clone for Lease {
    fn clone(&self) -> Self {
        *lock(&self.owner.state).in_use.entry(self.name.clone()).or_default() += 1;
        Self {
            owner: self.owner.clone(),
            name: self.name.clone(),
            path: self.path.clone(),
            size: self.size,
            modified: self.modified.clone(),
        }
    }
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lease({} 字节)", self.size)
    }
}

/// 最后一处放手时，已经不在记录里的（不要了的）才真的删掉。
impl Drop for Lease {
    fn drop(&mut self) {
        let unwanted = {
            let mut st = lock(&self.owner.state);
            let Some(n) = st.in_use.get_mut(&self.name) else { return };
            *n -= 1;
            if *n > 0 {
                return;
            }
            st.in_use.remove(&self.name);
            !st.entries.as_ref().is_some_and(|e| e.contains_key(&self.name))
        };
        if unwanted {
            // 名字不会再用，不等它删完也不会删错
            drop(self.owner.fs.remove_file(&self.path, Opts::default()));
        }
    }
}

/// 复制时出的问题在哪一侧。
enum Fail {
    /// 原图读不了：照实告诉用户
    Source(IoError),
    /// 复制期间原图变了
    Changed(IoError),
    /// 本机缓存写不了：改为直接读原图
    Cache(IoError),
}

/// 文件名里修改时间之前的部分：同样大小、同样头尾的副本都一样。
fn prefix_of(quick_hash: &str, size: u64) -> String {
    format!("{quick_hash}-{size:x}-")
}

fn new_name(quick_hash: &str, size: u64, modified: &str) -> String {
    let digits: String = modified.chars().filter(char::is_ascii_digit).collect();
    format!("{}{digits}-{}.{EXT}", prefix_of(quick_hash, size), ids::short_random_id())
}

/// 从文件名取出原图的修改时间，还原成指纹里的写法；不是副本的文件名时为 None。
fn modified_of(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.strip_suffix(&format!(".{EXT}"))?.split('-').collect();
    let [hash, size, t, id] = parts[..] else { return None };
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    if hash.len() != 32 || !hex(hash) || !hex(size) || id.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match t.len() {
        // 原图没有修改时间
        0 => Some(String::new()),
        17 => Some(format!(
            "{}-{}-{}T{}:{}:{}.{}Z",
            &t[..4],
            &t[4..6],
            &t[6..8],
            &t[8..10],
            &t[10..12],
            &t[12..14],
            &t[14..]
        )),
        _ => None,
    }
}

impl Originals {
    /// `root` 必须是缓存目录。
    pub fn new(fs: Fs, root: WritableRoot, max_bytes: u64) -> Result<Self, IoError> {
        if root.kind() != RootKind::Cache {
            let at = Some(root.path().to_path_buf());
            return Err(IoError::new(ErrorKind::Other, Op::Write, at, "原图副本只能放在缓存目录"));
        }
        fs.own_dir(root.path());
        Ok(Self(Arc::new(Inner { fs, root, state: Mutex::new(State { max_bytes, ..State::default() }) })))
    }

    pub fn max_bytes(&self) -> u64 {
        lock(&self.0.state).max_bytes
    }

    /// 改上限；放不下的马上淘汰。0 表示不再复制（已有的副本也删掉，正在用的除外）。
    pub fn set_max_bytes(&self, max_bytes: u64) {
        lock(&self.0.state).max_bytes = max_bytes;
        self.make_room(0);
    }

    /// 这张照片要不要先复制到本机：在可能断开的位置上，而且没有关掉。
    pub fn wants(&self, src: &SourcePath) -> bool {
        self.max_bytes() > 0 && self.0.fs.location_kind(src.as_path()).may_disconnect()
    }

    fn dir(&self) -> Result<WritablePath, IoError> {
        self.0.root.join(Path::new(DIR).join(VERSION))
    }

    /// 第一次用时按目录里的内容建立记录，顺手清掉很久以前没写完的临时文件（新的可能是另一个浮光正在写的）。
    fn ensure_loaded(&self) {
        if lock(&self.0.state).entries.is_some() {
            return;
        }
        let mut found = HashMap::new();
        if let Ok(dir) = self.dir()
            && let Ok(items) = self.0.fs.list_dir(&dir, Opts::default()).wait()
        {
            let only_here = WritableRoot::cache(dir.as_path());
            let _ = self.0.fs.cleanup_temp_files(&only_here, STALE_TEMP, Opts::default()).wait();
            for e in items.into_iter().filter(|e| e.kind == RawKind::File) {
                let name = e.name.to_string_lossy().into_owned();
                if modified_of(&name).is_some() {
                    let used = e.modified.unwrap_or(SystemTime::UNIX_EPOCH);
                    found.insert(name, Entry { size: e.size.unwrap_or(0), used });
                }
            }
        }
        lock(&self.0.state).entries.get_or_insert(found);
    }

    /// 占住一份副本。要拿着状态的锁，和"查到有这一份"或"登记这一份"在同一次里做：中间放开锁就可能被淘汰。
    fn lease(&self, st: &mut State, name: String, path: WritablePath, size: u64, modified: String) -> Lease {
        *st.in_use.entry(name.clone()).or_default() += 1;
        Lease { owner: self.0.clone(), name, path, size, modified }
    }

    /// 已有的副本，要求复制时原图的修改时间就是 `fp` 里的。没有时为 None。不碰原图。
    /// 指纹还没算出快速哈希时也是 None。
    pub fn get(&self, fp: &Fingerprint) -> Option<Lease> {
        self.find(fp, Some(&fp.modified_at))
    }

    /// 原图够不着时用：大小和快速哈希相同就给，不看修改时间；有几份时给修改时间最晚的。
    pub fn get_any(&self, fp: &Fingerprint) -> Option<Lease> {
        self.find(fp, None)
    }

    fn find(&self, fp: &Fingerprint, modified: Option<&str>) -> Option<Lease> {
        if crate::fingerprint::is_pending(fp) {
            return None;
        }
        self.ensure_loaded();
        let dir = self.dir().ok()?;
        let prefix = prefix_of(&fp.quick_hash, fp.size);
        let lease = {
            let mut st = lock(&self.0.state);
            let same = st.entries.iter().flatten().filter(|(n, _)| n.starts_with(&prefix));
            let (time, _, name) = same
                .filter_map(|(n, e)| Some((modified_of(n)?, e.used, n.clone())))
                .filter(|(t, ..)| modified.is_none_or(|m| m == t))
                .max()?;
            let path = dir.join(&name).ok()?;
            self.lease(&mut st, name, path, fp.size, time)
        };
        match self.0.fs.metadata(&lease.path, Opts::default()).wait() {
            Ok(m) if m.size == fp.size => {
                self.touch(&lease);
                Some(lease)
            }
            // 被人从外面删掉或改了
            _ => {
                self.discard(lease);
                None
            }
        }
    }

    fn touch(&self, lease: &Lease) {
        let now = SystemTime::now();
        if let Some(e) = lock(&self.0.state).entries.as_mut().and_then(|e| e.get_mut(&lease.name)) {
            e.used = now;
        }
        let path = lease.path.as_path().to_path_buf();
        // 只影响下次启动以后的淘汰次序，不等结果
        drop(self.0.fs.run(Op::Write, Some(path.clone()), Opts::default(), move |i, _| {
            i.check_not_protected(Op::Write, &path)?;
            i.backend.set_modified(&path, now).map_err(|e| i.err(Op::Write, &path, &e))
        }));
    }

    /// 这份副本的内容不对：不再给人用，下次重新复制。文件等所有在用的地方都放手后再删。
    pub fn discard(&self, lease: Lease) {
        if let Some(e) = lock(&self.0.state).entries.as_mut() {
            e.remove(&lease.name);
        }
    }

    /// 把原图复制到本机，已经有副本时直接给。`fp` 是刚看到的指纹；`progress` 收到（已复制，总共）的字节数。
    ///
    /// 返回 None：本机缓存放不下或写不了，请直接读原图。返回错误：原图读不了，或取消了。
    /// 期限按每一块算（访问层的默认期限）：慢但在往前走的不算超时。
    pub fn fetch(
        &self,
        src: &SourcePath,
        fp: &Fingerprint,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Option<Lease>, IoError> {
        self.ensure_loaded();
        // 从这里起它就是照片：哪怕还没有随文件夹登记过，也不许往上写
        self.0.fs.protect_source(src);
        let gate = lock(&self.0.state).copying.entry(src.as_path().to_path_buf()).or_default().clone();
        let result = (|| {
            let _turn = loop {
                if let Ok(g) = gate.try_lock() {
                    break g;
                }
                if cancel.is_cancelled() {
                    let at = Some(src.as_path().to_path_buf());
                    return Err(IoError::new(ErrorKind::Cancelled, Op::Read, at, "调用方取消"));
                }
                std::thread::sleep(POLL);
            };
            if let Some(l) = self.get(fp) {
                return Ok(Some(l));
            }
            let mut again = true;
            loop {
                match self.copy(src, cancel, progress) {
                    Ok(l) => return Ok(l),
                    Err(Fail::Changed(_)) if again => again = false,
                    Err(Fail::Source(e) | Fail::Changed(e)) => return Err(e),
                    Err(Fail::Cache(e)) if e.kind() == ErrorKind::Cancelled => return Err(e),
                    Err(Fail::Cache(e)) => {
                        log::warn!("原图复制不到本机缓存，改为直接读原来的位置：{e}");
                        return Ok(None);
                    }
                }
            }
        })();
        let mut st = lock(&self.0.state);
        drop(gate);
        st.copying.retain(|_, g| Arc::strong_count(g) > 1);
        result
    }

    fn copy(
        &self,
        src: &SourcePath,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Option<Lease>, Fail> {
        let fs = &self.0.fs;
        let o = || Opts::default().cancel(cancel);
        let mut input = fs.open_stream(src, o()).map_err(Fail::Source)?;
        let size = input.size();
        progress(0, size);
        if size == 0 || !self.make_room(size) {
            return Ok(None);
        }
        let _room = Reserved(&self.0, size);
        let dir = self.dir().map_err(Fail::Cache)?;
        fs.create_dir_all(&dir, o()).wait().map_err(Fail::Cache)?;
        let tmp = dir.join(format!(".copy.{}{TEMP_SUFFIX}", ids::short_random_id())).map_err(Fail::Cache)?;
        let out = Output::create(fs, &tmp, o()).map_err(Fail::Cache)?;
        let r = (|| {
            let (mut quick, mut full) = (QuickHasher::new(size), XxHash3_128::new());
            let mut cache_side = false;
            let read = input.read_to(&mut |at, data| {
                quick.update(at, data);
                full.write(data);
                out.write(at, data.to_vec(), o()).inspect_err(|_| cache_side = true)?;
                progress(at + data.len() as u64, size);
                Ok(())
            });
            read.map_err(|e| match e.kind() {
                _ if cache_side => Fail::Cache(e),
                ErrorKind::Corrupt => Fail::Changed(e),
                _ => Fail::Source(e),
            })?;
            out.finish(o()).map_err(Fail::Cache)?;
            let after = fs.metadata(src, o()).wait().map_err(Fail::Source)?;
            if after.size != size || after.modified != input.modified() {
                let at = Some(src.as_path().to_path_buf());
                return Err(Fail::Changed(IoError::new(ErrorKind::Busy, Op::Read, at, "复制期间照片被改写")));
            }
            // 把副本读一遍，和读原图时算的完整哈希核对
            let mut check = XxHash3_128::new();
            let mut copy = fs.open_stream(&tmp, o()).map_err(Fail::Cache)?;
            copy.read_to(&mut |_, data| {
                check.write(data);
                Ok(())
            })
            .map_err(Fail::Cache)?;
            drop(copy);
            if check.finish_128() != full.finish_128() {
                let at = Some(tmp.as_path().to_path_buf());
                return Err(Fail::Cache(IoError::new(ErrorKind::Corrupt, Op::Read, at, "副本和原图不同")));
            }
            let modified = input.modified().map(rfc3339).unwrap_or_default();
            let name = new_name(&quick.finish(), size, &modified);
            let path = dir.join(&name).map_err(Fail::Cache)?;
            fs.rename(&tmp, &path, o()).wait().map_err(Fail::Cache)?;
            Ok((name, path, modified))
        })();
        match r {
            Ok((name, path, modified)) => {
                let entry = Entry { size, used: SystemTime::now() };
                let mut st = lock(&self.0.state);
                st.entries.get_or_insert_default().insert(name.clone(), entry);
                Ok(Some(self.lease(&mut st, name, path, size, modified)))
            }
            Err(e) => {
                out.close();
                let _ = fs.remove_file(&tmp, Opts::default()).wait();
                Err(e)
            }
        }
    }

    /// 腾出 `size` 字节并占住：删最久没用的，正在用的不删。放不下时返回 false。
    fn make_room(&self, size: u64) -> bool {
        self.ensure_loaded();
        let mut remove = Vec::new();
        let ok = {
            let mut guard = lock(&self.0.state);
            let st = &mut *guard;
            let entries = st.entries.get_or_insert_default();
            let mut total: u64 = entries.values().map(|e| e.size).sum::<u64>() + st.reserved;
            let kept: u64 = entries.iter().filter(|(n, _)| st.in_use.contains_key(*n)).map(|(_, e)| e.size).sum();
            // 把别的全删了也放不下，就一张也不删
            if size > 0 && kept + st.reserved + size > st.max_bytes {
                return false;
            }
            let mut old: Vec<(String, Entry)> =
                entries.iter().filter(|(n, _)| !st.in_use.contains_key(*n)).map(|(n, e)| (n.clone(), *e)).collect();
            old.sort_by_key(|(_, e)| e.used);
            for (name, e) in old {
                if total + size <= st.max_bytes {
                    break;
                }
                total -= e.size;
                entries.remove(&name);
                remove.push(name);
            }
            if size > 0 {
                st.reserved += size;
            }
            true
        };
        self.remove(&remove);
        ok
    }

    fn remove(&self, names: &[String]) {
        let Ok(dir) = self.dir() else { return };
        for name in names {
            if let Ok(p) = dir.join(name)
                && let Err(e) = self.0.fs.remove_file(&p, Opts::default()).wait()
                && e.kind() != ErrorKind::NotFound
            {
                log::warn!("原图副本删不掉：{e}");
            }
        }
        if !names.is_empty() {
            log::info!("原图缓存：淘汰 {} 个副本", names.len());
        }
    }

    pub fn usage(&self) -> OriginalsUsage {
        self.ensure_loaded();
        let st = lock(&self.0.state);
        let all = st.entries.iter().flatten();
        all.fold(OriginalsUsage::default(), |u, (_, e)| OriginalsUsage { files: u.files + 1, bytes: u.bytes + e.size })
    }

    /// 清空：全部删掉，正在用的除外。返回剩下的。
    pub fn clear(&self) -> OriginalsUsage {
        self.ensure_loaded();
        let names: Vec<String> = {
            let mut guard = lock(&self.0.state);
            let st = &mut *guard;
            let entries = st.entries.get_or_insert_default();
            let names: Vec<String> = entries.keys().filter(|n| !st.in_use.contains_key(*n)).cloned().collect();
            names.iter().for_each(|n| _ = entries.remove(n));
            names
        };
        self.remove(&names);
        self.usage()
    }
}

/// 复制期间占着的位置
struct Reserved<'a>(&'a Inner, u64);

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).reserved -= self.1;
    }
}

/// 正在写的副本。
struct Output {
    fs: Fs,
    path: PathBuf,
    handle: Arc<Mutex<Option<Box<dyn WriteHandle>>>>,
}

impl Output {
    fn create(fs: &Fs, tmp: &WritablePath, o: Opts) -> Result<Self, IoError> {
        let handle: Arc<Mutex<Option<Box<dyn WriteHandle>>>> = Arc::default();
        let (slot, path) = (handle.clone(), tmp.as_path().to_path_buf());
        fs.run(Op::Write, Some(path.clone()), o, move |i, _| {
            i.check_not_protected(Op::Write, &path)?;
            let h = i.backend.create_write(&path).map_err(|e| i.err(Op::Write, &path, &e))?;
            *lock(&slot) = Some(h);
            Ok(())
        })
        .wait()?;
        Ok(Self { fs: fs.clone(), path: tmp.as_path().to_path_buf(), handle })
    }

    fn with(
        &self,
        o: Opts,
        f: impl FnOnce(&mut dyn WriteHandle) -> std::io::Result<()> + Send + 'static,
    ) -> Result<(), IoError> {
        let (handle, path) = (self.handle.clone(), self.path.clone());
        self.fs
            .run(Op::Write, Some(self.path.clone()), o, move |i, _| {
                let mut slot = lock(&handle);
                let h = slot
                    .as_mut()
                    .ok_or_else(|| IoError::new(ErrorKind::Other, Op::Write, Some(path.clone()), "副本已经关闭"))?;
                f(&mut **h).map_err(|e| i.err(Op::Write, &path, &e))
            })
            .wait()
    }

    fn write(&self, at: u64, data: Vec<u8>, o: Opts) -> Result<(), IoError> {
        self.with(o, move |h| h.write_at(at, &data))
    }

    /// 落盘并关闭。
    fn finish(&self, o: Opts) -> Result<(), IoError> {
        let r = self.with(o.timeout(Duration::from_secs(60)), |h| h.sync());
        self.close();
        r
    }

    /// 关掉文件（卡在写入里时不等它）。
    fn close(&self) {
        if let Ok(mut h) = self.handle.try_lock() {
            *h = None;
        }
    }
}
