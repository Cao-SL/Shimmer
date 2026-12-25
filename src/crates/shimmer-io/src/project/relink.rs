//! 整批重新关联（`IO-20261216-01` 第三段）：照片文件夹改了名、挪了地方或盘符变了，用户指出新的文件夹，按指纹自动配对。
//!
//! 一次只换一个文件夹（**原来的文件夹**）。照片来自几个文件夹时（散图），各个文件夹分开配，配上最多的那个就是用户要换的；
//! 别的文件夹里的照片哪怕现在离线，路径、来源、状态也一律不动：它们可能只是在一个暂时断开的共享目录上。
//! 参加的是照片文件夹里的全部照片；散图是那个文件夹里现在找不到的。每张这样找：
//! 1. 新文件夹里同名的文件（不分大小写），指纹认得出是同一张 → 配上；
//! 2. 没有同名的、或同名的内容不一样：在剩下的文件里找大小和指纹都相同的（换过名字）→ 配上；
//! 3. 有同名的但内容变了 → **不套用原来的修改**：新文件以后作为新照片出现，原来那一条留着，修改还在；
//! 4. 都没有 → 没找到，修改还在；路径改到新文件夹下，以后补进来能接上。
//!
//! 分两步：[`Project::plan_relink`] 只核对、给出报告，什么都不改；用户看过、确认了，才由 [`Project::apply_relink`] 改。
//! 一张都配不上时没有可改的（多半是选错了文件夹）。只读新文件夹，不写。
use super::{
    PhotoEntry, PhotoStatus, Project, ProjectError, ProjectErrorCode, is_package, merge_fingerprint, path_key,
};
use crate::{
    CancelToken, ErrorKind, Fingerprint, Fs, IoError, Op, Opts, ScanEvent, ScanOptions, SourcePath,
    fingerprint::PhotoState, scan::EntryKind,
};
use serde::Serialize;
use shimmer_contract::project::PhotoSourceKind;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

/// 重新关联的核对结果。名字给界面列出来，不写日志。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelinkReport {
    /// 参加配对的照片数
    pub total: usize,
    pub matched: usize,
    /// 同名但内容变了的
    pub changed: Vec<String>,
    /// 新文件夹里没有的
    pub missing: Vec<String>,
    /// 有同名的文件，但现在读不了（没有权限、被占用），没法核对
    pub unreadable: Vec<String>,
    /// 已经照着改了。只是核对过、还没确认时为 false
    pub applied: bool,
}

/// 核对好了、等用户确认的一次重新关联。丢掉它就是不改。
pub struct RelinkPlan {
    folder: SourcePath,
    /// 被换掉的文件夹（[`path_key`]）
    from: String,
    items: Vec<(PhotoEntry, Outcome)>,
    report: RelinkReport,
}

impl RelinkPlan {
    pub fn report(&self) -> &RelinkReport {
        &self.report
    }
}

/// 原来在同一个文件夹里、参加配对的照片。
struct Group {
    /// 原来的文件夹（[`path_key`]）
    folder: String,
    photos: Vec<PhotoEntry>,
    all_offline: bool,
}

/// 这一组像不像用户要换的那个文件夹，大的更像：配上了没有、是不是别的文件夹、是不是都离线、配上几张。
type Rank = (bool, bool, bool, usize);

struct Found {
    path: PathBuf,
    size: Option<u64>,
}

enum Outcome {
    Matched { path: PathBuf, now: Option<Fingerprint> },
    Changed,
    Unreadable,
    Missing,
}

