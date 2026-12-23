//! 从原文件里找出拍摄信息。只读、只读需要的几段，不解码图像，也不经过 LibRaw。
//!
//! 照片是不可信的数据：所有偏移都先核对再读，长度和个数有上限，读错位置最多是"没有拍摄信息"，不影响导出。
//! 这部分全是安全的 Rust，没有放进解码子进程。
//!
//! 认识的外壳：JPEG、PNG、TIFF，以及内部就是 TIFF 结构的 RAW（DNG、CR2、NEF、ARW、PEF、SRW、ORF、RW2 等）、
//! 富士 RAF（里面的 JPEG）、佳能 CR3（ISO 媒体文件里的几个 TIFF 块）。其余（X3F、CRW 等）当作没有。
use super::{Entry, Exif, tag};

/// 能按位置读的东西：真实文件或测试里的一段内存。读不满就返回实际读到的，出错按读不到算。
pub trait Bytes {
    fn read(&mut self, offset: u64, len: usize) -> Vec<u8>;
}

impl Bytes for &[u8] {
    fn read(&mut self, offset: u64, len: usize) -> Vec<u8> {
        let a = usize::try_from(offset).unwrap_or(usize::MAX).min(self.len());
        self[a..a.saturating_add(len).min(self.len())].to_vec()
    }
}

/// 在另一个来源上取一段当作独立的文件（JPEG 里的 EXIF 段、CR3 里的块）
struct Window<'a> {
    inner: &'a mut dyn Bytes,
    start: u64,
    len: u64,
}

impl Bytes for Window<'_> {
    fn read(&mut self, offset: u64, len: usize) -> Vec<u8> {
        let len = (self.len.saturating_sub(offset)).min(len as u64) as usize;
        if len == 0 { Vec::new() } else { self.inner.read(self.start.saturating_add(offset), len) }
    }
}

const MAX_ENTRIES: usize = 512;
/// 单个字段超过它就不要了（厂商私有块、内嵌的预览）
const MAX_FIELD: usize = 32 << 10;
/// 一个文件里最多取这么多字节的字段
const MAX_TOTAL: usize = 256 << 10;
/// 在 JPEG、PNG、CR3 里最多往后找多少段
const MAX_SEGMENTS: usize = 256;

/// 读出拍摄信息；没有或读不懂时是空的。
pub fn read(src: &mut dyn Bytes) -> Exif {
    let head = src.read(0, 16);
    let found = if head.starts_with(&[0xFF, 0xD8]) {
        jpeg(src, 0)
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(src)
    } else if head.starts_with(b"FUJIFILMCCD-RAW ") {
        // 富士：84 起是内嵌 JPEG 的位置（大端）
        let at = src.read(84, 4);
        at.try_into().ok().and_then(|b| jpeg(src, u64::from(u32::from_be_bytes(b))))
    } else if head.get(4..8) == Some(b"ftyp") {
        cr3(src)
    } else {
        tiff(src)
    };
    found.unwrap_or_default()
}

fn jpeg(src: &mut dyn Bytes, start: u64) -> Option<Exif> {
    let mut at = start + 2;
    for _ in 0..MAX_SEGMENTS {
        let h = src.read(at, 10);
        if h.len() < 4 || h[0] != 0xFF {
            return None;
        }
        match h[1] {
            0xFF => {
                at += 1; // 填充
                continue;
            }
            0xD9 | 0xDA => return None, // 图像数据开始了，后面不会再有
            _ => {}
        }
        let len = u64::from(u16::from_be_bytes([h[2], h[3]]));
        if len < 2 {
            return None;
        }
        if h[1] == 0xE1 && h.get(4..10) == Some(b"Exif\0\0") {
            return tiff(&mut Window { inner: src, start: at + 10, len: len.saturating_sub(8) });
        }
        at += 2 + len;
    }
    None
}

fn png(src: &mut dyn Bytes) -> Option<Exif> {
    let mut at = 8u64;
    // 图像数据可能分成很多块，拍摄信息允许放在后面，所以这里的上限放宽
    for _ in 0..MAX_SEGMENTS * 256 {
        let h = src.read(at, 8);
        let (len, kind) = (u32::from_be_bytes(h.get(..4)?.try_into().ok()?), h.get(4..8)?);
        if kind == b"eXIf" {
            return tiff(&mut Window { inner: src, start: at + 8, len: u64::from(len) });
        }
        if kind == b"IEND" {
            return None;
        }
        at += 12 + u64::from(len);
    }
    None
}

