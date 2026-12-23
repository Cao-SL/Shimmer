//! 契约的"看"类命令（`renderPreview`、`measure`）的实现：[`PhotoViewer`] 接进 `shimmer_contract::Engine`。
//!
//! - 坐标：区域按原图（摆正后）归一化，0～1；超出范围返回 `invalidValue`。
//! - 预览：GPU 优先，GPU 不可用或出错时改用 CPU（[`AutoPipeline`]），输出 sRGB 8 位 RGBA。
//! - 量数：固定走 CPU（同输入同结果），区域按不超过 [`MEASURE_EDGE`] 的长边取样（不放大）。
//!   直方图是 sRGB 编码值，第 i 格是 round(v × (格数 − 1)) == i 的像素数，亮度用编码值的 Rec.709 系数；
//!   平均颜色是做完图层、加观感之前的工作空间线性值，`srgb8` 是这个均值加观感后转 sRGB 的 8 位值；
//!   过曝 = 任一通道线性值 ≥ 1 的比例（观感之前），欠曝 = 三通道 sRGB 编码值都 ≤ 0.5/255 的比例。
//! - 文档里内核不支持的项（未实现的操作、不认识的内容、缺资产）跳过不报错，最近一次的跳过清单见
//!   [`PhotoViewer::skipped`]。
//!
//! 界面的实时预览不走这里，走平台的预览呈现（`PreviewPresenter`）；这里给测试和 AI 用。

use std::borrow::Cow;
use std::sync::Arc;

use shimmer_contract::command::{Clipping, Histogram, MeanColor, Measurements, PixelFormat, PreviewImage};
use shimmer_contract::document::Rect;
use shimmer_contract::error::{CommandError, ErrorCode};
use shimmer_contract::registry::Registry;
use shimmer_contract::{EditDocument, Metric, Stage, Viewer};

use crate::doc::{Assets, IMPLEMENTED, Skipped};
use crate::gpu::AdapterChoice;
use crate::gpu_pipeline::AutoPipeline;
use crate::measure;
use crate::output::{OutputSpace, OutputTransform};
use crate::pipeline::{CpuPipeline, LayerCache, Prepared, View, finish, look, prepare, to_rgba8};
use crate::source::{Pyramid, Region};

/// 量数时取样的最大长边（像素）
pub const MEASURE_EDGE: u32 = 1024;

/// 契约内置登记表，标出内核已有算法的操作
pub fn registry() -> Registry {
    let mut r = Registry::builtin();
    r.set_implemented(IMPLEMENTED.iter().copied());
    r
}

/// 当前渲染器
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RendererStatus {
    pub gpu: bool,
    /// "GPU：<适配器>（<后端>）" 或 "CPU"
    pub name: String,
    /// 用 CPU 的原因（GPU 建不起来或出错）；设置里关了 GPU 时为"已关闭硬件加速"
    pub reason: Option<String>,
}

type StatusListener = Box<dyn FnMut(&RendererStatus) + Send>;

/// 一张照片的"看"：持有缩小图金字塔、资产表和渲染器
pub struct PhotoViewer {
    pyramid: Arc<Pyramid>,
    assets: Arc<Assets>,
    pipeline: AutoPipeline,
    measure_cpu: CpuPipeline,
    srgb: OutputTransform,
    use_gpu: bool,
    status: RendererStatus,
    listener: Option<StatusListener>,
    skipped: Vec<Skipped>,
}

fn failed(e: anyhow::Error) -> CommandError {
    CommandError::new(ErrorCode::ViewerFailed, format!("{e:#}"))
}

fn region(r: &Rect) -> Result<Region, CommandError> {
    let g = Region { x: r.x as f32, y: r.y as f32, w: r.width as f32, h: r.height as f32 };
    if g.is_valid() {
        Ok(g)
    } else {
        Err(CommandError::new(ErrorCode::InvalidValue, "区域应在原图范围内（0～1）").with_field("region"))
    }
}

impl PhotoViewer {
    /// `use_gpu` 为 false 时只用 CPU（"关闭硬件加速"）
    pub fn new(pyramid: Arc<Pyramid>, assets: Arc<Assets>, use_gpu: bool) -> Self {
        Self::with_adapter(pyramid, assets, use_gpu, AdapterChoice::Hardware)
    }

