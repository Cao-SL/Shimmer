//! GPU 金样：和 `shimmer-core` 的金样测试用同一批编辑文档（编进程序）、同一批程序生成的图。
//!
//! 在设备上比的是"这块显卡和同一台机器的 CPU 差多少"，用的是用例自己的容差。GPU 的输出图作为产物，
//! 开发机取回后再和仓库里的参考图比（命令行工具的 `golden-compare`）。
use crate::{Artifact, Finished, adapters_text, gpu_info};
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use shimmer_contract::load_edit_document;
use shimmer_core::{
    AdapterChoice, AdapterInfo, adjust, color, compare,
    doc::{AssetImage, Assets, build::png_asset},
    gpu_pipeline::GpuPipeline,
    mask::Bitmap,
    output::{OutputSpace, OutputTransform},
    pipeline::{CpuPipeline, LayerCache, Prepared, View, prepare, to_rgba16},
    source::{Plane, Pyramid, RawColor, SourceColor, SourceImage, SourceLayout},
    synth,
};
use shimmer_remote::proto::{Detail, GoldenCase, RendererChoice, RunState};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::Instant,
};

/// 一个用例。内容由 `build.rs` 从 `testdata/golden/` 读来。
pub struct Case {
    /// `场景/用例`
    pub id: &'static str,
    pub document: &'static str,
    pub meta: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/cases.rs"));

/// 与金样测试相同
const EDGE: u32 = 256;

pub type Pixels = Vec<[f32; 4]>;

/// GPU 渲染的入口。抽成接口是为了在测试里造出"建不出设备""渲染出错"这些情形。
pub trait Gpu {
    fn info(&self) -> AdapterInfo;
    fn render(&self, source: &Pyramid, prep: &Prepared, view: View, out: &OutputTransform) -> Result<Pixels>;
}

impl Gpu for GpuPipeline {
    fn info(&self) -> AdapterInfo {
        self.info().clone()
    }
    fn render(&self, source: &Pyramid, prep: &Prepared, view: View, out: &OutputTransform) -> Result<Pixels> {
        self.render(source, prep, view, out)
    }
}

/// 按要求建真的 GPU 设备。
pub fn real_gpu(choice: RendererChoice) -> Result<Box<dyn Gpu>> {
    let choice = match choice {
        RendererChoice::Hardware => AdapterChoice::Hardware,
        RendererChoice::Software => AdapterChoice::Software,
    };
    Ok(Box::new(GpuPipeline::new(choice)?))
}

/// 输入图和资产。和 `shimmer-core/tests/golden.rs` 里造的一样，由测试对照参考图核对。
struct Inputs {
    ramps: Arc<Pyramid>,
    checker: Arc<Pyramid>,
    raw: Arc<Pyramid>,
    /// 色相从左到右一整圈
    sweep: Arc<Pyramid>,
    /// 渐变图的一角，正好 256 像素宽，出图时不缩小：看得到颗粒本来的样子
    native: Arc<Pyramid>,
    assets: Assets,
}

impl Inputs {
    fn new() -> Result<Self> {
        let pyramid = |s: SourceImage| Pyramid::build(Arc::new(s)).map(Arc::new);
        let mut assets = Assets::new();
        let mut add = |image: AssetImage, w: u32, h: u32, identity: &mut dyn Iterator<Item = f32>| {
            let bytes: Vec<u8> = identity.flat_map(f32::to_le_bytes).collect();
            let hex: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
            assets.insert(&png_asset(&hex, w, h), image);
        };
        let sweep: Plane = synth::hue_sweep_alpha();
        let (w, h) = (sweep.width, sweep.height);
        let encoded = synth::hue_sweep_alpha_encoded();
        add(AssetImage::Color(Arc::new(sweep)), w, h, &mut encoded.data.iter().flatten().copied());
        let masks: [Bitmap; 3] = [synth::disc(0.5, 0.5, 0.35), synth::vertical_gradient(), synth::disc(0.5, 0.6, 0.2)];
        for b in masks {
            let b = Arc::new(b);
            add(AssetImage::Gray(b.clone()), b.width, b.height, &mut b.data.iter().copied());
        }
        let from_plane =
            |p: Plane| SourceImage::from_rgba_f32(p.width, p.height, p.data.iter().flatten().copied().collect());
        let ramps = synth::ramps();
        let native = from_plane(ramps.read_rect(0, 0, 256, 192)?)?;
        Ok(Self {
            ramps: pyramid(ramps)?,
            checker: pyramid(synth::checker())?,
            raw: pyramid(raw_checker()?)?,
            sweep: pyramid(from_plane(synth::hue_sweep())?)?,
            native: pyramid(native)?,
            assets,
        })
    }

