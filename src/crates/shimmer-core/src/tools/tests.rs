//! 第二批工具的数值测试（计划 2.3 的 V1、V3、V5、V9 的"软件渲染设备上能跑"，和 3.4 的边界）。

use std::sync::Arc;

use shimmer_contract::{EditDocument, Operation, Registry};

use super::*;
use crate::adjust::{Adjustments, LayerUniform, WbMode, adjust_pixel};
use crate::compare;
use crate::doc::build::{adjustment_layer, operation, with_points};
use crate::doc::{Assets, IMPLEMENTED};
use crate::gpu::AdapterChoice;
use crate::gpu_pipeline::GpuPipeline;
use crate::output::{OutputSpace, OutputTransform};
use crate::pipeline::{CpuPipeline, LayerCache, View, prepare};
use crate::source::{Pyramid, SourceColor, SourceImage};

/// 只有一组调整的一层，作用在一个像素上（不含颗粒）
fn one(adj: Adjustments) -> impl Fn([f32; 3]) -> [f32; 3] {
    let mut u = LayerUniform::identity();
    let t = u.set_adjustments(&adj, WbMode::Relative, &SourceColor::Rendered);
    move |c| adjust_pixel(&u, t.as_ref(), c)
}

fn srgb(c: [f32; 3]) -> [f32; 3] {
    let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
    color::apply(&m, c.map(color::srgb_decode))
}

fn close(a: [f32; 3], b: [f32; 3], tol: f32) -> bool {
    a.iter().zip(&b).all(|(x, y)| (x - y).abs() <= tol)
}

/// 难缠的像素：纯黑、纯白、过曝、负值、极小、单通道、灰
const HARD: [[f32; 3]; 14] = [
    [0.0; 3],
    [1.0; 3],
    [8.0, 8.0, 8.0],
    [100.0, 3.0, 0.2],
    [-0.05, 0.2, 0.4],
    [0.3, -0.2, -0.1],
    [-0.1, -0.1, -0.1],
    [1e-7, 0.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0],
    [1.0, 0.0, 0.0],
    [0.18, 0.18, 0.18],
    [1e-30, 1e-20, 1e-10],
    [0.9999, 1.0001, 1.0],
];

// ---------- 曲线 ----------

#[test]
fn 曲线过所有控制点_单调的点得到单调的曲线() {
    let sets: [&[[f64; 2]]; 6] = [
        &[[0.0, 0.0], [0.25, 0.15], [0.75, 0.9], [1.0, 1.0]],
        &[[0.0, 0.1], [1.0, 0.8]],
        &[[0.1, 0.0], [0.5, 0.5], [0.500_01, 0.9], [0.9, 1.0]],
        &[[0.0, 0.0], [0.4, 0.4], [0.41, 0.4], [0.42, 0.95], [1.0, 0.95]],
        &[[0.0, 0.0], [0.001, 0.5], [0.002, 0.500_1], [1.0, 1.0]],
        &[[0.3, 0.2], [0.6, 0.2]],
    ];
    for p in sets {
        let c = MonotoneCurve::new(p);
        for q in p {
            assert!((c.eval(q[0]) - q[1]).abs() < 1e-12, "{p:?} 在 {q:?}：{}", c.eval(q[0]));
        }
        let mut last = -1.0;
        for k in 0..=20_000 {
            let y = c.eval(k as f64 / 20_000.0);
            assert!(y >= last - 1e-12, "{p:?} 在 {k}：{y} < {last}");
            last = y;
        }
    }
    // 十六个点，上下起伏：过每个点，两点之间不超出两端
    let p: Vec<[f64; 2]> = (0..16).map(|i| [i as f64 / 15.0, if i % 2 == 0 { 0.2 } else { 0.8 }]).collect();
    let c = MonotoneCurve::new(&p);
    for (i, q) in p.iter().enumerate() {
        assert!((c.eval(q[0]) - q[1]).abs() < 1e-12, "第 {i} 点");
    }
    assert!((0..=5000).all(|k| (0.2 - 1e-12..=0.8 + 1e-12).contains(&c.eval(k as f64 / 5000.0))));
}

/// 界面上画的曲线用同一组数核对（`src/app/ui/tests/color-tools.test.mjs` 的"曲线插值和内核一致"）
#[test]
fn 曲线插值的固定数值() {
    let check = |points: &[[f64; 2]], want: &[(f64, f64)]| {
        let c = MonotoneCurve::new(points);
        for &(x, y) in want {
            assert!((c.eval(x) - y).abs() < 1e-9, "{x}：{} {y}", c.eval(x));
        }
    };
    check(
        &[[0.0, 0.0], [0.25, 0.15], [0.75, 0.9], [1.0, 1.0]],
        &[
            (0.05, 0.018_654_545_455),
            (0.1, 0.043_963_636_364),
            (0.4, 0.353_444_055_944),
            (0.5, 0.539_048_451_548),
            (0.6, 0.720_157_342_657),
            (0.8, 0.929_122_344_322),
            (0.95, 0.993_280_586_081),
        ],
    );
    check(
        &[[0.1, 0.8], [0.5, 0.2], [0.9, 0.6]],
        &[(0.0, 0.8), (0.2, 0.551_562_5), (0.35, 0.293_164_062_5), (0.7, 0.2875), (0.85, 0.496_679_687_5), (1.0, 0.6)],
    );
}

#[test]
fn 直线曲线是恒等_整步跳过() {
    let line: Points = vec![[0.0, 0.0], [0.3, 0.3], [0.7, 0.7], [1.0, 1.0]];
    assert!(MonotoneCurve::new(&line).is_identity());
    for k in 0..=100 {
        let x = k as f64 / 100.0;
        assert!((MonotoneCurve::new(&line).eval(x) - x).abs() < 1e-12);
    }
    let curves = Curves { rgb: line, channels: [vec![[0.0, 0.0], [1.0, 1.0]], vec![], vec![]] };
    assert_eq!(Tools::compile(ToolParams { curves: Some(&curves), ..Default::default() }), None);
    // 不从 0 到 1 的不是恒等
    assert!(!MonotoneCurve::new(&[[0.1, 0.1], [1.0, 1.0]]).is_identity());
}

