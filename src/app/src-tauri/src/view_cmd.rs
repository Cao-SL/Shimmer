//! 正式界面的"看"（UI-20261216-02）：打开当前照片、按编辑文档出预览、量直方图、出缩略图、渲染器状态。
//!
//! - 界面不接触路径：照片用 `{项目编号, 照片编号}` 指明，路径由 [`Hub`] 在打开的项目里找。
//! - 同一时间只留一张打开的照片（[`Session`]）：全尺寸浮点像素很大，8 GB 内存的机器只放得下一张。
//!   换照片时先放掉上一张再解下一张；用户又换了，就取消还没解完的那张。
//! - 预览（[`Views::preview`]）和测量都在后台线程里，用文档的副本：不占着文档的锁，渲染时照样能改。
//! - 像素按二进制返回：16 字节的头（宽、高、渲染毫秒数、跳过的项数，小端）加 RGBA 8 位；界面画到画布上。
//! - 原图只读（铁律 1）；日志只记扩展名、尺寸、耗时、错误种类（铁律 7）。
use crate::{
    edit::{DocRef, EditSession},
    photo::{Located, OpenError, Opener, Photo, PhotoInfo, Progress, Request, ms},
    project_cmd::{CmdError, Hub, Projects, R},
    thumbs::{self, Pixels},
};
use serde::{Deserialize, Serialize};
use shimmer_contract::{
    Command, CommandError, EditDocument, Engine, Metric, Registry, Reply, Stage, Viewer,
    command::{Measurements, PreviewImage},
    document::Rect,
    json::parse_value,
};
use shimmer_core::{
    AdapterChoice,
    doc::Assets,
    gpu_pipeline::AutoPipeline,
    output::{OutputSpace, OutputTransform},
    pipeline::{CpuPipeline, LayerCache, View, prepare, to_rgba8},
    source::{Pyramid, Region},
    viewer::PhotoViewer,
};
use shimmer_io::{
    CancelToken, ErrorKind, Fs, Lease, Opts, SourcePath, ThumbCache, fingerprint::is_pending, project::PhotoTarget,
    time,
};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Manager, State,
    ipc::{Channel, Response},
};

/// 预览的边长上限（像素）
const MAX_PREVIEW_EDGE: u32 = 8192;
/// 缩略图的边长上限
const MAX_THUMB_EDGE: u32 = 2048;
/// 预览用的图层结果缓存。内核默认 512 MB，照顾 8 GB 内存的机器取小一些：够放几层屏幕大小的结果
const PREVIEW_CACHE_BYTES: usize = 128 << 20;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 打开着的照片
struct Session {
    photo_id: String,
    /// 打开时文件的大小和修改时间：同一个编号的文件被换掉后要重新解码。原来的位置读不了、用缓存打开的为 None
    stamp: Option<(u64, String)>,
    photo: Photo,
    /// 原图的本机副本：开着期间不会被淘汰
    copy: Option<Lease>,
    info: PhotoInfo,
    /// 量直方图用，固定走 CPU（同输入同结果）
    viewer: Arc<Mutex<PhotoViewer>>,
}

/// 渲染器状态，给界面显示"没有可用显卡，用处理器渲染"
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EngineInfo {
    renderer: &'static str,
    reason: Option<&'static str>,
}

/// 导出要用的照片，见 [`Views::photo_for_export`]
pub struct ForExport {
    pub pyramid: Arc<Pyramid>,
    pub assets: Arc<Assets>,
    /// 拍摄信息从哪里读：有本机副本时是副本
    pub read_from: SourcePath,
    /// 用完之前副本不能被淘汰
    _copy: Option<Lease>,
}

fn read_from(copy: Option<&Lease>, src: &SourcePath) -> SourcePath {
    copy.map_or_else(|| src.clone(), |c| SourcePath::new(c.path().as_path()))
}

type EngineSink = Box<dyn Fn(EngineInfo) + Send>;

#[derive(Default)]
struct Renderer {
    info: Option<EngineInfo>,
    sink: Option<EngineSink>,
}

