//! 金样（V2 的程序生成部分）：每种调整至少三组参数，图层、混合模式、蒙版、色彩空间、RAW 的绝对白平衡。
//! 用例的图和参数都在这里，参考图在 `testdata/golden/`。用法见 `support/golden.rs`。

#[path = "support/golden.rs"]
mod golden;

use std::sync::Arc;

use golden::{Depth, Outcome, Tolerance};
use shimmer_core::AdapterChoice;
use shimmer_core::adjust::{self, Adjustments, ColorAdjust, Tone, WhiteBalance};
use shimmer_core::blend::BlendMode;
use shimmer_core::color;
use shimmer_core::compare;
use shimmer_core::doc::{EditDoc, Layer, LayerContent};
use shimmer_core::gpu_pipeline::GpuPipeline;
use shimmer_core::mask::{Mask, MaskOp, MaskPart, MaskShape};
use shimmer_core::output::{OutputSpace, OutputTransform};
use shimmer_core::pipeline::{CpuPipeline, LayerCache, View, prepare};
use shimmer_core::source::{Pyramid, RawColor, SourceColor, SourceImage, SourceLayout};
use shimmer_core::synth;

/// 金样按长边 256 出图，参考图小、对比快
const EDGE: u32 = 256;

fn render(source: &Arc<SourceImage>, doc: &EditDoc, space: OutputSpace) -> (u32, u32, Vec<[f32; 4]>) {
    let pyramid = Pyramid::build(Arc::clone(source)).unwrap();
    let prep = prepare(doc, &source.color).unwrap();
    let view = View::fit(source.width, source.height, EDGE);
    let mut pipe = CpuPipeline { cache: LayerCache::new(0) };
    let out = pipe.render(&pyramid, &prep, view, &OutputTransform::builtin(space)).unwrap();
    (view.width, view.height, out)
}

/// 每个用例：与参考图比（V2）；CPU 再渲染一次须逐字节相同（V4）；GPU 版（本机为软件渲染）与 CPU 版的差在同一容差内（V3）。
/// GPU 建不起来时 GPU 一项记为"未运行"，不算通过。
struct Runner {
    outcomes: Vec<Outcome>,
    gpu: Option<GpuPipeline>,
    gpu_worst: (f32, f64, String),
    gpu_cases: usize,
}

impl Runner {
    fn new() -> Self {
        let gpu = match GpuPipeline::new(AdapterChoice::Software) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("GPU 版未运行（建不出软件渲染设备）：{e:#}");
                None
            }
        };
        Self { outcomes: Vec::new(), gpu, gpu_worst: (-1.0, 0.0, String::new()), gpu_cases: 0 }
    }

    fn run(
        &mut self,
        scene: &str,
        case: &str,
        description: &str,
        source: &Arc<SourceImage>,
        doc: &EditDoc,
        space: OutputSpace,
    ) {
        let (w, h, px) = render(source, doc, space);
        let id = format!("{scene}/{case}");
        let (_, _, again) = render(source, doc, space);
        let same = px.iter().flatten().zip(again.iter().flatten()).all(|(a, b)| a.to_bits() == b.to_bits());
        if !same {
            self.outcomes.push(Outcome {
                id: format!("{id}（可重复）"),
                passed: false,
                message: "CPU 两次渲染结果不逐字节相同".into(),
            });
        }
        if let Some(gpu) = &self.gpu {
            let pyramid = Pyramid::build(Arc::clone(source)).unwrap();
            let prep = prepare(doc, &source.color).unwrap();
            let view = View::fit(source.width, source.height, EDGE);
            match gpu.render(&pyramid, &prep, view, &OutputTransform::builtin(space)) {
                Ok(g) => {
                    self.gpu_cases += 1;
                    let d = compare::diff(w, h, &px, &g);
                    let t = Tolerance::SYNTHETIC;
                    let passed = d.max_abs_8bit <= t.max_abs_8bit && d.mean_de <= t.mean_de && d.ssim >= t.min_ssim;
                    if d.max_abs_8bit > self.gpu_worst.0 {
                        self.gpu_worst = (d.max_abs_8bit, d.mean_de, id.clone());
                    }
                    if !passed {
                        let message = format!(
                            "GPU 与 CPU：最大差 {:.2}/255，平均 ΔE {:.4}，SSIM {:.5}",
                            d.max_abs_8bit, d.mean_de, d.ssim
                        );
                        self.outcomes.push(Outcome { id: format!("{id}（GPU）"), passed: false, message });
                    }
                }
                Err(e) => self.outcomes.push(Outcome {
                    id: format!("{id}（GPU）"),
                    passed: false,
                    message: format!("GPU 版出错：{e:#}"),
                }),
            }
        }
        self.outcomes.push(golden::check(scene, case, description, w, h, &px, Tolerance::SYNTHETIC, Depth::Sixteen));
    }

    fn finish(self) {
        match &self.gpu {
            Some(g) => eprintln!(
                "GPU 版（{}）与 CPU 版在 {} 个用例上的最大差 {:.4}/255（{}，平均 ΔE {:.5}）",
                g.info().name,
                self.gpu_cases,
                self.gpu_worst.0,
                self.gpu_worst.2,
                self.gpu_worst.1
            ),
            None => eprintln!("GPU 版未运行：V3 未验证"),
        }
        golden::assert_all(&self.outcomes);
    }
}

