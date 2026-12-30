//! 和文件访问有关的设置与命令（`IO-20261216-01`）：原图本机副本的上限和清空、缓存占用、定时看照片所在的位置还在不在、
//! 整批重新关联。
//!
//! 设置文件的格式由界面定，外壳不读它：界面启动时和改了以后用 [`io_configure`] 告诉这里。
use crate::{
    project_cmd::{CmdError, Hub, Projects, R},
    view_cmd::{Views, blocking},
};
use serde::{Deserialize, Serialize};
use shimmer_io::{CancelToken, RelinkPlan, RelinkReport};
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, Weak},
    time::Duration,
};
use tauri::{AppHandle, State, ipc::Channel};

/// 界面还没说之前，每隔多久看一次位置（计划第 8 节第 3 项的推荐值）
const DEFAULT_WATCH: Duration = Duration::from_secs(30);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 界面告诉外壳的设置。
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IoConfig {
    /// 原图的本机副本最多占多少字节；0 表示不留副本
    originals_max_bytes: u64,
    /// 每隔几秒看一次照片所在的位置还在不在；0 表示不自动看
    watch_seconds: u64,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginalsInfo {
    bytes: u64,
    max_bytes: u64,
}

/// 缓存占了多少。
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheInfo {
    /// 解码缓存加缩略图缓存
    bytes: u64,
    originals: OriginalsInfo,
}

fn usage(views: &Views) -> CacheInfo {
    let originals = views.originals().map_or(OriginalsInfo { bytes: 0, max_bytes: 0 }, |o| OriginalsInfo {
        bytes: o.usage().bytes,
        max_bytes: o.max_bytes(),
    });
    CacheInfo { bytes: views.cache_bytes(), originals }
}

// ---------------------------------------------------------------- 定时看位置

struct Pace {
    /// None：不自动看
    every: Option<Duration>,
    stop: bool,
}

/// 定时看照片所在的位置还在不在（[`shimmer_io::Project::check_locations`]）；从断开变回来时重新核对照片。
/// tauri 管理；丢掉时线程停下。
pub struct Watch(Arc<(Mutex<Pace>, Condvar)>);

impl Watch {
    pub fn start(hub: &Arc<Hub>) -> Self {
        Self::every(hub, DEFAULT_WATCH)
    }

    pub(crate) fn every(hub: &Arc<Hub>, every: Duration) -> Self {
        let shared = Arc::new((Mutex::new(Pace { every: Some(every), stop: false }), Condvar::new()));
        let (pace, hub) = (shared.clone(), Arc::downgrade(hub));
        let spawned = std::thread::Builder::new().name("shimmer-locations".into()).spawn(move || run(&pace, &hub));
        if let Err(e) = spawned {
            log::error!("建不了定时看位置的线程：{:?}", e.kind());
        }
        Self(shared)
    }

    pub fn set_every(&self, every: Option<Duration>) {
        lock(&self.0.0).every = every;
        self.0.1.notify_all();
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        lock(&self.0.0).stop = true;
        self.0.1.notify_all();
    }
}

fn run((pace, changed): &(Mutex<Pace>, Condvar), hub: &Weak<Hub>) {
    loop {
        {
            let mut p = lock(pace);
            loop {
                if p.stop {
                    return;
                }
                let Some(every) = p.every else {
                    p = changed.wait(p).unwrap_or_else(|e| e.into_inner());
                    continue;
                };
                let (now, timed_out) = changed.wait_timeout(p, every).unwrap_or_else(|e| e.into_inner());
                p = now;
                if timed_out.timed_out() {
                    break;
                }
            }
        }
        let Some(hub) = hub.upgrade() else { return };
        hub.check_locations();
    }
}

// ---------------------------------------------------------------- 命令

/// 界面的设置：副本上限（改小了马上删掉放不下的）、多久看一次位置。
#[tauri::command]
pub async fn io_configure(app: AppHandle, watch: State<'_, Watch>, config: IoConfig) -> R<()> {
    watch.set_every((config.watch_seconds > 0).then(|| Duration::from_secs(config.watch_seconds)));
    blocking(app, move |_, views| {
        if let Some(o) = views.originals().filter(|o| o.max_bytes() != config.originals_max_bytes) {
            o.set_max_bytes(config.originals_max_bytes);
        }
        Ok(())
    })
    .await
}

/// 各种缓存占了多少。
#[tauri::command]
pub async fn cache_info(app: AppHandle) -> R<CacheInfo> {
    blocking(app, |_, views| Ok(usage(views))).await
}

/// 清掉缩略图和解码缓存（不含原图的副本）。
#[tauri::command]
pub async fn cache_clear(app: AppHandle) -> R<CacheInfo> {
    blocking(app, |_, views| {
        views.clear_cache()?;
        Ok(usage(views))
    })
    .await
}

/// 删掉原图的本机副本；正开着的照片用着的那一份留着。
#[tauri::command]
pub async fn originals_clear(app: AppHandle) -> R<CacheInfo> {
    blocking(app, |_, views| {
        if let Some(o) = views.originals() {
            let left = o.clear();
            log::info!("删掉原图的本机副本，正在用的留着 {} 份", left.files);
        }
        Ok(usage(views))
    })
    .await
}

/// 整批重新关联做到哪一步（同一时间只有一个）。
#[derive(Default)]
pub struct Relinking(Mutex<Relink>);

#[derive(Default)]
enum Relink {
    #[default]
    Idle,
    /// 正在核对
    Checking(CancelToken),
    /// 核对好了，等用户确认：项目编号和要改的内容
    Ready(String, RelinkPlan),
}

impl Relinking {
    /// 核对，什么都不改；配上了的留着等 [`Relinking::apply`]。上一次没确认的作废。
    pub(crate) fn check(
        &self,
        hub: &Hub,
        project_id: &str,
        token: &str,
        progress: &mut dyn FnMut(usize, usize),
    ) -> R<RelinkReport> {
        let cancel = CancelToken::new();
        {
            let mut now = lock(&self.0);
            if matches!(*now, Relink::Checking(_)) {
                return Err(CmdError::new("busy", "上一次重新关联还没有结束"));
            }
            *now = Relink::Checking(cancel.clone());
        }
        let result = hub.plan_relink(project_id, token, &cancel, progress);
        let mut now = lock(&self.0);
        *now = Relink::Idle;
        let plan = result?;
        let report = plan.report().clone();
        if report.matched > 0 && !cancel.is_cancelled() {
            *now = Relink::Ready(project_id.into(), plan);
        }
        Ok(report)
    }

    /// 用户确认了：照刚才核对好的改。
    pub(crate) fn apply(&self, hub: &Hub, project_id: &str) -> R<RelinkReport> {
        let plan = {
            let mut now = lock(&self.0);
            match std::mem::take(&mut *now) {
                Relink::Ready(id, plan) if id == project_id => plan,
                other => {
                    *now = other;
                    return Err(CmdError::new("invalidValue", "没有核对好、等着确认的重新关联"));
                }
            }
        };
        hub.apply_relink(project_id, plan)
    }

    /// 不要了：正在核对的停下来，等着确认的丢掉。什么都不改。
    pub(crate) fn cancel(&self) {
        let mut now = lock(&self.0);
        match &*now {
            Relink::Checking(c) => c.cancel(),
            _ => *now = Relink::Idle,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct RelinkProgress {
    done: usize,
    total: usize,
}

/// 照片文件夹改了名、挪了地方或盘符变了：核对能不能重新关联到 `token` 指的文件夹（见 `shimmer_io` 的
/// `Project::plan_relink`）。什么都不改，配上了的等 [`project_relink_apply`]。
#[tauri::command(async)]
pub fn project_relink_folder(
    projects: State<'_, Projects>,
    relinking: State<'_, Relinking>,
    project_id: String,
    token: String,
    progress: Channel<RelinkProgress>,
) -> R<RelinkReport> {
    relinking.check(&projects, &project_id, &token, &mut |done, total| {
        // 上万张时不用每张都说
        if done % 16 == 0 || done == total {
            let _ = progress.send(RelinkProgress { done, total });
        }
    })
}

/// 用户看过核对的结果、确认了：照着改。之后界面重新扫描一遍。
#[tauri::command(async)]
pub fn project_relink_apply(
    projects: State<'_, Projects>,
    relinking: State<'_, Relinking>,
    project_id: String,
) -> R<RelinkReport> {
    relinking.apply(&projects, &project_id)
}

/// 不重新关联了：停掉正在进行的核对，或丢掉等着确认的结果。什么都不改。
#[tauri::command]
pub fn project_relink_cancel(relinking: State<'_, Relinking>) {
    relinking.cancel();
}
