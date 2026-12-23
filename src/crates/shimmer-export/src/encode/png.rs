//! PNG（`png` 库）：按行写，色彩配置进 iCCP，拍摄信息进 eXIf。
use super::{Head, Output, io_error};
use crate::{
    error::{ExportError, Reason, Result},
    render::Rows,
};
use png::{BitDepth, ColorType, Compression, EncodingError, Info};
use std::borrow::Cow;
use std::io::Write;

fn fail(e: EncodingError) -> ExportError {
    match e {
        EncodingError::IoError(e) => io_error(e),
        e => ExportError::new(Reason::Other, format!("PNG 编码出错：{e}")),
    }
}

pub fn encode(head: &Head<'_>, rows: &mut dyn Rows, out: &mut dyn Output) -> Result<()> {
    let mut info = Info::with_size(head.width, head.height);
    info.color_type = ColorType::Rgb;
    info.bit_depth = if head.depth == 16 { BitDepth::Sixteen } else { BitDepth::Eight };
    info.icc_profile = Some(Cow::Borrowed(head.icc));
    info.exif_metadata = Some(Cow::Owned(head.exif.to_block()));
    let per_meter = (f64::from(head.ppi) / 0.0254).round() as u32;
    info.pixel_dims = Some(png::PixelDimensions { xppu: per_meter, yppu: per_meter, unit: png::Unit::Meter });
    let mut encoder = png::Encoder::with_info(out, info).map_err(fail)?;
    encoder.set_compression(Compression::Balanced);
    let mut writer = encoder.write_header().map_err(fail)?;
    let mut stream = writer.stream_writer_with_size(256 << 10).map_err(fail)?;
    let samples = head.width as usize * 3;
    let mut line8 = vec![0u8; samples * usize::from(head.depth / 8)];
    let mut line16 = vec![0u16; if head.depth == 16 { samples } else { 0 }];
    for _ in 0..head.height {
        if head.depth == 16 {
            rows.read_u16(1, &mut line16)?;
            for (o, v) in line8.chunks_mut(2).zip(&line16) {
                o.copy_from_slice(&v.to_be_bytes());
            }
        } else {
            rows.read_u8(1, &mut line8)?;
        }
        stream.write_all(&line8).map_err(io_error)?;
    }
    stream.finish().map_err(fail)?;
    writer.finish().map_err(fail)
}
