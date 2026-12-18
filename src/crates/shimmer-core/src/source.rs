//! 照片源：解码子进程给出的像素（已在工作空间里）、色彩信息、几级缩小图。
//!
//! 像素可以直接放在共享内存里（[`PixelBytes`]），主进程不复制整张图。

use std::sync::Arc;

use anyhow::{Result, bail, ensure};

use crate::color::{self, Mat3};
use crate::image::{parallel_rows, pixel_count, zeros};

/// 一块只读的像素字节。共享内存、`Vec` 都可以。
pub trait PixelBytes: Send + Sync {
    fn bytes(&self) -> &[u8];
}

impl PixelBytes for Vec<u16> {
    fn bytes(&self) -> &[u8] {
        bytemuck::cast_slice(self)
    }
}

impl PixelBytes for Vec<f32> {
    fn bytes(&self) -> &[u8] {
        bytemuck::cast_slice(self)
    }
}

/// 像素排列。都是线性的工作空间（Rec.2020，D65）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLayout {
    /// 16 位 RGB，0～65535 对应 0～1（RAW）
    Rgb16,
    /// 32 位浮点 RGBA，可以超过 1（已成像的图）
    RgbaF32,
}

impl SourceLayout {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb16 => 6,
            Self::RgbaF32 => 16,
        }
    }
}

/// RAW 的色彩信息：解码时用了拍摄白平衡，改白平衡时据此换算。
#[derive(Clone, Debug, PartialEq)]
pub struct RawColor {
    /// 解码时用的白平衡系数（R、G、B，G=1）
    pub as_shot_mul: [f32; 3],
    /// 白平衡后的相机 RGB → 工作空间
    pub cam_to_working: Mat3,
    /// XYZ（D65）→ 相机 RGB。RAW 白平衡（含按拍摄设置）据此回到 XYZ 做色度适应（见 `adjust::raw_neutral_matrix`）；
    /// 没有或不可用时拍摄白平衡就是解码结果，自定义色温退回 Bradford 适应（见 `adjust::white_balance_matrix`）
    pub xyz_to_cam: Option<Mat3>,
    pub monochrome: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SourceColor {
    /// RAW：白平衡是绝对色温，输出时加中性显示曲线
    Raw(RawColor),
    /// 已经成像的图（JPEG、PNG、TIFF、程序生成的图）：白平衡是相对值，不加显示曲线
    Rendered,
}

/// 一张照片在工作空间里的像素。
#[derive(Clone)]
pub struct SourceImage {
    pub width: u32,
    pub height: u32,
    pub layout: SourceLayout,
    pub color: SourceColor,
    data: Arc<dyn PixelBytes>,
}

impl std::fmt::Debug for SourceImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("layout", &self.layout)
            .field("color", &self.color)
            .finish_non_exhaustive()
    }
}

impl SourceImage {
    /// 核对尺寸、长度和对齐。`data` 的字节数必须正好是 宽×高×每像素字节数。
    pub fn new(
        width: u32,
        height: u32,
        layout: SourceLayout,
        color: SourceColor,
        data: Arc<dyn PixelBytes>,
    ) -> Result<Self> {
        ensure!(width > 0 && height > 0, "图的宽或高为 0");
        let want = pixel_count(width, height)?.checked_mul(layout.bytes_per_pixel());
        let bytes = data.bytes();
        ensure!(Some(bytes.len()) == want, "像素数据长度 {} 与尺寸 {width}x{height} 不符", bytes.len());
        let align = if layout == SourceLayout::Rgb16 { 2 } else { 4 };
        ensure!((bytes.as_ptr() as usize).is_multiple_of(align), "像素数据没有按 {align} 字节对齐");
        if let SourceColor::Raw(raw) = &color {
            let finite = raw.as_shot_mul.iter().chain(raw.cam_to_working.iter().flatten()).all(|v| v.is_finite())
                && raw.xyz_to_cam.is_none_or(|m| m.iter().flatten().all(|v| v.is_finite()));
            ensure!(finite && raw.as_shot_mul.iter().all(|&m| m > 0.0), "RAW 的色彩信息不合理");
            if color::inverse(&color::to_f64(&raw.cam_to_working)).is_none() {
                bail!("RAW 的相机矩阵不可逆");
            }
        }
        Ok(Self { width, height, layout, color, data })
    }