/// 处理到哪里：`"none"` 看原图，`"all"` 全部，`{layerId}` 做到这一层为止（含）
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Layers {
    Named(LayerLimit),
    #[serde(rename_all = "camelCase")]
    UpTo {
        layer_id: String,
    },
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerLimit {
    None,
    All,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewRequest {
    region: Rect,
    width: u32,
    height: u32,
    layers: Layers,
}

/// 一帧像素
#[derive(Debug)]
pub struct Frame {
    pixels: Pixels,
    render_ms: f32,
    skipped: u32,
}

impl Frame {
    fn into_bytes(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.pixels.rgba.len());
        out.extend(self.pixels.width.to_le_bytes());
        out.extend(self.pixels.height.to_le_bytes());
        out.extend(self.render_ms.to_le_bytes());
        out.extend(self.skipped.to_le_bytes());
        out.extend(self.pixels.rgba);
        out
    }
}

pub struct Views {
    opener: Opener,
    fs: Fs,
    thumbs: ThumbCache,
    registry: Arc<Registry>,
    /// None：只用 CPU（`--renderer cpu`）
    choice: Option<AdapterChoice>,
    current: Mutex<Option<Arc<Session>>>,
    /// 打开照片一次只做一个
    opening: Mutex<()>,
    /// 正在为用户打开的照片（编号、取消标记）
    inflight: Mutex<Option<(String, CancelToken)>>,
    /// 改过的照片的缩略图一次只做一张：每张都要临时打开整张照片，同时做几张内存放不下
    thumbing: Mutex<()>,
    /// 第一次用时建立（建立显卡设备要一会儿）
    pipeline: Mutex<Option<AutoPipeline>>,
    renderer: Mutex<Renderer>,
    display: OutputTransform,
}

impl Views {
    pub fn new(
        opener: Opener,
        fs: Fs,
        thumbs: ThumbCache,
        registry: Arc<Registry>,
        choice: Option<AdapterChoice>,
    ) -> Self {
        Self {
            opener,
            fs,
            thumbs,
            registry,
            choice,
            current: Mutex::default(),
            opening: Mutex::default(),
            inflight: Mutex::default(),
            thumbing: Mutex::default(),
            pipeline: Mutex::default(),
            renderer: Mutex::default(),
            display: OutputTransform::builtin(OutputSpace::Srgb),
        }
    }

    // ---------------------------------------------------------------- 打开照片

    /// 打开一张照片（已经打开着就直接返回）。后来的请求会取消前面还没解完的另一张。
    /// `progress` 收到打开的进展（只有网络位置、移动盘上的照片才有）。
    pub fn open(&self, photo_id: &str, target: &PhotoTarget, progress: &(dyn Fn(Progress) + Sync)) -> R<PhotoInfo> {
        let cancel = {
            let mut inflight = lock(&self.inflight);
            let cancel = match inflight.as_ref() {
                Some((id, token)) if id == photo_id && !token.is_cancelled() => token.clone(),
                previous => {
                    if let Some((_, token)) = previous {
                        token.cancel();
                    }
                    CancelToken::new()
                }
            };
            *inflight = Some((photo_id.to_owned(), cancel.clone()));
            cancel
        };
        let _turn = lock(&self.opening);
        // 排队期间用户又换了一张：不解这张
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if let Some(s) = self.session(photo_id) {
            // 看一眼文件换没换；看不到（断开了）就接着用开着的
            let look = Opts::default().timeout(RECHECK).cancel(&cancel);
            let stamp = self.fs.metadata(&target.src, look).wait().ok();
            let stamp = stamp.map(|m| (m.size, m.modified.map(time::rfc3339).unwrap_or_default()));
            if stamp.is_none() || s.stamp == stamp {
                return Ok(s.info.clone());
            }
        }
        let request = Request { progress, ..Request::of(target, &cancel) };
        let failed = |e: OpenError| if cancel.is_cancelled() { cancelled() } else { open_failed(&e) };
        let mut located = self.opener.locate(&request).map_err(failed)?;
        let stamp = located.seen.take().map(|f| (f.size, f.modified_at));
        // 先放掉上一张，腾出内存；图层缓存按像素的内存地址认照片，换照片必须清掉
        *lock(&self.current) = None;
        if let Some(p) = lock(&self.pipeline).as_mut() {
            p.cpu.cache.clear();
        }
        if located.is_remote() {
            progress(Progress::Decoding);
        }
        let opened = self.opener.decode(located, &cancel, true).map_err(failed)?;
        let photo = opened.photo;
        let viewer =
            PhotoViewer::with_adapter(photo.pyramid.clone(), photo.assets.clone(), false, AdapterChoice::Hardware);
        let session = Session {
            photo_id: photo_id.to_owned(),
            stamp,
            info: opened.info.clone(),
            photo,
            copy: opened.copy,
            viewer: Arc::new(Mutex::new(viewer)),
        };
        *lock(&self.current) = Some(Arc::new(session));
        Ok(opened.info)
    }

    fn session(&self, photo_id: &str) -> Option<Arc<Session>> {
        lock(&self.current).as_ref().filter(|s| s.photo_id == photo_id).cloned()
    }

    /// 用户不等了：停掉正在打开的这张照片（复制到本机、解码）。
    pub fn cancel_open(&self, photo_id: &str) {
        if let Some((_, token)) = lock(&self.inflight).as_ref().filter(|(id, _)| id == photo_id) {
            token.cancel();
        }
    }

    /// 关闭项目时放掉属于它的照片（`mine` 判断照片是不是它的）。界面可能已经打开了别的项目的照片，那张不动。
    pub fn release(&self, mine: impl Fn(&str) -> bool) {
        {
            let mut inflight = lock(&self.inflight);
            if inflight.as_ref().is_some_and(|(id, _)| mine(id))
                && let Some((_, token)) = inflight.take()
            {
                token.cancel();
            }
        }
        let mut current = lock(&self.current);
        if current.as_ref().is_some_and(|s| mine(&s.photo_id)) {
            *current = None;
            drop(current);
            if let Some(p) = lock(&self.pipeline).as_mut() {
                p.cpu.cache.clear();
            }
        }
    }

    // ---------------------------------------------------------------- 预览

    fn with_pipeline<T>(&self, f: impl FnOnce(&mut AutoPipeline) -> T) -> T {
        let mut slot = lock(&self.pipeline);
        let pipeline = slot.get_or_insert_with(|| {
            let start = Instant::now();
            let mut p = AutoPipeline::new(self.choice.is_some(), self.choice.unwrap_or(AdapterChoice::Hardware));
            p.cpu.cache = LayerCache::new(PREVIEW_CACHE_BYTES);
            log::info!("预览的渲染器就绪 {:.0} 毫秒：{}", ms(start), p.name());
            p
        });
        let out = f(pipeline);
        let cpu = pipeline.name() == "CPU";
        drop(slot);
        self.note_renderer(cpu);
        out
    }

    fn note_renderer(&self, cpu: bool) {
        let mut r = lock(&self.renderer);
        let reason = match (&r.info, cpu, self.choice) {
            (_, false, _) | (_, true, None) => None,
            // 之前用着显卡，中途换成了 CPU
            (Some(EngineInfo { renderer: "gpu", .. } | EngineInfo { reason: Some("gpu-lost"), .. }), true, _) => {
                Some("gpu-lost")
            }
            _ => Some("no-gpu"),
        };
        let info = EngineInfo { renderer: if cpu { "cpu" } else { "gpu" }, reason };
        if r.info.as_ref() != Some(&info) {
            if let Some(sink) = &r.sink {
                sink(info.clone());
            }
            r.info = Some(info);
        }
    }

    pub fn engine_info(&self) -> EngineInfo {
        self.with_pipeline(|_| ());
        lock(&self.renderer).info.clone().expect("with_pipeline 里已经记下")
    }

    fn subscribe_engine(&self, sink: EngineSink) {
        lock(&self.renderer).sink = Some(sink);
    }

    /// 按编辑文档出一块预览。照片要先用 [`Views::open`] 打开；不是当前照片时返回 `cancelled`（界面已经换走了）。
    pub fn preview(&self, photo_id: &str, document: &EditDocument, request: &PreviewRequest) -> R<Frame> {
        let session = self.session(photo_id).ok_or_else(cancelled)?;
        let r = &request.region;
        let region = Region { x: r.x as f32, y: r.y as f32, w: r.width as f32, h: r.height as f32 };
        let edges = 1..=MAX_PREVIEW_EDGE;
        if !region.is_valid() || !edges.contains(&request.width) || !edges.contains(&request.height) {
            return Err(CmdError::new("invalidValue", "预览的区域或尺寸不对"));
        }
        let original;
        let (document, up_to) = match &request.layers {
            Layers::Named(LayerLimit::All) => (document, None),
            Layers::UpTo { layer_id } => (document, Some(layer_id.as_str())),
            // 与契约的 stage "original" 相同：冲洗设置取默认值、没有任何调整，输出几何照抄
            Layers::Named(LayerLimit::None) => {
                original = EditDocument {
                    geometry: document.geometry.clone(),
                    canvas: document.canvas.clone(),
                    ..EditDocument::new()
                };
                (&original, None)
            }
        };
        let view = View { region, width: request.width, height: request.height };
        let source = &session.photo.pyramid.source;
        let start = Instant::now();
        let rendered = prepare(document, source, &session.photo.assets, up_to).and_then(|prep| {
            let encoded = self.with_pipeline(|p| p.render(&session.photo.pyramid, &prep, view, &self.display))?;
            Ok((to_rgba8(view.width, view.height, &encoded), prep.skipped.len()))
        });
        let (image, skipped) = rendered.map_err(|e| {
            log::error!("预览渲染失败：{e:#}");
            CmdError::new("viewerFailed", "渲染失败")
        })?;
        Ok(Frame {
            pixels: Pixels { width: image.width, height: image.height, rgba: image.data },
            render_ms: ms(start),
            skipped: skipped as u32,
        })
    }

    /// 通用操作接口里要看画面的命令（`measure`、`renderPreview`）：在文档的副本上执行，不占着文档的锁。
    /// 不是这类命令时返回 None，由调用方照常交给文档引擎。
    pub fn view_command(&self, edits: &EditSession, doc: &DocRef, request: &str) -> Option<Reply> {
        let command = parse_value(request).and_then(Command::from_json_value).ok()?;
        if !matches!(command, Command::Measure { .. } | Command::RenderPreview { .. }) {
            return None;
        }
        let document = match edits.document_of(doc) {
            Ok(d) => d,
            Err(e) => return Some(Reply::from_result(Err(e))),
        };
        let mut engine = Engine::from_document(self.registry.clone(), document);
        // 照片没有打开时不装，引擎会回答"看不了"
        if let Some(s) = self.session(&doc.photo_id) {
            engine.set_viewer(Box::new(SharedViewer(s.viewer.clone())));
        }
        Some(engine.handle(request))
    }

    // ---------------------------------------------------------------- 缩略图

    /// 一种修法的缩略图。没改过的取原图的，改过的由内核按文档渲染；都存进缩略图缓存。
    /// 项目没有打开时（首页的封面）只读项目包里的描述，不建锁、不写。
    pub fn thumbnail(&self, hub: &Hub, project: &str, photo: &str, variant: Option<&str>, edge: u32) -> R<Frame> {
        let start = Instant::now();
        let edge = edge.clamp(16, MAX_THUMB_EDGE);
        let target = hub.thumb_target(project, photo, variant)?;
        let pixels = match &target.document {
            None => {
                let t = hub.plain_thumbnail(&target, photo, edge)?;
                thumbs::decode(&t).ok_or_else(|| CmdError::new("corrupt", "缩略图解不开"))?
            }
            Some(document) => self.edited_thumbnail(photo, &target.target, document, edge)?,
        };
        Ok(Frame { pixels, render_ms: ms(start), skipped: 0 })
    }

    fn edited_thumbnail(&self, photo: &str, target: &PhotoTarget, document: &EditDocument, edge: u32) -> R<Pixels> {
        let mut fp = target.fingerprint.clone();
        if is_pending(&fp) {
            fp = self.fs.quick_fingerprint(&target.src, Opts::default()).wait().map_err(|e| io_failed(e.kind()))?;
        }
        let key = ThumbCache::key(&fp, edge, thumbs::edited_version(document));
        if let Ok(Some(t)) = self.thumbs.get(&key, Opts::default()).wait()
            && let Some(p) = thumbs::decode(&t)
        {
            return Ok(p);
        }
        // 正开着的照片直接用；否则临时解一次（有解码缓存时很快），用完就放掉
        let session = self.session(photo);
        let cancel = CancelToken::new();
        // 等网络、复制到本机都在排队之前做：一个卡住的位置不挡住别的照片
        let located = match &session {
            Some(_) => None,
            None => Some(self.opener.locate(&Request::of(target, &cancel)).map_err(|e| open_failed(&e))?),
        };
        let _turn = lock(&self.thumbing);
        let opened = located.map(|l| self.opener.decode(l, &cancel, true)).transpose().map_err(|e| open_failed(&e))?;
        let source = match (&session, &opened) {
            (Some(s), _) => &s.photo,
            (None, Some(o)) => &o.photo,
            (None, None) => return Err(cancelled()),
        };
        let (w, h) = source.size();
        let pixels = prepare(document, &source.pyramid.source, &source.assets, None)
            .and_then(|prep| {
                let view = View::fit(w, h, edge.min(w.max(h)));
                CpuPipeline { cache: LayerCache::new(0) }.render_rgba8(&source.pyramid, &prep, view, &self.display)
            })
            .map(|i| Pixels { width: i.width, height: i.height, rgba: i.data })
            .map_err(|e| {
                log::warn!("缩略图渲染失败：{e:#}");
                CmdError::new("viewerFailed", "渲染失败")
            })?;
        if let Some(t) = thumbs::encode(&pixels)
            && let Err(e) = self.thumbs.put(&key, &t, Opts::default()).wait()
        {
            log::warn!("缩略图存不进缓存：{}", e.kind().label());
        }
        Ok(pixels)
    }

    // ---------------------------------------------------------------- 导出

    /// 正开着的那张照片的宽高；不是它时为 None。
    pub fn opened_size(&self, photo_id: &str) -> Option<(u32, u32)> {
        self.session(photo_id).map(|s| (s.photo.pyramid.source.width, s.photo.pyramid.source.height))
    }

    /// 导出要用的照片（IO-20261216-03）：正开着的直接用，否则临时解一张，用完就放掉。
    /// 和缩略图排同一条队打开：同一时间只临时解一张大图。
    pub fn photo_for_export(
        &self,
        photo_id: &str,
        target: &PhotoTarget,
        cancel: &CancelToken,
    ) -> Result<ForExport, OpenError> {
        let ready = |photo: &Photo, copy: Option<Lease>| ForExport {
            pyramid: photo.pyramid.clone(),
            assets: photo.assets.clone(),
            read_from: read_from(copy.as_ref(), &target.src),
            _copy: copy,
        };
        let opened = || self.session(photo_id).map(|s| ready(&s.photo, s.copy.clone()));
        if let Some(r) = opened() {
            return Ok(r);
        }
        let located: Located = self.opener.locate(&Request::of(target, cancel))?;
        let _turn = lock(&self.thumbing);
        // 排队期间用户可能刚好打开了它
        if let Some(r) = opened() {
            return Ok(r);
        }
        let opened = self.opener.decode(located, cancel, false)?;
        Ok(ready(&opened.photo, opened.copy))
    }

    // ---------------------------------------------------------------- 缓存

    /// 原图的本机副本。
    pub fn originals(&self) -> Option<&shimmer_io::Originals> {
        self.opener.originals()
    }

    /// 缓存一共多少字节：解码缓存加缩略图缓存。
    pub fn cache_bytes(&self) -> u64 {
        let decoded = self.opener.cache().map_or(0, |c| c.usage());
        // 上限给最大值：只数、不删
        let thumbs = self.thumbs.prune(u64::MAX, Opts::default()).wait().map_or(0, |r| r.kept_bytes);
        decoded + thumbs
    }

    #[cfg(test)]
    pub(crate) fn wait_decoded(&self) {
        self.opener.wait_writer();
    }

    /// 只清解码缓存（测试用）。先等后台写完
    #[cfg(test)]
    pub(crate) fn clear_decoded(&self) {
        self.opener.wait_writer();
        if let Some(c) = self.opener.cache() {
            c.clear();
        }
    }

    pub fn clear_cache(&self) -> R<u64> {
        if let Some(c) = self.opener.cache() {
            let r = c.clear();
            log::info!("清除解码缓存：删掉 {} 条，正在使用删不掉 {} 条", r.removed, r.busy);
        }
        let r = self.thumbs.prune(0, Opts::default()).wait().map_err(|e| io_failed(e.kind()))?;
        log::info!("清除缩略图缓存：删掉 {} 个", r.removed);
        Ok(self.cache_bytes())
    }
}

/// 重新打开正开着的照片时，看它换没换最多等多久
const RECHECK: Duration = Duration::from_secs(3);

fn cancelled() -> CmdError {
    CmdError::new("cancelled", "已经换到别的照片")
}

/// 打不开：只给原因代码（`shimmer_decode::reason`），界面按语言取一句话
fn open_failed(e: &OpenError) -> CmdError {
    CmdError::with("photoUnopenable", "照片打不开", "reason", e.reason)
}

fn io_failed(kind: ErrorKind) -> CmdError {
    CmdError::with("io", kind.label(), "io", serde_json::json!({ "kind": kind }))
}

/// 多个引擎轮流用同一个 [`PhotoViewer`]（留住它的图层缓存）
struct SharedViewer(Arc<Mutex<PhotoViewer>>);

impl Viewer for SharedViewer {
    fn render_preview(
        &mut self,
        document: &EditDocument,
        region: &Rect,
        size: (u32, u32),
        stage: &Stage,
    ) -> Result<PreviewImage, CommandError> {
        lock(&self.0).render_preview(document, region, size, stage)
    }

    fn measure(
        &mut self,
        document: &EditDocument,
        region: &Rect,
        metrics: &[Metric],
        stage: &Stage,
    ) -> Result<Measurements, CommandError> {
        lock(&self.0).measure(document, region, metrics, stage)
    }
}

// ---------------------------------------------------------------- 命令

/// 在后台线程里做：解码、渲染、读写文件都不能占着主线程或异步线程。
pub async fn blocking<T: Send + 'static>(
    app: AppHandle,
    f: impl FnOnce(&Hub, &Views) -> R<T> + Send + 'static,
) -> R<T> {
    tauri::async_runtime::spawn_blocking(move || f(&app.state::<Projects>(), &app.state::<Views>()))
        .await
        .unwrap_or_else(|_| Err(CmdError::new("other", "内部错误")))
}

