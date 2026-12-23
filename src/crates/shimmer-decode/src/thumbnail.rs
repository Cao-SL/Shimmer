//! 缩略图：从内存里的照片字节（或可读、可定位的流）出一张 sRGB 8 位缩略图，给图库缓存（N07）用。
//!
//! - RAW：先取相机内嵌的 JPEG 预览（快），在子进程里解码后缩小，再按 RAW 的方向转正（预览自己带
//!   EXIF 方向时以预览的为准）。没有预览或预览解不开时，解码整张 RAW。
//! - JPEG、PNG、TIFF：解码整张图后缩小。
//! - 缩小用内核的金字塔和按面积平均，输出转换用内置 sRGB；不加任何编辑（RAW 整图解码时带中性显示曲线）。
//!
//! 照片字节只交给子进程解析（与 [`Decoder`] 其他入口相同）；这里不读文件路径。

use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use shimmer_contract::EditDocument;
use shimmer_core::doc::Assets;
use shimmer_core::output::{OutputSpace, OutputTransform};
use shimmer_core::pipeline::{CpuPipeline, LayerCache, View, prepare};
use shimmer_core::source::Pyramid;

use crate::decoder::{CancelToken, Decoded, Decoder, Failure};
use crate::proto::{Format, Want};

/// 缩略图，sRGB 编码的 RGBA 8 位，按行
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// 来自相机内嵌预览（不是解码整张 RAW 得到的）
    pub from_preview: bool,
    pub format: Format,
}

/// 缩略图最长边的上限
pub const MAX_THUMBNAIL_EDGE: u32 = 4096;

impl Decoder {
    /// 从照片字节出缩略图。`hint` 是扩展名（小写，不含点），只作提示；`long_edge` 为 1～4096。
    pub fn thumbnail_bytes(
        &mut self,
        file: &[u8],
        hint: &str,
        long_edge: u32,
        cancel: &CancelToken,
    ) -> Result<Thumbnail, Failure> {
        let long_edge = long_edge.clamp(1, MAX_THUMBNAIL_EDGE);
        if let Some(t) = self.thumbnail_from_preview(file, hint, long_edge, cancel)? {
            return Ok(t);
        }
        let img = self.decode_bytes(file, hint, Want::Image, cancel)?;
        let format = img.meta.format;
        let (width, height, rgba) = render(&img, long_edge)?;
        Ok(Thumbnail { width, height, rgba, from_preview: false, format })
    }

    /// 从可读、可定位的流出缩略图：从流的开头读到结尾（最多 `max_bytes` 字节）。
    pub fn thumbnail_reader<R: Read + Seek>(
        &mut self,
        reader: &mut R,
        hint: &str,
        long_edge: u32,
        max_bytes: u64,
        cancel: &CancelToken,
    ) -> Result<Thumbnail, Failure> {
        let io = |e: std::io::Error| Failure::Io(e.to_string());
        let len = reader.seek(SeekFrom::End(0)).map_err(io)?;
        if len > max_bytes {
            return Err(Failure::Io(format!("文件有 {len} 字节，超过上限 {max_bytes}")));
        }
        reader.seek(SeekFrom::Start(0)).map_err(io)?;
        let mut data = Vec::with_capacity(len as usize);
        reader.take(max_bytes).read_to_end(&mut data).map_err(io)?;
        self.thumbnail_bytes(&data, hint, long_edge, cancel)
    }

    /// 内嵌预览：不是 RAW、没有预览或预览解不开时返回 None（再走整图解码）；取消、子进程起不来等与照片无关的错误照常返回
    fn thumbnail_from_preview(
        &mut self,
        file: &[u8],
        hint: &str,
        long_edge: u32,
        cancel: &CancelToken,
    ) -> Result<Option<Thumbnail>, Failure> {
        if matches!(hint, "jpg" | "jpeg" | "png" | "tif" | "tiff") {
            return Ok(None);
        }
        let preview = match self.decode_bytes(file, hint, Want::JpegPreview, cancel) {
            Ok(p) => p,
            Err(e @ (Failure::Cancelled | Failure::Unavailable(_) | Failure::Resource(_) | Failure::EmptyInput)) => {
                return Err(e);
            }
            Err(e) => {
                log::debug!("没有可用的内嵌预览，改为整图解码：{e}");
                return Ok(None);
            }
        };
        let raw_orientation = preview.meta.orientation;
        let jpeg = preview.data.bytes()[..preview.data.len()].to_vec();
        drop(preview);
        let img = match self.decode_bytes(&jpeg, "jpg", Want::Image, cancel) {
            Ok(i) => i,
            Err(e @ (Failure::Cancelled | Failure::Unavailable(_) | Failure::Resource(_))) => return Err(e),
            Err(e) => {
                log::debug!("内嵌预览解不开，改为整图解码：{e}");
                return Ok(None);
            }
        };
        let own_orientation = img.meta.orientation;
        let (mut width, mut height, mut rgba) = render(&img, long_edge)?;
        // 预览自己带方向时已转正；不带时按 RAW 的方向转
        if own_orientation <= 1 && raw_orientation > 1 {
            (width, height, rgba) = orient_rgba8(raw_orientation, width, height, &rgba);
        }
        Ok(Some(Thumbnail { width, height, rgba, from_preview: true, format: Format::Raw }))
    }
}

fn render(img: &Decoded, long_edge: u32) -> Result<(u32, u32, Vec<u8>), Failure> {
    let bad = |e: anyhow::Error| Failure::BadReply(format!("{e:#}"));
    let source = Arc::new(img.to_source().map_err(bad)?);
    let pyramid = Pyramid::build(Arc::clone(&source)).map_err(bad)?;
    let prep = prepare(&EditDocument::new(), &source, &Assets::new(), None).map_err(bad)?;
    let edge = long_edge.min(source.long_edge());
    let view = View::fit(source.width, source.height, edge);
    let mut cpu = CpuPipeline { cache: LayerCache::new(0) };
    let out = cpu.render_rgba8(&pyramid, &prep, view, &OutputTransform::builtin(OutputSpace::Srgb)).map_err(bad)?;
    Ok((out.width, out.height, out.data))
}

/// 按 EXIF 方向（1～8）把图转正
pub fn orient_rgba8(orientation: u16, w: u32, h: u32, rgba: &[u8]) -> (u32, u32, Vec<u8>) {
    let swap = (5..=8).contains(&orientation);
    let (ow, oh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; rgba.len()];
    for y in 0..h {
        for x in 0..w {
            // 原图 (x, y) 在转正后的位置
            let (nx, ny) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let s = ((y * w + x) * 4) as usize;
            let d = ((ny * ow + nx) * 4) as usize;
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    (ow, oh, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 方向() {
        // 2×1：左红右蓝
        let img = [255, 0, 0, 255, 0, 0, 255, 255];
        // 6：顺时针转 90°，左边到上面
        let (w, h, o) = orient_rgba8(6, 2, 1, &img);
        assert_eq!((w, h), (1, 2));
        assert_eq!(&o[0..4], &[255, 0, 0, 255]);
        // 8：逆时针转 90°，左边到下面
        let (_, _, o) = orient_rgba8(8, 2, 1, &img);
        assert_eq!(&o[4..8], &[255, 0, 0, 255]);
        let (_, _, o) = orient_rgba8(3, 2, 1, &img);
        assert_eq!(&o[0..4], &[0, 0, 255, 255]);
        assert_eq!(orient_rgba8(1, 2, 1, &img).2, img.to_vec());
    }
}