    pub fn with_adapter(pyramid: Arc<Pyramid>, assets: Arc<Assets>, use_gpu: bool, choice: AdapterChoice) -> Self {
        let pipeline = AutoPipeline::new(use_gpu, choice);
        let mut v = Self {
            pyramid,
            assets,
            pipeline,
            measure_cpu: CpuPipeline { cache: LayerCache::new(64 << 20) },
            srgb: OutputTransform::builtin(OutputSpace::Srgb),
            use_gpu,
            status: RendererStatus { gpu: false, name: String::new(), reason: None },
            listener: None,
            skipped: Vec::new(),
        };
        v.status = v.current_status();
        v
    }

    pub fn status(&self) -> &RendererStatus {
        &self.status
    }

    /// 渲染器变化（例如 GPU 出错改用 CPU）时调用；注册时立即以当前状态调用一次
    pub fn on_status_change(&mut self, mut f: impl FnMut(&RendererStatus) + Send + 'static) {
        f(&self.status);
        self.listener = Some(Box::new(f));
    }

    /// 最近一次渲染或量数时跳过的项
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    pub fn pyramid(&self) -> &Arc<Pyramid> {
        &self.pyramid
    }

    fn current_status(&self) -> RendererStatus {
        let name = self.pipeline.name();
        let gpu = name != "CPU";
        let reason = if gpu {
            None
        } else if !self.use_gpu {
            Some("已关闭硬件加速".into())
        } else {
            self.pipeline.last_gpu_error.clone()
        };
        RendererStatus { gpu, name, reason }
    }

    fn refresh_status(&mut self) {
        let s = self.current_status();
        if s != self.status {
            self.status = s;
            if let Some(f) = &mut self.listener {
                f(&self.status);
            }
        }
    }

    fn prepare(&mut self, document: &EditDocument, up_to_layer: Option<&str>) -> Result<Prepared, CommandError> {
        let prep = prepare(document, &self.pyramid.source, &self.assets, up_to_layer).map_err(failed)?;
        if !prep.skipped.is_empty() {
            log::debug!("渲染时跳过 {} 项", prep.skipped.len());
        }
        self.skipped = prep.skipped.clone();
        Ok(prep)
    }

    /// 预览，返回 sRGB 8 位 RGBA。`Viewer::render_preview` 的实现，也可直接调用。
    pub fn preview(
        &mut self,
        document: &EditDocument,
        region_rect: &Rect,
        size: (u32, u32),
        up_to_layer: Option<&str>,
    ) -> Result<PreviewImage, CommandError> {
        let region = region(region_rect)?;
        let prep = self.prepare(document, up_to_layer)?;
        let view = View { region, width: size.0, height: size.1 };
        let result = self.pipeline.render(&self.pyramid, &prep, view, &self.srgb);
        self.refresh_status();
        let encoded = result.map_err(failed)?;
        let img = to_rgba8(size.0, size.1, &encoded);
        Ok(PreviewImage { width: img.width, height: img.height, pixel_format: PixelFormat::Rgba8Srgb, data: img.data })
    }

    /// 量数的取样尺寸：区域在原图上的像素数，长边不超过 [`MEASURE_EDGE`]
    fn measure_size(&self, r: Region) -> (u32, u32) {
        let s = &self.pyramid.source;
        let (w, h) = ((r.w * s.width as f32).round().max(1.0) as u32, (r.h * s.height as f32).round().max(1.0) as u32);
        crate::fit_size(w, h, w.max(h).min(MEASURE_EDGE))
    }