    /// 这个用例用哪张图、输出到哪个色彩空间。不认识的场景返回错误：宁可报失败，也不悄悄跳过。
    fn of(&self, id: &str) -> Result<(&Arc<Pyramid>, OutputSpace)> {
        let (scene, case) = id.split_once('/').context("用例编号不对")?;
        let srgb = OutputSpace::Srgb;
        Ok(match scene {
            "tone" => (&self.ramps, srgb),
            "layers" if case.starts_with("order_") => (&self.ramps, srgb),
            "white_balance" if case.starts_with("raw_") => (&self.raw, srgb),
            "white_balance" | "color" | "layers" | "blend" | "mask" => (&self.checker, srgb),
            // 第二批调色工具（CORE-20261225-02）
            "curve" if matches!(case, "channels" | "rgb_and_channel") => (&self.checker, srgb),
            "curve" => (&self.ramps, srgb),
            "hsl" if case == "darker_sky_warmer_green" => (&self.checker, srgb),
            "hsl" => (&self.sweep, srgb),
            "color_grading" if case == "global_tint" => (&self.checker, srgb),
            "color_grading" => (&self.ramps, srgb),
            "calibration" if case == "extreme" => (&self.sweep, srgb),
            "calibration" if case == "shadow_tint" => (&self.ramps, srgb),
            "calibration" => (&self.checker, srgb),
            "black_white" if case == "mixer_alternating" => (&self.sweep, srgb),
            "black_white" => (&self.checker, srgb),
            "grain" if case == "shrunk_preview" => (&self.checker, srgb),
            "grain" => (&self.native, srgb),
            "tools" if case == "film_look_raw" => (&self.raw, srgb),
            "tools" => (&self.checker, srgb),
            "color_management" => {
                let dir = |s: &OutputSpace| s.name().to_lowercase().replace([' ', '(', ')', '.'], "_");
                (&self.checker, OutputSpace::ALL.into_iter().find(|s| dir(s) == case).context("不认识的输出空间")?)
            }
            _ => return Err(anyhow!("自测程序还不知道这个场景用哪张输入图，要在 shimmer-selftest 里登记")),
        })
    }
}

/// 把色卡当 RAW：相机空间就是工作空间，拍摄时的光源是 5000 K
fn raw_checker() -> Result<SourceImage> {
    let c = synth::checker();
    let data: Vec<f32> = c.read_rect(0, 0, c.width, c.height)?.data.iter().flatten().copied().collect();
    let xyz_to_cam = color::inverse(&color::rgb_to_xyz(&color::WORKING)).context("矩阵不可逆")?;
    let m = adjust::raw_multipliers(&xyz_to_cam, 5000.0, 0.0).context("算不出白平衡系数")?;
    let raw = RawColor {
        as_shot_mul: m.map(|v| v as f32),
        cam_to_working: color::to_f32(&color::IDENTITY),
        xyz_to_cam: Some(color::to_f32(&xyz_to_cam)),
        monochrome: false,
    };
    SourceImage::new(c.width, c.height, SourceLayout::RgbaF32, SourceColor::Raw(raw), Arc::new(data))
}

pub struct Tolerance {
    pub max_abs_8bit: f64,
    pub mean_de: f64,
    pub min_ssim: f64,
}

impl Case {
    pub fn tolerance(&self) -> Result<Tolerance> {
        let v: Value = serde_json::from_str(self.meta)?;
        let get = |k: &str| v["tolerance"][k].as_f64().with_context(|| format!("用例没有写容差 {k}"));
        Ok(Tolerance { max_abs_8bit: get("max_abs_8bit")?, mean_de: get("mean_de")?, min_ssim: get("min_ssim")? })
    }