#[test]
fn 曲线点不合法时不出乱子() {
    // 横坐标相同（留第一个）、倒着排、非数、越界、只剩一个点
    let c = MonotoneCurve::new(&[[0.0, 0.0], [0.5, 0.2], [0.5, 0.9], [0.4, 0.1], [f64::NAN, 0.3], [1.0, 1.0]]);
    assert!((c.eval(0.5) - 0.2).abs() < 1e-12);
    assert!((0..=1000).all(|k| c.eval(k as f64 / 1000.0).is_finite()));
    let c = MonotoneCurve::new(&[[-3.0, -1.0], [9.0, 7.0]]);
    assert!(c.is_identity());
    assert!(MonotoneCurve::new(&[[0.4, 0.9]]).is_identity());
    assert!(MonotoneCurve::new(&[]).is_identity());
}

#[test]
fn 曲线查表与直接计算一致_高光不截断() {
    let rgb = vec![[0.0, 0.0], [0.25, 0.18], [0.75, 0.85], [1.0, 1.0]];
    let red = vec![[0.0, 0.05], [0.5, 0.6], [1.0, 0.95]];
    let f = one(Adjustments {
        curves: Some(Curves { rgb: rgb.clone(), channels: [red.clone(), vec![], vec![]] }),
        ..Default::default()
    });
    let (a, b) = (MonotoneCurve::new(&rgb), MonotoneCurve::new(&red));
    let mut last = [-1.0f32; 3];
    for k in 0..=4000 {
        let v = k as f32 / 2000.0;
        let o = f([v, v, v]);
        if v <= 1.0 {
            let e = f64::from(v).powf(1.0 / 2.2);
            let want = [b.eval(a.eval(e)), a.eval(e)];
            // 在编码值上比，容差是 8 位输出一级的十分之一
            for (got, want) in [(o[0], want[0]), (o[1], want[1])] {
                assert!((f64::from(got).powf(1.0 / 2.2) - want).abs() < 4e-4, "{v}：{got} {want}");
            }
        }
        assert!((0..3).all(|i| o[i] >= last[i]), "{v}");
        last = o;
    }
    // 比白还亮的部分保持层次
    assert!(last[1] > f([1.5; 3])[1]);
}

// ---------- 原色校准 ----------

fn calibrated(hue: [f32; 3], saturation: [f32; 3]) -> Mat3d {
    calibration_matrix(&Calibration { shadow_tint: 0.0, hue, saturation }).unwrap()
}

#[test]
fn 校准不动灰阶_拉到头也不失控() {
    let steps = [-100.0f32, 0.0, 100.0];
    let mut worst = 0.0f64;
    for i in 0..729 {
        let p: [f32; 6] = std::array::from_fn(|k| steps[i / 3usize.pow(k as u32) % 3]);
        if p == [0.0; 6] {
            continue;
        }
        let m = calibrated([p[0], p[1], p[2]], [p[3], p[4], p[5]]);
        for r in &m {
            assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-9, "{p:?}：{m:?}");
        }
        worst = m.iter().flatten().fold(worst, |w, v| w.max(v.abs()));
        // 三原色的左右关系不翻转
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        assert!(det > 0.05, "{p:?}：{det}");
    }
    eprintln!("校准矩阵最大元素 {worst:.3}");
    assert!(worst < 4.0, "{worst}");
    assert!(calibration_matrix(&Calibration::default()).is_none());
}

#[test]
fn 校准的方向() {
    let red = srgb([0.8, 0.2, 0.15]);
    let hue = |c: [f32; 3]| {
        let [_, a, b] = to_lab(c);
        b.atan2(a)
    };
    let chroma = |c: [f32; 3]| {
        let [_, a, b] = to_lab(c);
        a.hypot(b)
    };
    let with = |hue: [f32; 3], sat: [f32; 3], c| color::apply(&color::to_f32(&calibrated(hue, sat)), c);
    // 红的色相加大：往黄（色相角变大），减小：往洋红
    assert!(hue(with([100.0, 0.0, 0.0], [0.0; 3], red)) > hue(red) + 0.05);
    assert!(hue(with([-100.0, 0.0, 0.0], [0.0; 3], red)) < hue(red) - 0.05);
    assert!(chroma(with([0.0; 3], [100.0, 0.0, 0.0], red)) > chroma(red) * 1.05);
    assert!(chroma(with([0.0; 3], [-100.0, 0.0, 0.0], red)) < chroma(red) * 0.9);
    // 三个饱和度一起拉到头：不变成灰，也不反相
    let all = chroma(with([0.0; 3], [-100.0; 3], red)) / chroma(red);
    assert!((0.2..0.8).contains(&all), "{all}");
}

#[test]
fn 阴影色调只动暗部_亮度不变() {
    for tint in [-100.0f32, 100.0] {
        let f = one(Adjustments {
            calibration: Some(Calibration { shadow_tint: tint, ..Default::default() }),
            ..Default::default()
        });
        let dark = f([0.01; 3]);
        assert!((color::luminance(dark) - 0.01).abs() < 1e-6, "{dark:?}");
        assert!((dark[0] - dark[1]) * tint > 0.0 && (dark[2] - dark[1]) * tint > 0.0, "{tint}：{dark:?}");
        // 编码值 0.5 以上（线性约 0.218）逐位不变
        for c in [[0.22f32; 3], [0.9, 0.3, 0.2], [1.0; 3], [4.0; 3]] {
            assert_eq!(f(c), c);
        }
    }
}

// ---------- 感知刻度 ----------

#[test]
fn 感知刻度往返_灰仍是灰() {
    for c in HARD.iter().copied().chain([srgb([0.8, 0.4, 0.1]), srgb([0.1, 0.3, 0.9])]) {
        let back = from_lab(to_lab(c));
        let size = c.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(close(back, c, 3e-6 * size.max(1e-3)), "{c:?} → {back:?}");
    }
    for g in [0.001f32, 0.18, 1.0, 5.0] {
        let [l, a, b] = to_lab([g; 3]);
        assert!((l - g.cbrt()).abs() < 1e-6 && a.abs() < 1e-6 && b.abs() < 1e-6, "{g}：{l} {a} {b}");
    }
    for k in -40..40 {
        let x = 10.0f32.powf(k as f32 / 8.0);
        assert!((cbrt(x) / x.cbrt() - 1.0).abs() < 5e-7, "{x}");
        assert_eq!(cbrt(-x), -cbrt(x));
    }
}

// ---------- HSL ----------

fn hsl(f: impl Fn(&mut Hsl)) -> Adjustments {
    let mut h = Hsl::default();
    f(&mut h);
    Adjustments { hsl: Some(h), ..Default::default() }
}

