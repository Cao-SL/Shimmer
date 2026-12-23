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
use super::{PhotoView, Project, Shared, edits, lock, path_key};
use crate::{
    ErrorKind, IoErrorView, Opts, ScanControl, ScanEvent, ScanOptions, SourcePath,
    fingerprint::{PhotoState, is_pending, pending},
    scan::EntryKind,
    time::rfc3339_ms,
};
use serde::Serialize;
use std::{collections::HashSet, path::Path, time::Duration};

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

    for folder in &folders {
        let mut scan = fs.scan_folder_with(folder, opts.clone(), control.clone());
        loop {
            match scan.next_event(Duration::from_millis(100)) {
                None => continue,
                Some(ScanEvent::Batch(entries)) => {
                    let mut ids = Vec::new();
                    let mut folders_out = Vec::new();
                    let mut others = Vec::new();
                    {
                        let mut st = lock(&sh.state);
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
                                            let fp = st.file.photos.iter().find(|p| p.id == id).map(|p| &p.fingerprint);
                                            let unchanged = fp.is_some_and(|fp| {
                                                e.size == Some(fp.size)
                                                    && !is_pending(fp)
                                                    && (modified_at.is_empty() || modified_at == fp.modified_at)
                                            });
                                            if unchanged {
                                                sh.set_status(&mut st, &id, super::PhotoStatus::Ok, None);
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
                                    seen.insert(id.clone());
                                    ids.push(id);
                                }
                            }
                        }
                    }
                    send_batch(project, sh, ids, folders_out, others, sink);
                }
                Some(ScanEvent::Finished { listed: l, ignored: i }) => {
                    listed += l;
                    ignored += i;
                    break;
                }
                Some(ScanEvent::Failed(e)) => {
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
    let total = {
        let mut st = lock(&sh.state);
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
                sh.set_status(&mut st, id, super::PhotoStatus::Offline, Some(ErrorKind::NotFound));
            } else {
                loose.push(id.clone());
            }
        }
        photos.len()
    };
    if !loose.is_empty() {
        for chunk in loose.chunks(opts.batch.max(1)) {
            send_batch(project, sh, chunk.to_vec(), Vec::new(), Vec::new(), sink);
        }
        to_check.extend(loose);
    }
    sink(ProjectScanEvent::Done { listed, ignored, photos: total, added, offline });

    // 核对
    let (mut ok, mut replaced, mut off, mut unreadable) = (0, 0, 0, 0);
    let checked = to_check.len();
    for id in to_check {
        if !control.checkpoint() {
            return ProjectScanEvent::Cancelled;
        }
        let Some((src, stored)) = lock(&sh.state)
            .file
            .photos
            .iter()
            .find(|p| p.id == id)
            .map(|p| (SourcePath::new(&p.path), p.fingerprint.clone()))
        else {
            continue;
        };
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
                        if let Some(p) = st.file.photos.iter_mut().find(|p| p.id == id) {
                            let merged = super::merge_fingerprint(&p.fingerprint, cur);
                            if merged != p.fingerprint {
                                p.fingerprint = merged;
                                sh.mark_project(&mut st);
                            }
                        }
                    }
                    ok += 1;
                    (super::PhotoStatus::Ok, None)
                }
                PhotoState::Offline { reason } => {
                    off += 1;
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

fn send_batch(
    project: &Project,
    sh: &Shared,
    ids: Vec<String>,
    folders: Vec<FolderItem>,
    others: Vec<OtherItem>,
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
    if !photos.is_empty() || !folders.is_empty() || !others.is_empty() {
        sink(ProjectScanEvent::Batch { photos, folders, others });
    }
}
