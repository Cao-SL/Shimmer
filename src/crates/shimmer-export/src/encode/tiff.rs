//! TIFF（`tiff` 库）：按条写，色彩配置进标签 34675，拍摄信息写成标准的子目录。
//! 压缩用 Deflate 加横向差分，都是无损的，系统看图和各家修图软件都认。
use super::{Head, Output, io_error};
use crate::{
    error::{ExportError, Reason, Result},
    exif::{Entry, Exif, tag},
    render::Rows,
};
use std::borrow::Cow;
use tiff::{
    TiffError, TiffResult,
    encoder::{
        DeflateLevel, DirectoryEncoder, Predictor, Rational, TiffEncoder, TiffKindStandard, TiffValue,
        compression::{CompressionAlgorithm, Deflate},
    },
    tags::{CompressionMethod, PhotometricInterpretation, ResolutionUnit, Tag, Type},
};

/// 普通 TIFF 里的位置只有 32 位，装不下 4 GB 以上
fn too_large() -> ExportError {
    ExportError::new(Reason::TooLarge, "TIFF 超过 4 GB")
}

fn fail(e: TiffError) -> ExportError {
    match e {
        TiffError::IntSizeError => too_large(),
        TiffError::IoError(e) => io_error(e),
        e => ExportError::new(Reason::Other, format!("TIFF 编码出错：{e}")),
    }
}

/// 文字标签。库自带的文字类型只收 ASCII，照片里的作者、说明可能是 UTF-8
struct Text<'a>(&'a [u8]);

impl TiffValue for Text<'_> {
    const BYTE_LEN: u8 = 1;
    const FIELD_TYPE: Type = Type::ASCII;
    fn count(&self) -> usize {
        self.0.len()
    }
    fn data(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.0)
    }
}

/// 色彩配置：规定的类型是 UNDEFINED
struct Undefined<'a>(&'a [u8]);

impl TiffValue for Undefined<'_> {
    const BYTE_LEN: u8 = 1;
    const FIELD_TYPE: Type = Type::UNDEFINED;
    fn count(&self) -> usize {
        self.0.len()
    }
    fn data(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.0)
    }
}

type Dir<'a, 'b> = DirectoryEncoder<'a, &'b mut dyn Output, TiffKindStandard>;

fn head_tags(dir: &mut Dir<'_, '_>, head: &Head<'_>) -> TiffResult<()> {
    dir.write_tag(Tag::XResolution, Rational { n: head.ppi, d: 1 })?;
    dir.write_tag(Tag::YResolution, Rational { n: head.ppi, d: 1 })?;
    dir.write_tag(Tag::ResolutionUnit, ResolutionUnit::Inch)?;
    dir.write_tag(Tag::IccProfile, Undefined(head.icc))?;
    let Exif { ifd0, exif, gps } = head.exif;
    for e in ifd0 {
        // 分辨率上面已经写了；其余只有文字类的说明和少数整数
        match e.kind {
            Entry::ASCII => dir.write_tag(Tag::from_u16_exhaustive(e.tag), Text(&e.data))?,
            Entry::BYTE => dir.write_tag(Tag::from_u16_exhaustive(e.tag), &e.data[..])?,
            Entry::SHORT if e.tag != tag::RESOLUTION_UNIT => {
                let v: Vec<u16> = e.data.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
                dir.write_tag(Tag::from_u16_exhaustive(e.tag), &v[..])?;
            }
            _ => {}
        }
    }
    for (pointer, entries) in [(tag::EXIF_IFD, exif), (tag::GPS_IFD, gps)] {
        if entries.is_empty() {
            continue;
        }
        // 子目录里的偏移从文件开头算起；写一段空的就知道现在写到哪了
        let at = dir.write_data(&[][..] as &[u8])?;
        let pad = at % 2;
        let base = u32::try_from(at + pad)?;
        let mut blob = vec![0u8; pad as usize];
        blob.extend(Exif::directory(entries, base));
        dir.write_data(&blob[..])?;
        dir.write_tag(Tag::from_u16_exhaustive(pointer), base)?;
    }
    Ok(())
}

/// 每条约这么多字节（未压缩）
const STRIP_BYTES: usize = 256 << 10;

/// 横向差分：每个分量减去左边一个像素的同一分量，缓慢变化的画面压得更小。原地从右往左做
macro_rules! predict {
    ($name:ident, $t:ty) => {
        fn $name(row: &mut [$t]) {
            for i in (3..row.len()).rev() {
                row[i] = row[i].wrapping_sub(row[i - 3]);
            }
        }
    };
}
predict!(predict_u8, u8);
predict!(predict_u16, u16);

/// 一条的像素 → 写进文件的字节。`row` 是一行的分量数
trait Sample: Copy + Default + Send + Sync {
    fn read(rows: &mut dyn Rows, n: u32, out: &mut [Self]) -> Result<()>;
    fn predict(row: &mut [Self]);
    fn bytes(strip: &[Self]) -> Vec<u8>;
}

