//! UI-20261216-02：关窗口。先请界面把还没写的东西写完（设置是停手 0.3 秒后才写的，还有排队的打星、标旗），
//! 再关掉项目、放掉项目锁，最后关窗口。
//!
//! 界面没订阅（还没载入好、测速模式）时直接关；界面卡住时最多等 [`LIMIT`]，不会关不掉。
//!
//! 有内容写不进硬盘时这次不关，把是哪些、为什么告诉界面，由用户选再试（再关一次）还是放弃（[`close_window`]）。
//! 界面出不了提示时（没载入、出错页、卡住），第二次点关闭就放行，见 [`Projects`] 的 `close_window`。
//!
//! 导出队列在改动都写进去了才停：有内容写不进去、或用户选了"先不关"，正在做的导出接着做。停在关项目之前，
//! 已经导出的那些还来得及记进项目。停要几秒，这期间又改了的停完再写一遍，写不进去照样不关（这时导出已经停了）。
use crate::{export_cmd::Exports, project_cmd::Projects};
use serde::Serialize;
use shimmer_io::CloseError;
use std::{
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tauri::{Manager, Runtime, State, WebviewWindow, Window, WindowEvent, ipc::Channel};

const LIMIT: Duration = Duration::from_secs(2);

/// 发给界面的消息
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CloseEvent {
    /// 窗口要关了，把没写的写完，再调 `close_ready`
    Ask,
    /// 有内容写不进硬盘，这次没有关
    Refused { unsaved: Vec<CloseError> },
}

/// 发一条消息给界面；返回送没送到
type Tell = Box<dyn Fn(CloseEvent) -> bool + Send>;

#[derive(Default)]
struct Inner {
    tell: Option<Tell>,
    /// 已经在关了：再点关闭不重来
    closing: bool,
    ready: Option<Ready>,
}

/// 界面写完了
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ready {
    /// 有内容写不进去时，界面能不能出提示让用户选
    can_prompt: bool,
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

    fn subscribe(&self, tell: Tell) {
        self.lock().tell = Some(tell);
    }

    fn begin(&self) -> Step {
        let mut s = self.lock();
        if s.closing {
            return Step::Already;
        }
        s.ready = None;
        s.closing = s.tell.as_ref().is_some_and(|tell| tell(CloseEvent::Ask));
        if s.closing { Step::Wait } else { Step::Now }
    }

    /// 有内容写不进去，这次没有关：告诉界面，下次点关闭重新来
    fn refused(&self, unsaved: Vec<CloseError>) {
        let mut s = self.lock();
        s.closing = false;
        if let Some(tell) = &s.tell {
            tell(CloseEvent::Refused { unsaved });
        }
    }

    fn ready(&self, r: Ready) {
        self.lock().ready = Some(r);
        self.changed.notify_all();
    }

    /// 等界面说写完了；到时间还没说返回 None
    fn wait(&self, limit: Duration) -> Option<Ready> {
        let (s, _) = self
            .changed
            .wait_timeout_while(self.lock(), limit, |s| s.ready.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        s.ready
    }
}

/// 停掉导出：正写着的临时文件删掉，已经导出的记进项目。要在关项目之前调。
fn stop_exports<R: Runtime>(app: &impl Manager<R>) {
    if let Some(e) = app.try_state::<Exports>() {
        e.stop();
    }
}

/// 写完并关掉所有项目。有内容写不进去、窗口先不能关时告诉界面，返回假。
fn close_projects<R: Runtime>(window: &Window<R>, can_prompt: bool) -> bool {
    let Some(projects) = window.try_state::<Projects>() else { return true };
    match projects.close_window(can_prompt, || stop_exports(window)) {
        Ok(()) => true,
        Err(unsaved) => {
            window.state::<Closing>().refused(unsaved);
            false
        }
    }
}

pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => match window.state::<Closing>().begin() {
            Step::Now => {
                if !close_projects(window, false) {
                    api.prevent_close();
                }
            }
            Step::Already => api.prevent_close(),
            Step::Wait => {
                api.prevent_close();
                let window = window.clone();
                // 不在主线程等：界面写设置的命令要靠主线程转交
                std::thread::spawn(move || {
                    let ready = window.state::<Closing>().wait(LIMIT);
                    if ready.is_none() {
                        log::warn!("关窗口：界面没有在 {} 秒内写完，不再等", LIMIT.as_secs());
                    }
                    if !close_projects(&window, ready.is_some_and(|r| r.can_prompt)) {
                        return;
                    }
                    if let Err(e) = window.destroy() {
                        log::error!("关窗口失败：{e}");
                    }
                });
            }
        },
        WindowEvent::Destroyed => {
            stop_exports(window);
            if let Some(p) = window.try_state::<Projects>() {
                p.close_all();
            }
        }
        _ => {}
    }
}

