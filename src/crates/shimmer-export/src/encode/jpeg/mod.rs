//! JPEG：自己写的基线编码器（ITU-T T.81，8 位，霍夫曼编码；外壳按 JFIF 1.02 和 Exif 2.3）。
//!
//! 一批几十行：取像素 → 转成亮度和两个色差 → 8×8 变换、量化 → 变成一串"符号加尾数"。同时数每个
//! 符号出现几次，整张图过完再按次数生成霍夫曼表，把这串符号写成文件。符号串比系数小得多，
//! 但极端的大图仍可能很大，所以有上限：到了上限就用已有的统计定表，后面的边算边写。
//!
//! 批的大小只看图的宽度，不看线程数；浮点只用加减乘（见 `dct.rs`），所以同样的输入总得到同样的文件。
mod dct;
mod huffman;

use super::{Head, Output, io_error};
use crate::{
    error::{ExportError, Reason, Result},
    par::parallel_each,
    render::{Rows, Tick, tile_rows},
};
use dct::{Quant, ZIGZAG, forward};
use huffman::{Bits, Table};
use std::io;

/// 从这个质量起，色差也存完整的分辨率（4:4:4）；往下横竖各减一半（4:2:0）。
/// 选高质量的人在意颜色的边缘，低质量时省下来的体积更要紧
const FULL_CHROMA_FROM: u8 = 90;

/// 存着的符号最多占这么多内存
const HELD_LIMIT: usize = 256 << 20;

/// 标准附录 K 的例表（按行放），质量 50 时原样用
#[rustfmt::skip]
const LUMA: [u8; 64] = [
    16, 11, 10, 16,  24,  40,  51,  61,
    12, 12, 14, 19,  26,  58,  60,  55,
    14, 13, 16, 24,  40,  57,  69,  56,
    14, 17, 22, 29,  51,  87,  80,  62,
    18, 22, 37, 56,  68, 109, 103,  77,
    24, 35, 55, 64,  81, 104, 113,  92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103,  99,
];
#[rustfmt::skip]
const CHROMA: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99,
    18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
];

/// 量化步长是例表的百分之几。这是各家通行的换算，质量数字因此和别的软件大致可比
pub fn quant_percent(quality: u8) -> u32 {
    let q = u32::from(quality.clamp(1, 100));
    if q < 50 { 5000 / q } else { 200 - 2 * q }
}

/// 这个质量存不存完整的色差
pub fn full_chroma(quality: u8) -> bool {
    quality >= FULL_CHROMA_FROM
}

/// 按质量缩放例表
fn scaled(table: &[u8; 64], quality: u8) -> [u8; 64] {
    let percent = quant_percent(quality);
    table.map(|v| ((u32::from(v) * percent + 50) / 100).clamp(1, 255) as u8)
}

/// 一个最小编码单元（MCU）怎么排：4:2:0 是 16×16，四块亮度加两块色差；4:4:4 是 8×8，三个分量各一块
#[derive(Clone, Copy)]
struct Layout {
    half: bool,
    width: usize,
    /// MCU 的边长、一行有几个、各块属于哪个分量
    edge: usize,
    across: usize,
    blocks: &'static [usize],
}

impl Layout {
    fn new(width: usize, half: bool) -> Self {
        let edge = if half { 16 } else { 8 };
        let blocks: &[usize] = if half { &[0, 0, 0, 0, 1, 2] } else { &[0, 1, 2] };
        Self { half, width, edge, across: width.div_ceil(edge), blocks }
    }
}

type Coefs = Vec<[i16; 64]>;

