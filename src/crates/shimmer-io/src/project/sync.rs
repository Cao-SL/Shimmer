//! 扫描照片来源，核对照片状态。
//!
//! 分两步，都在一个后台线程里，共用一个控制柄（暂停、继续、取消）：
//! 1. **列出**：文件夹来源逐个列出（只这一层），分批送出；新照片加入项目（指纹先只有大小和修改时间）。
//!    文件夹列完后，项目里属于这个文件夹、这次没列到的照片标为离线。散图（单张照片）不列目录，直接进下一步。
//! 2. **核对**：新照片、大小或修改时间变了的照片、散图里的照片，逐张算快速指纹并比较：
//!    认得出 → 正常（更新指纹）；同一路径内容换了 → 被替换；找不到 → 离线；读不了 → 读不了。
//!    状态变化通过项目事件（[`super::ProjectEvent::PhotoStatus`]）送出。
//!
//! 视频和其他文件只列名字，不读内容。
use super::{PairChange, PhotoView, Project, ProjectEvent, Shared, State, edits, lock, pairs, path_key};
use crate::{
    ErrorKind, IoError, IoErrorView, Op, Opts, ScanControl, ScanEvent, ScanOptions, SourcePath,
    fingerprint::{PhotoState, is_pending, pending},
    scan::EntryKind,
    time::rfc3339_ms,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// 列出的子文件夹（界面显示为可以点进去的条目；点进去是另一个项目）。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderItem {
    pub name: String,
    #[serde(skip)]
    pub path: SourcePath,
}

/// 列出的视频和其他文件：只有名字。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherItem {
    pub name: String,
    pub kind: EntryKind,
}

/// 项目扫描的事件。顺序：若干 `batch` → `done`（列完）→ `checked`（核对完）；
/// 中途失败送 `failed`（之后照样核对已知的照片），取消送 `cancelled` 并结束。
/// `checked`、`cancelled` 总是最后一个，送出时扫描线程已经放掉了它拿着的那份 [`Project`]。
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ProjectScanEvent {
    Batch {
        photos: Vec<PhotoView>,
        folders: Vec<FolderItem>,
        others: Vec<OtherItem>,
        /// 已经送过的照片里，配对变了的（另一张在这一批，或者不见了）
        #[serde(skip_serializing_if = "Vec::is_empty")]
        pairs: Vec<PairChange>,
    },
    /// 列完了。`photos` 是项目里的照片总数，`added` 是这次新加入的，`offline` 是没列到的
    Done {
        listed: usize,
        ignored: usize,
        photos: usize,
        added: usize,
        offline: usize,
    },
    /// 有一个文件夹列不下去（离线、超时等）。它下面的照片标为离线
    Failed {
        error: IoErrorView,
    },
    /// 核对完了
    Checked {
        checked: usize,
        ok: usize,
        replaced: usize,
        offline: usize,
        unreadable: usize,
    },
    Cancelled,
}

pub(super) fn start(
    project: Project,
    opts: ScanOptions,
    mut sink: Box<dyn FnMut(ProjectScanEvent) + Send>,
) -> ScanControl {
    let control = ScanControl::new();
    let c = control.clone();
    let spawned = std::thread::Builder::new().name("shimmer-project-scan".into()).spawn(move || {
        let last = run(&project, opts, &c, &mut *sink);
        // 先放掉自己这份项目再报告结束：收到 `checked` / `cancelled` 就说明扫描线程已经放手。
        // 这份正好是最后一份时，改动在这里写完，事件在写完之后才到
        drop(project);
        sink(last);
    });
    if spawned.is_err() {
        log::warn!("建不了扫描线程");
    }
    control
}