#[test]
fn 八种颜色的权重和为一_平滑过渡() {
    let centers = band_centers();
    assert!(centers.windows(2).all(|w| w[1] - w[0] > 0.3), "{centers:?}");
    assert!(centers[7] - centers[0] < 2.0 * PI);
    for (i, c) in centers.iter().enumerate() {
        let w = band_weights(&centers, *c);
        assert!((w[i] - 1.0).abs() < 1e-9, "{i}：{w:?}");
    }
    let mut last = band_weights(&centers, -PI);
    for k in 1..=7200 {
        let w = band_weights(&centers, -PI + 2.0 * PI * k as f64 / 7200.0);
        assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        assert!(w.iter().filter(|v| **v > 0.0).count() <= 2);
        assert!(w.iter().zip(&last).all(|(a, b)| (a - b).abs() < 0.01), "{k}");
        last = w;
    }
}

#[test]
fn 只调红色时纯蓝和灰不变() {
    let f = one(hsl(|h| {
        h.hue[0] = 100.0;
        h.saturation[0] = -80.0;
        h.luminance[0] = 60.0;
    }));
    for v in [0.05f32, 0.3, 0.7, 1.0] {
        let blue = srgb([0.0, 0.0, v]);
        assert_eq!(f(blue), blue);
    }
    for g in [0.0f32, 0.18, 1.0, 6.0] {
        assert!(close(f([g; 3]), [g; 3], 1e-5 * g.max(0.01)), "{g}：{:?}", f([g; 3]));
    }
    let red = srgb([0.8, 0.1, 0.1]);
    assert!(!close(f(red), red, 0.02));
}

#[test]
fn hsl_各项的方向() {
    let red = srgb([0.7, 0.12, 0.1]);
    let base = to_lab(red);
    let at = |f: &dyn Fn(&mut Hsl)| to_lab(one(hsl(f))(red));
    let hue = |l: [f32; 3]| l[2].atan2(l[1]);
    let chroma = |l: [f32; 3]| l[1].hypot(l[2]);
    assert!(hue(at(&|h| h.hue[0] = 100.0)) > hue(base) + 0.1);
    assert!(hue(at(&|h| h.hue[0] = -100.0)) < hue(base) - 0.1);
    assert!(chroma(at(&|h| h.saturation[0] = 100.0)) > chroma(base) * 1.8);
    assert!(chroma(at(&|h| h.saturation[0] = -100.0)) < chroma(base) * 0.1);
    assert!(at(&|h| h.luminance[0] = 100.0)[0] > base[0] * 1.2);
    assert!(at(&|h| h.luminance[0] = -100.0)[0] < base[0] * 0.8);
}