    fn setup<'a>(&self, inputs: &'a Inputs) -> Result<(&'a Pyramid, Prepared, View, OutputTransform)> {
        let (pyramid, space) = inputs.of(self.id)?;
        let doc = load_edit_document(self.document).map_err(|e| anyhow!("编辑文档读不了：{}", e.message))?.value;
        let source = &pyramid.source;
        let prep = prepare(&doc, source, &inputs.assets, None)?;
        ensure!(prep.skipped.is_empty(), "编辑文档里有 {} 项没有渲染", prep.skipped.len());
        Ok((pyramid, prep, View::fit(source.width, source.height, EDGE), OutputTransform::builtin(space)))
    }
}

fn cpu(pyramid: &Pyramid, prep: &Prepared, view: View, out: &OutputTransform) -> Result<Pixels> {
    CpuPipeline { cache: LayerCache::new(0) }.render(pyramid, prep, view, out)
}

/// 跑全部用例（或编号以 `filter` 开头的）。`progress(做完几个, 一共几个)` 返回 false 时停下。
pub fn run(
    filter: Option<&str>,
    make_gpu: &dyn Fn() -> Result<Box<dyn Gpu>>,
    want: RendererChoice,
    progress: &dyn Fn(u32, u32) -> bool,
) -> Finished {
    let started = Instant::now();
    let fail = |reason: String| Finished::failed("golden", started, reason);
    let cases: Vec<&Case> = CASES.iter().filter(|c| filter.is_none_or(|f| c.id.starts_with(f))).collect();
    if cases.is_empty() {
        return fail("没有编号以它开头的用例".into());
    }
    let inputs = match Inputs::new() {
        Ok(i) => i,
        Err(e) => return fail(format!("生成测试图失败：{e:#}")),
    };
    // 驱动出错时可能直接 panic，也要变成"失败"加原因
    let gpu = match catch_unwind(AssertUnwindSafe(make_gpu)) {
        Ok(Ok(g)) => g,
        Ok(Err(e)) => return fail(format!("建不出 GPU 设备：{e:#}。{}", adapters_text())),
        Err(_) => return fail(format!("建 GPU 设备时程序出错（详情见日志）。{}", adapters_text())),
    };
    let info = gpu.info();
    let renderer = Some(gpu_info(&info));
    if info.software && want == RendererChoice::Hardware {
        let mut f = fail(format!("要求硬件显卡，得到的是软件渲染。{}", adapters_text()));
        f.report.renderer = renderer;
        return f;
    }

    let total = cases.len() as u32;
    let mut done: Vec<GoldenCase> = Vec::new();
    let mut artifacts: Vec<Artifact> = Vec::new();
    let mut cancelled = false;
    for (i, case) in cases.iter().enumerate() {
        if !progress(i as u32, total) {
            cancelled = true;
            break;
        }
        let one = catch_unwind(AssertUnwindSafe(|| run_case(case, &inputs, gpu.as_ref())))
            .unwrap_or_else(|_| Err(anyhow!("渲染时程序出错（详情见日志）")));
        done.push(match one {
            Ok((r, png)) => {
                artifacts.push((format!("{}.png", case.id), png));
                r
            }
            Err(e) => GoldenCase {
                id: case.id.into(),
                passed: false,
                max_abs_8bit: 0.0,
                mean_de: 0.0,
                max_de: 0.0,
                ssim: 0.0,
                gpu_ms: 0.0,
                cpu_ms: 0.0,
                error: Some(format!("{e:#}")),
            },
        });
    }
    progress(done.len() as u32, total);
    let failed = done.iter().filter(|c| !c.passed).count();
    let worst = done.iter().filter(|c| c.error.is_none()).max_by(|a, b| a.max_abs_8bit.total_cmp(&b.max_abs_8bit));
    let (state, reason) = match (cancelled, failed) {
        (true, _) => (RunState::Cancelled, Some(format!("取消时跑完了 {} 个，一共 {total} 个", done.len()))),
        (false, 0) => (RunState::Passed, None),
        (false, n) => (RunState::Failed, Some(format!("{total} 个用例里有 {n} 个不通过"))),
    };
    let detail = Detail::Golden {
        worst_max_abs_8bit: worst.map_or(0.0, |c| c.max_abs_8bit),
        worst_case: worst.map(|c| c.id.clone()),
        cases: done,
    };
    let mut f = Finished::new("golden", started, state, reason, renderer, detail);
    f.artifacts = artifacts;
    f
}