/// 返回最后一个事件（`checked` 或 `cancelled`），由调用方在放掉项目之后送出。
fn run(
    project: &Project,
    opts: ScanOptions,
    control: &ScanControl,
    sink: &mut dyn FnMut(ProjectScanEvent),
) -> ProjectScanEvent {
    let sh = &project.shared;
    let fs = &sh.lib.fs;
    let folders: Vec<SourcePath> = lock(&sh.state)
        .file
        .sources
        .iter()
        .filter(|s| s.kind == shimmer_contract::project::PhotoSourceKind::Folder)
        .map(|s| SourcePath::new(&s.path))
        .collect();
    let folder_keys: HashSet<String> = folders.iter().map(|f| path_key(f.as_path())).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut to_check: Vec<String> = Vec::new();
    let (mut listed, mut ignored, mut added) = (0usize, 0usize, 0usize);
    let mut failed_folders: Vec<(String, ErrorKind)> = Vec::new();
    // 同时拍出的 RAW 和 JPEG：一批一批地配
    let mut groups = pairs::Groups::default();

    for folder in &folders {
        let mut scan = fs.scan_folder_with(folder, opts.clone(), control.clone());
        loop {
            match scan.next_event(Duration::from_millis(100)) {
                None => continue,
                Some(ScanEvent::Batch(entries)) => {
                    let mut ids = Vec::new();
                    let mut folders_out = Vec::new();
                    let mut others = Vec::new();
                    let mut stems = HashSet::new();
                    let changed;
                    {
                        let mut st = lock(&sh.state);
                        let mut fine = Vec::new();
                        for e in entries {
                            match e.kind {
                                EntryKind::Folder => {
                                    folders_out.push(FolderItem { name: e.name, path: SourcePath::new(&e.path) })
                                }
                                EntryKind::Video | EntryKind::Other => {
                                    others.push(OtherItem { name: e.name, kind: e.kind })
                                }
                                EntryKind::Photo { .. } => {
                                    let modified_at = e.modified_ms.map(rfc3339_ms).unwrap_or_default();
                                    let key = path_key(&e.path);
                                    let id = match st.paths.get(&key).cloned() {
                                        Some(id) => {
                                            let fp = st.photo(&id).map(|p| &p.fingerprint);
                                            let unchanged = fp.is_some_and(|fp| {
                                                e.size == Some(fp.size)
                                                    && !is_pending(fp)
                                                    && (modified_at.is_empty() || modified_at == fp.modified_at)
                                            });
                                            if unchanged {
                                                fine.push(id.clone());
                                            } else {
                                                to_check.push(id.clone());
                                            }
                                            id
                                        }
                                        None => {
                                            added += 1;
                                            let fp = pending(e.size.unwrap_or(0), modified_at);
                                            let id = super::insert_photo(sh, &mut st, &e.path, fp, false);
                                            to_check.push(id.clone());
                                            id
                                        }
                                    };
                                    stems.extend(groups.add(&e.path, &id));
                                    seen.insert(id.clone());
                                    ids.push(id);
                                }
                            }
                        }
                        sh.set_statuses(&mut st, fine, super::PhotoStatus::Ok, None);
                        changed = groups.settle(sh, &mut st, &stems);
                    }
                    send_batch(project, sh, ids, folders_out, others, changed, sink);
                }
                Some(ScanEvent::Finished { listed: l, ignored: i }) => {
                    listed += l;
                    ignored += i;
                    sh.set_location(folder.as_path(), super::LocationState::Online, None);
                    break;
                }
                Some(ScanEvent::Failed(e)) => {
                    let e = fs.explain(e);
                    sh.location_failed(folder.as_path(), e.kind());
                    failed_folders.push((path_key(folder.as_path()), e.kind()));
                    sink(ProjectScanEvent::Failed { error: (&e).into() });
                    break;
                }
                Some(ScanEvent::Cancelled) => return ProjectScanEvent::Cancelled,
            }
        }
    }

    // 没列到的照片：属于列过的文件夹 → 离线；不属于任何文件夹（散图）→ 逐张核对
    let mut offline = 0;
    let mut loose = Vec::new();
    let (total, changed) = {
        let mut st = lock(&sh.state);
        let mut stems = HashSet::new();
        let mut unlisted = Vec::new();
        let photos: Vec<(String, String)> = st.file.photos.iter().map(|p| (p.id.clone(), p.path.clone())).collect();
        for (id, path) in &photos {
            if seen.contains(id) {
                continue;
            }
            let parent = Path::new(path).parent().map(path_key).unwrap_or_default();
            if let Some((_, kind)) = failed_folders.iter().find(|(k, _)| *k == parent) {
                offline += 1;
                sh.set_status(&mut st, id, super::PhotoStatus::Offline, Some(*kind));
            } else if folder_keys.contains(&parent) {
                offline += 1;
                unlisted.push(id.clone());
            } else {
                stems.extend(groups.add(Path::new(path), id));
                loose.push(id.clone());
            }
        }
        let mut changed = groups.settle(sh, &mut st, &stems);
        // 列到一半断了的文件夹：没列到的不等于不在了
        if failed_folders.is_empty() {
            changed.extend(groups.finish(sh, &mut st));
        }
        sh.set_statuses(&mut st, unlisted, super::PhotoStatus::Offline, Some(ErrorKind::NotFound));
        (photos.len(), changed)
    };
    send_batch(project, sh, Vec::new(), Vec::new(), Vec::new(), changed, sink);
    if !loose.is_empty() {
        for chunk in loose.chunks(opts.batch.max(1)) {
            send_batch(project, sh, chunk.to_vec(), Vec::new(), Vec::new(), Vec::new(), sink);
        }
        to_check.extend(loose);
    }
    sink(ProjectScanEvent::Done { listed, ignored, photos: total, added, offline });

    // 核对
    let (mut ok, mut replaced, mut off, mut unreadable) = (0, 0, 0, 0);
    let checked = to_check.len();
    // 核对到一半发现连不上的文件夹：里面剩下的不再一张一张地等
    let mut dead: HashMap<String, ErrorKind> = HashMap::new();
    let mut learned = Learned { sh, since: None };
    for id in to_check {
        if !control.checkpoint() {
            return ProjectScanEvent::Cancelled;
        }
        let found = lock(&sh.state).photo(&id).map(|p| (SourcePath::new(&p.path), p.fingerprint.clone()));
        let Some((src, stored)) = found else { continue };
        let folder = src.parent().map(|p| p.as_path().to_path_buf()).unwrap_or_default();
        let folder_key = path_key(&folder);
        if let Some(kind) = dead.get(&folder_key) {
            off += 1;
            let mut st = lock(&sh.state);
            sh.set_status(&mut st, &id, super::PhotoStatus::Offline, Some(*kind));
            continue;
        }
        // 加入时没拿到大小和修改时间（列目录时这一项的信息读失败）：没有可比的，第一次读到的就是它，
        // 不能因为"大小从 0 变了"就说照片被替换
        let nothing_known = is_pending(&stored) && stored.size == 0 && stored.modified_at.is_empty();
        let (status, reason) = match fs.check_photo(&src, &stored, Opts::default()).wait() {
            Ok(check) => match check.state {
                PhotoState::Replaced if !nothing_known => {
                    replaced += 1;
                    (super::PhotoStatus::Replaced, None)
                }
                PhotoState::Online { .. } | PhotoState::Replaced => {
                    if let Some(cur) = check.current {
                        let mut st = lock(&sh.state);
                        if let Some(p) = st.photo_mut(&id) {
                            let merged = super::merge_fingerprint(&p.fingerprint, cur);
                            if merged != p.fingerprint {
                                p.fingerprint = merged;
                                learned.add(&mut st);
                            }
                        }
                    }
                    ok += 1;
                    (super::PhotoStatus::Ok, None)
                }
                PhotoState::Offline { reason } => {
                    off += 1;
                    let at = src.as_path().to_path_buf();
                    let reason = fs.explain(IoError::new(reason, Op::Fingerprint, Some(at), "")).kind();
                    if reason != ErrorKind::NotFound {
                        dead.insert(folder_key, reason);
                        sh.location_failed(&folder, reason);
                    }
                    (super::PhotoStatus::Offline, Some(reason))
                }
                PhotoState::Unreadable { reason } => {
                    unreadable += 1;
                    (super::PhotoStatus::Unreadable, Some(reason))
                }
            },
            Err(e) => {
                off += 1;
                (super::PhotoStatus::Offline, Some(e.kind()))
            }
        };
        let mut st = lock(&sh.state);
        sh.set_status(&mut st, &id, status, reason);
    }
    ProjectScanEvent::Checked { checked, ok, replaced, offline: off, unreadable }
}

