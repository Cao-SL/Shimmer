//! 预览测试页和测速用的渲染线程：按网页的请求，用当时的编辑文档渲染测试图，通过预览接口送到屏幕。
//! 正式界面的预览走 `view_cmd.rs`（UI-20261216-02）。
//!
//! CORE-20261216-02 起走内核的三段管线：每个请求带着提交时的编辑文档快照，`pipeline::prepare` 编译后由
//! `AutoPipeline`（GPU 优先，不可用或出错时用 CPU）渲染整张图按长边缩放的预览。
//! 只保留最新一个请求，旧的直接丢弃；同时在路上的帧最多 `preview::SLOTS` 个，不堆积。
use crate::photo::{self, Photo, ms, render_frame};
use serde::{Deserialize, Serialize};
use shimmer_contract::EditDocument;
use shimmer_core::{
    AdapterChoice,
    gpu_pipeline::AutoPipeline,
    output::{OutputSpace, OutputTransform},
};
use shimmer_platform::preview::{FrameInfo, PreviewPresenter, SLOTS};
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Instant,
};
use tauri::{Wry, ipc::Channel};

/// 预览的长边上限（像素）
const MAX_LONG_EDGE: u32 = 8192;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub seq: u32,
    /// 拖动中用小图，松手后用清晰图（网页决定）
    pub long_edge: u32,
}

/// 发给网页的状态。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "state")]
pub enum Status {
    Starting,
    /// `photo` 为 false 时画的是启动时的测试图
    Ready {
        renderer: String,
        source_width: u32,
        source_height: u32,
        photo: bool,
    },
    Failed {
        message: String,
    },
}

struct Job {
    request: Request,
    document: EditDocument,
    /// 提交请求时的照片；换照片之前提交的请求仍画旧照片，文档和照片对得上
    photo: Option<Arc<Photo>>,
    received: Instant,
}

#[derive(Default)]
struct State {
    pending: Option<Job>,
    free_slots: [bool; SLOTS],
    status: Option<Channel<Status>>,
    last_status: Option<Status>,
    /// 当前画的图
    photo: Option<Arc<Photo>>,
    /// 渲染器名称；空表示渲染线程还没准备好
    renderer: String,
}

impl State {
    fn ready(&self) -> Option<Status> {
        let photo = self.photo.as_ref()?;
        if self.renderer.is_empty() {
            return None;
        }
        let (w, h) = photo.size();
        Some(Status::Ready {
            renderer: self.renderer.clone(),
            source_width: w,
            source_height: h,
            photo: !photo.is_test_image,
        })
    }

    fn send(&mut self, status: Status) {
        if let Some(ch) = &self.status {
            let _ = ch.send(status.clone());
        }
        self.last_status = Some(status);
    }
}

#[derive(Clone)]
pub struct Engine(Arc<(Mutex<State>, Condvar)>);