/// 佳能 CR3：moov 里有一个 uuid 盒子，装着 CMT1（主目录）、CMT2（拍摄参数）、CMT4（位置），各是一份独立的 TIFF
fn cr3(src: &mut dyn Bytes) -> Option<Exif> {
    const CANON: [u8; 16] =
        [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];
    let moov = boxes(src, 0, u64::MAX, b"moov")?;
    let mut at = moov.0;
    let mut canon = None;
    while let Some(b) = boxes(src, at, moov.1, b"uuid") {
        if src.read(b.0, 16) == CANON {
            canon = Some((b.0 + 16, b.1));
            break;
        }
        at = b.1;
    }
    let (a, z) = canon?;
    let mut part = |id: &[u8; 4]| -> Vec<Entry> {
        let Some((s, e)) = boxes(src, a, z, id) else { return Vec::new() };
        let mut w = Window { inner: src, start: s, len: e - s };
        let Some((order, first)) = header(&mut w) else { return Vec::new() };
        directory(&mut w, order, u64::from(first), &mut { MAX_TOTAL })
    };
    let out = Exif { ifd0: part(b"CMT1"), exif: part(b"CMT2"), gps: part(b"CMT4") };
    Some(out)
}

/// 在 [from, to) 里找名字是 `id` 的盒子，返回内容的起止位置
fn boxes(src: &mut dyn Bytes, from: u64, to: u64, id: &[u8; 4]) -> Option<(u64, u64)> {
    let mut at = from;
    for _ in 0..MAX_SEGMENTS {
        if at >= to {
            return None;
        }
        let h = src.read(at, 16);
        let short = u64::from(u32::from_be_bytes(h.get(..4)?.try_into().ok()?));
        let (head, size) = match short {
            1 => (16, u64::from_be_bytes(h.get(8..16)?.try_into().ok()?)),
            n => (8, n),
        };
        let end = at.checked_add(size)?;
        if size < head || end > to {
            return None;
        }
        if h.get(4..8) == Some(id) {
            return Some((at + head, end));
        }
        at = end;
    }
    None
}

#[derive(Clone, Copy)]
enum Order {
    Little,
    Big,
}

