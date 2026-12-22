//! 后台操作的句柄、超时和取消。
//!
//! 每个操作的结果放在一个"槽"里，三方抢着填：后台线程的真实结果、看门狗的"超时"、取消令牌的"已取消"。
//! 谁先填谁算数，后来的被丢弃。所以调用方最晚在"超时"那一刻拿到结果，不管底层是不是还卡着
//! （卡住的线程留在后台，结果被丢弃；线程池会补新的线程，见 `pool.rs`）。
//!
//! [`IoTask`] 既能阻塞等待（[`IoTask::wait`]），也能在任何异步运行时里 `.await`（实现了 `Future`），
//! 不依赖特定的异步运行时。
use crate::error::{ErrorKind, IoError, Op};
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

/// 能被看门狗或取消令牌提前结束的东西。
pub(crate) trait Expire: Send + Sync {
    fn expire(&self, kind: ErrorKind);
    fn is_done(&self) -> bool;
}

struct SlotState<T> {
    result: Option<Result<T, IoError>>,
    done: bool,
    waker: Option<Waker>,
}

pub(crate) struct Slot<T> {
    state: Mutex<SlotState<T>>,
    cv: Condvar,
    op: Op,
    path: Option<PathBuf>,
}

impl<T> Slot<T> {
    pub(crate) fn new(op: Op, path: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SlotState { result: None, done: false, waker: None }),
            cv: Condvar::new(),
            op,
            path,
        })
    }

    /// 填入结果。已经有结果时丢弃这一个，返回 false。
    pub(crate) fn complete(&self, r: Result<T, IoError>) -> bool {
        let waker = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.done {
                return false;
            }
            s.done = true;
            s.result = Some(r);
            s.waker.take()
        };
        self.cv.notify_all();
        if let Some(w) = waker {
            w.wake();
        }
        true
    }
}

impl<T: Send> Expire for Slot<T> {
    fn expire(&self, kind: ErrorKind) {
        let detail = match kind {
            ErrorKind::Timeout => "超过了规定时间",
            ErrorKind::Cancelled => "调用方取消",
            _ => "",
        };
        self.complete(Err(IoError::new(kind, self.op, self.path.clone(), detail)));
    }
    fn is_done(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).done
    }
}

/// 一个后台文件操作。可以阻塞等待，也可以 `.await`。丢掉它不会取消底层操作，只是不再关心结果。
#[must_use = "不等待就拿不到结果，也看不到错误"]
pub struct IoTask<T> {
    slot: Arc<Slot<T>>,
}

impl<T> IoTask<T> {
    pub(crate) fn new(slot: Arc<Slot<T>>) -> Self {
        Self { slot }
    }

    /// 已经完成（成功、失败、超时或取消）的任务。
    pub fn ready(r: Result<T, IoError>) -> Self {
        let slot = Slot::new(Op::Metadata, None);
        slot.complete(r);
        Self { slot }
    }

    /// 阻塞到有结果为止。超时由操作自己的期限保证，这里不再另设。
    pub fn wait(self) -> Result<T, IoError> {
        let mut s = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        while !s.done {
            s = self.slot.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        s.result.take().expect("结果只能取一次")
    }

    /// 已经有结果了吗。
    pub fn is_finished(&self) -> bool {
        self.slot.state.lock().unwrap_or_else(|e| e.into_inner()).done
    }
}

impl<T> Future for IoTask<T> {
    type Output = Result<T, IoError>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut s = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.done {
            Poll::Ready(s.result.take().expect("结果只能取一次"))
        } else {
            s.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

// ---------- 取消 ----------

struct CancelInner {
    cancelled: AtomicBool,
    listeners: Mutex<Vec<Weak<dyn Expire>>>,
}

/// 取消令牌。可以克隆，克隆的令牌是同一个；取消后所有登记了它的操作立即以"已取消"结束。
#[derive(Clone)]
pub struct CancelToken(Arc<CancelInner>);

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self(Arc::new(CancelInner { cancelled: AtomicBool::new(false), listeners: Mutex::new(Vec::new()) }))
    }
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        let listeners = std::mem::take(&mut *self.0.listeners.lock().unwrap_or_else(|e| e.into_inner()));
        for l in listeners.iter().filter_map(Weak::upgrade) {
            l.expire(ErrorKind::Cancelled);
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    pub(crate) fn register(&self, e: Weak<dyn Expire>) {
        {
            let mut l = self.0.listeners.lock().unwrap_or_else(|e| e.into_inner());
            if l.len() >= 64 {
                l.retain(|w| w.upgrade().is_some_and(|x| !x.is_done()));
            }
            l.push(e.clone());
        }
        // 登记和取消可能同时发生：登记之后再看一次
        if self.is_cancelled()
            && let Some(x) = e.upgrade()
        {
            x.expire(ErrorKind::Cancelled);
        }
    }
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CancelToken({})", if self.is_cancelled() { "已取消" } else { "未取消" })
    }
}

// ---------- 看门狗 ----------

struct Entry {
    at: Instant,
    seq: u64,
    target: Weak<dyn Expire>,
}
impl PartialEq for Entry {
    fn eq(&self, o: &Self) -> bool {
        (self.at, self.seq) == (o.at, o.seq)
    }
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Entry {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.at, self.seq).cmp(&(o.at, o.seq))
    }
}

