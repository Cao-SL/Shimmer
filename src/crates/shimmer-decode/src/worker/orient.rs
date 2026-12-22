//! EXIF 方向：读方向值，把像素转正。

/// 按方向值（1～8）转正后的宽高
pub fn size(orientation: u16, width: u32, height: u32) -> (u32, u32) {
    if (5..=8).contains(&orientation) { (height, width) } else { (width, height) }
}

/// 原图 (x, y) 转正后的位置。w、h 是原图的宽高。
pub fn map(orientation: u16, x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
    match orientation {
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (h - 1 - y, x),
        7 => (h - 1 - y, w - 1 - x),
        8 => (y, w - 1 - x),
        _ => (x, y),
    }
}

/// LibRaw 的 flip（0、3、5、6）→ EXIF 方向值
pub fn from_libraw_flip(flip: i32) -> u16 {
    match flip {
        3 => 3,
        5 => 8,
        6 => 6,
        _ => 1,
    }
}

/// 从 EXIF 数据（TIFF 结构，可带 "Exif\0\0" 前缀）读方向值；读不出、值不合理时为 1。
/// 只看第 0 个 IFD，所有读取都检查边界：数据来自照片，不可信。
pub fn from_exif(exif: &[u8]) -> u16 {
    let data = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let little = match data.get(..4) {
        Some(b"II*\0") => true,
        Some(b"MM\0*") => false,
        _ => return 1,
    };
    let u16_at = |i: usize| {
        data.get(i..i + 2)
            .map(|b| if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let u32_at = |i: usize| {
        data.get(i..i + 4).map(|b| {
            let b = [b[0], b[1], b[2], b[3]];
            if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
        })
    };
    let Some(ifd) = u32_at(4).map(|v| v as usize) else { return 1 };
    let Some(count) = u16_at(ifd) else { return 1 };
    for i in 0..usize::from(count).min(512) {
        let entry = ifd + 2 + i * 12;
        if u16_at(entry) == Some(0x0112) {
            // 类型 SHORT，值放在条目的前两个字节
            return match (u16_at(entry + 2), u16_at(entry + 8)) {
                (Some(3), Some(v)) if (1..=8).contains(&v) => v,
                _ => 1,
            };
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 八种方向都是一一对应() {
        let (w, h) = (5, 3);
        for o in 1..=8 {
            let (ow, oh) = size(o, w, h);
            let mut seen = vec![false; (ow * oh) as usize];
            for y in 0..h {
                for x in 0..w {
                    let (nx, ny) = map(o, x, y, w, h);
                    assert!(nx < ow && ny < oh);
                    seen[(ny * ow + nx) as usize] = true;
                }
            }
            assert!(seen.iter().all(|&s| s), "方向 {o}");
        }
        // 6 = 顺时针转 90°：左上角到右上角
        assert_eq!(map(6, 0, 0, w, h), (h - 1, 0));
        // 8 = 逆时针转 90°：左上角到左下角
        assert_eq!(map(8, 0, 0, w, h), (0, w - 1));
    }

    #[test]
    fn 读方向值() {
        let mut le = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
        le.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(from_exif(&le), 6);
        let mut be = b"MM\0*\0\0\0\x08\0\x01".to_vec();
        be.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 8, 0, 0]);
        assert_eq!(from_exif(&be), 8);
        // 截断、乱写的数据不出错
        for n in 0..le.len() {
            let _ = from_exif(&le[..n]);
        }
        assert_eq!(from_exif(b"II*\0\xff\xff\xff\xff"), 1);
        let n = le.len();
        le[n - 4] = 9;
        assert_eq!(from_exif(&le), 1);
    }
}