/// 界面载入后调用一次：关窗口的事（[`CloseEvent`]）往这个通道发。重新载入后以新的为准。
#[tauri::command]
pub fn close_subscribe(closing: State<'_, Closing>, events: Channel<CloseEvent>) {
    closing.subscribe(Box::new(move |e| events.send(e).is_ok()));
}

/// 界面写完了。`can_prompt`：有内容写不进去时界面能出提示让用户选
#[tauri::command]
pub fn close_ready(closing: State<'_, Closing>, can_prompt: bool) {
    closing.ready(Ready { can_prompt });
}

/// 用户在"没能存到硬盘"的提示里选了再试（和点窗口的关闭按钮一样）或者放弃（再写一次，写不成也关）
#[tauri::command(async)]
pub fn close_window(
    window: WebviewWindow,
    projects: State<'_, Projects>,
    discard: bool,
) -> Result<(), crate::project_cmd::CmdError> {
    let closed = if discard {
        stop_exports(&window);
        projects.close_all();
        window.destroy()
    } else {
        window.close()
    };
    closed.map_err(|e| crate::project_cmd::CmdError::new("closeFailed", e.to_string()))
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
        c.subscribe(Box::new(|_| false));
        assert_eq!(c.begin(), Step::Now);
        assert_eq!(c.begin(), Step::Now);
    }

    #[test]
    fn 请界面收尾一次_写完就不再等_重复点关闭不重来() {
        let c = Arc::new(Closing::default());
        let asked = Arc::new(AtomicUsize::new(0));
        let n = asked.clone();
        // 上一次留下的"写完了"不算数
        c.ready(Ready { can_prompt: false });
        c.subscribe(Box::new(move |_| n.fetch_add(1, Ordering::SeqCst) == 0));
        assert_eq!(c.begin(), Step::Wait);
        assert_eq!(c.wait(Duration::ZERO), None);
        assert_eq!(c.begin(), Step::Already);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let other = c.clone();
        let waiting = std::thread::spawn(move || other.wait(LONG));
        c.ready(Ready { can_prompt: true });
        assert_eq!(waiting.join().unwrap(), Some(Ready { can_prompt: true }));
    }

    #[test]
    fn 界面卡住_到时间就不等了() {
        let c = Closing::default();
        c.subscribe(Box::new(|_| true));
        assert_eq!(c.begin(), Step::Wait);
        assert_eq!(c.wait(Duration::from_millis(20)), None);
    }

    #[test]
    fn 被拦下时告诉界面_再点关闭重新来() {
        let c = Closing::default();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s = sent.clone();
        c.subscribe(Box::new(move |e| {
            s.lock().unwrap().push(serde_json::to_value(e).unwrap());
            true
        }));
        assert_eq!(c.begin(), Step::Wait);
        let error =
            (&shimmer_io::IoError::new(shimmer_io::ErrorKind::DiskFull, shimmer_io::Op::Write, None, "x")).into();
        c.refused(vec![CloseError {
            project_id: "p".into(),
            unsaved_project: true,
            unsaved_photos: vec!["a".into()],
            error,
        }]);
        assert_eq!(c.begin(), Step::Wait, "不能一直当成正在关");
        let sent = sent.lock().unwrap();
        assert_eq!(sent.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["ask", "refused", "ask"]);
        // 界面照这几个字段读（backend/tauri/errors.ts 的 RawUnsaved）
        let u = &sent[1]["unsaved"][0];
        assert_eq!(
            (&u["projectId"], &u["unsavedProject"], &u["unsavedPhotos"][0]),
            (&"p".into(), &true.into(), &"a".into())
        );
        assert_eq!(u["error"]["kind"], "diskFull");
    }

    #[test]
    fn 重新载入后问新的界面() {
        let c = Closing::default();
        c.subscribe(Box::new(|_| panic!("旧的界面已经不在了")));
        c.subscribe(Box::new(|_| true));
        assert_eq!(c.begin(), Step::Wait);
    }
}
