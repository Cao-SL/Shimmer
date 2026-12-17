//! 自动保存。
//!
//! 改动只在内存里做标记（第一次改动的时刻）；后台线程每隔一小段检查一次，标记满
//! [`LibraryConfig::autosave_delay`](super::LibraryConfig) 的就写盘。连续修改时从第一次改动算起，
//! 所以一直在改也会按时落盘。写盘用原子写：程序在任何时刻被强制结束，文件要么是旧内容，要么是新内容。
//!
//! 写盘失败（磁盘满、项目包所在位置掉线）时保留标记，隔 [`RETRY_DELAY`] 再试，并发出事件；内容不合契约
//! （不应发生）时只记日志和发事件，不再重试。
use super::{ProjectEvent, RETRY_DELAY, Shared, lock};
use crate::{IoError, Opts};
use shimmer_contract::project::{self as pf, layout};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

enum Target {
    Project,
    Photo(String),
}

struct Job {
    target: Target,
    rel: String,
    text: Result<String, shimmer_contract::CommandError>,
    since: Instant,
}

pub(super) fn saver_loop(sh: Arc<Shared>) {
    let tick = (sh.lib.cfg.autosave_delay / 5).clamp(Duration::from_millis(10), Duration::from_millis(100));
    loop {
        {
            let st = lock(&sh.state);
            let (st, _) = sh.wake.wait_timeout(st, tick).unwrap_or_else(|e| e.into_inner());
            if st.closing {
                return;
            }
        }
        if let Err(e) = save_due(&sh, false) {
            log::warn!("自动保存失败，稍后重试：{e}");
        }
    }
}

/// 写盘。`force` 为真时不管到没到时间、也不管上次失败后的等待，全部写。返回写了几个文件。
pub(super) fn save_due(sh: &Shared, force: bool) -> Result<usize, IoError> {
    if sh.locked_out() {
        return Ok(0);
    }
    let _order = lock(&sh.save_lock);
    let now = Instant::now();
    let delay = sh.lib.cfg.autosave_delay;
    let due = |t: Instant| force || now.duration_since(t) >= delay;
    let jobs = {
        let mut st = lock(&sh.state);
        sh.take_external_marks(&mut st);
        if !force && st.retry_after.is_some_and(|t| now < t) {
            return Ok(0);
        }
        let mut jobs = Vec::new();
        if let Some(t) = st.dirty_project
            && due(t)
        {
            st.dirty_project = None;
            jobs.push(Job {
                target: Target::Project,
                rel: layout::PROJECT_FILE.to_owned(),
                text: pf::save_project(&st.file),
                since: t,
            });
        }
        let ids: Vec<String> = st.dirty_photos.iter().filter(|(_, t)| due(**t)).map(|(k, _)| k.clone()).collect();
        for id in ids {
            let since = st.dirty_photos.remove(&id).unwrap_or(now);
            if let Some(super::EditsSlot::Loaded(pe)) = st.edits.get(&id) {
                jobs.push(Job {
                    rel: format!("{}/{}", layout::photo_dir(&id), layout::EDIT_FILE),
                    text: pe.to_file().and_then(|f| pf::save_photo_edits(&f)),
                    target: Target::Photo(id),
                    since,
                });
            }
        }
        jobs
    };
    if jobs.is_empty() {
        return Ok(0);
    }
    let fs = &sh.lib.fs;
    let mut written = 0;
    let mut first_err: Option<IoError> = None;
    for job in jobs {
        let text = match job.text {
            Ok(t) => t,
            Err(e) => {
                // 契约拒绝写出（例如文件来自更新版本）：不应走到这里，写盘前已经挡住了
                log::error!("内容不合契约，没有写盘：{}", e.message);
                continue;
            }
        };
        let r = sh.root.join(&job.rel).and_then(|p| {
            if let Some(parent) = p.parent()
                && !parent.is_root()
            {
                fs.create_dir_all(&parent, Opts::default()).wait()?;
            }
            fs.write_atomic(&p, text.into_bytes(), Opts::default()).wait()
        });
        let mut st = lock(&sh.state);
        match r {
            Ok(()) => {
                written += 1;
                if let Target::Photo(id) = &job.target {
                    st.has_dir.insert(id.clone());
                }
            }
            Err(e) => {
                // 留着标记，下次再写（保留最早的时刻）
                match &job.target {
                    Target::Project => {
                        let t = st.dirty_project.map_or(job.since, |t| t.min(job.since));
                        st.dirty_project = Some(t);
                    }
                    Target::Photo(id) => {
                        let t = st.dirty_photos.get(id).map_or(job.since, |t| (*t).min(job.since));
                        st.dirty_photos.insert(id.clone(), t);
                    }
                }
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    let mut st = lock(&sh.state);
    match first_err {
        Some(e) => {
            st.retry_after = Some(Instant::now() + RETRY_DELAY);
            st.save_failed = true;
            drop(st);
            sh.emit(ProjectEvent::SaveFailed { project_id: sh.project_id.clone(), error: (&e).into() });
            Err(e)
        }
        None => {
            st.retry_after = None;
            if std::mem::take(&mut st.save_failed) {
                drop(st);
                sh.emit(ProjectEvent::SaveRecovered { project_id: sh.project_id.clone() });
            }
            Ok(written)
        }
    }
}
