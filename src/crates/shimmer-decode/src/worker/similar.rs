//! 比较 RAW 的解码结果和相机内嵌的 JPEG 预览，发现"文件损坏后被解成了别的画面"。
//!
//! 两边各缩成 16×16 的对数亮度缩略图，算相关系数。对数亮度下，曝光差是平移、曲线差近似是缩放，
//! 相关系数都不受影响；画面错位、半张花屏才会让它明显下降。

use crate::orient;

const GRID: usize = 16;

/// 相似度（-1～1）。预览解不出、太小或画面几乎没有起伏时为 None。
pub fn raw_vs_preview(words: &[u16], width: u32, height: u32, jpeg: &[u8], flip: i32) -> Option<f32> {
    let raw = thumbnail(width as usize, height as usize, |x, y| {
        let i = (y * width as usize + x) * 3;
        let p = words.get(i..i + 3)?;
        let [r, g, b] = [p[0], p[1], p[2]].map(|v| f32::from(v) / 65535.0);
        Some(shimmer_core::color::luminance([r, g, b]))
    })?;
    let (pixels, pw, ph) = decode_preview(jpeg)?;
    // 有的相机（如徕卡的 DNG）在小预览上下加黑边，先去掉；去掉之后宽高比仍对不上（预览是裁过的）就不比较
    let (x0, y0, cw, ch) = trim_black(&pixels, pw, ph)?;
    let orientation = orient::from_libraw_flip(flip);
    let (tw, th) = if orientation >= 5 { (ch, cw) } else { (cw, ch) };
    let ratio = (width as f64 / height as f64) / (tw as f64 / th as f64);
    if ratio.ln().abs() > 0.05 {
        return None;
    }
    let preview = thumbnail(cw, ch, |x, y| {
        let i = ((y0 + y) * pw + x0 + x) * 3;
        let p = pixels.get(i..i + 3)?;
        let [r, g, b] = [p[0], p[1], p[2]].map(|v| shimmer_core::color::srgb_decode(f32::from(v) / 255.0));
        Some(0.2126 * r + 0.7152 * g + 0.0722 * b)
    })?;
    // 预览按传感器方向存，解码结果已经转正
    let mut turned = [0.0f32; GRID * GRID];
    for y in 0..GRID as u32 {
        for x in 0..GRID as u32 {
            let (nx, ny) = orient::map(orientation, x, y, GRID as u32, GRID as u32);
            turned[ny as usize * GRID + nx as usize] = preview[y as usize * GRID + x as usize];
        }
    }
    correlation(&raw, &turned)
}

fn decode_preview(jpeg: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let options =
        DecoderOptions::default().set_max_width(16384).set_max_height(16384).jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let (w, h) = (usize::from(info.width), usize::from(info.height));
    if w < GRID * 4 || h < GRID * 4 {
        return None;
    }
    let pixels = decoder.decode().ok()?;
    (pixels.len() >= w * h * 3).then_some((pixels, w, h))
}

/// 去掉四周整行、整列都接近纯黑的边（8 位值都不超过 8）。剩下的部分太小时返回 None。
fn trim_black(rgb: &[u8], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let dark =
        |x: usize, y: usize| rgb.get((y * w + x) * 3..(y * w + x) * 3 + 3).is_none_or(|p| p.iter().all(|&v| v <= 8));
    let row_dark = |y: usize| (0..w).all(|x| dark(x, y));
    let col_dark = |x: usize, y0: usize, y1: usize| (y0..y1).all(|y| dark(x, y));
    let (mut y0, mut y1) = (0, h);
    while y0 < y1 && row_dark(y0) {
        y0 += 1;
    }
    while y1 > y0 && row_dark(y1 - 1) {
        y1 -= 1;
    }
    let (mut x0, mut x1) = (0, w);
    while x0 < x1 && col_dark(x0, y0, y1) {
        x0 += 1;
    }
    while x1 > x0 && col_dark(x1 - 1, y0, y1) {
        x1 -= 1;
    }
    let (cw, ch) = (x1 - x0, y1 - y0);
    (cw >= GRID * 4 && ch >= GRID * 4).then_some((x0, y0, cw, ch))
}

/// 每格取约 32×32 个点的平均亮度，再取对数
fn thumbnail(w: usize, h: usize, luma: impl Fn(usize, usize) -> Option<f32>) -> Option<[f32; GRID * GRID]> {
    if w < GRID || h < GRID {
        return None;
    }
    let mut out = [0.0f32; GRID * GRID];
    for gy in 0..GRID {
        for gx in 0..GRID {
            let (x0, x1) = (gx * w / GRID, (gx + 1) * w / GRID);
            let (y0, y1) = (gy * h / GRID, (gy + 1) * h / GRID);
            let (sx, sy) = (((x1 - x0) / 32).max(1), ((y1 - y0) / 32).max(1));
            let (mut sum, mut n) = (0.0f64, 0u32);
            for y in (y0..y1).step_by(sy) {
                for x in (x0..x1).step_by(sx) {
                    let v = luma(x, y)?;
                    if v.is_finite() {
                        sum += f64::from(v.max(0.0));
                        n += 1;
                    }
                }
            }
            out[gy * GRID + gx] = ((sum / f64::from(n.max(1))) as f32 + 1e-4).ln();
        }
    }
    Some(out)
}

fn correlation(a: &[f32], b: &[f32]) -> Option<f32> {
    let n = a.len() as f32;
    let (ma, mb) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
    let (mut ab, mut aa, mut bb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        ab += (x - ma) * (y - mb);
        aa += (x - ma) * (x - ma);
        bb += (y - mb) * (y - mb);
    }
    // 几乎全平的画面（如镜头盖照片）比较不出什么，不下结论
    if aa / n < 1e-3 || bb / n < 1e-3 {
        return None;
    }
    let r = ab / (aa.sqrt() * bb.sqrt());
    r.is_finite().then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 相关系数不受平移和缩放影响() {
        let a: Vec<f32> = (0..256).map(|i| ((i * 37) % 101) as f32 / 10.0).collect();
        let b: Vec<f32> = a.iter().map(|v| v * 0.5 + 3.0).collect();
        assert!((correlation(&a, &b).unwrap() - 1.0).abs() < 1e-4);
        let c: Vec<f32> = a.iter().rev().copied().collect();
        assert!(correlation(&a, &c).unwrap() < 0.5);
        assert!(correlation(&a, &[1.0; 256]).is_none());
    }

    #[test]
    fn 去掉上下黑边() {
        let (w, h) = (100usize, 90usize);
        let mut rgb = vec![0u8; w * h * 3];
        for y in 10..85 {
            for x in 0..w {
                rgb[(y * w + x) * 3] = 200;
            }
        }
        assert_eq!(trim_black(&rgb, w, h), Some((0, 10, 100, 75)));
        assert_eq!(trim_black(&vec![0u8; w * h * 3], w, h), None);
    }
}