    pub fn measurements(
        &mut self,
        document: &EditDocument,
        region_rect: &Rect,
        metrics: &[Metric],
        up_to_layer: Option<&str>,
    ) -> Result<Measurements, CommandError> {
        let region = region(region_rect)?;
        let prep = self.prepare(document, up_to_layer)?;
        let (width, height) = self.measure_size(region);
        let view = View { region, width, height };
        let linear = self.measure_cpu.layers(&self.pyramid, &prep, view).map_err(failed)?;
        let encoded = finish(&prep, &linear, &self.srgb);
        let mut out = Measurements::default();
        let mut stats = None;
        for m in metrics {
            match m {
                Metric::Histogram { bins } => {
                    let h = measure::histogram_bins(&encoded, *bins as usize);
                    let [red, green, blue, luminance] = h.channels.map(|c| c.into_iter().map(u64::from).collect());
                    out.histogram = Some(Histogram { bins: *bins, red, green, blue, luminance });
                }
                Metric::MeanColor => {
                    let s = stats.get_or_insert_with(|| measure::stats(&linear, &encoded, 0, 0, width, height));
                    let e = self.srgb.encode_look(s.mean_linear, look(&prep).as_ref());
                    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    out.mean_color =
                        Some(MeanColor { linear: s.mean_linear.map(f64::from), srgb8: [q(e[0]), q(e[1]), q(e[2])] });
                }
                Metric::Clipping => {
                    let s = stats.get_or_insert_with(|| measure::stats(&linear, &encoded, 0, 0, width, height));
                    out.clipping = Some(Clipping { over: s.over as f64, under: s.under as f64 });
                }
            }
        }
        Ok(out)
    }
}

/// 契约的 `stage` 换成内核的说法（CORE-20261216-02 合入 N05 后适配）：
/// - 修图结果：文档原样；
/// - 处理到某一层：文档原样，只做到这一层；
/// - 原图：冲洗设置取默认值、只有空的基础调整图层的文档（输出几何照抄；内核还没有实现输出几何，照样跳过）。
fn staged<'a>(document: &'a EditDocument, stage: &'a Stage) -> (Cow<'a, EditDocument>, Option<&'a str>) {
    match stage {
        Stage::Full => (Cow::Borrowed(document), None),
        Stage::UpToLayer { layer_id } => (Cow::Borrowed(document), Some(layer_id.as_str())),
        Stage::Original => {
            let mut original = EditDocument::new();
            original.geometry = document.geometry.clone();
            original.canvas = document.canvas.clone();
            (Cow::Owned(original), None)
        }
    }
}

impl Viewer for PhotoViewer {
    fn render_preview(
        &mut self,
        document: &EditDocument,
        region: &Rect,
        size: (u32, u32),
        stage: &Stage,
    ) -> Result<PreviewImage, CommandError> {
        let (document, up_to_layer) = staged(document, stage);
        self.preview(&document, region, size, up_to_layer)
    }