    /// 由 f32 RGBA（工作空间）建一张已成像的图，测试和程序生成的图用。
    pub fn from_rgba_f32(width: u32, height: u32, data: Vec<f32>) -> Result<Self> {
        Self::new(width, height, SourceLayout::RgbaF32, SourceColor::Rendered, Arc::new(data))
    }

    pub fn is_raw(&self) -> bool {
        matches!(self.color, SourceColor::Raw(_))
    }

    pub fn long_edge(&self) -> u32 {
        self.width.max(self.height)
    }

    pub fn bytes(&self) -> &[u8] {
        self.data.bytes()
    }

    /// 读一行中的 [x0, x1) 段，转成 f32 RGBA。非有限值变成 0；负值保留（宽色域照片里超出工作空间的颜色）。
    pub fn read_row(&self, y: u32, x0: u32, x1: u32, out: &mut [[f32; 4]]) {
        debug_assert!(y < self.height && x0 <= x1 && x1 <= self.width && out.len() == (x1 - x0) as usize);
        let w = self.width as usize;
        let start = y as usize * w + x0 as usize;
        let n = (x1 - x0) as usize;
        match self.layout {
            SourceLayout::Rgb16 => {
                let words: &[u16] = bytemuck::cast_slice(self.bytes());
                let row = &words[start * 3..(start + n) * 3];
                for (o, p) in out.iter_mut().zip(row.as_chunks::<3>().0) {
                    *o = [p[0] as f32 / 65535.0, p[1] as f32 / 65535.0, p[2] as f32 / 65535.0, 1.0];
                }
            }
            SourceLayout::RgbaF32 => {
                let floats: &[f32] = bytemuck::cast_slice(self.bytes());
                let row = &floats[start * 4..(start + n) * 4];
                for (o, p) in out.iter_mut().zip(row.as_chunks::<4>().0) {
                    let a = if p[3].is_finite() { p[3].clamp(0.0, 1.0) } else { 1.0 };
                    *o = [clean(p[0]), clean(p[1]), clean(p[2]), a];
                }
            }
        }
    }

    /// 读一块矩形（原图像素坐标），得到 f32 RGBA。
    pub fn read_rect(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> Result<Plane> {
        ensure!(x0 < x1 && y0 < y1 && x1 <= self.width && y1 <= self.height, "区域超出图像");
        let (w, h) = (x1 - x0, y1 - y0);
        let mut data = zeros::<[f32; 4]>(pixel_count(w, h)?)?;
        parallel_rows(&mut data, w as usize, |row0, part| {
            for (i, row) in part.chunks_mut(w as usize).enumerate() {
                self.read_row(y0 + (row0 + i) as u32, x0, x1, row);
            }
        });
        Ok(Plane { width: w, height: h, data })
    }
}

/// 非有限值变成 0，幅度限制在半精度浮点的范围内。负值保留：ProPhoto 等比工作空间还宽的照片，
/// 超出的颜色在工作空间里是负值，截掉就回不到原来的颜色（V8 的往返要求）；后面各步遇到负值都按 0 处理亮度。
fn clean(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-65504.0, 65504.0) } else { 0.0 }
}

/// 工作空间里的 f32 RGBA 图，按行存放。缩小图、渲染中间结果、图层像素都用它。
#[derive(Clone, Debug, PartialEq)]
pub struct Plane {
    pub width: u32,
    pub height: u32,
    pub data: Vec<[f32; 4]>,
}