impl Order {
    fn u16(self, b: &[u8]) -> u16 {
        match self {
            Order::Little => u16::from_le_bytes([b[0], b[1]]),
            Order::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }
    fn u32(self, b: &[u8]) -> u32 {
        match self {
            Order::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Order::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

/// TIFF 头：字节序和第一个目录的位置。标识除了标准的 42，还认奥林巴斯（"RO"、"RS"）和松下（0x55）的
fn header(src: &mut dyn Bytes) -> Option<(Order, u32)> {
    let h = src.read(0, 8);
    if h.len() < 8 {
        return None;
    }
    let order = match &h[..2] {
        b"II" => Order::Little,
        b"MM" => Order::Big,
        _ => return None,
    };
    matches!(order.u16(&h[2..]), 42 | 0x4F52 | 0x5352 | 0x55).then(|| (order, order.u32(&h[4..])))
}

fn tiff(src: &mut dyn Bytes) -> Option<Exif> {
    let (order, first) = header(src)?;
    let mut room = MAX_TOTAL;
    let ifd0 = directory(src, order, u64::from(first), &mut room);
    // 只跟着这两个固定的指针走一层，不会绕圈
    let mut follow = |t: u16| -> Vec<Entry> {
        let p = ifd0.iter().find(|e| e.tag == t && matches!(e.kind, Entry::LONG | 13) && e.data.len() == 4);
        match p {
            Some(e) => {
                let at = u32::from_le_bytes([e.data[0], e.data[1], e.data[2], e.data[3]]);
                directory(src, order, u64::from(at), &mut room)
            }
            None => Vec::new(),
        }
    };
    let (exif, gps) = (follow(tag::EXIF_IFD), follow(tag::GPS_IFD));
    Some(Exif { ifd0, exif, gps })
}

fn directory(src: &mut dyn Bytes, order: Order, at: u64, room: &mut usize) -> Vec<Entry> {
    let mut out = Vec::new();
    let n = src.read(at, 2);
    if at == 0 || n.len() < 2 {
        return out;
    }
    let n = usize::from(order.u16(&n)).min(MAX_ENTRIES);
    let table = src.read(at + 2, n * 12);
    for e in table.as_chunks::<12>().0 {
        let (tag, mut kind, count) = (order.u16(e), order.u16(&e[2..]), order.u32(&e[4..]) as usize);
        if kind == 13 {
            kind = Entry::LONG; // "目录指针"类型，内容就是 32 位整数
        }
        let Some(unit) = Entry::unit(kind) else { continue };
        let Some(len) = count.checked_mul(unit).filter(|&l| l > 0 && l <= MAX_FIELD.min(*room)) else { continue };
        let mut data = if len <= 4 { e[8..8 + len].to_vec() } else { src.read(u64::from(order.u32(&e[8..])), len) };
        if data.len() != len {
            continue;
        }
        *room -= len;
        if matches!(order, Order::Big) {
            // 统一成小端；分数是两个 32 位整数，按 4 字节翻
            let swap = if matches!(kind, 5 | 10) { 4 } else { unit };
            data.chunks_mut(swap).for_each(<[u8]>::reverse);
        }
        out.push(Entry { tag, kind, data });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let e = Exif {
            ifd0: vec![Entry::ascii(0x010F, "Maker"), Entry::ascii(0x0110, "Model")],
            exif: vec![Entry::ascii(tag::DATE_TIME_ORIGINAL, "2026:05:04 01:02:03"), Entry::rational(0x829A, 1, 250)],
            gps: vec![Entry::rational(2, 30, 1)],
        };
        e.to_block()
    }

    fn get(e: &[Entry], t: u16) -> Option<&Entry> {
        e.iter().find(|e| e.tag == t)
    }

    #[test]
    fn 几种外壳里都找得到() {
        let t = sample();
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xE1];
        jpg.extend(((t.len() + 8) as u16).to_be_bytes());
        jpg.extend(b"Exif\0\0");
        jpg.extend(&t);
        jpg.extend([0xFF, 0xDA]);
        let mut raf = b"FUJIFILMCCD-RAW ".to_vec();
        raf.resize(84, 0);
        raf.extend(100u32.to_be_bytes());
        raf.resize(100, 0);
        raf.extend(&jpg);
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x02IDATxx\0\0\0\0".to_vec();
        png.extend((t.len() as u32).to_be_bytes());
        png.extend(b"eXIf");
        png.extend(&t);
        for (what, data) in [("TIFF", &t), ("JPEG", &jpg), ("RAF", &raf), ("PNG", &png)] {
            let e = read(&mut &data[..]);
            assert_eq!(get(&e.ifd0, 0x010F).and_then(Entry::text), Some("Maker"), "{what}");
            assert_eq!(get(&e.exif, 0x829A).unwrap().data, [1, 0, 0, 0, 250, 0, 0, 0], "{what}");
            assert_eq!(e.gps.len(), 1, "{what}");
        }
    }

    #[test]
    fn 大端的数统一成小端() {
        // 一个目录：方向（SHORT，存在表里）、分辨率（RATIONAL，存在后面）
        let mut d = b"MM\0\x2a\0\0\0\x08\0\x02".to_vec();
        d.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]);
        d.extend([0x01, 0x1A, 0, 5, 0, 0, 0, 1, 0, 0, 0, 38]);
        d.extend([0, 0, 0, 0]);
        d.extend([0, 0, 1, 44, 0, 0, 0, 1]);
        let e = read(&mut &d[..]);
        assert_eq!(e.ifd0, [Entry::short(tag::ORIENTATION, 6), Entry::rational(tag::X_RESOLUTION, 300, 1)]);
    }

    /// 照片不可信：截断、改掉任意字节、指针指回自己，都不能崩溃、不能读个没完。
    #[test]
    fn 坏数据不崩溃() {
        let good = sample();
        for n in 0..good.len() {
            read(&mut &good[..n]);
        }
        // 固定的伪随机序列，结果每次一样
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let heads: [&[u8]; 5] =
            [b"", b"\xFF\xD8\xFF\xE1", b"\x89PNG\r\n\x1a\n", b"FUJIFILMCCD-RAW ", b"\0\0\0\x18ftypcrx "];
        for i in 0..20_000 {
            let mut d = [heads[i % heads.len()], &good].concat();
            for _ in 0..1 + next() % 6 {
                let at = (next() % d.len() as u64) as usize;
                d[at] = [0, 0xFF, next() as u8][(next() % 3) as usize];
            }
            read(&mut &d[..]);
        }
        // 拍摄参数的指针指回主目录
        let mut own = b"II\x2a\0\x08\0\0\0\x01\0".to_vec();
        own.extend([0x69, 0x87, 4, 0, 1, 0, 0, 0, 8, 0, 0, 0]);
        own.extend([0; 4]);
        let e = read(&mut &own[..]);
        assert_eq!((e.ifd0.len(), e.exif.len()), (1, 1));
    }

    #[test]
    fn 太大的字段不要_总量有上限() {
        let big = Exif {
            ifd0: (0..40).map(|i| Entry { tag: 0x9000 + i, kind: Entry::UNDEFINED, data: vec![1; 16 << 10] }).collect(),
            ..Default::default()
        };
        let e = read(&mut &big.to_block()[..]);
        assert_eq!(e.ifd0.len(), MAX_TOTAL / (16 << 10));
        let huge = Exif {
            ifd0: vec![Entry { tag: tag::MAKER_NOTE, kind: Entry::UNDEFINED, data: vec![1; MAX_FIELD + 1] }],
            ..Default::default()
        };
        // 只剩 `to_block` 自己加的子目录指针
        assert!(get(&read(&mut &huge.to_block()[..]).ifd0, tag::MAKER_NOTE).is_none());
    }
}
