//! 照片所在的位置还连不连得上（`IO-20261216-01` 第三段）。
//!
//! - 只看可能断开的位置（网络位置、移动盘）：每个来源文件夹问一次元数据，最多等 [`PROBE_TIMEOUT`]。
//!   谁来定时问由应用决定（[`Project::check_locations`]，默认每 30 秒一次，可以关掉）。
//! - 扫描发现文件夹连不上时也在这里记下来，不用等下一次检查。
//! - 断开时这个位置上的照片一起变成离线，一个事件送出（上万张时不能一张一个）；
//!   恢复时只报告位置回来了，照片的状态由重新扫描核对。
use super::{PhotoStatus, Project, ProjectEvent, Shared, State, lock, path_key};
use crate::{ErrorKind, Opts, SourcePath, volume::PROBE_TIMEOUT};
use serde::Serialize;
use shimmer_contract::project::PhotoSourceKind;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

/// 一个位置现在怎么样。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocationState {
    Online,
    /// 整个位置连不上：共享目录断开、移动盘拔掉、没有回应
    Offline,
    /// 位置连得上，文件夹不在了：被改名、移走或删掉
    Missing,
}

/// 记过的位置：路径键 → 路径、状态。
#[derive(Default)]
pub(super) struct Locations(HashMap<String, (PathBuf, LocationState)>);

impl Locations {
    /// 整个项目的状态：有连不上的就是连不上，其次是有不见了的。
    fn overall(&self) -> LocationState {
        let any = |s| self.0.values().any(|(_, x)| *x == s);
        if any(LocationState::Offline) {
            LocationState::Offline
        } else if any(LocationState::Missing) {
            LocationState::Missing
        } else {
            LocationState::Online
        }
    }
}

/// 照片来源所在的文件夹：文件夹来源本身；散图是每张照片所在的文件夹。
fn folders(st: &State) -> Vec<(String, PathBuf)> {
    let mut seen = HashSet::new();
    st.file
        .sources
        .iter()
        .filter_map(|s| match s.kind {
            PhotoSourceKind::Folder => Some(PathBuf::from(&s.path)),
            _ => Path::new(&s.path).parent().map(Path::to_path_buf),
        })
        .map(|p| (path_key(&p), p))
        .filter(|(k, _)| seen.insert(k.clone()))
        .collect()
}

fn state_of(kind: ErrorKind) -> LocationState {
    match kind {
        ErrorKind::NotFound => LocationState::Missing,
        ErrorKind::Offline | ErrorKind::Timeout => LocationState::Offline,
        // 没权限、被占用：位置是在的
        _ => LocationState::Online,
    }
}

impl Shared {
    /// 记下一个位置的状态，变了就报告；断开、不见了时上面的照片一起标成离线。返回项目整体有没有变化。
    pub(super) fn set_location(&self, dir: &Path, state: LocationState, reason: Option<ErrorKind>) -> bool {
        let key = path_key(dir);
        let (before, after) = {
            let mut l = lock(&self.locations);
            let before = l.overall();
            if state == LocationState::Online && !l.0.contains_key(&key) {
                return false;
            }
            l.0.insert(key.clone(), (dir.to_path_buf(), state));
            (before, l.overall())
        };
        if state != LocationState::Online {
            let reason = reason.unwrap_or(ErrorKind::Offline);
            let mut st = lock(&self.state);
            let st = &mut *st;
            let gone: Vec<String> = st
                .file
                .photos
                .iter()
                .filter(|p| Path::new(&p.path).parent().map(path_key).as_deref() == Some(&key))
                .map(|p| p.id.clone())
                .collect();
            self.set_statuses(st, gone, PhotoStatus::Offline, Some(reason));
        }
        if before != after {
            log::info!("照片所在的位置：{before:?} → {after:?}");
            self.emit(ProjectEvent::Location { project_id: self.project_id.clone(), state: after });
        }
        before != after
    }

    /// 列目录或核对照片时发现这个文件夹连不上。不是照片来源的文件夹不管（例如重新关联以后留在老地方的照片）。
    pub(super) fn location_failed(&self, dir: &Path, kind: ErrorKind) {
        let key = path_key(dir);
        if folders(&lock(&self.state)).iter().any(|(k, _)| *k == key) {
            self.set_location(dir, state_of(kind), Some(kind));
        }
    }

    /// 原来在 `from`（路径键）的照片整批挪到了新文件夹：原来的位置不用再看了。别的位置照旧。
    pub(super) fn moved(&self, from: &str, to: &Path) {
        let (before, state) = {
            let mut l = lock(&self.locations);
            let before = l.overall();
            l.0.remove(from);
            l.0.insert(path_key(to), (to.to_path_buf(), LocationState::Online));
            (before, l.overall())
        };
        if before != state {
            self.emit(ProjectEvent::Location { project_id: self.project_id.clone(), state });
        }
    }
}

impl Project {
    /// 照片所在的位置现在的状态（上一次检查或扫描的结果，不碰磁盘）。
    pub fn location(&self) -> LocationState {
        lock(&self.shared.locations).overall()
    }

    /// 看一遍照片所在的位置还在不在（阻塞，每个位置最多等 [`PROBE_TIMEOUT`]；偶尔没回应的再给一次机会）。
    /// 状态变了会送 [`ProjectEvent::Location`]。返回真表示有位置从连不上变回来了：该重新扫描、核对一遍。
    pub fn check_locations(&self) -> bool {
        let sh = &self.shared;
        let fs = &sh.lib.fs;
        let mut back = false;
        for (key, dir) in self.with_state(|st| folders(st)) {
            let known = lock(&sh.locations).0.get(&key).map(|(_, s)| *s);
            if known.is_none() && !fs.location_kind(&dir).may_disconnect() {
                continue;
            }
            if sh.closing() {
                return false;
            }
            let src = SourcePath::new(&dir);
            let look = |o: Opts| fs.metadata(&src, o).wait().map(|_| ()).map_err(|e| fs.explain(e).kind());
            let mut r = look(Opts::default().timeout(PROBE_TIMEOUT));
            // 本来好好的突然没回应：可能只是一时忙或刚从休眠醒来，多等一会儿再下结论
            if r == Err(ErrorKind::Timeout) && known.is_none_or(|k| k == LocationState::Online) {
                r = look(Opts::default());
            }
            let state = r.map_or_else(state_of, |()| LocationState::Online);
            back |= state == LocationState::Online && known.is_some_and(|k| k != LocationState::Online);
            // 第一次看到它是好的也记下来：移动盘拔掉以后，从盘符已经看不出它是移动盘了
            lock(&sh.locations).0.entry(key).or_insert((dir.clone(), LocationState::Online));
            sh.set_location(&dir, state, r.err());
        }
        back
    }
}