#[test]
fn hsl_全部拉到头也没有断层() {
    // 相邻颜色一正一负，是最陡的情形：沿色相走一圈，每一小步的变化不能突跳
    for (hue, sat, lum) in [(100.0, 0.0, 0.0), (0.0, 100.0, 0.0), (0.0, 0.0, 100.0), (100.0, 100.0, 100.0)] {
        let f = one(hsl(|h| {
            for i in 0..BANDS {
                let s = if i % 2 == 0 { 1.0 } else { -1.0 };
                (h.hue[i], h.saturation[i], h.luminance[i]) = (hue * s, sat * s, lum * s);
            }
        }));
        let at = |k: i32| {
            let t = f64::from(k) / 3600.0 * 2.0 * PI;
            to_lab(f(from_lab([0.6, (0.1 * t.cos()) as f32, (0.1 * t.sin()) as f32])))
        };
        let mut worst = 0.0f32;
        for k in 0..3600 {
            let (a, b) = (at(k), at(k + 1));
            let d = a.iter().zip(&b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt();
            worst = worst.max(d);
        }
        // 色相走 0.1 度，原来的颜色变化是 0.1 × 0.1° ≈ 0.00017
        assert!(worst < 0.003, "{hue} {sat} {lum}：{worst}");
    }
}

/// 沿色相走一圈，输出的色相不能倒退：倒退就是翻折，相邻的两种颜色会被换成相反的次序。
/// 直接看查表的结果（逐像素用的就是它），饱和度同时变化时也要成立
#[test]
fn hsl_色相怎么拉都不翻折() {
    let mut cases: Vec<([f32; BANDS], [f32; BANDS])> = Vec::new();
    for i in 0..BANDS {
        let j = (i + 1) % BANDS;
        for (a, b) in [(100.0, -100.0), (100.0, 0.0), (0.0, -100.0), (100.0, 100.0), (100.0, -40.0), (30.0, -100.0)] {
            for (sa, sb) in [(0.0, 0.0), (100.0, -100.0), (-100.0, 100.0), (-100.0, -90.0), (-90.0, -100.0)] {
                let (mut hue, mut sat) = ([0.0; BANDS], [0.0; BANDS]);
                (hue[i], hue[j], sat[i], sat[j]) = (a, b, sa, sb);
                cases.push((hue, sat));
            }
        }
    }
    for s in [100.0f32, -100.0] {
        let alternate: [f32; BANDS] = std::array::from_fn(|i| if i % 2 == 0 { s } else { -s });
        cases.extend([(alternate, [0.0; BANDS]), (alternate, alternate), (alternate, alternate.map(|v| -v))]);
    }
    const N: usize = 3600;
    for (hue, saturation) in cases {
        let h = Hsl { hue, saturation, ..Default::default() };
        let (tools, _) = Tools::compile(ToolParams { hsl: Some(&h), ..Default::default() }).unwrap();
        let mut last: Option<f64> = None;
        for k in 0..=N {
            let angle = -PI + 2.0 * PI * k as f64 / N as f64;
            let [p, q, ..] = tools.hue_at(angle.cos() as f32, angle.sin() as f32).map(f64::from);
            // 几乎成了灰色，色相没有意义
            if p.hypot(q) < 0.02 {
                last = None;
                continue;
            }
            let now = angle + q.atan2(p);
            if let Some(last) = last {
                assert!(now > last, "{hue:?} {saturation:?}：{angle:.3} 处色相倒退 {:.6}", last - now);
            }
            last = Some(now);
        }
    }
}

/// 同一件事看画面：一圈颜色从左到右排开，红橙对着拉到头，CPU 和 GPU 的画面里色相都不倒退
#[test]
fn hsl_对着拉时画面里的色相不倒退() {
    let _one = crate::gpu::one_software_device_at_a_time();
    let (w, h) = (720u32, 4u32);
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..h {
        for x in 0..w {
            let t = x as f32 / w as f32 * std::f32::consts::TAU;
            let c = from_lab([0.6, 0.06 * t.cos(), 0.06 * t.sin()]);
            v.extend([c[0], c[1], c[2], 1.0]);
        }
    }
    let both = Both::new(Pyramid::build(Arc::new(SourceImage::from_rgba_f32(w, h, v).unwrap())).unwrap());
    let names = ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];
    for i in 0..BANDS {
        let (a, b) = (format!("hue{}", names[i]), format!("hue{}", names[(i + 1) % BANDS]));
        let op = operation("h", "adjust.hsl", &[(a.as_str(), 100.0), (b.as_str(), -100.0)]);
        let (cpu, gpu) = both.render(vec![vec![op]]);
        for (device, out) in [("CPU", Some(cpu)), ("GPU", gpu)] {
            let Some(out) = out else { continue };
            let hue = |x: u32| {
                let p = out[x as usize];
                let [_, a, b] = to_lab(srgb([p[0], p[1], p[2]]));
                b.atan2(a)
            };
            for x in 0..w {
                let d = (hue((x + 1) % w) - hue(x) + 3.0 * std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                    - std::f32::consts::PI;
                assert!(d > 0.0, "{device} {a} 对 {b}：第 {x} 列色相倒退 {d}");
            }
        }
    }
}

// ---------- 黑白 ----------

#[test]
fn 黑白强度一百时三通道相等_中间是半彩色() {
    let mix = [40.0, -30.0, 100.0, -100.0, 20.0, -60.0, 10.0, 70.0];
    let bw = |amount| one(Adjustments { black_white: Some(BlackWhite { amount, mix }), ..Default::default() });
    let full = bw(100.0);
    for c in HARD.iter().copied().chain([srgb([0.8, 0.4, 0.1]), srgb([0.1, 0.3, 0.9])]) {
        let o = full(c);
        assert!(o[0] == o[1] && o[1] == o[2] && o[0].is_finite(), "{c:?} → {o:?}");
    }
    let c = srgb([0.8, 0.4, 0.1]);
    let chroma = |c| {
        let [_, a, b] = to_lab(c);
        a.hypot(b)
    };
    let half = chroma(bw(50.0)(c)) / chroma(c);
    assert!((0.35..0.65).contains(&half), "{half}");
    // 强度 0 时混合器不起作用，整步跳过
    let off = BlackWhite { amount: 0.0, mix };
    assert_eq!(Tools::compile(ToolParams { black_white: Some(&off), ..Default::default() }), None);
}

#[test]
fn 黑白混合器按颜色调明暗() {
    let gray = |i: usize, v: f32, c| {
        let mut b = BlackWhite { amount: 100.0, ..Default::default() };
        b.mix[i] = v;
        one(Adjustments { black_white: Some(b), ..Default::default() })(c)[0]
    };
    let (red, blue) = (srgb([0.8, 0.1, 0.1]), srgb([0.1, 0.1, 0.8]));
    assert!(gray(0, 100.0, red) > 2.0 * gray(0, 0.0, red));
    assert!(gray(0, -100.0, red) < 0.5 * gray(0, 0.0, red));
    assert_eq!(gray(0, 100.0, blue), gray(0, 0.0, blue));
    // 灰阶转黑白不变
    assert!((gray(0, 100.0, [0.4; 3]) - 0.4).abs() < 1e-5);
}

// ---------- 颜色分级 ----------

#[test]
fn 分级只调阴影时纯白不变() {
    for blending in [0.0, 50.0, 100.0] {
        for balance in [-100.0, 0.0, 100.0] {
            let g = |i: usize| {
                let mut g = Grading { blending, balance, ..Default::default() };
                (g.hue[i], g.saturation[i], g.luminance[i]) = (240.0, 100.0, 60.0);
                one(Adjustments { grading: Some(g), ..Default::default() })
            };
            // 阴影不碰纯白，高光不碰纯黑
            assert!(close(g(0)([1.0; 3]), [1.0; 3], 1e-5), "{blending} {balance}：{:?}", g(0)([1.0; 3]));
            assert_eq!(g(2)([0.0; 3]), [0.0; 3]);
            let dark = g(0)([0.02; 3]);
            assert!(dark[2] > dark[0] * 1.2, "{blending} {balance}：{dark:?}");
        }
    }
}

#[test]
fn 分级染的颜色与色轮一致_平衡和全局() {
    let tinted = |i: usize, hue: f32, balance: f32, c| {
        let mut g = Grading { balance, ..Default::default() };
        (g.hue[i], g.saturation[i]) = (hue, 100.0);
        one(Adjustments { grading: Some(g), ..Default::default() })(c)
    };
    for (hue, big, small) in [(0.0, 0, 2), (120.0, 1, 0), (240.0, 2, 0), (360.0, 0, 2)] {
        let o = tinted(3, hue, 0.0, [0.18; 3]);
        assert!(o[big] > o[small] * 1.15, "{hue}：{o:?}");
    }
    // 平衡加大：高光占得更多
    let tint = |balance| {
        let o = tinted(2, 0.0, balance, [0.3; 3]);
        o[0] - o[2]
    };
    assert!(tint(100.0) > tint(0.0) && tint(0.0) > tint(-100.0), "{} {} {}", tint(100.0), tint(0.0), tint(-100.0));
    // 只设色相、混合、平衡：不起作用，整步跳过
    let g = Grading { hue: [200.0; 4], blending: 90.0, balance: 40.0, ..Default::default() };
    assert_eq!(Tools::compile(ToolParams { grading: Some(&g), ..Default::default() }), None);
}

#[test]
fn 各工具沿灰阶单调_难缠的像素结果有限() {
    let mut all: Vec<Adjustments> = Vec::new();
    for s in [-100.0f32, 100.0] {
        all.push(hsl(|h| (h.hue, h.saturation, h.luminance) = ([s; 8], [s; 8], [s; 8])));
        all.push(Adjustments { black_white: Some(BlackWhite { amount: 100.0, mix: [s; 8] }), ..Default::default() });
        for (blending, balance) in
            [0.0, 50.0, 100.0].into_iter().flat_map(|b| [-100.0, -50.0, 0.0, 50.0, 100.0].map(|k| (b, k)))
        {
            for luminance in [[s, -s, s, -s], [s, s, -s, s], [s, -s, -s, 0.0], [s, 0.0, -s, 0.0]] {
                all.push(Adjustments {
                    grading: Some(Grading {
                        hue: [40.0, 200.0, 300.0, 90.0],
                        saturation: [100.0; 4],
                        luminance,
                        blending,
                        balance,
                    }),
                    ..Default::default()
                });
            }
        }
        all.push(Adjustments {
            calibration: Some(Calibration { shadow_tint: s, hue: [s; 3], saturation: [s; 3] }),
            ..Default::default()
        });
        // 超出范围的参数按端点算，非数按 0 算
        all.push(hsl(|h| (h.hue, h.saturation, h.luminance) = ([s * 50.0; 8], [f32::NAN; 8], [s * f32::INFINITY; 8])));
    }
    for adj in all {
        let f = one(adj.clone());
        for c in HARD {
            assert!(f(c).iter().all(|v| v.is_finite()), "{adj:?} {c:?} → {:?}", f(c));
        }
        let mut last = -1.0f32;
        for k in 0..=2000 {
            let y = color::luminance(f([k as f32 / 1000.0; 3]));
            assert!(y >= last - 1e-5, "{adj:?} 在 {k}：{y} < {last}");
            last = y;
        }
    }
}

// ---------- 颗粒 ----------

#[test]
fn 颗粒的均值和方差() {
    for (size, roughness) in [(0.0, 0.0), (25.0, 50.0), (60.0, 100.0), (100.0, 0.0)] {
        let spec = grain_spec(&Grain { amount: 100.0, size, roughness });
        let view = spec.view([1.0; 2]);
        let n = 400;
        let mut v = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let o = view.apply([0.18; 3], (x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32, [n as f32; 2]);
                assert!(o[0] == o[1] && o[1] == o[2]);
                v.push(f64::from(o[0]).powf(1.0 / 2.2));
            }
        }
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let sd = (v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / v.len() as f64).sqrt();
        let g = 0.18f64.powf(1.0 / 2.2);
        let want = GRAIN_STRENGTH * 4.0 * g * (1.0 - g);
        assert!((mean - g).abs() < 0.004, "{size} {roughness}：均值 {mean} {g}");
        assert!((sd / want - 1.0).abs() < 0.08, "{size} {roughness}：标准差 {sd} {want}");
    }
    let view = grain_spec(&Grain { amount: 100.0, size: 25.0, roughness: 50.0 }).view([1.0; 2]);
    for c in [[0.0; 3], [1.0; 3], [3.0; 3], [-0.1; 3]] {
        assert_eq!(view.apply(c, 0.3, 0.6, [100.0; 2]), c, "纯黑、纯白、过曝没有颗粒");
    }
    let off = Grain { amount: 0.0, size: 80.0, roughness: 10.0 };
    assert_eq!(Tools::compile(ToolParams { grain: Some(&off), ..Default::default() }), None);
}

