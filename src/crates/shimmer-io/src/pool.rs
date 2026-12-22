//! 可伸缩的后台线程池。
//!
//! 网络路径卡住时，执行它的线程会一直卡着（阻塞的系统调用没法从外面打断）。为了不让后面的操作
//! 全排在卡住的线程后面，有活要干而没有空闲线程时就补一个新线程，直到上限；空闲久了的线程自己退出。
//! 到了上限以后新操作会排队，但调用方仍然在各自的期限到时拿到"超时"，不会一直等。
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

type Job = Box<dyn FnOnce() + Send>;

struct State {
    jobs: VecDeque<Job>,
    idle: usize,
    total: usize,
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    min: usize,
    max: usize,
    idle_exit: Duration,
}

pub(crate) struct Pool {
    shared: Arc<Shared>,
}

impl Pool {
    pub(crate) fn new(min: usize, max: usize) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State { jobs: VecDeque::new(), idle: 0, total: 0, closed: false }),
            cv: Condvar::new(),
            min: min.max(1),
            max: max.max(min.max(1)),
            idle_exit: Duration::from_secs(30),
        });
        Self { shared }
    }

    pub(crate) fn submit(&self, job: Job) {
        let spawn = {
            let mut s = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            s.jobs.push_back(job);
            let spawn = s.jobs.len() > s.idle && s.total < self.shared.max;
            if spawn {
                s.total += 1;
            }
            spawn
        };
        if spawn {
            let shared = self.shared.clone();
            let ok = std::thread::Builder::new().name("shimmer-io".into()).spawn(move || worker(&shared)).is_ok();
            if !ok {
                // 建不了新线程（资源耗尽）：已有的线程会接着干，期限到了调用方照样拿到超时
                self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).total -= 1;
                log::warn!("文件访问层建不了新的后台线程");
            }
        } else {
            self.shared.cv.notify_one();
        }
    }

    /// 当前线程数（测试用）。
    #[cfg(test)]
    pub(crate) fn threads(&self) -> usize {
        self.shared.state.lock().unwrap().total
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.shared.cv.notify_all();
    }
}

fn worker(shared: &Shared) {
    let mut s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(job) = s.jobs.pop_front() {
            drop(s);
            job();
            s = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        if s.closed {
            s.total -= 1;
            return;
        }
        s.idle += 1;
        let (g, r) = shared.cv.wait_timeout(s, shared.idle_exit).unwrap_or_else(|e| e.into_inner());
        s = g;
        s.idle -= 1;
        if r.timed_out() && s.jobs.is_empty() && s.total > shared.min {
            s.total -= 1;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn 线程卡住时补新线程() {
        let pool = Pool::new(1, 8);
        let (block_tx, block_rx) = mpsc::channel::<()>();
        let block_rx = Arc::new(Mutex::new(block_rx));
        // 先让三个任务卡住
        for _ in 0..3 {
            let rx = block_rx.clone();
            pool.submit(Box::new(move || {
                let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
            }));
        }
        // 第四个任务照样很快执行
        let (tx, rx) = mpsc::channel();
        pool.submit(Box::new(move || tx.send(()).unwrap()));
        rx.recv_timeout(Duration::from_secs(2)).expect("被卡住的任务挡住了");
        assert!(pool.threads() >= 2);
        drop(block_tx);
    }
}