/// 一行 MCU：像素 → 量化后的系数。`rgb` 可以不足一行 MCU 的高度（最后一行），缺的右边和下边重复边上的像素。
fn transform(rgb: &[u8], l: Layout, quant: &[Quant; 2], out: &mut Coefs) {
    let stride = l.across * l.edge;
    let mut planes: [Vec<f32>; 3] = std::array::from_fn(|_| vec![0.0; stride * l.edge]);
    let have = rgb.len() / (l.width * 3);
    for (y, line) in rgb.chunks_exact(l.width * 3).enumerate() {
        let [luma, cb, cr] = &mut planes;
        let row = y * stride..(y + 1) * stride;
        let (luma, cb, cr) = (&mut luma[row.clone()], &mut cb[row.clone()], &mut cr[row]);
        for (((p, y), b), r) in line.as_chunks::<3>().0.iter().zip(&mut *luma).zip(&mut *cb).zip(&mut *cr) {
            // JFIF 规定的换算（BT.601 的系数，全范围）；已减去中点 128
            let [red, green, blue] = p.map(f32::from);
            *y = 0.299 * red + 0.587 * green + 0.114 * blue - 128.0;
            *b = -0.168_735_9 * red - 0.331_264_1 * green + 0.5 * blue;
            *r = 0.5 * red - 0.418_687_6 * green - 0.081_312_4 * blue;
        }
        for p in [luma, cb, cr] {
            let edge = p[l.width - 1];
            p[l.width..].fill(edge);
        }
    }
    for p in &mut planes {
        for y in have..l.edge {
            p.copy_within((have - 1) * stride..have * stride, y * stride);
        }
    }
    if l.half {
        for p in &mut planes[1..] {
            for y in 0..8 {
                for x in 0..stride / 2 {
                    let a = y * 2 * stride + x * 2;
                    p[y * stride + x] = (p[a] + p[a + 1] + p[a + stride] + p[a + stride + 1]) * 0.25;
                }
            }
        }
    }
    out.clear();
    for mcu in 0..l.across {
        for (i, &c) in l.blocks.iter().enumerate() {
            // 减半时亮度的四块按左上、右上、左下、右下
            let (x, y) = if l.half && c == 0 { (mcu * 16 + i % 2 * 8, i / 2 * 8) } else { (mcu * 8, 0) };
            let block = std::array::from_fn(|r| {
                let a = (y + r) * stride + x;
                *planes[c][a..].first_chunk::<8>().expect("在这一行里")
            });
            let mut q = [0; 64];
            quant[c.min(1)].apply(&forward(&block), &mut q);
            out.push(q);
        }
    }
}

/// 一行 MCU 的符号，和各张表里每个符号的次数（亮度直流、亮度交流、色差直流、色差交流）
struct Symbols {
    /// 一个字节的符号，后面跟着它的尾数（0～2 字节，长度由符号的低 4 位定）
    data: Vec<u8>,
    count: [[u32; 256]; 4],
}

impl Symbols {
    fn push(&mut self, table: usize, run: u8, v: i32) {
        let size = 32 - v.unsigned_abs().leading_zeros();
        let symbol = run << 4 | size as u8;
        self.count[table][usize::from(symbol)] += 1;
        self.data.push(symbol);
        if size > 0 {
            // 负数记成减一后的低位（标准 F.1.2.1）
            let bits = (if v < 0 { v - 1 } else { v } & ((1 << size) - 1)) as u16;
            let [high, low] = bits.to_be_bytes();
            if size > 8 {
                self.data.push(high);
            }
            self.data.push(low);
        }
    }

    /// `before` 是前一行 MCU；直流记与同一分量前一块的差
    fn new(coefs: &Coefs, before: [i16; 3], l: Layout) -> Self {
        let mut s = Self { data: Vec::with_capacity(coefs.len() * 16), count: [[0; 256]; 4] };
        let mut dc = before.map(i32::from);
        for (b, &c) in coefs.iter().zip(l.blocks.iter().cycle()) {
            let t = c.min(1) * 2;
            let v = i32::from(b[0]);
            s.push(t, 0, v - dc[c]);
            dc[c] = v;
            let mut run = 0u8;
            for &v in &b[1..] {
                if v == 0 {
                    run += 1;
                    continue;
                }
                while run > 15 {
                    s.push(t + 1, 15, 0);
                    run -= 16;
                }
                s.push(t + 1, run, i32::from(v));
                run = 0;
            }
            if run > 0 {
                s.push(t + 1, 0, 0);
            }
        }
        s.data.shrink_to_fit();
        s
    }
}

