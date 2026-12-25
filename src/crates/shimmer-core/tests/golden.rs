//! 金样（V2 的程序生成部分）：每种调整至少三组参数，图层、混合模式、蒙版、色彩空间、RAW 的绝对白平衡。
//! 用例的图和参数都在这里，参考图和编辑文档在 `testdata/golden/`。用法见 `support/golden.rs`。
//!
//! 编辑文档是契约格式（`shimmer_contract::EditDocument`）。资产（像素图层的图、位图蒙版）由 `synth`
//! 生成后直接放进资产表，资产引用里的哈希是生成内容（小端 f32）的 SHA-256。

#[path = "support/golden.rs"]
mod golden;

use std::sync::Arc;

use golden::{Depth, Outcome, Tolerance};
use sha2::{Digest, Sha256};
use shimmer_contract::document::{AssetRef, BlendMode as DocBlend, MaskMode, WhiteBalanceMode};
use shimmer_contract::{EditDocument, Layer, Operation, save_edit_document};
use shimmer_core::AdapterChoice;
use shimmer_core::adjust;
use shimmer_core::color;
use shimmer_core::compare;
use shimmer_core::doc::build::{adjustment_layer, bitmap_part, mask, operation, pixel_layer, png_asset, with_points};
use shimmer_core::doc::{AssetImage, Assets};
use shimmer_core::gpu_pipeline::GpuPipeline;
use shimmer_core::mask::Bitmap;
use shimmer_core::output::{OutputSpace, OutputTransform};
use shimmer_core::pipeline::{CpuPipeline, LayerCache, Prepared, View, prepare};
use shimmer_core::source::{Plane, Pyramid, RawColor, SourceColor, SourceImage, SourceLayout};
use shimmer_core::synth;

/// 金样按长边 256 出图，参考图小、对比快
const EDGE: u32 = 256;

fn prepared(source: &Arc<SourceImage>, doc: &EditDocument, assets: &Assets) -> Prepared {
    let prep = prepare(doc, source, assets, None).unwrap();
    assert!(prep.skipped.is_empty(), "金样里不应有跳过的项：{:?}", prep.skipped);
    prep
}

fn render(source: &Arc<SourceImage>, prep: &Prepared, space: OutputSpace) -> (u32, u32, Vec<[f32; 4]>) {
    let pyramid = Pyramid::build(Arc::clone(source)).unwrap();
    let view = View::fit(source.width, source.height, EDGE);
    let mut pipe = CpuPipeline { cache: LayerCache::new(0) };
    let out = pipe.render(&pyramid, prep, view, &OutputTransform::builtin(space)).unwrap();
    (view.width, view.height, out)
}

