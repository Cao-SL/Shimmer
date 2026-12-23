//! 按块出图：内核的线性像素 → 缩放 → 输出锐化 → 目标色彩空间的编码值。编码器要几行就给几行，
//! 任何时刻内存里只有原图和几十行中间结果。
//!
//! 每个像素与内核 `pipeline::render_tiles` 用同样的函数、同样的分块算出来；尺寸不变、不锐化时逐位相同。
use crate::{
    error::{ExportError, Reason, Result},
    par::parallel_rows,
    resample::Weights,
    settings::Sharpen,
    sharpen::Kernel,
};
use shimmer_core::{
    color::{self, Mat3},
    output::{NeutralLook, OutputSpace, OutputTransform},
    pipeline::{Prepared, apply_layers, look},
    source::{Pyramid, Region},
};
use std::collections::VecDeque;

/// 编码器从这里按行取像素。
pub trait Rows {
    /// 取接下来的 `rows` 行，RGB 交错，8 位。`out` 的长度须是 宽×行数×3。
    fn read_u8(&mut self, rows: u32, out: &mut [u8]) -> Result<()>;
    /// 同上，16 位。
    fn read_u16(&mut self, rows: u32, out: &mut [u16]) -> Result<()>;
}

/// 进度和取消：每出一块调用一次，参数是已完成的比例（0～1），返回 false 表示停下。
pub type Tick<'a> = dyn Fn(f32) -> bool + 'a;

/// 每块多少行：约 200 万像素，工作空间里 32 MB
pub fn tile_rows(width: u32) -> u32 {
    ((2 << 20) / width.max(1)).clamp(1, 512)
}

/// 连续的若干行，前面用完的可以丢掉
struct RowBuf {
    first: u32,
    rows: VecDeque<Vec<[f32; 3]>>,
}

impl RowBuf {
    fn new() -> Self {
        Self { first: 0, rows: VecDeque::new() }
    }
    fn end(&self) -> u32 {
        self.first + self.rows.len() as u32
    }
    fn row(&self, y: u32) -> &[[f32; 3]] {
        &self.rows[(y - self.first) as usize]
    }
    fn drop_before(&mut self, y: u32) {
        while self.first < y && self.rows.pop_front().is_some() {
            self.first += 1;
        }
    }
}

/// RAW 的显示曲线怎么加。曲线的结果是**目标空间**的线性值，而缩放和锐化在工作空间里做。
enum Look {
    /// 不是 RAW，没有曲线
    None,
    /// 尺寸不变、不锐化：留到编码时由内核一起做，与预览逐位相同
    AtEncode(NeutralLook),
    /// 要缩放或锐化：先加曲线，再用同一个矩阵的逆换回工作空间，后面各步与不是 RAW 的图一样
    Early { look: NeutralLook, to: Mat3, back: Mat3 },
}

impl Look {
    fn new(look: Option<NeutralLook>, transform: &OutputTransform, untouched: bool) -> Self {
        let Some(look) = look else { return Self::None };
        if untouched {
            return Self::AtEncode(look);
        }
        let to = transform.tables().1.map(|r| [r[0], r[1], r[2]]);
        let back = color::inverse(&color::to_f64(&to)).expect("内置色彩空间的矩阵都可逆");
        Self::Early { look, to, back: color::to_f32(&back) }
    }

    #[inline(always)]
    fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let Self::Early { look, to, back } = self else { return rgb };
        // 非数当 0，同内核
        let rgb = rgb.map(|v| if v.is_nan() { 0.0 } else { v.clamp(-1e30, 1e30) });
        color::apply(back, look.apply(rgb, color::apply(to, rgb)))
    }
}

pub struct Renderer<'a> {
    pyramid: &'a Pyramid,
    prep: &'a Prepared,
    transform: OutputTransform,
    look: Look,
    width: u32,
    height: u32,
    /// 横向、纵向的权重；尺寸不变时没有
    scale: Option<(Weights, Weights)>,
    kernel: Option<Kernel>,
    /// 内核出的行（已横向缩放）
    source: RowBuf,
    /// 目标尺寸的行
    sized: RowBuf,
    /// 已编码、还没被取走的行
    ready: Vec<[f32; 3]>,
    /// `ready` 里已取走几行、下一次从第几行出
    taken: u32,
    next: u32,
    tick: &'a Tick<'a>,
}