impl Plane {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        ensure!(width > 0 && height > 0, "图的宽或高为 0");
        Ok(Self { width, height, data: zeros(pixel_count(width, height)?)? })
    }

    pub fn row(&self, y: u32) -> &[[f32; 4]] {
        let w = self.width as usize;
        &self.data[y as usize * w..(y as usize + 1) * w]
    }

    pub fn bytes(&self) -> usize {
        self.data.len() * 16
    }

    /// 在归一化坐标 (u, v)（0～1，像素中心在 (i+0.5)/宽）双线性取样，超出范围取边上的值。
    /// 与 `pipeline.wgsl` 的 `sample_plane` 逐项对应。
    pub fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let (w, h) = (self.width as i32, self.height as i32);
        let x = u * w as f32 - 0.5;
        let y = v * h as f32 - 0.5;
        let (fx, fy) = (x.floor(), y.floor());
        let (tx, ty) = (x - fx, y - fy);
        let (x0, y0) = (fx as i32, fy as i32);
        let at = |xi: i32, yi: i32| self.data[(yi.clamp(0, h - 1) * w + xi.clamp(0, w - 1)) as usize];
        let (a, b, c, d) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bottom = c[i] + (d[i] - c[i]) * tx;
            top + (bottom - top) * ty
        })
    }
}

/// 按面积平均缩放的权重表：输出第 i 个像素覆盖输入 [i·s, (i+1)·s)。
struct Weights {
    /// 每个输出像素：起始输入下标、权重个数、在 `w` 里的起点
    spans: Vec<(u32, u32, u32)>,
    w: Vec<f32>,
}

impl Weights {
    /// 把输入的 [start, start+len) 缩放成 out 个像素
    fn new(start: f64, len: f64, input: u32, out: u32) -> Self {
        let s = len / out as f64;
        let mut spans = Vec::with_capacity(out as usize);
        let mut w = Vec::new();
        for i in 0..out {
            let (a, b) = (start + i as f64 * s, start + (i + 1) as f64 * s);
            let first = (a.floor().max(0.0) as u32).min(input - 1);
            let last = ((b.ceil() as u32).max(first + 1)).min(input);
            let offset = w.len() as u32;
            let mut total = 0.0;
            for j in first..last {
                let overlap = (b.min(j as f64 + 1.0) - a.max(j as f64)).max(0.0);
                w.push(overlap as f32);
                total += overlap;
            }
            if total <= 0.0 {
                // 区域落在图外（只在边界的舍入误差时出现）：取最近的像素
                w.truncate(offset as usize);
                w.push(1.0);
                spans.push((first, 1, offset));
                continue;
            }
            let n = last - first;
            for v in &mut w[offset as usize..] {
                *v /= total as f32;
            }
            spans.push((first, n, offset));
        }
        Self { spans, w }
    }
}

/// 归一化坐标里的矩形（0～1，相对于整张图）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Region {
    pub const FULL: Region = Region { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    pub fn is_valid(&self) -> bool {
        let ok = |v: f32| v.is_finite();
        ok(self.x)
            && ok(self.y)
            && ok(self.w)
            && ok(self.h)
            && self.w > 0.0
            && self.h > 0.0
            && self.x >= -1e-6
            && self.y >= -1e-6
            && self.x + self.w <= 1.0 + 1e-6
            && self.y + self.h <= 1.0 + 1e-6
    }
}

/// 取样完一行后的处理（行号、这一行）
pub type Then<'a> = dyn Fn(usize, &mut [[f32; 4]]) + Sync + 'a;

/// 从一个按行读取的源，取出 `region`（归一化）并按面积平均缩放成 out_w×out_h。
/// `read(y, row)` 把源的第 y 行整行读进 row。
/// 每行取样完后交给 `then`。
fn resample(
    src_w: u32,
    src_h: u32,
    region: Region,
    out_w: u32,
    out_h: u32,
    read: &(dyn Fn(u32, &mut [[f32; 4]]) + Sync),
    then: &Then<'_>,
) -> Result<Plane> {
    let wx = Weights::new(region.x as f64 * src_w as f64, region.w as f64 * src_w as f64, src_w, out_w);
    let wy = Weights::new(region.y as f64 * src_h as f64, region.h as f64 * src_h as f64, src_h, out_h);
    let mut out = Plane::new(out_w, out_h)?;
    parallel_rows(&mut out.data, out_w as usize, |row0, part| {
        let mut line = vec![[0.0f32; 4]; src_w as usize];
        let mut acc = vec![[0.0f32; 4]; out_w as usize];
        for (i, out_row) in part.chunks_mut(out_w as usize).enumerate() {
            let (first, n, off) = wy.spans[row0 + i];
            acc.iter_mut().for_each(|p| *p = [0.0; 4]);
            for k in 0..n {
                let weight_y = wy.w[(off + k) as usize];
                read(first + k, &mut line);
                for (a, &(fx, nx, ox)) in acc.iter_mut().zip(&wx.spans) {
                    let mut sum = [0.0f32; 4];
                    for j in 0..nx {
                        let p = line[(fx + j) as usize];
                        let wgt = wx.w[(ox + j) as usize];
                        for c in 0..4 {
                            sum[c] += p[c] * wgt;
                        }
                    }
                    for c in 0..4 {
                        a[c] += sum[c] * weight_y;
                    }
                }
            }
            out_row.copy_from_slice(&acc);
            then(row0 + i, out_row);
        }
    });
    Ok(out)
}