struct Watchdog {
    heap: Mutex<(BinaryHeap<Reverse<Entry>>, u64)>,
    cv: Condvar,
}

fn watchdog() -> &'static Watchdog {
    static W: OnceLock<&'static Watchdog> = OnceLock::new();
    W.get_or_init(|| {
        let w: &'static Watchdog =
            Box::leak(Box::new(Watchdog { heap: Mutex::new((BinaryHeap::new(), 0)), cv: Condvar::new() }));
        std::thread::Builder::new()
            .name("shimmer-io-watchdog".into())
            .spawn(move || w.run())
            .expect("建不了看门狗线程");
        w
    })
}

impl Watchdog {
    fn run(&self) {
        let mut g = self.heap.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            let mut due = Vec::new();
            while g.0.peek().is_some_and(|Reverse(e)| e.at <= now) {
                due.push(g.0.pop().unwrap().0.target);
            }
            if !due.is_empty() {
                drop(g);
                for t in due.iter().filter_map(Weak::upgrade) {
                    t.expire(ErrorKind::Timeout);
                }
                g = self.heap.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
            g = match g.0.peek() {
                Some(Reverse(e)) => {
                    let wait = e.at.saturating_duration_since(now);
                    self.cv.wait_timeout(g, wait).unwrap_or_else(|e| e.into_inner()).0
                }
                None => self.cv.wait(g).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

/// 到期时以"超时"结束 `target`。
pub(crate) fn arm_deadline(target: Weak<dyn Expire>, after: Duration) {
    let w = watchdog();
    let at = Instant::now() + after;
    let mut g = w.heap.lock().unwrap_or_else(|e| e.into_inner());
    g.1 += 1;
    let seq = g.1;
    let earliest = g.0.peek().is_none_or(|Reverse(e)| at < e.at);
    g.0.push(Reverse(Entry { at, seq, target }));
    drop(g);
    if earliest {
        w.cv.notify_one();
    }
}

/// 后台线程里执行操作时用的上下文：告诉操作是否该提前停下。
#[derive(Clone)]
pub struct Ctx {
    done: Arc<dyn Expire>,
    cancel: Option<CancelToken>,
}

impl Ctx {
    pub(crate) fn new(done: Arc<dyn Expire>, cancel: Option<CancelToken>) -> Self {
        Self { done, cancel }
    }
    /// 调用方已经拿到结果（超时、取消），或者取消了。长操作在块与块之间检查它。
    pub fn should_stop(&self) -> bool {
        self.done.is_done() || self.cancel.as_ref().is_some_and(CancelToken::is_cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 看门狗按时结束() {
        let slot: Arc<Slot<u32>> = Slot::new(Op::Read, None);
        let weak: Weak<dyn Expire> = Arc::downgrade(&(slot.clone() as Arc<dyn Expire>));
        arm_deadline(weak, Duration::from_millis(50));
        let t0 = Instant::now();
        let r = IoTask::new(slot.clone()).wait();
        assert_eq!(r.unwrap_err().kind(), ErrorKind::Timeout);
        assert!(t0.elapsed() < Duration::from_millis(1000));
        // 之后的真实结果被丢弃
        assert!(!slot.complete(Ok(1)));
    }

    #[test]
    fn 取消立即结束() {
        let token = CancelToken::new();
        let slot: Arc<Slot<u32>> = Slot::new(Op::Read, None);
        token.register(Arc::downgrade(&(slot.clone() as Arc<dyn Expire>)));
        token.cancel();
        assert_eq!(IoTask::new(slot).wait().unwrap_err().kind(), ErrorKind::Cancelled);
        // 已经取消的令牌，登记即结束
        let slot: Arc<Slot<u32>> = Slot::new(Op::Read, None);
        token.register(Arc::downgrade(&(slot.clone() as Arc<dyn Expire>)));
        assert_eq!(IoTask::new(slot).wait().unwrap_err().kind(), ErrorKind::Cancelled);
    }

    #[test]
    fn 可以在异步运行时外手动轮询() {
        use std::task::Wake;
        struct Flag(AtomicBool);
        impl Wake for Flag {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        let slot: Arc<Slot<u32>> = Slot::new(Op::Read, None);
        let mut task = IoTask::new(slot.clone());
        assert!(Pin::new(&mut task).poll(&mut cx).is_pending());
        slot.complete(Ok(7));
        assert!(flag.0.load(Ordering::SeqCst));
        assert!(matches!(Pin::new(&mut task).poll(&mut cx), Poll::Ready(Ok(7))));
    }
}