/// 这一行 MCU 里各分量最后一块的直流
fn last_dc(coefs: &Coefs, l: Layout) -> [i16; 3] {
    let tail = &coefs[coefs.len() - l.blocks.len()..];
    let mut dc = [0; 3];
    l.blocks.iter().zip(tail).for_each(|(&c, b)| dc[c] = b[0]);
    dc
}

/// 按表把符号写成位
fn pack(data: &[u8], tables: &[Table; 4], l: Layout, bits: &mut Bits) {
    let mut at = 0;
    let mut next = |table: usize, bits: &mut Bits| {
        let symbol = data[at];
        let size = usize::from(symbol & 15);
        let extra = size.div_ceil(8);
        let v = data[at + 1..=at + extra].iter().fold(0, |v, &b| v << 8 | u32::from(b));
        at += 1 + extra;
        let (code, len) = tables[table].code(symbol);
        bits.put(u32::from(code) << size | v, u32::from(len) + size as u32);
        symbol
    };
    for c in (0..l.across).flat_map(|_| l.blocks) {
        let t = c.min(&1) * 2;
        next(t, bits);
        let mut k = 1;
        while k < 64 {
            match next(t + 1, bits) {
                0 => break,
                s => k += usize::from(s >> 4) + 1,
            }
        }
    }
}

/// 基线编码里可能出现的所有符号各加一次，提前定表时保证后面的都有码
fn cover_all(count: &mut [[u64; 256]; 4]) {
    for t in [0, 2] {
        (0..=11).for_each(|s| count[t][s] += 1);
        count[t + 1][0x00] += 1;
        count[t + 1][0xF0] += 1;
        (0..16).for_each(|run| (1..=10).for_each(|size| count[t + 1][run << 4 | size] += 1));
    }
}

fn segment(out: &mut Vec<u8>, marker: u8, parts: &[&[u8]]) -> Result<()> {
    let len = parts.iter().map(|p| p.len()).sum::<usize>() + 2;
    let len = u16::try_from(len).map_err(|_| ExportError::new(Reason::Other, "JPEG 的一段放不下"))?;
    out.extend([0xFF, marker]);
    out.extend(len.to_be_bytes());
    parts.iter().for_each(|p| out.extend(*p));
    Ok(())
}

/// 文件头，到像素数据之前。次序是通行的做法：JFIF、拍摄信息、色彩配置，再是表
fn header(head: &Head<'_>, half: bool, quant: [&[u8; 64]; 2], tables: &[Table; 4]) -> Result<Vec<u8>> {
    let edge = |v: u32| {
        u16::try_from(v).map(u16::to_be_bytes).map_err(|_| ExportError::new(Reason::TooLarge, "超过 65535 像素"))
    };
    let (width, height, ppi) = (edge(head.width)?, edge(head.height)?, edge(head.ppi)?);
    let mut out = vec![0xFF, 0xD8];
    // 1.02 版；单位是每英寸，没有缩略图
    segment(&mut out, 0xE0, &[b"JFIF\0\x01\x02\x01", &ppi, &ppi, &[0, 0]])?;
    segment(&mut out, 0xE1, &[b"Exif\0\0", &head.exif.to_block()])?;
    // 色彩配置一段放不下时分成几段，每段注明第几段、共几段
    let parts = head.icc.chunks(65_535 - 2 - 14);
    let total = u8::try_from(parts.len()).map_err(|_| ExportError::new(Reason::Other, "色彩配置太大"))?;
    for (part, n) in parts.zip(1..=total) {
        segment(&mut out, 0xE2, &[b"ICC_PROFILE\0", &[n, total], part])?;
    }
    let [luma, chroma] = quant.map(|q| ZIGZAG.map(|z| q[usize::from(z)]));
    segment(&mut out, 0xDB, &[&[0], &luma, &[1], &chroma])?;
    let sampling = if half { 0x22 } else { 0x11 };
    segment(&mut out, 0xC0, &[&[8], &height, &width, &[3, 1, sampling, 0, 2, 0x11, 1, 3, 0x11, 1]])?;
    let ids = [[0x00], [0x10], [0x01], [0x11]];
    let huffman: Vec<&[u8]> = tables.iter().zip(&ids).flat_map(|(t, id)| [&id[..], &t.counts, &t.symbols]).collect();
    segment(&mut out, 0xC4, &huffman)?;
    segment(&mut out, 0xDA, &[&[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]])?;
    Ok(out)
}