/// 预览用的几级缩小图的长边。实际级数取决于原图大小：只保留比原图小的级。
pub const PYRAMID_LEVELS: [u32; 3] = [2560, 1280, 640];

/// 一张照片和它的几级缩小图。缩小图在工作空间里，未做任何编辑。
pub struct Pyramid {
    pub source: Arc<SourceImage>,
    /// 从大到小
    pub levels: Vec<Plane>,
}

impl Pyramid {
    /// 2560 一级直接从原图按面积平均缩，后面每一级从上一级缩。原图不展开成浮点整图。
    pub fn build(source: Arc<SourceImage>) -> Result<Self> {
        let mut levels: Vec<Plane> = Vec::new();
        for &edge in &PYRAMID_LEVELS {
            if source.long_edge() <= edge {
                continue;
            }
            let (w, h) = crate::fit_size(source.width, source.height, edge);
            let plane = match levels.last() {
                None => {
                    let s = &*source;
                    resample(
                        s.width,
                        s.height,
                        Region::FULL,
                        w,
                        h,
                        &|y, row| s.read_row(y, 0, s.width, row),
                        &|_, _| {},
                    )?
                }
                Some(prev) => resample(
                    prev.width,
                    prev.height,
                    Region::FULL,
                    w,
                    h,
                    &|y, row| row.copy_from_slice(prev.row(y)),
                    &|_, _| {},
                )?,
            };
            levels.push(plane);
        }
        Ok(Self { source, levels })
    }

    /// 取出 `region` 并缩放到 out_w×out_h：用像素数不少于所需的最小一级；都不够就读原图。
    /// 返回结果和所用的级（None 表示原图）。
    pub fn view(&self, region: Region, out_w: u32, out_h: u32) -> Result<(Plane, Option<usize>)> {
        self.view_then(region, out_w, out_h, &|_, _| {})
    }

    /// 同 [`Self::view`]，每取样完一行就交给 `then`（行号、这一行）：后面的逐像素步骤在同一遍里做，少走一遍整图。
    pub fn view_then(&self, region: Region, out_w: u32, out_h: u32, then: &Then<'_>) -> Result<(Plane, Option<usize>)> {
        ensure!(region.is_valid(), "区域不合法：{region:?}");
        ensure!(out_w > 0 && out_h > 0, "输出尺寸为 0");
        let need =
            |w: u32, h: u32| region.w * w as f32 >= out_w as f32 - 0.5 && region.h * h as f32 >= out_h as f32 - 0.5;
        for (i, level) in self.levels.iter().enumerate().rev() {
            if need(level.width, level.height) {
                let plane = resample(
                    level.width,
                    level.height,
                    region,
                    out_w,
                    out_h,
                    &|y, row| row.copy_from_slice(level.row(y)),
                    then,
                )?;
                return Ok((plane, Some(i)));
            }
        }
        let s = &*self.source;
        // 原图：只读覆盖到的行和列
        let x0 = ((region.x * s.width as f32).floor() as u32).min(s.width - 1);
        let x1 = (((region.x + region.w) * s.width as f32).ceil() as u32).clamp(x0 + 1, s.width);
        let local =
            Region { x: region.x * s.width as f32 - x0 as f32, y: region.y, w: region.w * s.width as f32, h: region.h };
        let cols = x1 - x0;
        let local = Region { x: local.x / cols as f32, y: local.y, w: local.w / cols as f32, h: local.h };
        let plane =
            resample(cols, s.height, clamp_region(local), out_w, out_h, &|y, row| s.read_row(y, x0, x1, row), then)?;
        Ok((plane, None))
    }

