//! 同一个目标上的改名、删除按先后排队。
//!
//! 换上新内容的那一步（改名）一旦交给系统就收不回来：卡住时调用方按期限拿到"超时"，可这次改名以后仍可能完成。
//! 如果这期间又写了更新的内容，晚到的旧改名会把它盖掉。只在改名之前核对"自己是不是最新的一次"挡不住
//! （核对完、改名卡住、新的先换上、旧的才落地），所以这里要求**先发出的完成之前，后来的不发出**：
//! 后来的一直等，等到自己的期限就放弃，由调用方以后再试。
use crate::{location::path_segments, task::Ctx};
use std::{
    path::Path,
    sync::{Condvar, Mutex, MutexGuard},
    time::Duration,
};

/// 等的时候隔多久看一次调用方是否已经放弃。
const POLL: Duration = Duration::from_millis(20);

type Key = Vec<String>;

#[derive(Default)]
struct Busy {
    next: u64,
    items: Vec<(u64, Vec<Key>)>,
}

/// 正在进行的改名、删除。
#[derive(Default)]
pub(crate) struct Commits {
    busy: Mutex<Busy>,
    done: Condvar,
}

/// 一次改名或删除占着它的目标；放下时让等着的继续。
pub(crate) struct Commit<'a> {
    owner: &'a Commits,
    id: u64,
}

/// 同一个路径，或一个在另一个里面。
fn overlap(a: &Key, b: &Key) -> bool {
    a.iter().zip(b).all(|(x, y)| x == y)
}

impl Commits {
    fn lock(&self) -> MutexGuard<'_, Busy> {
        self.busy.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 占住这些路径。同一路径（或它的上级、下级）上还有没完成的就等；调用方已经放弃时返回 None，不能再动手。
    pub(crate) fn begin(&self, ctx: &Ctx, paths: &[&Path]) -> Option<Commit<'_>> {
        let keys: Vec<Key> = paths.iter().map(|p| path_segments(p)).collect();
        let mut b = self.lock();
        while b.items.iter().flat_map(|(_, k)| k).any(|k| keys.iter().any(|x| overlap(x, k))) {
            if ctx.should_stop() {
                return None;
            }
            b = self.done.wait_timeout(b, POLL).unwrap_or_else(|e| e.into_inner()).0;
        }
        // 占住之后再看一次：从这里起，即使调用方随后放弃，后来的写入也会等这一次做完
        if ctx.should_stop() {
            return None;
        }
        b.next += 1;
        let id = b.next;
        b.items.push((id, keys));
        Some(Commit { owner: self, id })
    }

    /// 这个目录里还有没有没完成的改名、删除。
    pub(crate) fn pending_under(&self, dir: &Path) -> bool {
        let dir = path_segments(dir);
        self.lock().items.iter().flat_map(|(_, k)| k).any(|k| overlap(k, &dir))
    }
}

impl Drop for Commit<'_> {
    fn drop(&mut self) {
        self.owner.lock().items.retain(|(id, _)| *id != self.id);
        self.owner.done.notify_all();
    }
}