impl<'a> Renderer<'a> {
    pub fn new(
        pyramid: &'a Pyramid,
        prep: &'a Prepared,
        space: OutputSpace,
        size: (u32, u32),
        sharpen: Sharpen,
        tick: &'a Tick<'a>,
    ) -> Self {
        let s = &pyramid.source;
        let (width, height) = size;
        let scale =
            (size != (s.width, s.height)).then(|| (Weights::new(s.width, width), Weights::new(s.height, height)));
        let kernel = Kernel::new(sharpen, width.max(height));
        let transform = OutputTransform::builtin(space);
        Self {
            pyramid,
            prep,
            look: Look::new(look(prep), &transform, scale.is_none() && kernel.is_none()),
            transform,
            width,
            height,
            scale,
            kernel,
            source: RowBuf::new(),
            sized: RowBuf::new(),
            ready: Vec::new(),
            taken: 0,
            next: 0,
            tick,
        }
    }

    /// 让内核再出一块，横向缩放好，接在 `source` 后面
    fn render_tile(&mut self) -> Result<()> {
        let s = &self.pyramid.source;
        let y = self.source.end();
        let y1 = (y + tile_rows(s.width)).min(s.height);
        let fail = |e: anyhow::Error| ExportError::new(Reason::OutOfMemory, format!("{e:#}"));
        let mut plane = s.read_rect(0, y, s.width, y1).map_err(fail)?;
        let region = Region { x: 0.0, y: y as f32 / s.height as f32, w: 1.0, h: (y1 - y) as f32 / s.height as f32 };
        apply_layers(self.prep, 0, &mut plane, region);
        let mut rows: Vec<Vec<[f32; 3]>> = vec![Vec::new(); (y1 - y) as usize];
        let (look, scale, width) = (&self.look, &self.scale, self.width as usize);
        let sw = s.width as usize;
        let fill = |y0: usize, part: &mut [Vec<[f32; 3]>]| {
            for (i, out) in part.iter_mut().enumerate() {
                let line: Vec<[f32; 3]> = plane.data[(y0 + i) * sw..(y0 + i + 1) * sw]
                    .iter()
                    .map(|p| {
                        let c = look.apply([p[0], p[1], p[2]]);
                        // 导出的文件没有透明度：透明的地方衬白底（RAW 都不透明，不会碰到还没加的曲线）
                        let a = p[3].clamp(0.0, 1.0);
                        if a >= 1.0 { c } else { c.map(|v| v * a + (1.0 - a)) }
                    })
                    .collect();
                *out = match scale {
                    None => line,
                    Some((h, _)) => {
                        let mut o = vec![[0.0; 3]; width];
                        h.apply_row(&line, &mut o);
                        o
                    }
                };
            }
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let each = rows.len().div_ceil(threads);
        std::thread::scope(|t| {
            for (i, part) in rows.chunks_mut(each).enumerate() {
                let fill = &fill;
                t.spawn(move || fill(i * each, part));
            }
        });
        self.source.rows.extend(rows);
        let done = y1 as f32 / s.height as f32;
        if !(self.tick)(done) {
            return Err(ExportError::cancelled());
        }
        Ok(())
    }

    /// 把目标尺寸的行备到第 `end` 行（不含）
    fn size_until(&mut self, end: u32) -> Result<()> {
        while self.sized.end() < end {
            let y = self.sized.end();
            let Some((_, v)) = &self.scale else {
                if self.source.end() <= y {
                    self.render_tile()?;
                }
                // 尺寸不变：整行直接搬过去
                let rows = std::mem::take(&mut self.source.rows);
                self.source.first += rows.len() as u32;
                self.sized.rows.extend(rows);
                continue;
            };
            // 一次尽量多出几行，好分给多个线程
            let y1 = end.min(y + 64);
            let (first, _) = v.at(y);
            let need = (y..y1)
                .map(|i| {
                    let (f, w) = v.at(i);
                    f + w.len() as u32
                })
                .max()
                .unwrap_or(0);
            // 不能一次要太多原图的行：缩得很小时一行就对应很多行，逐行走
            let y1 = if need - first > 2 * tile_rows(self.pyramid.source.width) { y + 1 } else { y1 };
            let need = (y..y1)
                .map(|i| {
                    let (f, w) = v.at(i);
                    f + w.len() as u32
                })
                .max()
                .unwrap_or(0);
            self.source.drop_before(first);
            while self.source.end() < need {
                self.render_tile()?;
            }
            let Some((_, v)) = &self.scale else { unreachable!("上面已取到") };
            let width = self.width as usize;
            let mut block = vec![[0.0f32; 3]; (y1 - y) as usize * width];
            let source = &self.source;
            parallel_rows(&mut block, width, |row0, part| {
                for (i, out) in part.chunks_mut(width).enumerate() {
                    let (first, w) = v.at(y + (row0 + i) as u32);
                    for (j, &k) in w.iter().enumerate() {
                        for (o, p) in out.iter_mut().zip(source.row(first + j as u32)) {
                            for c in 0..3 {
                                o[c] += p[c] * k;
                            }
                        }
                    }
                }
            });
            self.sized.rows.extend(block.chunks(width).map(<[_]>::to_vec));
        }
        Ok(())
    }

    /// 出下一段已编码的行
    fn produce(&mut self) -> Result<()> {
        let y = self.next;
        let y1 = (y + tile_rows(self.width)).min(self.height);
        let m = self.kernel.as_ref().map_or(0, Kernel::margin);
        self.size_until((y1 + m).min(self.height))?;
        self.sized.drop_before(y.saturating_sub(m));
        let width = self.width as usize;
        let mut out = match &self.kernel {
            None => {
                let mut v = Vec::with_capacity((y1 - y) as usize * width);
                (y..y1).for_each(|i| v.extend_from_slice(self.sized.row(i)));
                v
            }
            Some(k) => {
                let rows: Vec<&[[f32; 3]]> = (0..y1 - y + 2 * m)
                    .map(|i| self.sized.row((y + i).saturating_sub(m).min(self.height - 1)))
                    .collect();
                k.apply(&rows)
            }
        };
        let transform = &self.transform;
        let late = if let Look::AtEncode(l) = &self.look { Some(l) } else { None };
        parallel_rows(&mut out, width, |_, part| part.iter_mut().for_each(|p| *p = transform.encode_look(*p, late)));
        self.ready = out;
        self.taken = 0;
        self.next = y1;
        Ok(())
    }

    fn read<T>(&mut self, rows: u32, out: &mut [T], q: impl Fn(f32) -> T) -> Result<()> {
        let width = self.width as usize;
        assert_eq!(out.len(), rows as usize * width * 3, "缓冲区与行数不符");
        for line in out.chunks_mut(width * 3) {
            if self.taken as usize * width >= self.ready.len() {
                if self.next >= self.height {
                    return Err(ExportError::new(Reason::Other, "编码器要的行数超出图像"));
                }
                self.produce()?;
            }
            let at = self.taken as usize * width;
            for (o, p) in line.chunks_mut(3).zip(&self.ready[at..at + width]) {
                for c in 0..3 {
                    o[c] = q(p[c]);
                }
            }
            self.taken += 1;
        }
        Ok(())
    }
}

impl Rows for Renderer<'_> {
    // 量化与内核的 to_rgba8、to_rgba16 相同
    fn read_u8(&mut self, rows: u32, out: &mut [u8]) -> Result<()> {
        self.read(rows, out, |v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
    }
    fn read_u16(&mut self, rows: u32, out: &mut [u16]) -> Result<()> {
        self.read(rows, out, |v| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)
    }
}
