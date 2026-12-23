//! 用 `zune-jpeg`（别人写的解码器）读回核对。另外两个解码器（Windows 自带的、浏览器的）在实机脚本里核对。
use super::*;
use crate::exif::Exif;
use sha2::{Digest, Sha256};
use std::io::Cursor;
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

struct Pixels<'a>(&'a [u8], usize);

impl Rows for Pixels<'_> {
    fn read_u8(&mut self, rows: u32, out: &mut [u8]) -> Result<()> {
        assert_eq!(out.len(), self.1 * 3 * rows as usize);
        let (a, b) = self.0.split_at(out.len());
        out.copy_from_slice(a);
        self.0 = b;
        Ok(())
    }
    fn read_u16(&mut self, _: u32, _: &mut [u16]) -> Result<()> {
        unreachable!("JPEG 只有 8 位")
    }
}

struct Image {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Image {
    Image { w, h, px: (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| f(x, y)).collect() }
}

/// 平缓的颜色变化
fn smooth(w: u32, h: u32) -> Image {
    image(w, h, |x, y| {
        let (x, y) = (f64::from(x), f64::from(y));
        [(x * 0.05).sin(), (y * 0.04 + 1.0).sin(), ((x + y) * 0.03).cos()].map(|v| (128.0 + 100.0 * v) as u8)
    })
}

fn noise(w: u32, h: u32) -> Image {
    image(w, h, |x, y| {
        let v = (x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77)).wrapping_mul(0xC2B2_AE3D);
        let v = (v ^ v >> 15).wrapping_mul(0x27D4_EB2F).to_be_bytes();
        [v[0], v[1], v[2]]
    })
}

fn write(i: &Image, quality: u8, half: bool, limit: usize, icc: &[u8]) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let head = Head { width: i.w, height: i.h, depth: 8, icc, exif: &Exif::default(), ppi: 300 };
    encode_with(quality, half, limit, &head, &mut Pixels(&i.px, i.w as usize), &mut out, &|_| true).unwrap();
    out.into_inner()
}

fn read(data: &[u8]) -> (Image, Option<Vec<u8>>) {
    // 严格模式：码流有任何不合标准的地方都算错
    let o = DecoderOptions::default()
        .set_strict_mode(true)
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(1 << 16)
        .set_max_height(1 << 16);
    let mut d = JpegDecoder::new_with_options(ZCursor::new(data), o);
    let px = d.decode().unwrap();
    let (w, h) = d.dimensions().unwrap();
    (Image { w: w as u32, h: h as u32, px }, d.icc_profile())
}

/// (每通道最大差, PSNR)
fn error(a: &Image, b: &Image) -> (u8, f64) {
    assert_eq!((a.w, a.h, a.px.len()), (b.w, b.h, b.px.len()));
    let d = || a.px.iter().zip(&b.px).map(|(a, b)| a.abs_diff(*b));
    let mse = d().map(|v| f64::from(v) * f64::from(v)).sum::<f64>() / a.px.len() as f64;
    (d().max().unwrap(), 10.0 * (255.0 * 255.0 / mse.max(1e-9)).log10())
}

fn round_trip(i: &Image, quality: u8, half: bool) -> (u8, f64, usize) {
    let data = write(i, quality, half, HELD_LIMIT, b"icc");
    let (max, psnr) = error(i, &read(&data).0);
    (max, psnr, data.len())
}

#[test]
fn 各种尺寸和质量都解得开_误差随质量下降() {
    let mut worst = [[f64::MAX; 5]; 2];
    for (w, h) in [(1, 1), (2, 1), (7, 5), (8, 8), (9, 17), (16, 16), (17, 33), (1, 700), (3000, 1), (301, 201)] {
        let i = smooth(w, h);
        for half in [false, true] {
            for (k, q) in [1, 50, 75, 90, 100].into_iter().enumerate() {
                let (_, psnr, _) = round_trip(&i, q, half);
                worst[usize::from(half)][k] = worst[usize::from(half)][k].min(psnr);
            }
        }
    }
    eprintln!("平缓的图，最差的 PSNR：4:4:4 {:.1?}，4:2:0 {:.1?}", worst[0], worst[1]);
    for (got, min) in worst.iter().zip(SMOOTH_PSNR) {
        assert!(got.iter().zip(min).all(|(g, m)| *g >= m), "{worst:?}");
    }
}

/// 质量 1、50、75、90、100 时 PSNR 的下限：首次实测（21.9、39.8、44.8、44.2、51.0；减半时 21.8、37.4、39.9、42.3、45.5）减约 1
const SMOOTH_PSNR: [[f64; 5]; 2] = [[21.0, 38.8, 43.8, 43.2, 50.0], [20.8, 36.4, 38.9, 41.3, 44.5]];