    pub fn bytes(&self) -> usize {
        self.levels.iter().map(Plane::bytes).sum()
    }
}

fn clamp_region(r: Region) -> Region {
    let x = r.x.clamp(0.0, 1.0);
    let y = r.y.clamp(0.0, 1.0);
    Region { x, y, w: r.w.min(1.0 - x).max(1e-9), h: r.h.min(1.0 - y).max(1e-9) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: u32, h: u32) -> SourceImage {
        let mut v = Vec::new();
        for y in 0..h {
            for x in 0..w {
                v.extend([x as f32 / w as f32, y as f32 / h as f32, 0.5, 1.0]);
            }
        }
        SourceImage::from_rgba_f32(w, h, v).unwrap()
    }

    #[test]
    fn 长度和对齐不符时拒绝() {
        assert!(SourceImage::from_rgba_f32(2, 2, vec![0.0; 15]).is_err());
        assert!(SourceImage::from_rgba_f32(0, 2, vec![]).is_err());
        let raw = RawColor {
            as_shot_mul: [2.0, 1.0, 1.5],
            cam_to_working: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, f32::NAN]],
            xyz_to_cam: None,
            monochrome: false,
        };
        let r = SourceImage::new(1, 1, SourceLayout::Rgb16, SourceColor::Raw(raw), Arc::new(vec![0u16; 3]));
        assert!(r.is_err());
    }

    #[test]
    fn 读十六位并换算() {
        let s = SourceImage::new(
            2,
            1,
            SourceLayout::Rgb16,
            SourceColor::Rendered,
            Arc::new(vec![0u16, 65535, 32768, 1, 2, 3]),
        )
        .unwrap();
        let mut row = [[0.0; 4]; 2];
        s.read_row(0, 0, 2, &mut row);
        assert_eq!(row[0][1], 1.0);
        assert!((row[0][2] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn 面积平均保持均值() {
        let s = Arc::new(ramp(5000, 3000));
        let p = Pyramid::build(Arc::clone(&s)).unwrap();
        assert_eq!(p.levels.len(), 3);
        assert_eq!((p.levels[0].width, p.levels[0].height), (2560, 1536));
        assert_eq!((p.levels[2].width, p.levels[2].height), (640, 384));
        let mean = |pl: &Plane| pl.data.iter().map(|q| q[0] as f64).sum::<f64>() / pl.data.len() as f64;
        let m0 = (0..5000).map(|x| x as f64 / 5000.0).sum::<f64>() / 5000.0;
        for l in &p.levels {
            assert!((mean(l) - m0).abs() < 1e-4, "{} {}", mean(l), m0);
        }
    }

    #[test]
    fn 取区域时选够用的最小一级() {
        let s = Arc::new(ramp(6000, 4000));
        let p = Pyramid::build(s).unwrap();
        let (v, level) = p.view(Region::FULL, 600, 400).unwrap();
        assert_eq!(level, Some(2));
        assert_eq!(v.width, 600);
        // 放大到 100%：读原图，结果与直接读一致
        let r = Region { x: 0.5, y: 0.25, w: 100.0 / 6000.0, h: 50.0 / 4000.0 };
        let (v, level) = p.view(r, 100, 50).unwrap();
        assert_eq!(level, None);
        let direct = p.source.read_rect(3000, 1000, 3100, 1050).unwrap();
        for (a, b) in v.data.iter().zip(&direct.data) {
            for c in 0..4 {
                assert!((a[c] - b[c]).abs() < 1e-5, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn 双线性取样在像素中心等于原值() {
        let p = Plane { width: 2, height: 1, data: vec![[0.0; 4], [1.0; 4]] };
        assert_eq!(p.sample(0.25, 0.5)[0], 0.0);
        assert_eq!(p.sample(0.75, 0.5)[0], 1.0);
        assert!((p.sample(0.5, 0.5)[0] - 0.5).abs() < 1e-6);
        assert_eq!(p.sample(-3.0, 9.0)[0], 0.0);
    }
}
