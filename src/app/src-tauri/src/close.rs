//! UI-20261216-02：关窗口。先请界面把还没写的东西写完（设置是停手 0.3 秒后才写的，还有排队的打星、标旗），
//! 再关掉项目、放掉项目锁，最后关窗口。
//!
//! 界面没订阅（还没载入好、测速模式）时直接关；界面卡住时最多等 [`LIMIT`]，不会关不掉。
use crate::project_cmd::Projects;
use std::{
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tauri::{Manager, Runtime, State, Window, WindowEvent, ipc::Channel};

const LIMIT: Duration = Duration::from_secs(2);

/// 请界面收尾；返回送没送到
type Ask = Box<dyn Fn() -> bool + Send>;

#[derive(Default)]
struct Inner {
    ask: Option<Ask>,
    /// 已经在关了：再点关闭不重来
    closing: bool,
    ready: bool,
}

#[derive(Default)]
pub struct Closing {
    inner: Mutex<Inner>,
    changed: Condvar,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// 没有界面可等，直接关
    Now,
    /// 已经请界面收尾，等它（[`Closing::wait`]）
    Wait,
    /// 前一次还在等，这次不用管
    Already,
}

impl Closing {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn subscribe(&self, ask: Ask) {
        self.lock().ask = Some(ask);
    }

    fn begin(&self) -> Step {
        let mut s = self.lock();
        if s.closing {
            return Step::Already;
        }
        s.ready = false;
        s.closing = s.ask.as_ref().is_some_and(|ask| ask());
        if s.closing { Step::Wait } else { Step::Now }
    }

    /// 有内容写不进去，这次没有关：下次点关闭重新来
    fn refused(&self) {
        self.lock().closing = false;
    }

    fn ready(&self) {
        self.lock().ready = true;
        self.changed.notify_all();
    }

    /// 等界面说写完了；到时间还没说返回 false
    fn wait(&self, limit: Duration) -> bool {
        let (s, _) =
            self.changed.wait_timeout_while(self.lock(), limit, |s| !s.ready).unwrap_or_else(PoisonError::into_inner);
        s.ready
    }
}

/// 写完并关掉所有项目；有内容写不进去、窗口先不能关时返回假
fn close_projects<R: Runtime>(window: &Window<R>) -> bool {
    window.try_state::<Projects>().is_none_or(|p| p.close_window())
}

pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => match window.state::<Closing>().begin() {
            Step::Now => {
                if !close_projects(window) {
                    api.prevent_close();
                }
            }
            Step::Already => api.prevent_close(),
            Step::Wait => {
                api.prevent_close();
                let window = window.clone();
                // 不在主线程等：界面写设置的命令要靠主线程转交
                std::thread::spawn(move || {
                    if !window.state::<Closing>().wait(LIMIT) {
                        log::warn!("关窗口：界面没有在 {} 秒内写完，不再等", LIMIT.as_secs());
                    }
                    if !close_projects(&window) {
                        window.state::<Closing>().refused();
                        return;
                    }
                    if let Err(e) = window.destroy() {
                        log::error!("关窗口失败：{e}");
                    }
                });
            }
        },
        WindowEvent::Destroyed => {
            if let Some(p) = window.try_state::<Projects>() {
                p.close_all();
            }
        }
        _ => {}
    }
}

/// 界面载入后调用一次：关窗口前往这个通道发一条消息，界面写完后调用 `close_ready`。重新载入后以新的为准。
#[tauri::command]
pub fn close_subscribe(closing: State<'_, Closing>, events: Channel<()>) {
    closing.subscribe(Box::new(move || events.send(()).is_ok()));
}

#[tauri::command]
pub fn close_ready(closing: State<'_, Closing>) {
    closing.ready();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn 没有界面或送不到_直接关() {
        let c = Closing::default();
        assert_eq!(c.begin(), Step::Now);
        c.subscribe(Box::new(|| false));
        assert_eq!(c.begin(), Step::Now);
        assert_eq!(c.begin(), Step::Now);
    }

    #[test]
    fn 请界面收尾一次_写完就不再等_重复点关闭不重来() {
        let c = Arc::new(Closing::default());
        let asked = Arc::new(AtomicUsize::new(0));
        let n = asked.clone();
        // 上一次留下的"写完了"不算数
        c.ready();
        c.subscribe(Box::new(move || n.fetch_add(1, Ordering::SeqCst) == 0));
        assert_eq!(c.begin(), Step::Wait);
        assert!(!c.wait(Duration::ZERO));
        assert_eq!(c.begin(), Step::Already);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let other = c.clone();
        let waiting = std::thread::spawn(move || other.wait(LONG));
        c.ready();
        assert!(waiting.join().unwrap());
    }

    #[test]
    fn 界面卡住_到时间就不等了() {
        let c = Closing::default();
        c.subscribe(Box::new(|| true));
        assert_eq!(c.begin(), Step::Wait);
        assert!(!c.wait(Duration::from_millis(20)));
    }

    #[test]
    fn 重新载入后问新的界面() {
        let c = Closing::default();
        c.subscribe(Box::new(|| panic!("旧的界面已经不在了")));
        c.subscribe(Box::new(|| true));
        assert_eq!(c.begin(), Step::Wait);
    }
}