#[test]
fn 每一档质量的极端内容都解得开() {
    // 噪声、单像素棋盘格（最高频）、单像素竖线，每种 100 档；宽高都不是整块
    let images = [
        noise(43, 29),
        image(43, 29, |x, y| if (x + y) % 2 == 0 { [255; 3] } else { [0; 3] }),
        image(43, 29, |x, _| if x % 2 == 0 { [255, 0, 0] } else { [0, 255, 255] }),
    ];
    for i in &images {
        for q in 1..=100 {
            for half in [false, true] {
                round_trip(i, q, half);
            }
        }
        let (max, psnr, _) = round_trip(i, 100, false);
        assert!(max <= 4 && psnr > 48.0, "质量 100、色差不减：最大差 {max}，PSNR {psnr:.1}");
    }
}

#[test]
fn 纯色和饱和色的边界() {
    const COLORS: [[u8; 3]; 9] = [
        [0, 0, 0],
        [255, 255, 255],
        [128, 128, 128],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [0, 255, 255],
        [255, 0, 255],
        [255, 255, 0],
    ];
    for c in COLORS {
        let i = image(24, 24, |_, _| c);
        for (q, max) in [(90, 2), (100, 1)] {
            for half in [false, true] {
                let got = round_trip(&i, q, half).0;
                assert!(got <= max, "{c:?} 质量 {q}：最大差 {got}");
            }
        }
    }
    // 灰阶：每一级都在；没有颜色的图不能带出颜色
    let gray = image(256, 16, |x, _| [x as u8; 3]);
    for q in [60, 90, 100] {
        let back = read(&write(&gray, q, q < 90, HELD_LIMIT, b"icc")).0;
        assert!(back.px.as_chunks::<3>().0.iter().all(|p| p[0] == p[1] && p[1] == p[2]), "质量 {q} 灰阶带了颜色");
        assert!(error(&gray, &back).0 <= if q == 60 { 8 } else { 2 }, "质量 {q}：{:?}", error(&gray, &back));
    }
    // 饱和色块紧挨着，边界不在块的边上：色差不减半时边界干净，减半时会串色
    let blocks = image(99, 99, |x, y| COLORS[(x / 11 + y / 11 * 2) as usize % 9]);
    let (full, half) = (round_trip(&blocks, 90, false), round_trip(&blocks, 90, true));
    eprintln!("饱和色块 质量 90：4:4:4 {full:?}，4:2:0 {half:?}");
    assert!(full.1 > 37.0 && full.1 > half.1 + 6.0);
}

#[test]
fn 存不下时提前定表_像素一样_体积差不多() {
    let i = smooth(600, 900);
    let whole = write(&i, 90, false, HELD_LIMIT, b"icc");
    let early = write(&i, 90, false, 1000, b"icc");
    assert_ne!(whole, early);
    assert!(read(&whole).0.px == read(&early).0.px);
    assert!(early.len() as f64 <= whole.len() as f64 * 1.03, "{} → {}", whole.len(), early.len());
    // 开头平淡、后面剧烈：先定的表没见过的符号也要有码
    let i = image(600, 900, |x, y| if y < 600 { [90; 3] } else { [(x * 97 + y * 31) as u8, (x * y) as u8, y as u8] });
    assert!(read(&write(&i, 100, false, 1, b"icc")).0.px == read(&write(&i, 100, false, HELD_LIMIT, b"icc")).0.px);
}

/// 各段的（标记, 内容），到像素数据为止
fn segments(data: &[u8]) -> Vec<(u8, &[u8])> {
    let (mut at, mut v) = (2, Vec::new());
    loop {
        let n = usize::from(u16::from_be_bytes([data[at + 2], data[at + 3]]));
        v.push((data[at + 1], &data[at + 4..at + 2 + n]));
        if data[at + 1] == 0xDA {
            return v;
        }
        at += 2 + n;
    }
}