impl Sample for u8 {
    fn read(rows: &mut dyn Rows, n: u32, out: &mut [Self]) -> Result<()> {
        rows.read_u8(n, out)
    }
    fn predict(row: &mut [Self]) {
        predict_u8(row);
    }
    fn bytes(strip: &[Self]) -> Vec<u8> {
        strip.to_vec()
    }
}

impl Sample for u16 {
    fn read(rows: &mut dyn Rows, n: u32, out: &mut [Self]) -> Result<()> {
        rows.read_u16(n, out)
    }
    fn predict(row: &mut [Self]) {
        predict_u16(row);
    }
    fn bytes(strip: &[Self]) -> Vec<u8> {
        strip.iter().flat_map(|v| v.to_le_bytes()).collect()
    }
}

fn pack<S: Sample>(strip: &mut [S], row: usize, compress: bool) -> std::io::Result<Vec<u8>> {
    if !compress {
        return Ok(S::bytes(strip));
    }
    strip.chunks_mut(row).for_each(S::predict);
    let mut out = Vec::new();
    Deflate::with_level(DeflateLevel::Balanced).write_to(&mut out, &S::bytes(strip))?;
    Ok(out)
}

pub fn encode(compress: bool, head: &Head<'_>, rows: &mut dyn Rows, out: &mut dyn Output) -> Result<()> {
    // `tiff` 库按本机字节序写，这里的像素和拍摄信息的子目录按小端写；浮光支持的平台都是小端
    const { assert!(cfg!(target_endian = "little")) };
    let mut encoder = TiffEncoder::new(out).map_err(fail)?;
    if head.depth == 16 {
        image::<u16>(&mut encoder, compress, head, rows)
    } else {
        image::<u8>(&mut encoder, compress, head, rows)
    }
}

/// 库里按条写的入口（`ImageEncoder::write_strip`）只标了压缩方式、并不真的压缩（0.11.3），
/// 一次写完整张的入口又要求整张图在内存里。所以条由这里自己分、自己压，只用库写目录和标签。
fn image<S: Sample>(
    encoder: &mut TiffEncoder<&mut dyn Output>,
    compress: bool,
    head: &Head<'_>,
    rows: &mut dyn Rows,
) -> Result<()> {
    let row = head.width as usize * 3;
    let strip_rows = (STRIP_BYTES / (row * size_of::<S>())).clamp(1, head.height as usize);
    let mut dir = encoder.image_directory().map_err(fail)?;
    image_tags(&mut dir, head, strip_rows as u32, compress).and_then(|()| head_tags(&mut dir, head)).map_err(fail)?;

    // 一次取几条，各占一个线程压缩，再按顺序写
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (mut offsets, mut counts) = (Vec::new(), Vec::new());
    let mut buf: Vec<S> = Vec::new();
    let mut left = head.height as usize;
    while left > 0 {
        let n = left.min(strip_rows * threads);
        left -= n;
        buf.resize(n * row, S::default());
        S::read(rows, n as u32, &mut buf)?;
        let packed: Vec<std::io::Result<Vec<u8>>> = std::thread::scope(|s| {
            let jobs: Vec<_> =
                buf.chunks_mut(strip_rows * row).map(|strip| s.spawn(move || pack(strip, row, compress))).collect();
            jobs.into_iter().map(|j| j.join().expect("压缩线程不会崩溃")).collect()
        });
        for strip in packed {
            let strip = strip.map_err(io_error)?;
            let at = dir.write_data(&strip[..]).map_err(fail)?;
            offsets.push(u32::try_from(at).map_err(|_| too_large())?);
            counts.push(strip.len() as u32);
        }
    }
    dir.write_tag(Tag::StripOffsets, &offsets[..]).map_err(fail)?;
    dir.write_tag(Tag::StripByteCounts, &counts[..]).map_err(fail)?;
    dir.finish().map_err(fail)
}

fn image_tags(dir: &mut Dir<'_, '_>, head: &Head<'_>, strip_rows: u32, compress: bool) -> TiffResult<()> {
    dir.write_tag(Tag::ImageWidth, head.width)?;
    dir.write_tag(Tag::ImageLength, head.height)?;
    dir.write_tag(Tag::BitsPerSample, &[u16::from(head.depth); 3][..])?;
    dir.write_tag(Tag::SampleFormat, &[1u16; 3][..])?;
    dir.write_tag(Tag::SamplesPerPixel, 3u16)?;
    dir.write_tag(Tag::PhotometricInterpretation, PhotometricInterpretation::RGB)?;
    dir.write_tag(Tag::PlanarConfiguration, 1u16)?;
    dir.write_tag(Tag::RowsPerStrip, strip_rows)?;
    dir.write_tag(Tag::Compression, if compress { CompressionMethod::Deflate } else { CompressionMethod::None })?;
    if compress {
        dir.write_tag(Tag::Predictor, Predictor::Horizontal)?;
    }
    Ok(())
}