fn run_case(case: &Case, inputs: &Inputs, gpu: &dyn Gpu) -> Result<(GoldenCase, Vec<u8>)> {
    let tolerance = case.tolerance()?;
    let (pyramid, prep, view, out) = case.setup(inputs)?;
    let t = Instant::now();
    let g = gpu.render(pyramid, &prep, view, &out).context("GPU 渲染失败")?;
    let gpu_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let c = cpu(pyramid, &prep, view, &out).context("CPU 渲染失败")?;
    let cpu_ms = t.elapsed().as_secs_f64() * 1e3;
    ensure!(g.len() == c.len(), "GPU 给出 {} 个像素，应为 {}", g.len(), c.len());
    ensure!(g.iter().flatten().all(|v| v.is_finite()), "GPU 的结果里有不是数的像素");
    let d = compare::diff(view.width, view.height, &c, &g);
    let passed = f64::from(d.max_abs_8bit) <= tolerance.max_abs_8bit
        && d.mean_de <= tolerance.mean_de
        && d.ssim >= tolerance.min_ssim;
    let result = GoldenCase {
        id: case.id.into(),
        passed,
        max_abs_8bit: d.max_abs_8bit,
        mean_de: d.mean_de,
        max_de: d.max_de,
        ssim: d.ssim,
        gpu_ms,
        cpu_ms,
        error: None,
    };
    Ok((result, png16(view.width, view.height, &g)?))
}

/// 16 位 PNG，和仓库里的参考图同一种写法
fn png16(w: u32, h: u32, px: &[[f32; 4]]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Sixteen);
    e.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let data: Vec<u8> = to_rgba16(px).iter().flat_map(|v| v.to_be_bytes()).collect();
    let mut writer = e.write_header()?;
    writer.write_image_data(&data)?;
    writer.finish()?;
    Ok(out)
}