pub fn encode(quality: u8, head: &Head<'_>, rows: &mut dyn Rows, out: &mut dyn Output, tick: &Tick<'_>) -> Result<()> {
    encode_with(quality, !full_chroma(quality), HELD_LIMIT, head, rows, out, tick)
}

fn encode_with(
    quality: u8,
    half: bool,
    held_limit: usize,
    head: &Head<'_>,
    rows: &mut dyn Rows,
    out: &mut dyn Output,
    tick: &Tick<'_>,
) -> Result<()> {
    let l = Layout::new(head.width as usize, half);
    let tables_q = [scaled(&LUMA, quality), scaled(&CHROMA, quality)];
    let quant = tables_q.each_ref().map(Quant::new);
    let make_tables = |count: &[[u64; 256]; 4]| count.each_ref().map(Table::new);
    let start = |tables: &[Table; 4], out: &mut dyn Output| {
        out.write_all(&header(head, half, tables_q.each_ref(), tables)?).map_err(io_error)
    };
    let write = |data: &[u8], tables: &[Table; 4], bits: &mut Bits, out: &mut dyn Output| -> io::Result<()> {
        pack(data, tables, l, bits);
        bits.spill(out)
    };

    let edge = l.edge as u32;
    let batch = (tile_rows(head.width) / edge).max(1) * edge;
    let line = l.width * 3;
    let mut rgb = vec![0; batch.min(head.height) as usize * line];
    let mut coefs: Vec<Coefs> = vec![Vec::new(); batch.min(head.height).div_ceil(edge) as usize];
    let mut dc = [0; 3];
    let mut count = [[0u64; 256]; 4];
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut held_bytes = 0;
    let mut early: Option<[Table; 4]> = None;
    let mut bits = Bits::default();

    let mut done = 0;
    while done < head.height {
        let n = batch.min(head.height - done);
        done += n;
        let rgb = &mut rgb[..n as usize * line];
        rows.read_u8(n, rgb)?;
        let coefs = &mut coefs[..n.div_ceil(edge) as usize];
        parallel_each(coefs, |i, c| {
            let a = i * l.edge * line;
            transform(&rgb[a..rgb.len().min(a + l.edge * line)], l, &quant, c);
        });
        let mut symbols: Vec<Option<Symbols>> = (0..coefs.len()).map(|_| None).collect();
        parallel_each(&mut symbols, |i, s| {
            let before = if i == 0 { dc } else { last_dc(&coefs[i - 1], l) };
            *s = Some(Symbols::new(&coefs[i], before, l));
        });
        dc = last_dc(&coefs[coefs.len() - 1], l);
        for s in symbols.into_iter().flatten() {
            if let Some(tables) = &early {
                write(&s.data, tables, &mut bits, out).map_err(io_error)?;
                continue;
            }
            for (sum, n) in count.iter_mut().flatten().zip(s.count.iter().flatten()) {
                *sum += u64::from(*n);
            }
            held_bytes += s.data.len();
            held.push(s.data);
        }
        if held_bytes > held_limit {
            cover_all(&mut count);
            let tables = make_tables(&count);
            start(&tables, out)?;
            for data in held.drain(..) {
                write(&data, &tables, &mut bits, out).map_err(io_error)?;
            }
            held_bytes = 0;
            early = Some(tables);
        }
    }
    if early.is_none() {
        let tables = make_tables(&count);
        start(&tables, out)?;
        let total = held.len();
        for (i, data) in held.into_iter().enumerate() {
            write(&data, &tables, &mut bits, out).map_err(io_error)?;
            if !tick((i + 1) as f32 / total as f32) {
                return Err(ExportError::cancelled());
            }
        }
    }
    bits.finish(out).map_err(io_error)?;
    out.write_all(&[0xFF, 0xD9]).map_err(io_error)
}

#[cfg(test)]
mod tests;