fn tone(t: Tone) -> EditDoc {
    EditDoc::with_base(Adjustments { tone: Some(t), ..Default::default() })
}

fn wb(temperature: f32, tint: f32) -> EditDoc {
    EditDoc::with_base(Adjustments { white_balance: Some(WhiteBalance { temperature, tint }), ..Default::default() })
}

fn color_adj(saturation: f32, vibrance: f32) -> EditDoc {
    EditDoc::with_base(Adjustments { color: Some(ColorAdjust { saturation, vibrance }), ..Default::default() })
}

fn pixels_layer(id: u64, blend: BlendMode) -> Layer {
    Layer {
        id,
        enabled: true,
        opacity: 1.0,
        blend,
        mask: None,
        content: LayerContent::Pixels(Arc::new(synth::hue_sweep_alpha())),
    }
}

fn mask(parts: Vec<MaskPart>, invert: bool) -> Option<Arc<Mask>> {
    Some(Arc::new(Mask { parts, invert }))
}

fn part(bitmap: shimmer_core::mask::Bitmap, op: MaskOp, invert: bool, feather: f32) -> MaskPart {
    MaskPart { shape: MaskShape::Bitmap(Arc::new(bitmap)), op, invert, feather }
}

/// 把色卡当作"RAW"：相机空间就是工作空间，拍摄时的光源是 5000 K（拍摄白平衡系数按此算出）
fn raw_checker() -> Arc<SourceImage> {
    let c = synth::checker();
    let plane = c.read_rect(0, 0, c.width, c.height).unwrap();
    let data: Vec<f32> = plane.data.iter().flatten().copied().collect();
    let xyz_to_cam = color::inverse(&color::rgb_to_xyz(&color::WORKING)).unwrap();
    let m = adjust::raw_multipliers(&xyz_to_cam, 5000.0, 0.0).unwrap();
    let raw = RawColor {
        as_shot_mul: m.map(|v| v as f32),
        cam_to_working: color::to_f32(&color::IDENTITY),
        xyz_to_cam: Some(color::to_f32(&xyz_to_cam)),
        monochrome: false,
    };
    Arc::new(SourceImage::new(c.width, c.height, SourceLayout::RgbaF32, SourceColor::Raw(raw), Arc::new(data)).unwrap())
}