/// 核对时陆续补上的指纹。每补一张就标记"要保存"的话，自动保存会每秒把整个项目描述重写一遍：
/// 照片越多，每次写得越久，总的用时按张数的平方增长。所以攒一段时间再标记，间隔随写一次的用时放长，
/// 写盘最多占十分之一的时间。没来得及存的丢了也不要紧，下次打开重新算。用户自己的改动不走这里，照样一秒内保存。
struct Learned<'a> {
    sh: &'a Shared,
    /// 还没标记的里面，最早的一张是什么时候补上的
    since: Option<Instant>,
}

impl Learned<'_> {
    fn add(&mut self, st: &mut State) {
        let since = *self.since.get_or_insert_with(Instant::now);
        let last = Duration::from_millis(self.sh.project_save_ms.load(Ordering::Relaxed));
        if since.elapsed() >= (last * 10).max(self.sh.lib.cfg.autosave_delay) {
            self.since = None;
            self.sh.mark_project(st);
        }
    }
}

impl Drop for Learned<'_> {
    /// 核对完、取消时，剩下的一起标记。
    fn drop(&mut self) {
        if self.since.is_some() {
            self.sh.mark_project(&mut lock(&self.sh.state));
        }
    }
}

fn send_batch(
    project: &Project,
    sh: &Shared,
    ids: Vec<String>,
    folders: Vec<FolderItem>,
    others: Vec<OtherItem>,
    pairs: Vec<PairChange>,
    sink: &mut dyn FnMut(ProjectScanEvent),
) {
    // 编辑过的照片先读入编辑文件，好给出准确的修法列表（读不了时照片照常列出）
    let edited: Vec<String> = {
        let st = lock(&sh.state);
        ids.iter().filter(|id| st.has_dir.contains(*id) && !st.edits.contains_key(*id)).cloned().collect()
    };
    for id in &edited {
        let _ = edits::ensure_loaded(sh, id);
    }
    let photos: Vec<PhotoView> = {
        let st = lock(&sh.state);
        ids.iter().filter_map(|id| project.view_of(&st, id)).collect()
    };
    // 应用自己发起的核对没有人听扫描事件，所以项目事件里也说一遍
    if !pairs.is_empty() {
        sh.emit(ProjectEvent::Pairs { project_id: sh.project_id.clone(), pairs: pairs.clone() });
    }
    if !photos.is_empty() || !folders.is_empty() || !others.is_empty() || !pairs.is_empty() {
        sink(ProjectScanEvent::Batch { photos, folders, others, pairs });
    }
}