fn name_key(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// 列出新文件夹里的照片（只这一层）。
fn list(fs: &Fs, dir: &SourcePath, cancel: &CancelToken) -> Result<Vec<Found>, IoError> {
    let mut scan = fs.scan_folder(dir, ScanOptions::default());
    let mut found = Vec::new();
    loop {
        if cancel.is_cancelled() {
            scan.control().cancel();
            return Err(IoError::new(ErrorKind::Cancelled, Op::ListDir, None, ""));
        }
        match scan.next_event(Duration::from_millis(100)) {
            None => {}
            Some(ScanEvent::Batch(entries)) => found.extend(
                entries
                    .into_iter()
                    .filter(|e| matches!(e.kind, EntryKind::Photo { .. }))
                    .map(|e| Found { path: e.path, size: e.size }),
            ),
            Some(ScanEvent::Finished { .. }) => return Ok(found),
            Some(ScanEvent::Failed(e)) => return Err(e),
            Some(ScanEvent::Cancelled) => return Err(IoError::new(ErrorKind::Cancelled, Op::ListDir, None, "")),
        }
    }
}

/// 给每张照片找新位置，见模块说明。`progress` 收到核对过的张数。
fn pair_up(
    fs: &Fs,
    photos: &[PhotoEntry],
    found: &[Found],
    cancel: &CancelToken,
    progress: &mut dyn FnMut(usize),
) -> Result<Vec<Outcome>, IoError> {
    let opts = || Opts::default().cancel(cancel);
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, f) in found.iter().enumerate() {
        by_name.entry(name_key(&f.path)).or_default().push(i);
    }
    let mut used: HashSet<usize> = HashSet::new();
    let mut out = Vec::with_capacity(photos.len());
    for (n, p) in photos.iter().enumerate() {
        progress(n);
        let old = Path::new(&p.path);
        let mut result = Outcome::Missing;
        // 只差大小写的同名文件里，写法完全相同的先看
        let mut same_name = by_name.get(&name_key(old)).cloned().unwrap_or_default();
        same_name.sort_by_key(|&i| found[i].path.file_name() != old.file_name());
        for i in same_name.into_iter().filter(|i| !used.contains(i)).collect::<Vec<_>>() {
            let f = &found[i];
            // 列目录时已经看到大小不一样，不用再读内容
            if f.size.is_some_and(|s| s != p.fingerprint.size) {
                result = Outcome::Changed;
                continue;
            }
            let check = fs.check_photo(&SourcePath::new(&f.path), &p.fingerprint, opts()).wait()?;
            match check.state {
                PhotoState::Online { .. } => {
                    used.insert(i);
                    result = Outcome::Matched { path: f.path.clone(), now: check.current };
                    break;
                }
                PhotoState::Replaced => result = Outcome::Changed,
                PhotoState::Unreadable { .. } => result = Outcome::Unreadable,
                // 刚列到又不见了
                PhotoState::Offline { reason: ErrorKind::NotFound } => {}
                PhotoState::Offline { reason } => {
                    return Err(IoError::new(reason, Op::Fingerprint, Some(f.path.clone()), ""));
                }
            }
        }
        out.push(result);
    }
    // 换过名字的：大小相同的才读
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, f) in found.iter().enumerate().filter(|(i, _)| !used.contains(i)) {
        by_size.entry(f.size.unwrap_or(0)).or_default().push(i);
    }
    let mut hashes: HashMap<usize, Option<Fingerprint>> = HashMap::new();
    for (p, result) in photos.iter().zip(&mut out) {
        if matches!(result, Outcome::Matched { .. }) || crate::fingerprint::is_pending(&p.fingerprint) {
            continue;
        }
        for &i in by_size.get(&p.fingerprint.size).into_iter().flatten() {
            if used.contains(&i) {
                continue;
            }
            let now = match hashes.get(&i) {
                Some(fp) => fp.clone(),
                None => {
                    let fp = match fs.quick_fingerprint(&SourcePath::new(&found[i].path), opts()).wait() {
                        Ok(fp) => Some(fp),
                        Err(e)
                            if matches!(e.kind(), ErrorKind::Cancelled | ErrorKind::Offline | ErrorKind::Timeout) =>
                        {
                            return Err(e);
                        }
                        Err(_) => None,
                    };
                    hashes.entry(i).or_insert(fp).clone()
                }
            };
            if now.as_ref().is_some_and(|fp| fp.quick_hash == p.fingerprint.quick_hash) {
                used.insert(i);
                *result = Outcome::Matched { path: found[i].path.clone(), now };
                break;
            }
        }
    }
    Ok(out)
}

