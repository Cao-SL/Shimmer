//! 渲染线程与传图。只保留最新一个请求，旧的直接丢弃；最多 2 帧未画完，不堆积。
use crate::platform;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Condvar, Mutex, mpsc},
    time::Instant,
};
use tauri::{
    AppHandle, UriSchemeResponder,
    http::Response,
    ipc::{Channel, InvokeResponseBody},
};
use tv_core::{AdapterChoice, CpuRenderer, GpuRenderer, Params, Renderer, synthetic_image};

pub const HEADER_LEN: usize = 64;
pub const SLOTS: usize = 2;
/// 测试画面：2400 万像素
const SOURCE: (u32, u32) = (6000, 4000);
const SOURCE_SEED: u64 = 20261216;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub seq: u32,
    pub params: Params,
    pub long_edge: u32,
}

pub enum Sink {
    Channel,
    Shared,
    Protocol(UriSchemeResponder),
}

struct Job {
    request: Request,
    sink: Sink,
    received: Instant,
}

#[derive(Default)]
struct State {
    pending: Option<Job>,
    switch_to: Option<(String, mpsc::Sender<Result<String, String>>)>,
    /// 已送出、网页还没画完的帧数
    inflight: u32,
    free_slots: [bool; SLOTS],
    channel: Option<Channel<InvokeResponseBody>>,
}

#[derive(Clone)]
pub struct Engine(Arc<(Mutex<State>, Condvar)>);

/// 随图返回的一帧信息。网页按同样顺序读取，见 preview.ts。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameInfo {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub long_edge: u32,
    /// 从收到请求到开始渲染
    pub queue_ms: f32,
    pub render_ms: f32,
    pub slot: i32,
}

impl Engine {
    pub fn start(app: AppHandle) -> Self {
        let engine = Engine(Arc::default());
        let worker = engine.clone();
        std::thread::Builder::new()
            .name("render".into())
            .spawn(move || worker.run(app))
            .expect("无法创建渲染线程");
        engine
    }

    /// 网页（重新）加载时调用，清掉上一个页面留下的状态。
    pub fn attach(&self, channel: Channel<InvokeResponseBody>) {
        let mut s = self.0.0.lock().unwrap();
        s.channel = Some(channel);
        s.pending = None;
        s.inflight = 0;
        s.free_slots = [true; SLOTS];
        self.0.1.notify_all();
    }

    pub fn submit(&self, request: Request, sink: Sink) {
        let job = Job { request, sink, received: Instant::now() };
        let old = self.0.0.lock().unwrap().pending.replace(job);
        self.0.1.notify_all();
        if let Some(Job { sink: Sink::Protocol(responder), .. }) = old {
            responder.respond(empty_response());
        }
    }

    /// 网页画完一帧。
    pub fn ack(&self, slot: i32) {
        let mut s = self.0.0.lock().unwrap();
        s.inflight = s.inflight.saturating_sub(1);
        if let Some(free) = usize::try_from(slot).ok().and_then(|i| s.free_slots.get_mut(i)) {
            *free = true;
        }
        self.0.1.notify_all();
    }

    /// 换渲染器，返回它的名称。
    pub fn switch(&self, kind: String) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        self.0.0.lock().unwrap().switch_to = Some((kind, tx));
        self.0.1.notify_all();
        rx.recv().map_err(|e| e.to_string())?
    }

    fn run(&self, app: AppHandle) {
        let (lock, cond) = &*self.0;
        let mut renderer: Option<Box<dyn Renderer>> = None;
        loop {
            let (job, slot) = {
                let mut s = lock.lock().unwrap();
                loop {
                    if let Some((kind, reply)) = s.switch_to.take() {
                        drop(s);
                        drop(renderer.take()); // 先释放旧的，避免同时占两份原图内存
                        let result = make_renderer(&kind);
                        let _ = reply.send(result.as_ref().map(|r| r.name()).map_err(|e| format!("{e:#}")));
                        renderer = result.ok();
                        s = lock.lock().unwrap();
                        continue;
                    }
                    let slot = s.free_slots.iter().position(|free| *free);
                    if renderer.is_some() && s.inflight < SLOTS as u32 && slot.is_some() && s.pending.is_some() {
                        break (s.pending.take().unwrap(), slot.unwrap());
                    }
                    s = cond.wait(s).unwrap();
                }
            };
            let queue_ms = ms(job.received);
            let start = Instant::now();
            let image = match renderer.as_mut().unwrap().render(&job.request.params, job.request.long_edge) {
                Ok(image) => image,
                Err(e) => {
                    eprintln!("渲染失败：{e:#}");
                    continue;
                }
            };
            let mut info = FrameInfo {
                seq: job.request.seq,
                width: image.width,
                height: image.height,
                long_edge: job.request.long_edge,
                queue_ms,
                render_ms: ms(start),
                slot: -1,
            };
            let mut s = lock.lock().unwrap();
            s.inflight += 1;
            match job.sink {
                Sink::Channel => {
                    let channel = s.channel.clone();
                    drop(s);
                    if let Some(channel) = channel {
                        let _ = channel.send(InvokeResponseBody::Raw(pack(&info, &image.data)));
                    }
                }
                Sink::Protocol(responder) => {
                    drop(s);
                    responder.respond(
                        Response::builder()
                            .header("Access-Control-Allow-Origin", "*")
                            .header("Cache-Control", "no-store")
                            .header("Content-Type", "application/octet-stream")
                            .body(pack(&info, &image.data))
                            .unwrap(),
                    );
                }
                Sink::Shared => {
                    s.free_slots[slot] = false;
                    drop(s);
                    info.slot = slot as i32;
                    if let Err(e) = platform::send_shared(&app, info, &image.data) {
                        eprintln!("共享内存传图失败：{e:#}");
                    }
                }
            }
        }
    }
}

fn make_renderer(kind: &str) -> anyhow::Result<Box<dyn Renderer>> {
    let mut renderer: Box<dyn Renderer> = match kind {
        "cpu" => Box::new(CpuRenderer::default()),
        "gpu" => Box::new(GpuRenderer::new(AdapterChoice::Hardware)?),
        "software" => Box::new(GpuRenderer::new(AdapterChoice::Software)?),
        "pattern" => return Ok(Box::new(crate::crash::PatternRenderer)),
        _ => anyhow::bail!("未知渲染器 {kind}"),
    };
    renderer.set_source(&synthetic_image(SOURCE.0, SOURCE.1, SOURCE_SEED))?;
    Ok(renderer)
}

fn ms(from: Instant) -> f32 {
    from.elapsed().as_secs_f32() * 1000.0
}

/// 固定长度的小端帧头 + RGBA 像素。
fn pack(info: &FrameInfo, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + pixels.len());
    for v in [info.seq, info.width, info.height, info.long_edge] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in [info.queue_ms, info.render_ms] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.resize(HEADER_LEN, 0);
    out.extend_from_slice(pixels);
    out
}

pub fn empty_response() -> Response<Vec<u8>> {
    Response::builder().status(204).header("Access-Control-Allow-Origin", "*").body(Vec::new()).unwrap()
}
