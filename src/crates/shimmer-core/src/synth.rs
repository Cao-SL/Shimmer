//! 程序生成的测试图（金样的输入）。生成代码入库，没有授权问题；改动会让金样失效，要按金样规则处理。
//!
//! 图都按 sRGB 编码值定义，再换到工作空间（线性 Rec.2020），当作已成像的图。

use crate::color;
use crate::mask::Bitmap;
use crate::source::{Plane, SourceImage};

/// 经典 24 色卡的 sRGB 编码值（BabelColor 公布的平均值，8 位）
pub const CHECKER: [[u8; 3]; 24] = [
    [115, 82, 68],
    [194, 150, 130],
    [98, 122, 157],
    [87, 108, 67],
    [133, 128, 177],
    [103, 189, 170],
    [214, 126, 44],
    [80, 91, 166],
    [193, 90, 99],
    [94, 60, 108],
    [157, 188, 64],
    [224, 163, 46],
    [56, 61, 150],
    [70, 148, 73],
    [175, 54, 60],
    [231, 199, 31],
    [187, 86, 149],
    [8, 133, 161],
    [243, 243, 242],
    [200, 200, 200],
    [160, 160, 160],
    [122, 122, 121],
    [85, 85, 85],
    [52, 52, 52],
];

fn to_working(e: [f32; 3]) -> [f32; 3] {
    let m = color::to_f32(&color::rgb_to_rgb(&color::SRGB, &color::WORKING));
    color::apply(&m, e.map(color::srgb_decode))
}

fn hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = (h.rem_euclid(1.0)) * 6.0;
    let i = h.floor();
    let f = h - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match i as i32 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

fn build(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 3]) -> Plane {
    let mut data = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = f(x, y);
            data.push([c[0], c[1], c[2], 1.0]);
        }
    }
    Plane { width: w, height: h, data }
}

fn source(p: Plane) -> SourceImage {
    let data: Vec<f32> = p.data.iter().flatten().copied().collect();
    SourceImage::from_rgba_f32(p.width, p.height, data).expect("尺寸正确")
}

/// 渐变：六条横带（灰、红、绿、蓝、肤色、天蓝），每条从左到右编码值 0→1；
/// 最下面一条是线性 0～4 的高光（超过 1 的部分检验高光不截断）。384×280。
pub fn ramps() -> SourceImage {
    let (w, h) = (384u32, 280u32);
    let tints: [[f32; 3]; 6] =
        [[1.0, 1.0, 1.0], [1.0, 0.25, 0.2], [0.25, 1.0, 0.3], [0.2, 0.3, 1.0], [1.0, 0.76, 0.62], [0.53, 0.81, 0.98]];
    source(build(w, h, |x, y| {
        let t = x as f32 / (w - 1) as f32;
        let band = (y / 40) as usize;
        if band < 6 {
            to_working(tints[band].map(|c| c * t))
        } else {
            let v = 4.0 * t;
            [v, v, v]
        }
    }))
}

/// 色卡：24 色 6×4，每块 64×64，间隔 8 像素黑边；外加一列 HDR 灰块（线性 1.5、3）。464×296。
pub fn checker() -> SourceImage {
    let (cell, gap) = (64u32, 8u32);
    let (w, h) = (6 * (cell + gap) + gap + 32, 4 * (cell + gap) + gap);
    source(build(w, h, |x, y| {
        if x >= w - 32 {
            let v = if y < h / 2 { 1.5 } else { 3.0 };
            return [v, v, v];
        }
        let (cx, cy) = (x.saturating_sub(gap) / (cell + gap), y.saturating_sub(gap) / (cell + gap));
        let (ox, oy) = (x.saturating_sub(gap) % (cell + gap), y.saturating_sub(gap) % (cell + gap));
        if x < gap || y < gap || ox >= cell || oy >= cell || cx >= 6 || cy >= 4 {
            return [0.0; 3];
        }
        to_working(CHECKER[(cy * 6 + cx) as usize].map(|c| c as f32 / 255.0))
    }))
}

/// 色相环式的扫描：横向色相，纵向饱和度（上 0 下 1），明度 0.85。256×192。像素图层和混合模式用。
pub fn hue_sweep() -> Plane {
    let (w, h) = (256u32, 192u32);
    build(w, h, |x, y| to_working(hue_sweep_encoded(w, h, x, y)))
}

/// 色相扫描在 (x, y) 处的 sRGB 编码值
fn hue_sweep_encoded(w: u32, h: u32, x: u32, y: u32) -> [f32; 3] {
    hsv(x as f32 / w as f32, y as f32 / (h - 1) as f32, 0.85)
}

/// 带透明度的像素图层：色相扫描，透明度从左到右 0→1
pub fn hue_sweep_alpha() -> Plane {
    with_sweep_alpha(hue_sweep())
}

/// `hue_sweep_alpha` 换到工作空间之前的 sRGB 编码值，透明度相同。
///
/// 这些值只经过加减乘除，在各种处理器上逐位相同；换到工作空间要做乘方，Windows（x64）和 macOS（arm64）
/// 算出来的最后一位可能不同。金样用这份数据给像素图层资产算编号，编号才不随平台变。
pub fn hue_sweep_alpha_encoded() -> Plane {
    let (w, h) = (256u32, 192u32);
    with_sweep_alpha(build(w, h, |x, y| hue_sweep_encoded(w, h, x, y)))
}

fn with_sweep_alpha(mut p: Plane) -> Plane {
    let w = p.width;
    for (i, px) in p.data.iter_mut().enumerate() {
        px[3] = (i as u32 % w) as f32 / (w - 1) as f32;
    }
    p
}

/// 蒙版用的位图：中心在 (cx, cy)、半径 r（相对短边）的实心圆，128×96
pub fn disc(cx: f32, cy: f32, r: f32) -> Bitmap {
    let (w, h) = (128u32, 96u32);
    let mut data = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
            let (dx, dy) = ((u - cx) * w as f32, (v - cy) * h as f32);
            data.push(if (dx * dx + dy * dy).sqrt() <= r * h as f32 { 1.0 } else { 0.0 });
        }
    }
    Bitmap::new(w, h, data).expect("尺寸正确")
}

/// 竖向的线性渐变位图（上 0 下 1），64×64
pub fn vertical_gradient() -> Bitmap {
    let data = (0..64 * 64).map(|i| (i / 64) as f32 / 63.0).collect();
    Bitmap::new(64, 64, data).expect("尺寸正确")
}