fn parent_key(p: &PhotoEntry) -> String {
    Path::new(&p.path).parent().map(path_key).unwrap_or_default()
}

impl Project {
    /// 可能要重新关联的照片，按现在记着的文件夹分开。
    fn groups(&self) -> Vec<Group> {
        self.with_state(|st| {
            let sources = st.file.sources.iter().filter(|s| s.kind == PhotoSourceKind::Folder);
            let folders: HashSet<String> = sources.map(|s| path_key(Path::new(&s.path))).collect();
            let mut at: HashMap<String, usize> = HashMap::new();
            let mut groups: Vec<Group> = Vec::new();
            for p in &st.file.photos {
                let folder = parent_key(p);
                let offline = matches!(st.status.get(&p.id), Some((PhotoStatus::Offline, _)));
                if !offline && !folders.contains(&folder) {
                    continue;
                }
                let i = *at.entry(folder.clone()).or_insert_with(|| {
                    groups.push(Group { folder, photos: Vec::new(), all_offline: true });
                    groups.len() - 1
                });
                groups[i].all_offline &= offline;
                groups[i].photos.push(p.clone());
            }
            groups
        })
    }

    /// 整批重新关联到 `folder` 的第一步：核对，什么都不改。见模块说明（阻塞，在后台线程里调）。
    pub fn plan_relink(
        &self,
        folder: &SourcePath,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<RelinkPlan, ProjectError> {
        self.check_project_writable()?;
        let sh = &self.shared;
        let fs = &sh.lib.fs;
        let io = |e: IoError| ProjectError::io(&fs.explain(e));
        let meta = fs.metadata(folder, Opts::default().cancel(cancel)).wait().map_err(io)?;
        if meta.kind != crate::FileKind::Dir || is_package(folder.as_path()) || fs.is_owned(folder.as_path()) {
            return Err(ProjectError::new(ProjectErrorCode::InvalidValue, "这不是照片文件夹"));
        }
        let groups = self.groups();
        let found = list(fs, folder, cancel).map_err(io)?;
        let to = path_key(folder.as_path());
        let all = groups.iter().map(|g| g.photos.len()).sum();
        let mut done = 0;
        let mut best: Option<(Rank, Group, Vec<Outcome>)> = None;
        for g in groups {
            let outcomes = pair_up(fs, &g.photos, &found, cancel, &mut |n| progress(done + n, all)).map_err(io)?;
            done += g.photos.len();
            let matched = outcomes.iter().filter(|o| matches!(o, Outcome::Matched { .. })).count();
            // 本来就在新文件夹里的、现在好好的，不是用户要换的那个
            let rank = (matched > 0, g.folder != to, g.all_offline, matched);
            if best.as_ref().is_none_or(|(r, ..)| rank > *r) {
                best = Some((rank, g, outcomes));
            }
        }
        progress(all, all);
        let (from, items) = match best {
            Some((_, g, outcomes)) => (g.folder, g.photos.into_iter().zip(outcomes).collect()),
            None => (String::new(), Vec::new()),
        };
        let mut report = RelinkReport { total: items.len(), ..RelinkReport::default() };
        for (p, o) in &items {
            let name = || Path::new(&p.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match o {
                Outcome::Matched { .. } => report.matched += 1,
                Outcome::Changed => report.changed.push(name()),
                Outcome::Unreadable => report.unreadable.push(name()),
                Outcome::Missing => report.missing.push(name()),
            }
        }
        log::info!(
            "重新关联，核对完：{} 张里配上 {}，内容变了 {}，没找到 {}，读不了 {}",
            report.total,
            report.matched,
            report.changed.len(),
            report.missing.len(),
            report.unreadable.len()
        );
        Ok(RelinkPlan { folder: folder.clone(), from, items, report })
    }

    /// 第二步：照核对好的改。一张都没配上时不改。核对之后路径又变了的照片不动。
    /// 改完之后请重新扫描一遍：新文件夹里多出来的照片由扫描加进来。
    pub fn apply_relink(&self, plan: RelinkPlan) -> Result<RelinkReport, ProjectError> {
        let RelinkPlan { folder, from, mut items, mut report } = plan;
        if report.matched == 0 {
            return Ok(report);
        }
        let sh = &self.shared;
        let text = |p: &Path| p.to_string_lossy().into_owned();
        self.change_project(|st| {
            items.retain(|(p, _)| st.photo(&p.id).is_some_and(|now| now.path == p.path));
            // 参加配对的照片都要挪走，它们原来的位置不算被占着；别的照片占着的位置不能抢
            let moving: HashSet<&str> = items.iter().map(|(p, _)| p.id.as_str()).collect();
            let mut taken: HashSet<String> =
                st.paths.iter().filter(|(_, id)| !moving.contains(id.as_str())).map(|(k, _)| k.clone()).collect();
            let companions: Vec<(String, String)> =
                items.iter().filter_map(|(p, _)| Some((p.id.clone(), st.companion_id(&p.id)?.to_owned()))).collect();
            let mut ok = Vec::new();
            let mut gone = Vec::new();
            let mut renamed: HashMap<String, String> = HashMap::new();
            for (old, outcome) in &items {
                let (to, now, matched) = match outcome {
                    Outcome::Matched { path, now } => (path.clone(), now.clone(), true),
                    // 新文件夹里的同名文件是另一张照片：原来那一条留在原来的位置
                    Outcome::Changed => {
                        gone.push(old.id.clone());
                        taken.insert(path_key(Path::new(&old.path)));
                        continue;
                    }
                    Outcome::Unreadable | Outcome::Missing => {
                        let name = Path::new(&old.path).file_name().unwrap_or_default();
                        (folder.as_path().join(name), None, false)
                    }
                };
                if !taken.insert(path_key(&to)) {
                    gone.push(old.id.clone());
                    continue;
                }
                let Some(p) = st.photo_mut(&old.id) else { continue };
                renamed.insert(path_key(Path::new(&p.path)), text(&to));
                p.path = text(&to);
                if let Some(now) = now {
                    p.fingerprint = merge_fingerprint(&p.fingerprint, now);
                }
                if matched { &mut ok } else { &mut gone }.push(old.id.clone());
            }
            // 照片来源跟着改：文件夹来源换成新文件夹，散图的来源换成那张照片的新位置
            let mut seen = HashSet::new();
            for s in &mut st.file.sources {
                let key = path_key(Path::new(&s.path));
                if s.kind == PhotoSourceKind::Folder && key == from {
                    s.path = text(folder.as_path());
                } else if let Some(to) = renamed.get(&key) {
                    s.path = to.clone();
                }
            }
            st.file.sources.retain(|s| seen.insert(path_key(Path::new(&s.path))));
            st.paths = st.file.photos.iter().map(|p| (path_key(Path::new(&p.path)), p.id.clone())).collect();
            for (id, other) in companions {
                let path = st.photo(&other).map(|p| p.path.clone());
                if let Some(p) = st.photo_mut(&id) {
                    p.companion = path;
                }
            }
            sh.mark_project(st);
            sh.set_statuses(st, ok, PhotoStatus::Ok, None);
            sh.set_statuses(st, gone, PhotoStatus::Offline, Some(ErrorKind::NotFound));
            Ok(())
        })?;
        sh.moved(&from, folder.as_path());
        report.applied = true;
        log::info!("重新关联，已确认：改了 {} 张", items.len());
        Ok(report)
    }
}