#[test]
fn 金样() {
    let ramps = Arc::new(synth::ramps());
    let checker = Arc::new(synth::checker());
    let srgb = OutputSpace::Srgb;
    let mut o = Runner::new();

    // ---- 影调：六项各三组 ----
    let t = |f: &dyn Fn(&mut Tone)| {
        let mut x = Tone::default();
        f(&mut x);
        tone(x)
    };
    for (name, doc) in [
        ("exposure_plus1", t(&|x| x.exposure = 1.0)),
        ("exposure_minus2", t(&|x| x.exposure = -2.0)),
        ("exposure_plus5", t(&|x| x.exposure = 5.0)),
        ("contrast_plus60", t(&|x| x.contrast = 60.0)),
        ("contrast_minus60", t(&|x| x.contrast = -60.0)),
        ("contrast_plus100", t(&|x| x.contrast = 100.0)),
        ("highlights_minus80", t(&|x| x.highlights = -80.0)),
        ("highlights_plus50", t(&|x| x.highlights = 50.0)),
        ("highlights_minus100", t(&|x| x.highlights = -100.0)),
        ("shadows_plus80", t(&|x| x.shadows = 80.0)),
        ("shadows_minus50", t(&|x| x.shadows = -50.0)),
        ("shadows_plus100", t(&|x| x.shadows = 100.0)),
        ("whites_plus50", t(&|x| x.whites = 50.0)),
        ("whites_minus50", t(&|x| x.whites = -50.0)),
        ("whites_plus100", t(&|x| x.whites = 100.0)),
        ("blacks_minus50", t(&|x| x.blacks = -50.0)),
        ("blacks_plus50", t(&|x| x.blacks = 50.0)),
        ("blacks_minus100", t(&|x| x.blacks = -100.0)),
        (
            "combined",
            t(&|x| {
                *x = Tone {
                    exposure: 0.4,
                    contrast: 25.0,
                    highlights: -60.0,
                    shadows: 40.0,
                    whites: 10.0,
                    blacks: -15.0,
                }
            }),
        ),
    ] {
        o.run("tone", name, &format!("渐变图（含 0～4 的高光带），影调 {name}"), &ramps, &doc, srgb);
    }

    // ---- 白平衡（已成像的图，相对值） ----
    for (name, temperature, tint) in [
        ("warmer_40", 40.0, 0.0),
        ("cooler_40", -40.0, 0.0),
        ("cooler_100", -100.0, 0.0),
        ("tint_plus60", 0.0, 60.0),
        ("tint_minus60", 0.0, -60.0),
        ("tint_plus150", 0.0, 150.0),
    ] {
        o.run(
            "white_balance",
            name,
            &format!("色卡，相对色温 {temperature}、色调 {tint}"),
            &checker,
            &wb(temperature, tint),
            srgb,
        );
    }

    // ---- RAW：绝对色温和基础观感 ----
    let raw = raw_checker();
    if let SourceColor::Raw(r) = &raw.color {
        let (k, tint) = adjust::as_shot_kelvin(r);
        assert!((k - 5000.0).abs() < 50.0 && tint.abs() < 2.0, "拍摄白平衡反推为 {k} K、色调 {tint}，应为 5000 K、0");
    }
    o.run(
        "white_balance",
        "raw_as_shot",
        "色卡当 RAW（拍摄时 5000 K），拍摄白平衡 + 基础观感曲线",
        &raw,
        &EditDoc::default(),
        srgb,
    );
    for (name, k, tint) in [
        ("raw_3200k", 3200.0, 0.0),
        ("raw_7500k", 7500.0, 0.0),
        ("raw_5000k_tint_plus30", 5000.0, 30.0),
        ("raw_temperature_zero", 0.0, 40.0),
    ] {
        o.run("white_balance", name, &format!("色卡当 RAW，{k} K、色调 {tint}"), &raw, &wb(k, tint), srgb);
    }

    // ---- 颜色 ----
    for (name, s, v) in [
        ("saturation_plus50", 50.0, 0.0),
        ("saturation_minus50", -50.0, 0.0),
        ("saturation_minus100", -100.0, 0.0),
        ("vibrance_plus60", 0.0, 60.0),
        ("vibrance_minus60", 0.0, -60.0),
        ("vibrance_plus100", 0.0, 100.0),
    ] {
        o.run("color", name, &format!("色卡，饱和度 {s}、自然饱和度 {v}"), &checker, &color_adj(s, v), srgb);
    }

    // ---- 图层 ----
    let exp = |id, ev| {
        Layer::adjust(id, Adjustments { tone: Some(Tone { exposure: ev, ..Default::default() }), ..Default::default() })
    };
    let sat = |id, s| {
        Layer::adjust(
            id,
            Adjustments { color: Some(ColorAdjust { saturation: s, vibrance: 0.0 }), ..Default::default() },
        )
    };
    let multi = EditDoc {
        layers: vec![
            exp(0, 0.3),
            sat(1, -60.0),
            Layer::adjust(
                2,
                Adjustments { tone: Some(Tone { contrast: 40.0, ..Default::default() }), ..Default::default() },
            ),
        ],
    };
    o.run("layers", "three_adjust_layers", "色卡：曝光 +0.3、饱和度 −60、对比度 +40 三层", &checker, &multi, srgb);
    let mut half = EditDoc { layers: vec![Layer::adjust(0, Adjustments::default()), sat(1, -100.0)] };
    half.layers[1].opacity = 0.5;
    o.run("layers", "opacity_half", "色卡：去色图层，不透明度 0.5", &checker, &half, srgb);
    let mut disabled = multi.clone();
    disabled.layers[1].enabled = false;
    o.run("layers", "layer_disabled", "同三层，关闭中间的饱和度层", &checker, &disabled, srgb);
    // 调换顺序：先加曝光再大幅加对比，与先对比再曝光不同
    let contrast = |id| {
        Layer::adjust(
            id,
            Adjustments { tone: Some(Tone { contrast: 80.0, ..Default::default() }), ..Default::default() },
        )
    };
    let order_a = EditDoc { layers: vec![Layer::adjust(0, Adjustments::default()), exp(1, 1.5), contrast(2)] };
    let order_b = EditDoc { layers: vec![Layer::adjust(0, Adjustments::default()), contrast(1), exp(2, 1.5)] };
    o.run("layers", "order_exposure_then_contrast", "渐变图：先曝光 +1.5，再对比度 +80", &ramps, &order_a, srgb);
    o.run(
        "layers",
        "order_contrast_then_exposure",
        "渐变图：先对比度 +80，再曝光 +1.5（调换顺序）",
        &ramps,
        &order_b,
        srgb,
    );
    let pixel = EditDoc { layers: vec![Layer::adjust(0, Adjustments::default()), pixels_layer(1, BlendMode::Normal)] };
    o.run("layers", "pixel_layer", "色卡上叠色相扫描像素图层（透明度从左到右 0→1）", &checker, &pixel, srgb);

    // ---- 九种混合模式 ----
    for mode in BlendMode::ALL {
        let doc = EditDoc { layers: vec![Layer::adjust(0, Adjustments::default()), pixels_layer(1, mode)] };
        o.run("blend", mode.name(), &format!("色卡上叠色相扫描，混合模式 {}", mode.name()), &checker, &doc, srgb);
    }

    // ---- 蒙版 ----
    let with_mask = |m| {
        let mut l = sat(1, -100.0);
        l.mask = m;
        EditDoc { layers: vec![Layer::adjust(0, Adjustments::default()), l] }
    };
    let disc = || synth::disc(0.5, 0.5, 0.35);
    for (name, description, m) in [
        ("bitmap_disc", "去色只作用在中间的圆里", mask(vec![part(disc(), MaskOp::Add, false, 0.0)], false)),
        ("bitmap_disc_inverted", "整个蒙版反相：圆外去色", mask(vec![part(disc(), MaskOp::Add, false, 0.0)], true)),
        ("bitmap_feather", "圆形蒙版，羽化 0.1", mask(vec![part(disc(), MaskOp::Add, false, 0.1)], false)),
        (
            "gradient_minus_disc",
            "竖向渐变减去小圆",
            mask(
                vec![
                    part(synth::vertical_gradient(), MaskOp::Add, false, 0.0),
                    part(synth::disc(0.5, 0.6, 0.2), MaskOp::Subtract, false, 0.0),
                ],
                false,
            ),
        ),
    ] {
        o.run("mask", name, description, &checker, &with_mask(m), srgb);
    }

    // ---- 输出色彩空间 ----
    for space in OutputSpace::ALL {
        let id = space.name().to_lowercase().replace([' ', '(', ')', '.'], "_");
        o.run(
            "color_management",
            &id,
            &format!("色卡，无调整，输出为 {}（编码值）", space.name()),
            &checker,
            &EditDoc::default(),
            space,
        );
    }

    o.finish();
}