/// 打开一张照片：解码（或读解码缓存），返回尺寸、白平衡和解码时的提示。
/// 打不开时错误是 `{code: "photoUnopenable", reason}`；用户已经换到别的照片时是 `cancelled`。
/// `progress` 收到打开的进展：照片在网络位置或移动盘上时，先复制到本机（[`Progress`]）。
#[tauri::command]
pub async fn view_open(
    app: AppHandle,
    project_id: String,
    photo_id: String,
    progress: Channel<Progress>,
) -> R<PhotoInfo> {
    blocking(app, move |hub, views| {
        let report = |p| _ = progress.send(p);
        views.open(&photo_id, &hub.photo_target(&project_id, &photo_id)?, &report)
    })
    .await
}

/// 不等了：停掉正在打开的这张照片。那次 [`view_open`] 返回 `cancelled`。
#[tauri::command]
pub fn view_open_cancel(views: State<'_, Views>, photo_id: String) {
    views.cancel_open(&photo_id);
}

/// 出一帧预览，按二进制返回（布局见模块说明）。
#[tauri::command]
pub async fn view_preview(app: AppHandle, doc: DocRef, request: PreviewRequest) -> R<Response> {
    let edits = app.clone();
    blocking(app, move |_, views| {
        let document = edits.state::<EditSession>().document_of(&doc).map_err(CmdError::from)?;
        Ok(Response::new(views.preview(&doc.photo_id, &document, &request)?.into_bytes()))
    })
    .await
}

