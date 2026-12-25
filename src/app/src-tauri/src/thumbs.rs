//! 缩略图的解码和存取格式（UI-20261216-02）：把解码子进程（N06）接到缩略图缓存（N07）的接口上。
//!
//! - 没改过的照片：RAW 用相机内嵌的预览图，其他格式解码后缩小（`Decoder::thumbnail_reader`）。
//!   所以没改过的 RAW 在网格里是相机的观感，进了编辑页是内核的观感，两者会有些差别。
//! - 改过的照片由内核按编辑文档渲染（见 `view_cmd.rs`），存进同一个缓存，键里带文档内容。
//! - 缓存里存 PNG（无损，不引入新的编码库）；给界面的是解开的 RGBA：界面禁止 `data:`、`blob:` 图片，只往画布上画。
use shimmer_contract::EditDocument;
use shimmer_decode::{CancelToken, Config, Decoder};
use shimmer_io::{SourceReader, ThumbFormat, Thumbnail, ThumbnailDecoder};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Cursor, Read, Seek, SeekFrom},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

/// 缩略图生成方式的版本：结果会变时加一，旧缓存自然失效
const THUMB_VERSION: u32 = 1;
/// 解码子进程的个数。每个都要占内存（8 GB 的机器也要能用），两个够网格滚动时用
const DECODERS: usize = 2;
/// 缩略图读原图的上限
const MAX_SOURCE_BYTES: u64 = 1 << 30;

/// 解开的一张小图（sRGB，RGBA 8 位）
#[derive(Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 与"打开照片"分开的解码器：缩略图排队时不挡着用户打开照片。
pub struct ThumbDecoder {
    config: Option<Config>,
    slots: [Mutex<Option<Decoder>>; DECODERS],
    next: AtomicUsize,
}

impl ThumbDecoder {
    pub fn new(config: Option<Config>) -> Self {
        Self { config, slots: Default::default(), next: AtomicUsize::new(0) }
    }
}

impl ThumbnailDecoder for ThumbDecoder {
    fn version(&self) -> u32 {
        THUMB_VERSION
    }

    fn make_thumbnail(&self, src: &mut dyn SourceReader, max_edge: u32) -> Result<Thumbnail, String> {
        let slot = self.slots.iter().find_map(|s| s.try_lock().ok()).unwrap_or_else(|| {
            let i = self.next.fetch_add(1, Ordering::Relaxed) % DECODERS;
            self.slots[i].lock().unwrap_or_else(|e| e.into_inner())
        });
        let mut slot = slot;
        if slot.is_none() {
            let config = self.config.clone().ok_or_else(|| "找不到解码子进程".to_owned())?;
            *slot = Some(Decoder::new(config));
        }
        let decoder = slot.as_mut().expect("刚放进去");
        let mut stream = Stream { src, pos: 0 };
        let hint = hint_of(&mut stream).map_err(|_| "读不了".to_owned())?;
        // 出错只给错误种类：解码库的原文不往外传
        let t = decoder
            .thumbnail_reader(&mut stream, hint, max_edge, MAX_SOURCE_BYTES, &CancelToken::new())
            .map_err(|e| crate::photo::failure_code(&e))?;
        encode(&Pixels { width: t.width, height: t.height, rgba: t.rgba }).ok_or_else(|| "编不成 PNG".to_owned())
    }
}

/// 按文件头给解码器提示。JPEG、PNG 说清楚了就不必先当 RAW 试一次；TIFF 头的可能是 RAW，不提示。
fn hint_of(stream: &mut Stream) -> io::Result<&'static str> {
    let mut head = [0u8; 8];
    let mut n = 0;
    while n < head.len() {
        match stream.read(&mut head[n..])? {
            0 => break,
            k => n += k,
        }
    }
    stream.seek(SeekFrom::Start(0))?;
    Ok(match &head[..n] {
        [0xff, 0xd8, 0xff, ..] => "jpg",
        h if h.starts_with(b"\x89PNG") => "png",
        _ => "",
    })
}

struct Stream<'a> {
    src: &'a mut dyn SourceReader,
    pos: u64,
}