// ---------- 整条管线 ----------

/// 色相 × 饱和度 × 明暗，加上难缠的像素
fn chart() -> Pyramid {
    let (w, h) = (192u32, 64u32);
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let ev = -9.0 + 12.0 * y as f32 / (h - 1) as f32;
        for x in 0..w {
            let hue = (x % 24) as f32 / 24.0 * std::f32::consts::TAU;
            // 最浓的几列超出色域，带负值
            let sat = (x / 24) as f32 / 6.0;
            let c = [0.0f32, 2.094, 4.189].map(|o| 1.0 + sat * (hue - o).cos());
            let k = 0.18 * ev.exp2() / color::luminance(c).max(0.2);
            v.extend([c[0] * k, c[1] * k, c[2] * k, 1.0]);
        }
    }
    for (i, c) in HARD.iter().filter(|c| c[0] < 50.0).enumerate() {
        v[i * 4..i * 4 + 3].copy_from_slice(c);
    }
    Pyramid::build(Arc::new(SourceImage::from_rgba_f32(w, h, v).unwrap())).unwrap()
}

/// 每种操作一组不是默认值的参数，按 [`IMPLEMENTED`] 的顺序
fn samples() -> Vec<Operation> {
    let ops = vec![
        operation("a", "adjust.whiteBalance", &[("temperature", 45.0), ("tint", -30.0)]),
        operation(
            "b",
            "adjust.calibration",
            &[("shadowTint", 60.0), ("redHue", 70.0), ("greenHue", -50.0), ("blueSaturation", 80.0)],
        ),
        operation("c", "adjust.tone", &[("exposure", 0.6), ("contrast", 40.0), ("shadows", 50.0)]),
        with_points(
            operation("d", "adjust.curve", &[]),
            &[
                ("rgb", &[[0.0, 0.04], [0.3, 0.2], [0.7, 0.8], [1.0, 1.0]]),
                ("blue", &[[0.0, 0.1], [0.5, 0.45], [1.0, 0.9]]),
            ],
        ),
        operation("e", "adjust.color", &[("saturation", 30.0), ("vibrance", -40.0)]),
        operation(
            "f",
            "adjust.hsl",
            &[("hueRed", 60.0), ("saturationGreen", -70.0), ("luminanceBlue", -50.0), ("saturationOrange", 40.0)],
        ),
        operation("g", "adjust.blackWhite", &[("amount", 70.0), ("red", 50.0), ("green", -40.0), ("blue", 60.0)]),
        operation(
            "h",
            "adjust.colorGrading",
            &[
                ("shadowsHue", 220.0),
                ("shadowsSaturation", 60.0),
                ("highlightsHue", 45.0),
                ("highlightsSaturation", 50.0),
                ("midtonesLuminance", 30.0),
                ("globalSaturation", 10.0),
                ("balance", 25.0),
            ],
        ),
        operation("i", "adjust.grain", &[("amount", 70.0), ("size", 40.0), ("roughness", 60.0)]),
    ];
    assert_eq!(ops.iter().map(|o| o.op_type.as_str()).collect::<Vec<_>>(), IMPLEMENTED);
    ops
}

type Out = Vec<[f32; 4]>;

/// CPU 和 GPU（软件渲染）各渲染一次。本机没有软件渲染设备时 GPU 为 `None`
struct Both {
    pyramid: Pyramid,
    gpu: Option<GpuPipeline>,
    out: OutputTransform,
}

impl Both {
    fn new(pyramid: Pyramid) -> Self {
        let gpu = GpuPipeline::new(AdapterChoice::Software)
            .inspect_err(|e| eprintln!("跳过 GPU：没有软件渲染适配器：{e:#}"))
            .ok();
        Self { pyramid, gpu, out: OutputTransform::builtin(OutputSpace::Srgb) }
    }