/// 一种修法的缩略图（`variant_id` 不给时取当前修法），布局同 [`view_preview`]。
#[tauri::command]
pub async fn view_thumbnail(
    app: AppHandle,
    project_id: String,
    photo_id: String,
    variant_id: Option<String>,
    long_edge: u32,
) -> R<Response> {
    blocking(app, move |hub, views| {
        Ok(Response::new(views.thumbnail(hub, &project_id, &photo_id, variant_id.as_deref(), long_edge)?.into_bytes()))
    })
    .await
}

#[tauri::command]
pub async fn engine_info(app: AppHandle) -> R<EngineInfo> {
    blocking(app, |_, views| Ok(views.engine_info())).await
}

/// 渲染器变了（显卡出错改用处理器）时通知界面。后订阅的替换先订阅的。
#[tauri::command]
pub fn engine_subscribe(views: State<'_, Views>, events: Channel<EngineInfo>) {
    views.subscribe_engine(Box::new(move |e| {
        let _ = events.send(e);
    }));
}

#[cfg(test)]
pub(crate) mod tests {
    //! 打开照片、预览、缩略图、项目卡片和按编号重开，用程序生成的 PNG，经过真的解码子进程和 CPU 渲染。
    use super::*;
    use crate::local::LocalStore;
    use crate::thumbs::ThumbDecoder;
    use serde_json::{Value, json};
    use shimmer_decode::DecodeCache;
    use shimmer_io::{FsConfig, Library, LibraryConfig, Originals, WritableRoot, fingerprint::pending};
    use std::path::{Path, PathBuf};

    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(name: &str) -> Self {
            let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let p = base.join(format!("{name}-{}", shimmer_io::random_id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 横向渐变，`shift` 让几张图不一样
    pub(crate) fn write_png(path: &Path, w: u32, h: u32, shift: u32) {
        let rgba = (0..h)
            .flat_map(|y| {
                (0..w).flat_map(move |x| [((x + shift) * 200 / w + 20) as u8, (y * 200 / h + 20) as u8, 90, 255])
            })
            .collect();
        let t = thumbs::encode(&Pixels { width: w, height: h, rgba }).unwrap();
        std::fs::write(path, t.data).unwrap();
    }

    pub(crate) struct World {
        pub dir: TempDir,
        pub hub: Arc<Hub>,
        pub views: Views,
        pub edits: EditSession,
        pub local: Arc<LocalStore>,
    }

    /// 一套和应用里同样接法的后端。同一个目录可以建第二套，相当于关掉重开。
    pub(crate) fn world(dir: TempDir) -> World {
        world_on(dir, Fs::new(FsConfig::default()))
    }

    /// 指定文件访问层（注入故障、把照片文件夹当成网络位置）
    pub(crate) fn world_on(dir: TempDir, fs: Fs) -> World {
        const ORIGINALS_MAX: u64 = 1 << 30;
        let root = dir.0.clone();
        std::fs::create_dir_all(root.join("data")).unwrap();
        let local = Arc::new(LocalStore::open(Fs::new(FsConfig::default()), &root.join("data")));
        let cache = ThumbCache::new(fs.clone(), WritableRoot::cache(root.join("cache"))).unwrap();
        let registry = Arc::new(shimmer_core::viewer::registry());
        let projects = local.projects_dir().unwrap_or_else(|| root.join("projects"));
        let mut cfg = LibraryConfig::new(projects, "test");
        cfg.registry = registry.clone();
        cfg.autosave_delay = std::time::Duration::from_millis(50);
        let decoder = Arc::new(ThumbDecoder::new(Some(photo_config())));
        let hub = Arc::new(Hub::new(Library::new(fs.clone(), cfg)).with_local(local.clone(), cache.clone(), decoder));
        let edits = EditSession::new();
        edits.set_store(hub.clone());
        let originals = Originals::new(fs.clone(), WritableRoot::cache(root.join("cache")), ORIGINALS_MAX).unwrap();
        let decoded = DecodeCache::new(root.join("cache/decoded"));
        let opener = Opener::with_config(Some(photo_config()), fs.clone(), Some(originals), Some(decoded));
        let views = Views::new(opener, fs, cache, registry, None);
        World { dir, hub, views, edits, local }
    }

    fn photo_config() -> shimmer_decode::Config {
        crate::photo::test_config()
    }

    /// 两张图的文件夹，扫描完；返回项目编号和照片编号（按文件名）
    pub(crate) fn open_folder(w: &World) -> (String, Vec<String>) {
        let photos = w.dir.0.join("photos");
        if !photos.exists() {
            std::fs::create_dir_all(&photos).unwrap();
            write_png(&photos.join("a.png"), 320, 200, 0);
            write_png(&photos.join("b.png"), 200, 320, 60);
        }
        let token = w.hub.issue_token(photos);
        let id = serde_json::to_value(w.hub.open_folder(&token).unwrap()).unwrap()["id"].as_str().unwrap().to_owned();
        w.hub.scan_blocking(&id);
        (id.clone(), w.hub.photo_ids_by_name(&id))
    }

    pub(crate) fn doc(photo: &str, variant: &str) -> DocRef {
        DocRef { photo_id: photo.to_owned(), variant_id: variant.to_owned() }
    }

    pub(crate) fn active(w: &World, project: &str, photo: &str) -> String {
        w.hub.active_variant(project, photo)
    }

    pub(crate) fn expose(w: &World, d: &DocRef, v: f64) {
        let cmd = json!({"cmd": "setOperation", "layerId": "base", "type": "adjust.tone", "params": {"exposure": v}});
        let r: Value = serde_json::from_str(&w.edits.handle_json(Some(d), &cmd.to_string())).unwrap();
        assert_eq!(r["ok"], true, "{r}");
    }

    fn full(layers: Value) -> PreviewRequest {
        serde_json::from_value(json!({
            "region": {"x": 0, "y": 0, "width": 1, "height": 1}, "width": 64, "height": 40, "layers": layers
        }))
        .unwrap()
    }

    fn mean(f: &Frame) -> f64 {
        f.pixels.rgba.iter().map(|&v| f64::from(v)).sum::<f64>() / f.pixels.rgba.len() as f64
    }

    fn originals(w: &World) -> Vec<(PathBuf, Vec<u8>)> {
        let mut v: Vec<_> = std::fs::read_dir(w.dir.0.join("photos"))
            .unwrap()
            .flatten()
            .map(|e| (e.path(), std::fs::read(e.path()).unwrap()))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn 打开_预览_看原图_测量_换照片() {
        let w = world(TempDir::new("view"));
        let (project, ids) = open_folder(&w);
        let before = originals(&w);
        let (a, b) = (&ids[0], &ids[1]);
        let d = doc(a, &active(&w, &project, a));
        let preview = |d: &DocRef, layers: Value| {
            let document = w.edits.document_of(d).unwrap();
            w.views.preview(&d.photo_id, &document, &full(layers))
        };
        assert_eq!(preview(&d, json!("all")).unwrap_err().code(), "cancelled", "还没打开照片");

        let info = w.views.open(a, &w.hub.photo_target(&project, a).unwrap(), &|_| {}).unwrap();
        assert_eq!((info.width, info.height), (320, 200));
        let plain = preview(&d, json!("all")).unwrap();
        assert_eq!((plain.pixels.width, plain.pixels.height), (64, 40));
        expose(&w, &d, 1.0);
        let brighter = preview(&d, json!("all")).unwrap();
        assert!(mean(&brighter) > mean(&plain) + 5.0, "加曝光后变亮");
        assert_eq!(preview(&d, json!("none")).unwrap().pixels.rgba, plain.pixels.rgba, "看原图不受调整影响");
        assert_eq!(preview(&d, json!({"layerId": "base"})).unwrap().pixels.rgba, brighter.pixels.rgba);

        // 二进制的头
        let (w0, h0) = (brighter.pixels.width, brighter.pixels.height);
        let bytes = brighter.into_bytes();
        assert_eq!(bytes.len(), 16 + (w0 * h0 * 4) as usize);
        assert_eq!(bytes[0..4], w0.to_le_bytes());
        assert_eq!(bytes[4..8], h0.to_le_bytes());

        // 测量在副本上做；不是看画面的命令交回给文档引擎
        let measure = r#"{"cmd":"measure","metrics":[{"metric":"histogram","bins":256}]}"#;
        let r = serde_json::to_value(w.views.view_command(&w.edits, &d, measure).unwrap()).unwrap();
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["result"]["measurements"]["histogram"]["luminance"].as_array().unwrap().len(), 256);
        assert!(w.views.view_command(&w.edits, &d, r#"{"cmd":"getDocument"}"#).is_none());

        // 换一张：旧照片的预览请求作废，尺寸是新照片的
        let info = w.views.open(b, &w.hub.photo_target(&project, b).unwrap(), &|_| {}).unwrap();
        assert_eq!((info.width, info.height), (200, 320));
        assert_eq!(preview(&d, json!("all")).unwrap_err().code(), "cancelled");
        let other = preview(&doc(b, &active(&w, &project, b)), json!("all")).unwrap();
        assert_ne!(other.pixels.rgba, plain.pixels.rgba);
        assert!(!w.views.engine_info().renderer.is_empty());

        // 关别的项目不影响，关自己的项目放掉
        w.views.release(|_| false);
        assert!(w.views.session(b).is_some());
        w.views.release(|id| id == b);
        assert!(w.views.session(b).is_none());
        assert_eq!(originals(&w), before, "原图不变");
    }

    #[test]
    fn 坏请求和打不开的照片给结构化错误() {
        let w = world(TempDir::new("view-bad"));
        let (project, ids) = open_folder(&w);
        let a = &ids[0];
        w.views.open(a, &w.hub.photo_target(&project, a).unwrap(), &|_| {}).unwrap();
        let document = EditDocument::new();
        for (width, height) in [(0, 10), (10, MAX_PREVIEW_EDGE + 1)] {
            let request = PreviewRequest { width, height, ..full(json!("all")) };
            assert_eq!(w.views.preview(a, &document, &request).unwrap_err().code(), "invalidValue");
        }
        let bad = w.dir.0.join("坏.png");
        std::fs::write(&bad, b"not a picture").unwrap();
        let target = PhotoTarget { src: SourcePath::new(&bad), fingerprint: pending(0, String::new()), offline: false };
        let e = w.views.open("x", &target, &|_| {}).unwrap_err();
        assert_eq!(e.code(), "photoUnopenable");
        assert!(shimmer_decode::reason::ALL.contains(&e.detail("reason").as_str().unwrap()));
        assert_eq!(w.hub.photo_target("没有", a).unwrap_err().code(), "unknownProject");
        assert_eq!(w.hub.photo_target(&project, "没有").unwrap_err().code(), "unknownPhoto");
    }

    #[test]
    fn 缩略图反映修改_关掉重开后封面和编辑都在() {
        let w = world(TempDir::new("view-reopen"));
        let (project, ids) = open_folder(&w);
        let before = originals(&w);
        let a = &ids[0];
        let variant = active(&w, &project, a);
        let thumb = |w: &World, edge| w.views.thumbnail(&w.hub, &project, a, None, edge).unwrap();
        let plain = thumb(&w, 128);
        assert_eq!((plain.pixels.width, plain.pixels.height), (128, 80));
        expose(&w, &doc(a, &variant), 1.5);
        let edited = thumb(&w, 128);
        assert_eq!((edited.pixels.width, edited.pixels.height), (128, 80));
        assert!(mean(&edited) > mean(&plain) + 5.0);
        assert_eq!(thumb(&w, 128).pixels.rgba, edited.pixels.rgba, "第二次来自缓存");
        assert!(w.views.cache_bytes() > 0);

        let card = serde_json::to_value(w.hub.cards(&[project.clone(), "没有".into()])).unwrap();
        assert_eq!(card[0]["kind"], "folder");
        assert_eq!(card[0]["photoCount"], 2);
        assert_eq!(card[0]["online"], true);
        assert!(card[1].is_null());

        // 关掉，换一套新的后端（相当于重开应用）
        w.hub.close_all();
        let World { dir, hub, views, edits, .. } = w;
        drop((hub, views, edits));
        let w = world(dir);
        // 项目没有打开时，封面从项目包里看，和关掉前一样
        assert_eq!(thumb(&w, 128).pixels.rgba, edited.pixels.rgba);
        assert_eq!(serde_json::to_value(w.hub.cards(std::slice::from_ref(&project))).unwrap()[0]["online"], true);
        let s = serde_json::to_value(w.hub.open_known(&project).unwrap()).unwrap();
        assert_eq!(s["id"], json!(project));
        let document = w.edits.document_of(&doc(a, &variant)).unwrap();
        assert!(document != EditDocument::new(), "编辑还在");
        assert_eq!(w.hub.open_known("没有").unwrap_err().code(), "unknownProject");
        // 清缓存后照样取得到
        w.views.clear_cache().unwrap();
        assert_eq!(thumb(&w, 128).pixels.rgba, edited.pixels.rgba);
        assert_eq!(originals(&w), before, "原图不变");
        w.hub.close_all();
    }

    #[test]
    fn 改项目存放位置后原来的文件夹还是那个项目() {
        let w = world(TempDir::new("view-move"));
        let (project, _) = open_folder(&w);
        w.hub.close_all();
        let new = w.dir.0.join("新位置");
        std::fs::create_dir_all(&new).unwrap();
        let token = w.hub.issue_token(new.clone());
        w.hub.move_projects_dir(&token).unwrap();
        assert_eq!(open_folder(&w).0, project, "同一个文件夹打开的是原来的项目");
        // 照片文件夹不能拿来放项目
        let photos = w.hub.issue_token(w.dir.0.join("photos"));
        assert!(w.hub.move_projects_dir(&photos).is_err());
        // 新文件夹的项目放在新位置
        let other = w.dir.0.join("photos2");
        std::fs::create_dir_all(&other).unwrap();
        write_png(&other.join("c.png"), 100, 60, 10);
        w.hub.open_folder(&w.hub.issue_token(other)).unwrap();
        w.hub.close_all();
        assert_eq!(std::fs::read_dir(&new).unwrap().count(), 1);
    }

    #[test]
    fn 选的照片换成编号() {
        let w = world(TempDir::new("view-loose"));
        let (_, _) = open_folder(&w);
        let photos = w.dir.0.join("photos");
        let tokens: Vec<_> = ["b.png", "a.png"].iter().map(|n| w.hub.issue_token(photos.join(n))).collect();
        let s = serde_json::to_value(w.hub.open_photos(&tokens).unwrap()).unwrap();
        let id = s["id"].as_str().unwrap();
        let ids = w.hub.photo_ids(id, &tokens).unwrap();
        assert!(ids.iter().all(Option::is_some));
        assert_ne!(ids[0], ids[1]);
        let card = serde_json::to_value(w.hub.cards(&[id.to_owned()])).unwrap();
        assert_eq!(card[0]["kind"], "loose");
        w.hub.close_all();
    }
}
