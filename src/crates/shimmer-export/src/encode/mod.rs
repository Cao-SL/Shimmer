//! 四种格式的编码器，放在同一个小接口后面：给它像素的来源（按行取）、文件头要写的东西、写到哪里。
//! 换掉某一种格式用的库，只动这里对应的一个文件。
mod jpeg;
mod png;
mod tiff;
mod webp;

pub(crate) use jpeg::{full_chroma, quant_percent};

use crate::{
    error::{ExportError, Reason, Result},
    exif::Exif,
    render::{Rows, Tick},
    settings::{ExportSettings, Format},
};
use std::io::{Seek, Write};

/// 可以回头改写的输出
pub trait Output: Write + Seek {}
impl<T: Write + Seek> Output for T {}

/// 写进文件头的东西。
pub struct Head<'a> {
    pub width: u32,
    pub height: u32,
    /// 8 或 16
    pub depth: u8,
    pub icc: &'a [u8],
    pub exif: &'a Exif,
    /// 每英寸多少点，只影响打印时的默认大小
    pub ppi: u32,
}

/// 编码整张图。写盘出错时返回的只是笼统的错误，真正的原因由调用方从输出那边取。
pub fn encode(
    settings: &ExportSettings,
    head: &Head<'_>,
    rows: &mut dyn Rows,
    out: &mut dyn Output,
    tick: &Tick<'_>,
) -> Result<()> {
    match settings.format {
        Format::Jpeg => jpeg::encode(settings.quality, head, rows, out, tick),
        Format::Png => png::encode(head, rows, out),
        Format::Tiff => tiff::encode(settings.tiff_compress, head, rows, out),
        Format::Webp => webp::encode(settings.lossy_quality(), head, rows, out, tick),
    }
}

fn io_error(e: std::io::Error) -> ExportError {
    ExportError::new(Reason::Other, format!("写出时出错（{:?}）", e.kind()))
}
