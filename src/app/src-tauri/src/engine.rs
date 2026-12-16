//! 渲染线程：生成测试图，按网页的请求渲染预览，通过预览接口送到屏幕。
//!
//! 只保留最新一个请求，旧的直接丢弃；同时在路上的帧最多 `preview::SLOTS` 个，不堆积。
use serde::{Deserialize, Serialize};
use shimmer_core::{AdapterChoice, AutoRenderer, Params, PreviewSource, Renderer, TEST_IMAGE_SIZE, test_image};
use shimmer_platform::preview::{FrameInfo, PreviewPresenter, SLOTS};
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Instant,
};
use tauri::{Wry, ipc::Channel};

const TEST_IMAGE_SEED: u64 = 20261216;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub seq: u32,
    pub params: Params,
    pub long_edge: u32,
}

/// 发给网页的状态。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "state")]
pub enum Status {
    Starting,
    Ready { renderer: String, source_width: u32, source_height: u32 },
    Failed { message: String },
}

struct Job {
    request: Request,
    received: Instant,
}

#[derive(Default)]
struct State {
    pending: Option<Job>,
    free_slots: [bool; SLOTS],
    status: Option<Channel<Status>>,
    last_status: Option<Status>,
}

#[derive(Clone)]
pub struct Engine(Arc<(Mutex<State>, Condvar)>);

impl Engine {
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

    /// 网页（重新）加载时调用，清掉上一个页面留下的状态。
    pub fn attach(&self, status: Channel<Status>) {
        let mut s = self.lock();
        s.pending = None;
        s.free_slots = [true; SLOTS];
        let _ = status.send(s.last_status.clone().unwrap_or(Status::Starting));
        s.status = Some(status);
        self.0.1.notify_all();
    }

    pub fn submit(&self, request: Request) {
        self.lock().pending = Some(Job { request, received: Instant::now() });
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

    fn set_status(&self, status: Status) {
        let mut s = self.lock();
        if let Some(ch) = &s.status {
            let _ = ch.send(status.clone());
        }
        s.last_status = Some(status);
    }

    fn run(&self, presenter: Arc<dyn PreviewPresenter<Wry>>, choice: Option<AdapterChoice>) {
        let mut renderer = match prepare(choice) {
            Ok(r) => r,
            Err(e) => {
                log::error!("准备测试图失败：{e:#}");
                self.set_status(Status::Failed { message: format!("{e:#}") });
                return;
            }
        };
        let (w, h) = TEST_IMAGE_SIZE;
        let mut current = renderer.name();
        self.set_status(Status::Ready { renderer: current.clone(), source_width: w, source_height: h });

        let cond = &self.0.1;
        loop {
            let (job, slot) = {
                let mut s = self.lock();
                loop {
                    let slot = s.free_slots.iter().position(|free| *free);
                    if let (Some(slot), Some(_)) = (slot, &s.pending) {
                        let job = s.pending.take().unwrap();
                        s.free_slots[slot] = false;
                        break (job, slot);
                    }
                    s = cond.wait(s).unwrap_or_else(|e| e.into_inner());
                }
            };
            let queue_ms = ms(job.received);
            let start = Instant::now();
            let result = renderer.render(&job.request.params, job.request.long_edge.clamp(1, 8192));
            let render_ms = ms(start);
            let image = match result {
                Ok(image) => image,
                Err(e) => {
                    log::error!("渲染失败：{e:#}");
                    self.ack(slot as u32);
                    continue;
                }
            };
            // GPU 出错改用 CPU 后名字会变，告诉网页
            if renderer.name() != current {
                current = renderer.name();
                self.set_status(Status::Ready { renderer: current.clone(), source_width: w, source_height: h });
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

fn prepare(choice: Option<AdapterChoice>) -> anyhow::Result<AutoRenderer> {
    let start = Instant::now();
    let (w, h) = TEST_IMAGE_SIZE;
    let full = test_image(w, h, TEST_IMAGE_SEED)?;
    let generated = ms(start);
    let source = Arc::new(PreviewSource::from_full(&full)?);
    // 全尺寸图只用来生成缩小图，之后不再需要
    drop(full);
    let proxied = ms(start);
    let mut renderer = AutoRenderer::new(choice);
    renderer.set_source(source)?;
    log::info!(
        "测试图 {w}x{h} 生成 {generated:.0} 毫秒，缩小图完成 {proxied:.0} 毫秒，渲染器就绪 {:.0} 毫秒：{}",
        ms(start),
        renderer.name()
    );
    Ok(renderer)
}

fn ms(from: Instant) -> f32 {
    from.elapsed().as_secs_f32() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 状态字段名与网页一致() {
        let s = Status::Ready { renderer: "CPU".into(), source_width: 7056, source_height: 4704 };
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["state"], "ready");
        assert_eq!(json["sourceWidth"], 7056);
        assert_eq!(json["sourceHeight"], 4704);
        let f = serde_json::to_value(Status::Failed { message: "x".into() }).unwrap();
        assert_eq!(f["state"], "failed");
        assert_eq!(f["message"], "x");
    }

    #[test]
    fn 请求按网页的字段名解析() {
        let r: Request = serde_json::from_str(r#"{"seq":3,"params":{"exposure":1.5},"longEdge":1280}"#).unwrap();
        assert_eq!((r.seq, r.long_edge), (3, 1280));
        assert_eq!(r.params.exposure, 1.5);
    }
}