    fn doc(layers: Vec<Vec<Operation>>) -> EditDocument {
        let mut doc = EditDocument::new();
        doc.layers = layers
            .into_iter()
            .enumerate()
            .map(|(i, ops)| {
                let mut l = adjustment_layer(&format!("L{i}"), ops);
                if i == 0 {
                    l.id = "base".into();
                }
                l
            })
            .collect();
        doc
    }

    fn render(&self, layers: Vec<Vec<Operation>>) -> (Out, Option<Out>) {
        let s = &self.pyramid.source;
        let view = View::fit(s.width, s.height, s.width.max(s.height));
        let prep = prepare(&Self::doc(layers), s, &Assets::new(), None).unwrap();
        assert!(prep.skipped.is_empty(), "{:?}", prep.skipped);
        let cpu = CpuPipeline { cache: LayerCache::new(0) }.render(&self.pyramid, &prep, view, &self.out).unwrap();
        let gpu = self.gpu.as_ref().map(|g| g.render(&self.pyramid, &prep, view, &self.out).unwrap());
        (cpu, gpu)
    }

    fn diff(&self, a: &[[f32; 4]], b: &[[f32; 4]]) -> compare::Diff {
        let s = &self.pyramid.source;
        compare::diff(s.width, s.height, a, b)
    }
}

/// V1：每种操作取默认值（不给参数、把默认值全写出来两种）加进文档，与没加逐像素相同，CPU 和 GPU 都是
#[test]
fn 默认值等于没加() {
    let _one = crate::gpu::one_software_device_at_a_time();
    let both = Both::new(chart());
    let registry = Registry::builtin();
    let plain = both.render(vec![vec![]]);
    let mut every = Vec::new();
    for t in &IMPLEMENTED[..] {
        let full = {
            let mut op = operation("x", t, &[]);
            for p in &registry.get(t).unwrap().params {
                op.params.insert(p.name.clone(), p.value.default_value());
            }
            op
        };
        for op in [operation("x", t, &[]), full.clone()] {
            // 默认值的操作连图层都不留
            let doc = Both::doc(vec![vec![op.clone()]]);
            let prep = prepare(&doc, &both.pyramid.source, &Assets::new(), None).unwrap();
            assert!(prep.layers.is_empty(), "{t}");
            assert_eq!(both.render(vec![vec![op]]), plain, "{t}");
        }
        every.push(full);
    }
    assert_eq!(both.render(vec![every.clone()]), plain);
    // 与一项真正的调整放在一起，也不影响它的结果
    let tone = operation("t", "adjust.tone", &[("exposure", 0.7), ("contrast", 25.0)]);
    let mixed: Vec<Operation> =
        every.into_iter().filter(|o| o.op_type != "adjust.tone").chain([tone.clone()]).collect();
    assert_eq!(both.render(vec![mixed]), both.render(vec![vec![tone]]));
}

/// 每种工具单独用、全部一起用，GPU 与 CPU 一致；同参数再渲染一次逐像素相同
#[test]
fn gpu_与_cpu_一致() {
    let _one = crate::gpu::one_software_device_at_a_time();
    let both = Both::new(chart());
    let ops = samples();
    let mut cases: Vec<(String, Vec<Vec<Operation>>)> =
        ops.iter().map(|o| (o.op_type.clone(), vec![vec![o.clone()]])).collect();
    cases.push(("全部放在一层".into(), vec![ops.clone()]));
    cases.push(("一种一层".into(), ops.iter().map(|o| vec![o.clone()]).collect()));
    for (name, layers) in cases {
        let (cpu, gpu) = both.render(layers.clone());
        assert_eq!(both.render(layers).0, cpu, "{name}：再渲染一次不同");
        if let Some(gpu) = gpu {
            let d = both.diff(&gpu, &cpu);
            eprintln!("{name}：{d:?}");
            assert!(d.max_abs_8bit <= 1.0 && d.mean_de < 0.05, "{name}：{d:?}");
        }
    }
}

/// V5：登记表的顺序就是实际计算的顺序
#[test]
fn 顺序与登记表一致() {
    let registry = Registry::builtin();
    let mut by_order: Vec<_> = registry.operations().iter().filter(|o| IMPLEMENTED.contains(&&*o.op_type)).collect();
    by_order.sort_by_key(|o| o.order);
    assert_eq!(by_order.iter().map(|o| o.op_type.as_str()).collect::<Vec<_>>(), IMPLEMENTED);
}

/// V5：任意相邻两步放在同一层里（文档里故意倒着放），等于按登记的先后分成两层，不等于反过来的两层
#[test]
fn 相邻两步的先后() {
    let _one = crate::gpu::one_software_device_at_a_time();
    let both = Both::new(chart());
    for pair in samples().windows(2) {
        let [a, b] = [&pair[0], &pair[1]].map(|o| vec![o.clone()]);
        let name = format!("{} → {}", a[0].op_type, b[0].op_type);
        let together = both.render(vec![vec![b[0].clone(), a[0].clone()]]);
        let right = both.render(vec![a.clone(), b.clone()]);
        let wrong = both.render(vec![b, a]);
        let check = |t: &Out, r: &Out, w: &Out, which: &str| {
            let (same, other) = (both.diff(t, r), both.diff(t, w));
            assert!(same.max_abs_8bit < 0.6, "{which} {name}：{same:?}");
            assert!(other.max_abs_8bit > 3.0, "{which} {name}：反过来也一样，测不出先后：{other:?}");
        };
        check(&together.0, &right.0, &wrong.0, "CPU");
        if let (Some(t), Some(r), Some(w)) = (&together.1, &right.1, &wrong.1) {
            check(t, r, w, "GPU");
        }
    }
}

/// 一个像素的图也能做，CPU 和 GPU 一致
#[test]
fn 一乘一的图() {
    let _one = crate::gpu::one_software_device_at_a_time();
    let source = SourceImage::from_rgba_f32(1, 1, vec![0.4, 0.2, 0.1, 1.0]).unwrap();
    let both = Both::new(Pyramid::build(Arc::new(source)).unwrap());
    let (cpu, gpu) = both.render(vec![samples()]);
    assert!(cpu[0].iter().all(|v| v.is_finite()));
    if let Some(gpu) = gpu {
        assert!(cpu[0].iter().zip(&gpu[0]).all(|(a, b)| (a - b).abs() < 1.0 / 255.0), "{cpu:?} {gpu:?}");
    }
}

