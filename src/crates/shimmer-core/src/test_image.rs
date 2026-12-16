use crate::image::{LinearImage, parallel_rows, pixel_count, zeros};
use anyhow::{Result, ensure};

/// 测试图的默认尺寸：约 3300 万像素（3:2）。
pub const TEST_IMAGE_SIZE: (u32, u32) = (7056, 4704);

/// 测试图的像素上限（约 2 亿）。超过时直接报错，不去申请内存。
pub const MAX_TEST_IMAGE_PIXELS: u64 = 200_000_000;

/// 程序生成的测试图：渐变加同心环加噪点，含少量超过 1.0 的高光。同样参数每次结果相同。
///
/// 测试图一律由程序生成，不读任何照片文件。
pub fn test_image(width: u32, height: u32, seed: u64) -> Result<LinearImage> {
    ensure!(width > 0 && height > 0, "测试图的宽或高为 0");
    ensure!(
        width as u64 * height as u64 <= MAX_TEST_IMAGE_PIXELS,
        "测试图 {width}x{height} 超过上限 {MAX_TEST_IMAGE_PIXELS} 像素"
    );
    let len = pixel_count(width, height)? * 4;
    let mut data = zeros::<f32>(len)?;
    let row_len = width as usize * 4;
    parallel_rows(&mut data, row_len, |first, part| {
        for (i, row) in part.chunks_exact_mut(row_len).enumerate() {
            let y = first + i;
            let v = y as f32 / height as f32;
            // 每行一个独立的随机数序列，分几个线程算结果都一样
            let mut state = seed ^ (y as u64).wrapping_mul(0xD1B5_4A32_D192_ED03);
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let u = x as f32 / width as f32;
                let ring = (((u - 0.5).hypot(v - 0.5) * 120.0).sin() * 0.5 + 0.5) * 0.25;
                let n = (next(&mut state) - 0.5) * 0.02;
                px.copy_from_slice(&[
                    (u * 1.2 + ring + n).max(0.0),
                    (v * 0.9 + ring * 0.5 + n).max(0.0),
                    ((1.0 - u) * 0.7 + n).max(0.0),
                    1.0,
                ]);
            }
        }
    });
    Ok(LinearImage { width, height, data })
}

/// SplitMix64，取高 24 位得到 [0, 1) 的浮点数。
fn next(state: &mut u64) -> f32 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 同样参数结果相同() {
        let a = test_image(301, 200, 7).unwrap();
        let b = test_image(301, 200, 7).unwrap();
        assert_eq!(a.data, b.data);
        assert_ne!(a.data, test_image(301, 200, 8).unwrap().data);
        a.check().unwrap();
    }

    #[test]
    fn 一像素的图() {
        let one = test_image(1, 1, 0).unwrap();
        assert_eq!(one.data.len(), 4);
        one.check().unwrap();
    }

    #[test]
    fn 超大声明和零尺寸报错而不是崩溃() {
        assert!(test_image(u32::MAX, u32::MAX, 0).is_err());
        assert!(test_image(100_000, 100_000, 0).is_err());
        assert!(test_image(0, 10, 0).is_err());
    }

    #[test]
    fn 默认尺寸约三千三百万像素() {
        let (w, h) = TEST_IMAGE_SIZE;
        let mp = w as f64 * h as f64 / 1e6;
        assert!((33.0..34.0).contains(&mp), "{mp}");
    }
}