impl Engine {
    /// `renderer` 为 None 时只用 CPU。
    pub fn start(presenter: Arc<dyn PreviewPresenter<Wry>>, renderer: Option<AdapterChoice>) -> Self {
        let engine = Engine(Arc::default());
        engine.lock().free_slots = [true; SLOTS];
        let worker = engine.clone();
        std::thread::Builder::new()
            .name("render".into())
            .spawn(move || worker.run(presenter, renderer))
            .expect("无法创建渲染线程");
        engine
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 现在用的渲染器：`GPU：<名字>（<后端>）` 或 `CPU`；测量结果里要写（ARCH-20261216-02）
    #[cfg(feature = "bench")]
    pub fn renderer(&self) -> String {
        self.lock().renderer.clone()
    }

    /// 网页（重新）加载时调用，清掉上一个页面留下的状态。
    pub fn attach(&self, status: Channel<Status>) {
        let mut s = self.lock();
        s.pending = None;
        s.free_slots = [true; SLOTS];
        let _ = status.send(s.last_status.clone().unwrap_or(Status::Starting));
        s.status = Some(status);
        self.0.1.notify_all();
    }

    /// 网页的出图请求，带着这时的编辑文档。
    pub fn submit(&self, request: Request, document: EditDocument) {
        let mut s = self.lock();
        let photo = s.photo.clone();
        s.pending = Some(Job { request, document, photo, received: Instant::now() });
        self.0.1.notify_all();
    }

    /// 网页画完一帧。
    pub fn ack(&self, slot: u32) {
        let mut s = self.lock();
        if let Some(free) = s.free_slots.get_mut(slot as usize) {
            *free = true;
        }
        self.0.1.notify_all();
    }

    fn set_renderer(&self, name: String) {
        let mut s = self.lock();
        s.renderer = name;
        if let Some(status) = s.ready() {
            s.send(status);
        }
    }

    fn run(&self, presenter: Arc<dyn PreviewPresenter<Wry>>, choice: Option<AdapterChoice>) {
        // 只有预览测试页和测速用这条线程：等页面连上再准备，正式界面不必白占内存（UI-20261216-02）
        {
            let mut s = self.lock();
            while s.status.is_none() {
                s = self.0.1.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        }
        let start = Instant::now();
        let mut pipeline = AutoPipeline::new(choice.is_some(), choice.unwrap_or(AdapterChoice::Hardware));
        let display = OutputTransform::builtin(OutputSpace::Srgb);
        match photo::test_photo() {
            Ok(test) => {
                self.lock().photo = Some(Arc::new(test));
            }
            Err(e) => {
                log::error!("准备测试图失败：{e:#}");
                self.lock().send(Status::Failed { message: format!("{e:#}") });
                return;
            }
        }
        let mut current = pipeline.name();
        log::info!("渲染器就绪 {:.0} 毫秒：{current}", ms(start));
        self.set_renderer(current.clone());

        let cond = &self.0.1;
        let mut logged_photo = 0;
        loop {
            let (job, photo, slot) = {
                let mut s = self.lock();
                loop {
                    let slot = s.free_slots.iter().position(|free| *free);
                    if let (Some(slot), Some(_)) = (slot, &s.pending) {
                        let job = s.pending.take().unwrap();
                        let photo = job.photo.clone().or_else(|| s.photo.clone());
                        s.free_slots[slot] = false;
                        break (job, photo, slot);
                    }
                    s = cond.wait(s).unwrap_or_else(|e| e.into_inner());
                }
            };
            let Some(photo) = photo else {
                self.ack(slot as u32);
                continue;
            };
            let queue_ms = ms(job.received);
            let begin = Instant::now();
            let long_edge = job.request.long_edge.clamp(1, MAX_LONG_EDGE);
            let result = render_frame(&mut pipeline, &photo, &job.document, long_edge, &display);
            let render_ms = ms(begin);
            let (image, skipped) = match result {
                Ok(r) => r,
                Err(e) => {
                    log::error!("渲染失败：{e:#}");
                    self.ack(slot as u32);
                    continue;
                }
            };
            if photo.id != logged_photo {
                logged_photo = photo.id;
                log::info!(
                    "{}的第一帧：{}x{}，渲染 {render_ms:.0} 毫秒，{}",
                    if photo.is_test_image { "测试图" } else { "照片" },
                    image.width,
                    image.height,
                    pipeline.name()
                );
            }
            if skipped > 0 {
                log::debug!("渲染时跳过文档里 {skipped} 项内核不支持的内容");
            }
            // GPU 出错改用 CPU 后名字会变，告诉网页
            if pipeline.name() != current {
                current = pipeline.name();
                log::warn!("渲染器改为 {current}");
                self.set_renderer(current.clone());
            }
            let info = FrameInfo {
                seq: job.request.seq,
                width: image.width,
                height: image.height,
                slot: slot as u32,
                queue_ms,
                render_ms,
            };
            if let Err(e) = presenter.present(info, &image.data) {
                log::warn!("送出预览失败：{e:#}");
                self.ack(slot as u32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 状态字段名与网页一致() {
        let s = Status::Ready { renderer: "CPU".into(), source_width: 7056, source_height: 4704, photo: true };
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["state"], "ready");
        assert_eq!(json["sourceWidth"], 7056);
        assert_eq!(json["sourceHeight"], 4704);
        assert_eq!(json["photo"], true);
        let f = serde_json::to_value(Status::Failed { message: "x".into() }).unwrap();
        assert_eq!(f["state"], "failed");
        assert_eq!(f["message"], "x");
    }

    #[test]
    fn 请求按网页的字段名解析() {
        let r: Request = serde_json::from_str(r#"{"seq":3,"longEdge":1280}"#).unwrap();
        assert_eq!((r.seq, r.long_edge), (3, 1280));
    }
}