/// 颗粒按原图像素算：预览（缩小 4 倍）与"全尺寸渲染后缩小 4 倍"的均值和起伏一致
#[test]
fn 颗粒在缩小的预览里一样明显() {
    let (w, h) = (1200u32, 800u32);
    let source = SourceImage::from_rgba_f32(w, h, [0.18, 0.18, 0.18, 1.0].repeat((w * h) as usize)).unwrap();
    let pyramid = Pyramid::build(Arc::new(source)).unwrap();
    let t = OutputTransform::builtin(OutputSpace::Srgb);
    let stat = |v: &[f64]| {
        let m = v.iter().sum::<f64>() / v.len() as f64;
        (m, (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / v.len() as f64).sqrt())
    };
    for (size, roughness) in [(0.0, 50.0), (25.0, 50.0), (100.0, 50.0), (50.0, 0.0), (50.0, 100.0)] {
        let doc = Both::doc(vec![vec![operation(
            "g",
            "adjust.grain",
            &[("amount", 100.0), ("size", size), ("roughness", roughness)],
        )]]);
        let prep = prepare(&doc, &pyramid.source, &Assets::new(), None).unwrap();
        let render = |edge: u32| {
            CpuPipeline { cache: LayerCache::new(0) }.render(&pyramid, &prep, View::fit(w, h, edge), &t).unwrap()
        };
        let full = render(w);
        let small: Vec<f64> = render(w / 4).iter().map(|p| f64::from(p[1])).collect();
        let mut shrunk = Vec::new();
        for y in 0..h / 4 {
            for x in 0..w / 4 {
                let sum: f64 =
                    (0..16).map(|i| f64::from(full[((y * 4 + i / 4) * w + x * 4 + i % 4) as usize][1])).sum();
                shrunk.push(sum / 16.0);
            }
        }
        let (a, b) = (stat(&small), stat(&shrunk));
        eprintln!("大小 {size} 粗糙度 {roughness}：预览 {a:?}，导出后缩小 {b:?}");
        assert!((a.0 - b.0).abs() < 1.0 / 255.0, "均值 {a:?} {b:?}");
        assert!((a.1 / b.1 - 1.0).abs() < 0.12, "起伏 {a:?} {b:?}");
    }
}

/// V4：同一份编辑，全尺寸分块出图（导出走的路）再缩小，与直接渲染的预览在金样的容差内。
/// 颗粒不逐像素比，只比统计量，见上一个测试
#[test]
fn 全尺寸出图缩小后与预览一致() {
    const K: u32 = 4;
    let (w, h) = (1024u32, 704u32);
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            // 没有硬边、不太浓的彩色图：先缩小再调整、先调整再缩小，在硬边上和超出 sRGB 被截断的地方
            // 本来就不同（原有的调整也是这样）
            let (a, b) = (x as f32 / w as f32 * std::f32::consts::TAU, y as f32 / h as f32 * std::f32::consts::TAU);
            let wave = |p: f32| 0.5 + 0.15 * (2.0 * a + p).sin() * (b + p).cos();
            let k = 0.05 + 0.9 * y as f32 / h as f32;
            v.extend([wave(0.0) * k, wave(2.1) * k, wave(4.2) * k, 1.0]);
        }
    }
    let pyramid = Pyramid::build(Arc::new(SourceImage::from_rgba_f32(w, h, v).unwrap())).unwrap();
    let t = OutputTransform::builtin(OutputSpace::Srgb);
    let mut all = samples();
    all.pop();
    let mut cases: Vec<Vec<Operation>> = all.iter().map(|o| vec![o.clone()]).collect();
    cases.push(all);
    for ops in cases {
        let name = if ops.len() == 1 { ops[0].op_type.clone() } else { "全部一起".into() };
        let prep = prepare(&Both::doc(vec![ops]), &pyramid.source, &Assets::new(), None).unwrap();
        let mut full = Vec::new();
        crate::pipeline::render_tiles(&pyramid, &prep, &t, 100, 0, |_, _, rows| {
            full.extend_from_slice(rows);
            Ok(())
        })
        .unwrap();
        let mut shrunk = Vec::new();
        for y in 0..h / K {
            for x in 0..w / K {
                let mut sum = [0.0f32; 3];
                for i in 0..K * K {
                    let p = full[((y * K + i / K) * w + x * K + i % K) as usize];
                    for c in 0..3 {
                        sum[c] += color::srgb_decode(p[c]) / (K * K) as f32;
                    }
                }
                let [r, g, b] = sum.map(color::srgb_encode);
                shrunk.push([r, g, b, 1.0]);
            }
        }
        let preview =
            CpuPipeline { cache: LayerCache::new(0) }.render(&pyramid, &prep, View::fit(w, h, w / K), &t).unwrap();
        let d = compare::diff(w / K, h / K, &preview, &shrunk);
        eprintln!("{name}：预览与导出后缩小 {d:?}");
        assert!(d.max_abs_8bit <= 2.0 && d.mean_de <= 0.2 && d.ssim >= 0.995, "{name}：{d:?}");
    }
}

/// 行数除不尽时，块的高度换算回来有末位误差，不能让某一块的颗粒强度差一点
#[test]
fn 除不尽的分块_颗粒强度每块都一样() {
    let source = SourceImage::from_rgba_f32(4, 4, vec![0.18; 64]).unwrap();
    let doc = Both::doc(vec![vec![samples().pop().unwrap()]]);
    let mut prep = prepare(&doc, &source, &Assets::new(), None).unwrap();
    for h in [300u32, 683, 1001, 3000, 4672, 7001, 9000] {
        prep.size = [6000.0, h as f32];
        let whole = crate::pipeline::grain_views(&prep, crate::source::Region::FULL, 6000, h);
        for rows in [7u32, 100, 256, 300, 1000] {
            for y in (0..h).step_by(rows as usize) {
                let n = rows.min(h - y);
                let region = crate::source::Region { x: 0.0, y: y as f32 / h as f32, w: 1.0, h: n as f32 / h as f32 };
                let tile = crate::pipeline::grain_views(&prep, region, 6000, n);
                assert_eq!(tile, whole, "高 {h}，每块 {rows} 行，从第 {y} 行起的 {n} 行");
            }
        }
    }
}