#[test]
fn 文件头的段_色彩配置一段放不下时分段() {
    let i = smooth(20, 10);
    let icc: Vec<u8> = (0..150_000u32).map(|v| (v * 7) as u8).collect();
    let data = write(&i, 80, true, HELD_LIMIT, &icc);
    let s = segments(&data);
    let order: Vec<u8> = s.iter().map(|s| s.0).collect();
    assert_eq!(order, [0xE0, 0xE1, 0xE2, 0xE2, 0xE2, 0xDB, 0xC0, 0xC4, 0xDA]);
    assert_eq!(s[0].1, b"JFIF\0\x01\x02\x01\x01\x2C\x01\x2C\0\0");
    assert_eq!(&s[1].1[..8], b"Exif\0\0II");
    assert_eq!([s[2].1[12], s[2].1[13], s[4].1[12], s[4].1[13]], [1, 3, 3, 3]);
    assert_eq!(s[6].1, [8, 0, 10, 0, 20, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    assert_eq!(read(&data).1.unwrap(), icc);
    assert_eq!(data[data.len() - 2..], [0xFF, 0xD9]);

    // 质量 50 是标准的例表原样
    let q50 = write(&i, 50, true, HELD_LIMIT, b"icc");
    let dqt = segments(&q50).into_iter().find(|s| s.0 == 0xDB).unwrap().1;
    assert_eq!((&dqt[1..6], dqt[64]), (&[16, 11, 12, 14, 12][..], 99));
    assert_eq!((scaled(&LUMA, 100), scaled(&CHROMA, 1)[0]), ([1; 64], 255));
}

#[test]
fn 单边到上限_超过就报错() {
    for (w, h) in [(65_535, 3), (3, 65_535)] {
        let i = smooth(w, h);
        assert!(error(&i, &read(&write(&i, 90, false, HELD_LIMIT, b"icc")).0).1 > 38.0);
    }
    let head = Head { width: 65_536, height: 1, depth: 8, icc: b"icc", exif: &Exif::default(), ppi: 72 };
    let px = vec![0; 65_536 * 3];
    let r = encode(90, &head, &mut Pixels(&px, 65_536), &mut Cursor::new(Vec::new()), &|_| true);
    assert_eq!(r.unwrap_err().reason, Reason::TooLarge);
}

/// 两个平台、不同线程数、不同优化级别都应当写出一模一样的文件，所以把哈希写死。
/// 有意改动编码方式时才更新它。
#[test]
fn 输出逐字节固定() {
    // 只用整数算出来的图，不受三角函数的平台差异影响
    let i = image(701, 433, |x, y| {
        let n = noise_at(x, y);
        [(x * 255 / 700) as u8 ^ n & 7, (y * 255 / 432) as u8, ((x / 40 + y / 40) % 2 * 200) as u8 + (n & 15)]
    });
    let hash = |q: u8, half| {
        let data = write(&i, q, half, HELD_LIMIT, b"icc");
        // 拍摄信息里有软件版本，升级版本时会变，跳过
        let at = data.windows(2).position(|w| w == [0xFF, 0xDB]).unwrap();
        Sha256::digest(&data[at..]).iter().take(8).map(|b| format!("{b:02x}")).collect::<String>()
    };
    assert_eq!([hash(60, true), hash(90, false), hash(100, false)], FIXED);
}

const FIXED: [&str; 3] = ["44cca336029d9c31", "db6ea7f2a770a1dd", "98d468bfcd69f23f"];

fn noise_at(x: u32, y: u32) -> u8 {
    ((x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77)).wrapping_mul(0xC2B2_AE3D) >> 24) as u8
}

#[test]
fn 大图() {
    let i = image(5000, 3500, |x, y| {
        let n = noise_at(x, y) & 15;
        [(x / 20) as u8 + (n & 3), (y / 14) as u8 / 2 + n, ((x + y) / 34) as u8 / 2]
    });
    let (max, psnr, bytes) = round_trip(&i, 90, false);
    eprintln!("5000×3500 质量 90：{bytes} 字节，最大差 {max}，PSNR {psnr:.2}");
    assert!(psnr > 38.5);
}

/// 量体积、误差、速度用：`SHIMMER_JPEG_IN` 是放 8 位 RGB PNG 的文件夹，成品写到 `SHIMMER_JPEG_OUT`。
/// 只手动跑，数字记在设计文档 5.3。
#[test]
#[ignore = "手动量数字用"]
fn 与别的编码器比较() {
    let dir = |k| std::path::PathBuf::from(std::env::var_os(k).expect(k));
    let (from, to) = (dir("SHIMMER_JPEG_IN"), dir("SHIMMER_JPEG_OUT"));
    for f in std::fs::read_dir(from).unwrap().map(|f| f.unwrap().path()) {
        if f.extension().is_none_or(|e| e != "png") {
            continue;
        }
        let mut r = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&f).unwrap())).read_info().unwrap();
        let mut px = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut px).unwrap();
        assert_eq!((info.color_type, info.bit_depth), (png::ColorType::Rgb, png::BitDepth::Eight));
        let i = Image { w: info.width, h: info.height, px };
        let name = f.file_stem().unwrap().to_string_lossy();
        for q in [60, 80, 90, 95] {
            for half in [true, false] {
                let t = std::time::Instant::now();
                let data = write(&i, q, half, HELD_LIMIT, b"icc");
                let ms = t.elapsed().as_millis();
                let (max, psnr) = error(&i, &read(&data).0);
                let kind = if half { "420" } else { "444" };
                eprintln!("{name} {q} {kind} {} 字节 {ms} 毫秒 PSNR {psnr:.2} 最大差 {max}", data.len());
                std::fs::write(to.join(format!("{name}-{q}-own{kind}.jpg")), data).unwrap();
            }
        }
    }
}