/// 每个用例：编辑文档与记录的一致；与参考图比（V2）；CPU 再渲染一次须逐字节相同（V4）；
/// GPU 版（本机为软件渲染）与 CPU 版的差在同一容差内（V3）。GPU 建不起来时 GPU 一项记为"未运行"，不算通过。
struct Runner {
    outcomes: Vec<Outcome>,
    gpu: Option<GpuPipeline>,
    gpu_worst: (f32, f64, String),
    gpu_cases: usize,
    assets: Assets,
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
        Self { outcomes: Vec::new(), gpu, gpu_worst: (-1.0, 0.0, String::new()), gpu_cases: 0, assets: Assets::new() }
    }

    /// 把生成的数据登记为资产，返回引用。编号是 `identity` 的 SHA-256，写进编辑文档、与 `document.json`
    /// 逐字节比较，所以 `identity` 必须在各种处理器上逐位相同（只经过加减乘除和开方的数据）。
    fn asset(&mut self, image: AssetImage, width: u32, height: u32, identity: impl Iterator<Item = f32>) -> AssetRef {
        let bytes: Vec<u8> = identity.flat_map(|v| v.to_le_bytes()).collect();
        let hex: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        let r = png_asset(&hex, width, height);
        self.assets.insert(&r, image);
        r
    }

    fn mask_asset(&mut self, b: Bitmap) -> AssetRef {
        let b = Arc::new(b);
        self.asset(AssetImage::Gray(Arc::clone(&b)), b.width, b.height, b.data.iter().copied())
    }

    /// `encoded` 是 `p` 换到工作空间之前的编码值，用来算编号：工作空间的值经过乘方，
    /// Windows 和 macOS 算出来的最后一位不同，拿它算编号会让编辑文档在 macOS 上对不上。
    fn pixel_asset(&mut self, p: Plane, encoded: &Plane) -> AssetRef {
        assert_eq!((p.width, p.height), (encoded.width, encoded.height), "编码值与图层尺寸一致");
        let (w, h) = (p.width, p.height);
        self.asset(AssetImage::Color(Arc::new(p)), w, h, encoded.data.iter().flatten().copied())
    }

    fn run(
        &mut self,
        scene: &str,
        case: &str,
        description: &str,
        source: &Arc<SourceImage>,
        doc: &EditDocument,
        space: OutputSpace,
    ) {
        let json = save_edit_document(doc).unwrap();
        if let Some(o) = golden::check_document(scene, case, &json) {
            self.outcomes.push(o);
        }
        let prep = prepared(source, doc, &self.assets);
        let (w, h, px) = render(source, &prep, space);
        let id = format!("{scene}/{case}");
        let (_, _, again) = render(source, &prepared(source, doc, &self.assets), space);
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
        if let Some(report) = golden::report_dir() {
            // 对比页里给人看的"调整前"
            let (_, _, before) = render(source, &prepared(source, &EditDocument::new(), &self.assets), space);
            golden::write_png(&report.join(&id).join("before.png"), w, h, &before, Depth::Eight);
        }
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

/// 只有基础调整图层、里面一步操作的文档
fn base_only(op: Operation) -> EditDocument {
    let mut d = EditDocument::new();
    d.layers[0] = adjustment_layer("base", vec![op]);
    d
}

fn tone(params: &[(&str, f64)]) -> EditDocument {
    base_only(operation("tone", "adjust.tone", params))
}

fn wb(temperature: f64, tint: f64) -> EditDocument {
    base_only(operation("wb", "adjust.whiteBalance", &[("temperature", temperature), ("tint", tint)]))
}

fn color_adj(saturation: f64, vibrance: f64) -> EditDocument {
    base_only(operation("color", "adjust.color", &[("saturation", saturation), ("vibrance", vibrance)]))
}

/// RAW 的自定义白平衡（冲洗设置里的绝对色温）
fn raw_wb(kelvin: f64, tint: f64) -> EditDocument {
    let mut d = EditDocument::new();
    let w = &mut d.develop.color.white_balance;
    w.mode = WhiteBalanceMode::Custom;
    w.temperature = Some(kelvin);
    w.tint = Some(tint);
    d
}

fn with_layers(layers: Vec<Layer>) -> EditDocument {
    let mut d = EditDocument::new();
    d.layers.extend(layers);
    d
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
    for (name, param, value) in [
        ("exposure_plus1", "exposure", 1.0),
        ("exposure_minus2", "exposure", -2.0),
        ("exposure_plus5", "exposure", 5.0),
        ("contrast_plus60", "contrast", 60.0),
        ("contrast_minus60", "contrast", -60.0),
        ("contrast_plus100", "contrast", 100.0),
        ("highlights_minus80", "highlights", -80.0),
        ("highlights_plus50", "highlights", 50.0),
        ("highlights_minus100", "highlights", -100.0),
        ("shadows_plus80", "shadows", 80.0),
        ("shadows_minus50", "shadows", -50.0),
        ("shadows_plus100", "shadows", 100.0),
        ("whites_plus50", "whites", 50.0),
        ("whites_minus50", "whites", -50.0),
        ("whites_plus100", "whites", 100.0),
        ("blacks_minus50", "blacks", -50.0),
        ("blacks_plus50", "blacks", 50.0),
        ("blacks_minus100", "blacks", -100.0),
    ] {
        o.run(
            "tone",
            name,
            &format!("渐变图（含 0～4 的高光带），影调 {name}"),
            &ramps,
            &tone(&[(param, value)]),
            srgb,
        );
    }
    let combined = tone(&[
        ("exposure", 0.4),
        ("contrast", 25.0),
        ("highlights", -60.0),
        ("shadows", 40.0),
        ("whites", 10.0),
        ("blacks", -15.0),
    ]);
    o.run("tone", "combined", "渐变图（含 0～4 的高光带），影调 combined", &ramps, &combined, srgb);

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

    // ---- RAW：冲洗设置里的绝对色温和基础观感 ----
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
        &EditDocument::new(),
        srgb,
    );
    for (name, k, tint) in [
        ("raw_3200k", 3200.0, 0.0),
        ("raw_7500k", 7500.0, 0.0),
        ("raw_5000k_tint_plus30", 5000.0, 30.0),
        // 契约里自定义色温的范围是 2000～50000 K；内核收到 0 时按拍摄白平衡处理（色调也不生效）
        ("raw_temperature_zero", 0.0, 40.0),
    ] {
        o.run("white_balance", name, &format!("色卡当 RAW，{k} K、色调 {tint}"), &raw, &raw_wb(k, tint), srgb);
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
    let exp =
        |id: &str, ev| adjustment_layer(id, vec![operation(&format!("{id}t"), "adjust.tone", &[("exposure", ev)])]);
    let sat = |id: &str, s| {
        adjustment_layer(
            id,
            vec![operation(&format!("{id}c"), "adjust.color", &[("saturation", s), ("vibrance", 0.0)])],
        )
    };
    let contrast =
        |id: &str, c| adjustment_layer(id, vec![operation(&format!("{id}t"), "adjust.tone", &[("contrast", c)])]);
    let mut multi = with_layers(vec![sat("L1", -60.0), contrast("L2", 40.0)]);
    multi.layers[0] = exp("base", 0.3);
    o.run("layers", "three_adjust_layers", "色卡：曝光 +0.3、饱和度 −60、对比度 +40 三层", &checker, &multi, srgb);
    let mut half = with_layers(vec![sat("L1", -100.0)]);
    half.layers[1].opacity = 0.5;
    o.run("layers", "opacity_half", "色卡：去色图层，不透明度 0.5", &checker, &half, srgb);
    let mut disabled = multi.clone();
    disabled.layers[1].enabled = false;
    o.run("layers", "layer_disabled", "同三层，关闭中间的饱和度层", &checker, &disabled, srgb);
    // 调换顺序：先加曝光再大幅加对比，与先对比再曝光不同
    let order_a = with_layers(vec![exp("L1", 1.5), contrast("L2", 80.0)]);
    let order_b = with_layers(vec![contrast("L1", 80.0), exp("L2", 1.5)]);
    o.run("layers", "order_exposure_then_contrast", "渐变图：先曝光 +1.5，再对比度 +80", &ramps, &order_a, srgb);
    o.run(
        "layers",
        "order_contrast_then_exposure",
        "渐变图：先对比度 +80，再曝光 +1.5（调换顺序）",
        &ramps,
        &order_b,
        srgb,
    );
    // 像素图层与色卡宽高比不同，按长边原大、居中摆放
    let sweep = o.pixel_asset(synth::hue_sweep_alpha(), &synth::hue_sweep_alpha_encoded());
    let pixel = with_layers(vec![pixel_layer("L1", sweep.clone())]);
    o.run("layers", "pixel_layer", "色卡上叠色相扫描像素图层（透明度从左到右 0→1）", &checker, &pixel, srgb);

    // ---- 九种混合模式 ----
    for mode in DocBlend::KNOWN {
        let mut l = pixel_layer("L1", sweep.clone());
        l.blend_mode = DocBlend::parse(mode);
        let case = shimmer_core::doc::blend_mode(&l.blend_mode).expect("契约的九种混合模式内核都有").name();
        o.run("blend", case, &format!("色卡上叠色相扫描，混合模式 {case}"), &checker, &with_layers(vec![l]), srgb);
    }

    // ---- 蒙版 ----
    let disc = o.mask_asset(synth::disc(0.5, 0.5, 0.35));
    let gradient = o.mask_asset(synth::vertical_gradient());
    let small = o.mask_asset(synth::disc(0.5, 0.6, 0.2));
    let masked = |parts| {
        let mut l = sat("L1", -100.0);
        l.mask = Some(mask(parts));
        with_layers(vec![l])
    };
    let add = MaskMode::Add;
    for (name, description, doc) in [
        ("bitmap_disc", "去色只作用在中间的圆里", masked(vec![bitmap_part(disc.clone(), add.clone(), false, 0.0)])),
        ("bitmap_disc_inverted", "蒙版反相：圆外去色", masked(vec![bitmap_part(disc.clone(), add.clone(), true, 0.0)])),
        (
            "bitmap_feather",
            "圆形蒙版，羽化 0.07（按原图长边）",
            masked(vec![bitmap_part(disc.clone(), add.clone(), false, 0.07)]),
        ),
        (
            "gradient_minus_disc",
            "竖向渐变减去小圆",
            masked(vec![
                bitmap_part(gradient, add.clone(), false, 0.0),
                bitmap_part(small, MaskMode::Subtract, false, 0.0),
            ]),
        ),
    ] {
        o.run("mask", name, description, &checker, &doc, srgb);
    }

    // ---- 输出色彩空间 ----
    for space in OutputSpace::ALL {
        let id = space.name().to_lowercase().replace([' ', '(', ')', '.'], "_");
        o.run(
            "color_management",
            &id,
            &format!("色卡，无调整，输出为 {}（编码值）", space.name()),
            &checker,
            &EditDocument::new(),
            space,
        );
    }

    color_tools(&mut o);
    o.finish();
}

/// 第二批调色工具（CORE-20261225-02）：曲线、HSL、颜色分级、原色校准、黑白、颗粒，以及几种叠加
fn color_tools(o: &mut Runner) {
    let srgb = OutputSpace::Srgb;
    let ramps = Arc::new(synth::ramps());
    let checker = Arc::new(synth::checker());
    let from_plane = |p: Plane| {
        let data = p.data.iter().flatten().copied().collect();
        Arc::new(SourceImage::from_rgba_f32(p.width, p.height, data).unwrap())
    };
    // 色相从左到右一整圈
    let sweep = from_plane(synth::hue_sweep());
    // 不缩小出图（256 像素宽），看得到颗粒本来的样子
    let native = from_plane(ramps.read_rect(0, 0, 256, 192).unwrap());

    // ---- 曲线 ----
    type Curves<'a> = &'a [(&'a str, &'a [[f64; 2]])];
    let zigzag: Vec<[f64; 2]> = (0..16).map(|i| [f64::from(i) / 15.0, if i % 2 == 0 { 0.25 } else { 0.75 }]).collect();
    let curves: [(&str, &str, &Arc<SourceImage>, Curves); 7] = [
        ("s_curve", "渐变图，整体 S 形", &ramps, &[("rgb", &[[0.0, 0.0], [0.25, 0.16], [0.75, 0.86], [1.0, 1.0]])]),
        ("faded", "渐变图，黑场抬高、白场压低（只有两个点）", &ramps, &[("rgb", &[[0.0, 0.12], [1.0, 0.88]])]),
        ("inverted", "渐变图，整体反相", &ramps, &[("rgb", &[[0.0, 1.0], [1.0, 0.0]])]),
        ("sixteen_points", "渐变图，十六个点上下起伏", &ramps, &[("rgb", &zigzag)]),
        (
            "crowded_points",
            "渐变图，几个点挤在一起（近似阶跃），两端不到头",
            &ramps,
            &[("rgb", &[[0.1, 0.0], [0.498, 0.35], [0.5, 0.36], [0.502, 0.7], [0.9, 1.0]])],
        ),
        (
            "channels",
            "色卡，红、绿、蓝各一条（暗部偏青、亮部偏暖）",
            &checker,
            &[
                ("red", &[[0.0, 0.0], [0.3, 0.22], [0.7, 0.78], [1.0, 1.0]]),
                ("green", &[[0.0, 0.03], [1.0, 0.97]]),
                ("blue", &[[0.0, 0.1], [0.5, 0.5], [1.0, 0.85]]),
            ],
        ),
        (
            "rgb_and_channel",
            "色卡，整体 S 形再加红色通道",
            &checker,
            &[
                ("rgb", &[[0.0, 0.0], [0.3, 0.2], [0.8, 0.9], [1.0, 1.0]]),
                ("red", &[[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]]),
            ],
        ),
    ];
    for (name, description, source, points) in curves {
        let doc = base_only(with_points(operation("curve", "adjust.curve", &[]), points));
        o.run("curve", name, description, source, &doc, srgb);
    }

    // ---- 只有数字参数的五种 ----
    let alternate = |prefix: &str| -> Vec<(String, f64)> {
        ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"]
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("{prefix}{c}"), if i % 2 == 0 { 100.0 } else { -100.0 }))
            .collect()
    };
    // 参数名活到测试结束：用例不多，漏掉这点内存没关系
    let leak = |p: Vec<(String, f64)>| -> Vec<(&'static str, f64)> {
        p.into_iter().map(|(k, x)| (&*Box::leak(k.into_boxed_str()), x)).collect()
    };
    // 场景、用例、操作类型、说明、图、参数
    type Case<'a> = (&'a str, &'a str, &'a str, &'a str, &'a Arc<SourceImage>, Vec<(&'static str, f64)>);
    let cases: Vec<Case> = vec![
        (
            "hsl",
            "hue_alternating",
            "adjust.hsl",
            "色相扫描，八种颜色的色相一正一负拉到头",
            &sweep,
            leak(alternate("hue")),
        ),
        (
            "hsl",
            "saturation_alternating",
            "adjust.hsl",
            "色相扫描，饱和度一正一负拉到头",
            &sweep,
            leak(alternate("saturation")),
        ),
        (
            "hsl",
            "luminance_alternating",
            "adjust.hsl",
            "色相扫描，明亮度一正一负拉到头",
            &sweep,
            leak(alternate("luminance")),
        ),
        (
            "hsl",
            "red_only",
            "adjust.hsl",
            "色相扫描，只调红色（相邻的橙、洋红平滑过渡，蓝不变）",
            &sweep,
            vec![("hueRed", 80.0), ("saturationRed", -60.0), ("luminanceRed", 40.0)],
        ),
        (
            "hsl",
            "darker_sky_warmer_green",
            "adjust.hsl",
            "色卡，压暗并加浓蓝色、绿色偏黄、橙色提亮",
            &checker,
            vec![("luminanceBlue", -60.0), ("saturationBlue", 30.0), ("hueGreen", -70.0), ("luminanceOrange", 25.0)],
        ),
        (
            "color_grading",
            "shadows_teal",
            "adjust.colorGrading",
            "渐变图，只染阴影（青）",
            &ramps,
            vec![("shadowsHue", 190.0), ("shadowsSaturation", 80.0)],
        ),
        (
            "color_grading",
            "midtones_magenta",
            "adjust.colorGrading",
            "渐变图，只染中间调（洋红）并提亮",
            &ramps,
            vec![("midtonesHue", 310.0), ("midtonesSaturation", 80.0), ("midtonesLuminance", 40.0)],
        ),
        (
            "color_grading",
            "highlights_orange",
            "adjust.colorGrading",
            "渐变图，只染高光（橙）并压暗",
            &ramps,
            vec![("highlightsHue", 35.0), ("highlightsSaturation", 80.0), ("highlightsLuminance", -40.0)],
        ),
        (
            "color_grading",
            "global_tint",
            "adjust.colorGrading",
            "色卡，全局偏蓝",
            &checker,
            vec![("globalHue", 230.0), ("globalSaturation", 40.0)],
        ),
        (
            "color_grading",
            "balance_plus80",
            "adjust.colorGrading",
            "渐变图，阴影青、高光橙，平衡 +80（高光占得多），混合 0",
            &ramps,
            vec![
                ("shadowsHue", 190.0),
                ("shadowsSaturation", 80.0),
                ("highlightsHue", 35.0),
                ("highlightsSaturation", 80.0),
                ("balance", 80.0),
                ("blending", 0.0),
            ],
        ),
        (
            "color_grading",
            "balance_minus80",
            "adjust.colorGrading",
            "渐变图，阴影青、高光橙，平衡 −80（阴影占得多），混合 100",
            &ramps,
            vec![
                ("shadowsHue", 190.0),
                ("shadowsSaturation", 80.0),
                ("highlightsHue", 35.0),
                ("highlightsSaturation", 80.0),
                ("balance", -80.0),
                ("blending", 100.0),
            ],
        ),
        (
            "calibration",
            "hue_shift",
            "adjust.calibration",
            "色卡，红往黄、绿往青、蓝往青",
            &checker,
            vec![("redHue", 60.0), ("greenHue", 50.0), ("blueHue", -70.0)],
        ),
        (
            "calibration",
            "saturation_mixed",
            "adjust.calibration",
            "色卡，蓝原色加浓、红原色变淡",
            &checker,
            vec![("blueSaturation", 100.0), ("redSaturation", -60.0)],
        ),
        (
            "calibration",
            "extreme",
            "adjust.calibration",
            "色相扫描，六项全部拉到头",
            &sweep,
            vec![
                ("redHue", 100.0),
                ("greenHue", -100.0),
                ("blueHue", 100.0),
                ("redSaturation", 100.0),
                ("greenSaturation", 100.0),
                ("blueSaturation", 100.0),
            ],
        ),
        (
            "calibration",
            "shadow_tint",
            "adjust.calibration",
            "渐变图，阴影色调 +100（偏品红）",
            &ramps,
            vec![("shadowTint", 100.0)],
        ),
        ("black_white", "plain", "adjust.blackWhite", "色卡，强度 100，混合器不动", &checker, vec![("amount", 100.0)]),
        (
            "black_white",
            "red_filter",
            "adjust.blackWhite",
            "色卡，强度 100，红橙黄变亮、青蓝变暗（像加了红滤镜）",
            &checker,
            vec![
                ("amount", 100.0),
                ("red", 60.0),
                ("orange", 50.0),
                ("yellow", 30.0),
                ("aqua", -60.0),
                ("blue", -90.0),
            ],
        ),
        (
            "black_white",
            "mixer_alternating",
            "adjust.blackWhite",
            "色相扫描，强度 100，混合器一正一负拉到头",
            &sweep,
            vec![
                ("amount", 100.0),
                ("red", 100.0),
                ("orange", -100.0),
                ("yellow", 100.0),
                ("green", -100.0),
                ("aqua", 100.0),
                ("blue", -100.0),
                ("purple", 100.0),
                ("magenta", -100.0),
            ],
        ),
        ("black_white", "half", "adjust.blackWhite", "色卡，强度 50（半彩色）", &checker, vec![("amount", 50.0)]),
        (
            "grain",
            "small",
            "adjust.grain",
            "渐变图（不缩小），数量 60、大小 0、粗糙度 50",
            &native,
            vec![("amount", 60.0), ("size", 0.0)],
        ),
        (
            "grain",
            "medium",
            "adjust.grain",
            "渐变图（不缩小），数量 60、大小 25、粗糙度 50（默认的大小和粗糙度）",
            &native,
            vec![("amount", 60.0)],
        ),
        (
            "grain",
            "large",
            "adjust.grain",
            "渐变图（不缩小），数量 60、大小 100、粗糙度 0",
            &native,
            vec![("amount", 60.0), ("size", 100.0), ("roughness", 0.0)],
        ),
        (
            "grain",
            "rough",
            "adjust.grain",
            "渐变图（不缩小），数量 100、大小 50、粗糙度 100",
            &native,
            vec![("amount", 100.0), ("size", 50.0), ("roughness", 100.0)],
        ),
        (
            "grain",
            "shrunk_preview",
            "adjust.grain",
            "色卡（预览缩小到 256），数量 100、大小 50",
            &checker,
            vec![("amount", 100.0), ("size", 50.0)],
        ),
    ];
    for (scene, name, op, description, source, params) in cases {
        o.run(scene, name, description, source, &base_only(operation("op", op, &params)), srgb);
    }

    // ---- 叠加 ----
    let curve = with_points(
        operation("curve", "adjust.curve", &[]),
        &[("rgb", &[[0.0, 0.02], [0.3, 0.24], [0.75, 0.82], [1.0, 1.0]]), ("blue", &[[0.0, 0.05], [1.0, 0.95]])],
    );
    let grading = operation(
        "grading",
        "adjust.colorGrading",
        &[
            ("shadowsHue", 210.0),
            ("shadowsSaturation", 45.0),
            ("highlightsHue", 40.0),
            ("highlightsSaturation", 40.0),
            ("balance", 15.0),
        ],
    );
    let grain = operation("grain", "adjust.grain", &[("amount", 35.0)]);
    let film = vec![
        operation("wb", "adjust.whiteBalance", &[("temperature", 8.0)]),
        operation("cal", "adjust.calibration", &[("shadowTint", 10.0), ("blueSaturation", 30.0), ("redHue", 15.0)]),
        operation("tone", "adjust.tone", &[("exposure", 0.2), ("contrast", 15.0), ("highlights", -30.0)]),
        curve,
        operation("color", "adjust.color", &[("vibrance", 20.0)]),
        operation("hsl", "adjust.hsl", &[("hueGreen", -40.0), ("saturationGreen", -30.0), ("luminanceBlue", -30.0)]),
        grading.clone(),
        grain.clone(),
    ];
    let mut doc = EditDocument::new();
    doc.layers[0] = adjustment_layer("base", film);
    o.run("tools", "film_look", "色卡，除黑白外八种调整都用上（同一层）", &checker, &doc, srgb);
    let raw = raw_checker();
    o.run("tools", "film_look_raw", "同上，色卡当 RAW（带冲洗白平衡和显示曲线）", &raw, &doc, srgb);
    let mut toned = EditDocument::new();
    let bw = operation("bw", "adjust.blackWhite", &[("amount", 100.0), ("red", 30.0), ("blue", -40.0)]);
    toned.layers[0] = adjustment_layer("base", vec![bw, grading, grain.clone()]);
    o.run("tools", "toned_black_white", "色卡，黑白之后再染色（分离色调）加颗粒", &checker, &toned, srgb);
    let disc = o.mask_asset(synth::disc(0.5, 0.5, 0.35));
    let mut masked = adjustment_layer(
        "L1",
        vec![
            operation("hsl", "adjust.hsl", &[("saturationBlue", -100.0), ("luminanceRed", 80.0), ("hueYellow", 60.0)]),
            with_points(operation("curve", "adjust.curve", &[]), &[("rgb", &[[0.0, 0.1], [0.5, 0.7], [1.0, 1.0]])]),
            grain,
        ],
    );
    masked.mask = Some(mask(vec![bitmap_part(disc, MaskMode::Add, false, 0.03)]));
    masked.opacity = 0.8;
    o.run(
        "tools",
        "masked_layer",
        "色卡，HSL、曲线、颗粒只作用在中间的圆里，不透明度 0.8",
        &checker,
        &with_layers(vec![masked]),
        srgb,
    );
}

/// 每个用例（含真实样张的用例，它们的测试平时不跑）都记了渲染版本，且不比内核的新。
/// 算法改了却没升 `RENDER_VERSION` 时，重写过的参考图会记成旧版本号，这一条查不出；
/// 它防的是反方向：参考图来自更新的算法、代码却是旧的。
#[test]
fn 金样的渲染版本不比内核新() {
    let cases = golden::all_cases();
    assert!(cases.len() >= 60, "只找到 {} 个用例", cases.len());
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|(id, meta)| golden::check_render_version(meta).err().map(|e| format!("{id}：{e}")))
        .collect();
    assert!(bad.is_empty(), "{bad:#?}");
}