/// 读 16 位 RGBA 的 PNG
pub fn read_png16(bytes: &[u8]) -> Result<(u32, u32, Pixels)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().context("图太大")?];
    let info = reader.next_frame(&mut buf)?;
    ensure!(info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Sixteen, "应为 16 位 RGBA");
    let px = buf[..info.buffer_size()]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| std::array::from_fn(|i| f32::from(u16::from_be_bytes([c[i * 2], c[i * 2 + 1]])) / 65535.0))
        .collect();
    Ok((info.width, info.height, px))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(id: &str) -> (u32, u32, Pixels) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../testdata/golden");
        read_png16(&std::fs::read(root.join(id).join("reference.png")).unwrap()).unwrap()
    }

    /// 这里造的输入图和 `shimmer-core` 的金样测试一致：CPU 的结果与仓库里每一张参考图都在容差内。
    /// 金样加了新场景而这里没登记时，本测试失败。
    #[test]
    fn 每个用例都有输入图_而且和参考图对得上() {
        assert!(CASES.len() >= 55, "只有 {} 个用例", CASES.len());
        let inputs = Inputs::new().unwrap();
        for case in CASES {
            let (pyramid, prep, view, out) = case.setup(&inputs).unwrap_or_else(|e| panic!("{}：{e:#}", case.id));
            let px = cpu(pyramid, &prep, view, &out).unwrap();
            let (w, h, want) = reference(case.id);
            assert_eq!((w, h), (view.width, view.height), "{}", case.id);
            let (d, t) = (compare::diff(w, h, &want, &px), case.tolerance().unwrap());
            assert!(
                f64::from(d.max_abs_8bit) <= t.max_abs_8bit && d.mean_de <= t.mean_de && d.ssim >= t.min_ssim,
                "{}：与参考图最大差 {:.2}/255，平均 ΔE {:.4}",
                case.id,
                d.max_abs_8bit,
                d.mean_de
            );
        }
    }

    /// 假 GPU：用 CPU 算，按需要出错
    struct Fake {
        software: bool,
        broken: Option<&'static str>,
        offset: f32,
    }
    impl Gpu for Fake {
        fn info(&self) -> AdapterInfo {
            AdapterInfo { name: "假显卡".into(), backend: "测试".into(), software: self.software }
        }
        fn render(&self, s: &Pyramid, p: &Prepared, v: View, o: &OutputTransform) -> Result<Pixels> {
            match self.broken {
                Some("panic") => panic!("测试：驱动崩溃"),
                Some(m) => Err(anyhow!(m)),
                None => {
                    let mut px = cpu(s, p, v, o)?;
                    px.iter_mut().for_each(|p| p[0] = (p[0] - self.offset).max(0.0));
                    Ok(px)
                }
            }
        }
    }

    fn fake(software: bool, broken: Option<&'static str>, offset: f32) -> Finished {
        let make = move || Ok(Box::new(Fake { software, broken, offset }) as Box<dyn Gpu>);
        run(Some("color/"), &make, RendererChoice::Hardware, &|_, _| true)
    }

    /// V8：建不出设备、编译不过着色器，都是"失败"加原因。
    #[test]
    fn 建不出设备是失败_带原因() {
        for why in ["没有可用的适配器", "GPU 错误：Shader validation error"] {
            let f = run(None, &|| Err(anyhow!(why)), RendererChoice::Hardware, &|_, _| true);
            assert_eq!(f.report.state, RunState::Failed);
            let reason = f.report.reason.unwrap();
            assert!(reason.contains(why) && reason.contains("渲染设备"), "{reason}");
            assert!(f.artifacts.is_empty() && f.report.renderer.is_none());
        }
        let f = run(None, &|| panic!("测试：驱动崩溃"), RendererChoice::Hardware, &|_, _| true);
        assert_eq!(f.report.state, RunState::Failed);
    }

    #[test]
    fn 要硬件却得到软件渲染是失败() {
        let f = fake(true, None, 0.0);
        assert_eq!(f.report.state, RunState::Failed);
        assert!(f.report.reason.unwrap().contains("软件渲染"));
        assert!(f.report.renderer.unwrap().software);
    }

    #[test]
    fn 渲染出错_崩溃_超出容差都是失败() {
        for (broken, offset) in [(Some("GPU 设备丢失"), 0.0), (Some("panic"), 0.0), (None, 0.05)] {
            let f = fake(false, broken, offset);
            assert_eq!(f.report.state, RunState::Failed, "{broken:?}");
            let Detail::Golden { cases, .. } = f.report.detail else { panic!() };
            assert!(cases.iter().all(|c| !c.passed && c.error.is_some() == broken.is_some()));
        }
    }

    #[test]
    fn 通过时有图_能取消_没有这样的用例是失败() {
        let f = fake(false, None, 0.0);
        assert_eq!(f.report.state, RunState::Passed);
        assert_eq!(f.artifacts.len(), 6);
        let (w, h, px) = read_png16(&f.artifacts[0].1).unwrap();
        assert_eq!(px.len(), (w * h) as usize);
        let make = || Ok(Box::new(Fake { software: false, broken: None, offset: 0.0 }) as Box<dyn Gpu>);
        let f = run(None, &make, RendererChoice::Hardware, &|done, _| done < 2);
        assert_eq!(f.report.state, RunState::Cancelled);
        let f = run(Some("nothing"), &make, RendererChoice::Hardware, &|_, _| true);
        assert_eq!(f.report.state, RunState::Failed);
    }

    /// 本机没有显卡：用系统的软件渲染器真的走一遍，报告里如实写明是软件渲染。
    /// 机器上连软件渲染也没有时（macOS 构建机），结果必须是"失败"，不能算通过。
    #[test]
    fn 真的渲染设备() {
        let make = || real_gpu(RendererChoice::Software);
        let f = run(None, &make, RendererChoice::Software, &|_, _| true);
        eprintln!("{:?} {:?} {:?}", f.report.state, f.report.reason, f.report.renderer);
        match f.report.renderer {
            Some(r) => {
                assert!(r.software);
                assert_eq!(f.report.state, RunState::Passed, "{:?}", f.report.detail);
                assert_eq!(f.artifacts.len(), CASES.len());
            }
            None => assert!(f.report.state == RunState::Failed && f.report.reason.is_some()),
        }
    }
}