/// 着色器里的布局常量是手写的另一份。这里直接读源码比对，没有显卡也能发现对不上
#[test]
fn 着色器的布局常量与这里一致() {
    let wgsl = include_str!("../pipeline.wgsl");
    let constants: std::collections::BTreeMap<&str, usize> = wgsl
        .lines()
        .filter_map(|l| l.strip_prefix("const ")?.split_once(": u32 = "))
        .filter_map(|(name, v)| Some((name, v.trim_end().trim_end_matches(';').trim_end_matches('u').parse().ok()?)))
        .collect();
    // 前面零散的几个系数没有单独的常量：每个系数填一个认得出的数，看它排在哪里
    let grade = GradeTable {
        range: std::array::from_fn(|i| std::array::from_fn(|k| 100.0 + (i * 3 + k) as f32)),
        split: std::array::from_fn(|i| std::array::from_fn(|k| 200.0 + (i * 2 + k) as f32)),
    };
    let tools = Tools {
        tint: 1.0,
        bw: 2.0,
        curves: [None, None, None],
        hue: vec![[300.0; 4]; HUE_STEPS + 1],
        grade,
        grain: None,
    };
    let block = tools.gpu_block(&GrainView { inv_cell: [400.0, 401.0], weight: [500.0, 501.0, 502.0] });
    assert_eq!(block.len(), GPU_BLOCK);
    let at = |v: f32| block.iter().position(|x| *x == v).unwrap();
    let want = [
        ("T_TINT", at(1.0)),
        ("T_BW", at(2.0)),
        ("T_RANGE", at(100.0)),
        ("T_SPLIT", at(200.0)),
        ("T_GRAIN_CELL", at(400.0)),
        ("T_GRAIN_WEIGHT", at(500.0)),
        ("T_HUE", GPU_HUE),
        ("T_CURVE", GPU_CURVE),
        ("T_CURVE_LEN", GPU_CURVE_LEN),
        ("HUE_STEPS", HUE_STEPS),
        ("CURVE_STEPS", CURVE_STEPS),
        ("FLAG_TINT", FLAG_TINT as usize),
        ("FLAG_CURVE", FLAG_CURVE as usize),
        ("FLAG_HSL", FLAG_HSL as usize),
        ("FLAG_BW", FLAG_BW as usize),
        ("FLAG_GRADING", FLAG_GRADING as usize),
        ("FLAG_GRAIN", FLAG_GRAIN as usize),
    ];
    for (name, v) in want {
        assert_eq!(constants.get(name), Some(&v), "{name}");
    }
    assert_eq!(at(300.0), GPU_HUE);
    // 着色器里新加了布局常量，这里也要跟着加
    for name in constants.keys().filter(|n| n.starts_with("T_")) {
        assert!(want.iter().any(|(n, _)| n == name), "{name} 没有核对");
    }
}

/// 提前返回、跳过不起作用的颗粒层都只是省时间：和老老实实算完的结果逐位相同
#[test]
fn 省掉的计算不改结果() {
    let bits = |c: [f32; 3]| c.map(f32::to_bits);
    let mut pixels: Vec<[f32; 3]> = HARD.to_vec();
    pixels.extend((0..4000).map(|k| {
        let y = 0.3 * k as f32 / 4000.0;
        [y * 1.1, y, y * 0.7]
    }));
    // 分界附近一个数一个数地试
    pixels.extend((0..2000u32).map(|k| [f32::from_bits(TINT_END.to_bits() - 1000 + k); 3]));
    let c = Calibration { shadow_tint: 80.0, ..Default::default() };
    let (tools, _) = Tools::compile(ToolParams { calibration: Some(&c), ..Default::default() }).unwrap();
    for &p in &pixels {
        let g = color::luminance(p).max(0.0).powf(1.0 / CURVE_GAMMA as f32);
        let w = 1.0 - ramp(g, [0.0, 1.0 / TINT_RANGE]);
        let k = tools.tint * w;
        let want = if w <= 0.0 {
            p
        } else {
            [p[0] * (1.0 + k * TINT_RED_BLUE), p[1] * (1.0 - k * TINT_GREEN), p[2] * (1.0 + k * TINT_RED_BLUE)]
        };
        assert_eq!(bits(tools.shadow_tint(p)), bits(want), "{p:?}");
    }
    for roughness in [0.0f32, 60.0] {
        let g = Grain { amount: 90.0, size: 40.0, roughness };
        let (tools, _) = Tools::compile(ToolParams { grain: Some(&g), ..Default::default() }).unwrap();
        let view = tools.grain_view([1.0, 1.0]);
        assert_eq!(view.weight[1] == 0.0 && view.weight[2] == 0.0, roughness == 0.0);
        for k in 0..3000u32 {
            let (px, py) = ((k * 7 % 640) as f32, (k * 13 % 480) as f32);
            let p = [0.02 + 0.9 * k as f32 / 3000.0; 3];
            let y = color::luminance(p);
            let n = view.weight[0] * grain_field(px, py, view.inv_cell[0], GRAIN_TURN[0], GRAIN_SEEDS[0])
                + view.weight[1] * grain_hash(px as i32, py as i32, GRAIN_SEEDS[1])
                + view.weight[2] * grain_field(px, py, view.inv_cell[1], GRAIN_TURN[1], GRAIN_SEEDS[2]);
            let e = y.powf(1.0 / CURVE_GAMMA as f32);
            let s = (e + n * 4.0 * e * (1.0 - e)).max(0.0).powf(CURVE_GAMMA as f32) / y;
            let got = view.apply(p, (px + 0.5) / 640.0, (py + 0.5) / 480.0, [640.0, 480.0]);
            assert_eq!(bits(got), bits(p.map(|v| v * s)), "{roughness} {px} {py}");
        }
    }
}

/// 很长的图、分块出图：颗粒在块的接缝处连得上，坐标大了也不走样（3300 万像素的图长边约 7000）
#[test]
fn 分块出图的颗粒没有接缝() {
    let (w, h) = (40u32, 9000u32);
    let source = SourceImage::from_rgba_f32(w, h, [0.18, 0.18, 0.18, 1.0].repeat((w * h) as usize)).unwrap();
    let pyramid = Pyramid::build(Arc::new(source)).unwrap();
    let t = OutputTransform::builtin(OutputSpace::Srgb);
    let doc = Both::doc(vec![vec![samples().pop().unwrap()]]);
    let prep = prepare(&doc, &pyramid.source, &Assets::new(), None).unwrap();
    let tiles = |rows: u32| {
        let mut out = Vec::new();
        crate::pipeline::render_tiles(&pyramid, &prep, &t, rows, 0, |_, _, v| {
            out.extend_from_slice(v);
            Ok(())
        })
        .unwrap();
        out
    };
    let whole = tiles(h);
    for rows in [1, 7, 256, 1000] {
        assert!(tiles(rows) == whole, "每块 {rows} 行时与一次出完不同");
    }
}