impl Read for Stream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.src.size().saturating_sub(self.pos);
        let n = (buf.len() as u64).min(left).min(4 << 20) as usize;
        if n == 0 {
            return Ok(0);
        }
        let data = self.src.read_at(self.pos, n).map_err(|e| io::Error::other(e.kind().label()))?;
        let n = data.len().min(n);
        buf[..n].copy_from_slice(&data[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Stream<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let size = self.src.size();
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => size.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = target.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

pub fn encode(p: &Pixels) -> Option<Thumbnail> {
    let mut data = Vec::new();
    let mut e = png::Encoder::new(&mut data, p.width, p.height);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let mut w = e.write_header().ok()?;
    w.write_image_data(&p.rgba).ok()?;
    w.finish().ok()?;
    Some(Thumbnail { format: ThumbFormat::Png, width: p.width, height: p.height, data })
}

/// 解开缓存里的 PNG。只认本程序自己写的样子（RGBA 8 位），别的按"没有"处理。
pub fn decode(t: &Thumbnail) -> Option<Pixels> {
    if t.format != ThumbFormat::Png {
        return None;
    }
    let mut reader = png::Decoder::new(Cursor::new(&t.data)).read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size().filter(|n| *n <= 4096 * 4096 * 4)?];
    let info = reader.next_frame(&mut rgba).ok()?;
    let ok = info.color_type == png::ColorType::Rgba
        && info.bit_depth == png::BitDepth::Eight
        && rgba.len() == info.width as usize * info.height as usize * 4;
    ok.then_some(Pixels { width: info.width, height: info.height, rgba })
}

/// 改过的照片在缓存键里的"版本"：文档内容、程序版本、内核的渲染版本（算法改了，同一份文档的画面会变）。
/// 最高位固定为 1，不会和 [`THUMB_VERSION`] 撞上。
pub fn edited_version(doc: &EditDocument) -> u32 {
    version_of(doc, shimmer_core::RENDER_VERSION)
}

fn version_of(doc: &EditDocument, render: u32) -> u32 {
    let mut h = DefaultHasher::new();
    (THUMB_VERSION, crate::VERSION, render).hash(&mut h);
    serde_json::to_string(doc).unwrap_or_default().hash(&mut h);
    h.finish() as u32 | 0x8000_0000
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::IoError;

    struct Mem(Vec<u8>);
    impl SourceReader for Mem {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, IoError> {
            let a = (offset as usize).min(self.0.len());
            Ok(self.0[a..(a + len).min(self.0.len())].to_vec())
        }
    }

    fn picture(width: u32, height: u32) -> Pixels {
        let rgba = (0..width * height).flat_map(|i| [(i % width) as u8, (i / width) as u8, 90, 255]).collect();
        Pixels { width, height, rgba }
    }

    #[test]
    fn 编码再解开一样_别的格式不认() {
        let p = picture(40, 30);
        let t = encode(&p).unwrap();
        assert_eq!((t.width, t.height), (40, 30));
        assert_eq!(decode(&t).unwrap(), p);
        assert!(decode(&Thumbnail { format: ThumbFormat::Jpeg, ..t.clone() }).is_none());
        assert!(decode(&Thumbnail { data: b"\x89PNG".to_vec(), ..t }).is_none());
    }

    #[test]
    fn 按段读和一次读一样_提示按文件头() {
        let data: Vec<u8> = (0..10_000u32).map(|i| i as u8).collect();
        let mut m = Mem(data.clone());
        let mut s = Stream { src: &mut m, pos: 0 };
        assert_eq!(s.seek(SeekFrom::End(0)).unwrap(), 10_000);
        assert_eq!(s.seek(SeekFrom::End(-100)).unwrap(), 9_900);
        s.rewind().unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
        for (head, want) in
            [(&[0xff, 0xd8, 0xff, 0xe0][..], "jpg"), (b"\x89PNG\r\n\x1a\n", "png"), (b"II*\0abcd", ""), (b"", "")]
        {
            assert_eq!(hint_of(&mut Stream { src: &mut Mem(head.to_vec()), pos: 0 }).unwrap(), want);
        }
    }

    #[test]
    fn 经子进程出缩略图() {
        let d = ThumbDecoder::new(Some(crate::photo::test_config()));
        let png = encode(&picture(300, 200)).unwrap().data;
        let t = d.make_thumbnail(&mut Mem(png), 60).unwrap();
        assert_eq!((t.width, t.height), (60, 40));
        assert!(d.make_thumbnail(&mut Mem(vec![7; 5000]), 60).is_err());
    }

    #[test]
    fn 渲染版本变了键就变() {
        let doc = EditDocument::new();
        let now = shimmer_core::RENDER_VERSION;
        assert_eq!(edited_version(&doc), version_of(&doc, now));
        assert_ne!(edited_version(&doc), version_of(&doc, now - 1));
        assert_ne!(edited_version(&doc), version_of(&doc, now + 1));
    }

    #[test]
    fn 文档变了键就变() {
        let a = EditDocument::new();
        let mut b = EditDocument::new();
        b.next_id = 2;
        assert_ne!(edited_version(&a), edited_version(&b));
        assert_eq!(edited_version(&a), edited_version(&EditDocument::new()));
        assert!(edited_version(&a) > THUMB_VERSION);
    }
}