    fn measure(
        &mut self,
        document: &EditDocument,
        region: &Rect,
        metrics: &[Metric],
        stage: &Stage,
    ) -> Result<Measurements, CommandError> {
        let (document, up_to_layer) = staged(document, stage);
        self.measurements(&document, region, metrics, up_to_layer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::build::{adjustment_layer, operation};
    use crate::synth;
    use shimmer_contract::Engine;
    use shimmer_contract::command::Outcome;

    fn engine() -> Engine {
        let pyramid = Arc::new(Pyramid::build(Arc::new(synth::checker())).unwrap());
        let mut doc = EditDocument::new();
        doc.layers[0] = adjustment_layer("base", vec![operation("t", "adjust.tone", &[("exposure", 0.5)])]);
        doc.layers.push(adjustment_layer("L1", vec![operation("c", "adjust.color", &[("saturation", -100.0)])]));
        let mut e = Engine::from_document(Arc::new(registry()), doc);
        e.set_viewer(Box::new(PhotoViewer::new(pyramid, Arc::new(Assets::new()), false)));
        e
    }

    fn call(e: &mut Engine, cmd: &str) -> serde_json::Value {
        let reply: serde_json::Value = serde_json::from_str(&e.handle_json(cmd)).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        reply["result"].clone()
    }

    #[test]
    fn 登记表标出已实现的操作() {
        let r = registry();
        for t in IMPLEMENTED {
            assert!(r.get(t).unwrap().implemented, "{t}");
        }
        assert!(r.operations().iter().any(|o| !o.implemented), "其余操作仍是未实现");
    }

    /// V9：经引擎的 JSON 接口渲染和量数，与直接调用内核的结果一致
    #[test]
    fn 经引擎渲染和量数() {
        let mut e = engine();
        let r = call(
            &mut e,
            r#"{"cmd":"renderPreview","region":{"x":0.25,"y":0.25,"width":0.5,"height":0.5},"width":120,"height":80}"#,
        );
        assert_eq!((r["image"]["width"].as_u64(), r["image"]["height"].as_u64()), (Some(120), Some(80)));

        let doc = e.document().clone();
        let pyramid = Arc::new(Pyramid::build(Arc::new(synth::checker())).unwrap());
        let mut direct = PhotoViewer::new(Arc::clone(&pyramid), Arc::new(Assets::new()), false);
        let rect = Rect { x: 0.25, y: 0.25, width: 0.5, height: 0.5 };
        let img = direct.preview(&doc, &rect, (120, 80), None).unwrap();
        let via: Outcome = serde_json::from_value(r).unwrap();
        match via {
            Outcome::Preview { image } => assert_eq!(image.data, img.data),
            other => panic!("{other:?}"),
        }

        let m = call(
            &mut e,
            r#"{"cmd":"measure","metrics":[{"metric":"histogram","bins":64},{"metric":"meanColor"},{"metric":"clipping"}]}"#,
        );
        let h = &m["measurements"]["histogram"];
        assert_eq!(h["bins"], 64);
        let total: u64 = h["red"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).sum();
        let (w, hh) = direct.measure_size(Region::FULL);
        assert_eq!(total, (w * hh) as u64);
        // 第二层去色：R、G、B 的平均编码值相同
        let mean = &m["measurements"]["meanColor"]["srgb8"];
        assert_eq!(mean[0], mean[1]);
        assert_eq!(mean[1], mean[2]);
        let direct_m =
            direct.measurements(&doc, &Rect { x: 0.0, y: 0.0, width: 1.0, height: 1.0 }, &[Metric::Clipping], None);
        let c = direct_m.unwrap().clipping.unwrap();
        assert_eq!(m["measurements"]["clipping"]["over"].as_f64().unwrap(), c.over);

        // 只画到基础图层：不去色（N05 合入后"看哪一步"改用 stage 字段）
        let m = call(
            &mut e,
            r#"{"cmd":"measure","metrics":[{"metric":"meanColor"}],"stage":{"kind":"upToLayer","layerId":"base"}}"#,
        );
        let mean = &m["measurements"]["meanColor"]["srgb8"];
        assert_ne!(mean[0], mean[2]);
    }

    /// CORE-20261216-02：stage 为原图时不做任何调整，与空文档的结果相同
    #[test]
    fn 看原图() {
        let mut e = engine();
        let cmd = |stage: &str| {
            format!(
                r#"{{"cmd":"measure","metrics":[{{"metric":"meanColor"}},{{"metric":"histogram","bins":16}}]{stage}}}"#
            )
        };
        let original = call(&mut e, &cmd(r#","stage":{"kind":"original"}"#));
        let full = call(&mut e, &cmd(""));
        assert_ne!(original, full, "文档里有调整，修图结果和原图不同");
        let pyramid = Arc::new(Pyramid::build(Arc::new(synth::checker())).unwrap());
        let mut plain = Engine::new(Arc::new(registry()));
        plain.set_viewer(Box::new(PhotoViewer::new(pyramid, Arc::new(Assets::new()), false)));
        assert_eq!(original, call(&mut plain, &cmd("")));
    }

    #[test]
    fn 区域超出原图() {
        let mut e = engine();
        let reply: serde_json::Value = serde_json::from_str(&e.handle_json(
            r#"{"cmd":"renderPreview","region":{"x":0.8,"y":0,"width":0.5,"height":1},"width":10,"height":10}"#,
        ))
        .unwrap();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "invalidValue");
    }

    #[test]
    fn 渲染器状态() {
        let pyramid = Arc::new(Pyramid::build(Arc::new(synth::ramps())).unwrap());
        let mut v = PhotoViewer::new(pyramid, Arc::new(Assets::new()), false);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = Arc::clone(&seen);
        v.on_status_change(move |s| s2.lock().unwrap().push(s.clone()));
        let s = v.status().clone();
        assert!(!s.gpu && s.name == "CPU" && s.reason.as_deref() == Some("已关闭硬件加速"));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
