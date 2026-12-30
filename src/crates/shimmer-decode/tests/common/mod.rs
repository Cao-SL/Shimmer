//! 解码测试共用：子进程路径、测试用图片编码器、坏文件生成器、样张目录。
#![allow(dead_code)]

pub mod jpeg;

use std::borrow::Cow;
use std::path::PathBuf;

use shimmer_decode::{CancelToken, Config, Decoded, Decoder, Failure, Want};

pub fn config() -> Config {
    warm_up();
    let mut c = Config::new(PathBuf::from(env!("CARGO_BIN_EXE_shimmer-decode-worker")));
    c.test_hooks = true;
    c
}

/// 新编出来的子进程第一次启动可能被杀毒软件扫描好几秒（本机实测超过 5 秒）。
/// 先用宽松的时限启动一次，免得时限很短的测试把"第一次启动慢"误报成故障。
fn warm_up() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut c = Config::new(PathBuf::from(env!("CARGO_BIN_EXE_shimmer-decode-worker")));
        c.startup_timeout = std::time::Duration::from_secs(60);
        let started = std::time::Instant::now();
        let r = Decoder::new(c).ensure_started();
        eprintln!("子进程首次启动用了 {:?}：{r:?}", started.elapsed());
    });
}

pub fn decoder() -> Decoder {
    Decoder::new(config())
}

/// PNG：`samples` 按通道交错；16 位时每个值占两个元素的位置由调用方按大端写好
pub struct PngSpec<'a> {
    pub width: u32,
    pub height: u32,
    pub color: png::ColorType,
    pub depth: png::BitDepth,
    pub data: &'a [u8],
    pub icc: Option<Vec<u8>>,
    pub exif: Option<Vec<u8>>,
    pub gamma: Option<f32>,
    pub srgb: bool,
}

impl<'a> PngSpec<'a> {
    pub fn rgb8(width: u32, height: u32, data: &'a [u8]) -> Self {
        Self {
            width,
            height,
            color: png::ColorType::Rgb,
            depth: png::BitDepth::Eight,
            data,
            icc: None,
            exif: None,
            gamma: None,
            srgb: false,
        }
    }
}

pub fn png(spec: PngSpec) -> Vec<u8> {
    let mut out = Vec::new();
    let mut info = png::Info::with_size(spec.width, spec.height);
    info.color_type = spec.color;
    info.bit_depth = spec.depth;
    info.icc_profile = spec.icc.map(Cow::Owned);
    info.exif_metadata = spec.exif.map(Cow::Owned);
    let mut encoder = png::Encoder::with_info(&mut out, info).unwrap();
    if let Some(g) = spec.gamma {
        encoder.set_source_gamma(png::ScaledFloat::new(g));
    }
    if spec.srgb {
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(spec.data).unwrap();
    writer.finish().unwrap();
    out
}

pub fn be16(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// TIFF：RGB 16 位，可带 ICC
pub fn tiff_rgb16(width: u32, height: u32, data: &[u16], icc: Option<&[u8]>, orientation: Option<u16>) -> Vec<u8> {
    use tiff::encoder::{TiffEncoder, colortype};
    use tiff::tags::Tag;
    let mut out = std::io::Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut out).unwrap();
    let mut image = encoder.new_image::<colortype::RGB16>(width, height).unwrap();
    if let Some(icc) = icc {
        image.encoder().write_tag(Tag::IccProfile, icc).unwrap();
    }
    if let Some(o) = orientation {
        image.encoder().write_tag(Tag::Orientation, o).unwrap();
    }
    image.write_data(data).unwrap();
    out.into_inner()
}

pub fn tiff_rgb_f32(width: u32, height: u32, data: &[f32]) -> Vec<u8> {
    use tiff::encoder::{TiffEncoder, colortype};
    let mut out = std::io::Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut out).unwrap();
    encoder.write_image::<colortype::RGB32Float>(width, height, data).unwrap();
    out.into_inner()
}

pub fn tiff_cmyk8(width: u32, height: u32) -> Vec<u8> {
    use tiff::encoder::{TiffEncoder, colortype};
    let mut out = std::io::Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut out).unwrap();
    let data = vec![40u8; (width * height * 4) as usize];
    encoder.write_image::<colortype::CMYK8>(width, height, &data).unwrap();
    out.into_inner()
}

/// 只含方向值的 EXIF（TIFF 结构，小端）
pub fn exif_orientation(o: u16) -> Vec<u8> {
    let mut v = b"II*\0\x08\0\0\0\x01\0".to_vec();
    v.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0]);
    v.extend_from_slice(&o.to_le_bytes());
    v.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    v
}

/// 一张有内容的 8 位 RGB 图：渐变加几块纯色
pub fn pattern_rgb8(width: u32, height: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let r = (x * 255 / (width - 1).max(1)) as u8;
            let g = (y * 255 / (height - 1).max(1)) as u8;
            let b = if (x / 8 + y / 8) % 2 == 0 { 200 } else { 30 };
            v.extend_from_slice(&[r, g, b]);
        }
    }
    v
}

/// SplitMix64
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// 坏文件的原料
pub struct Base {
    pub id: String,
    pub data: Vec<u8>,
    pub size: (u32, u32),
}

pub struct BadFile {
    pub kind: &'static str,
    pub base: String,
    pub change: String,
    pub data: Vec<u8>,
}

/// 每 40 个一组的种类分配（沿用技术验证原型 tv-decode 的坏文件生成规则）
const KINDS: [(&str, usize); 8] = [
    ("truncated", 9),
    ("header_bytes", 10),
    ("scattered_bytes", 9),
    ("enlarged_size", 6),
    ("very_short", 2),
    ("zeros", 1),
    ("empty", 1),
    ("not_image", 2),
];

/// 每个坏文件只由种子和序号决定，可以单独重现
pub fn bad_file(seed: u64, index: usize, bases: &[Base]) -> BadFile {
    let mut rng = Rng(seed ^ (index as u64).wrapping_mul(0xd6e8_feb8_6659_fd93));
    let mut slot = index % 40;
    let kind = KINDS
        .iter()
        .find(|(_, n)| {
            let hit = slot < *n;
            slot = slot.wrapping_sub(*n);
            hit
        })
        .expect("各种类合计 40 个")
        .0;
    let base = &bases[(index + index / 40) % bases.len()];
    let source = &base.data;
    let len = source.len();
    let (data, change) = match kind {
        "truncated" => {
            let keep = 1 + rng.below(len - 1);
            (source[..keep].to_vec(), format!("保留前 {keep} / {len} 字节"))
        }
        "header_bytes" => {
            let region = 1 << (9 + rng.below(8));
            let count = 1 + rng.below(64);
            (scramble(source, region, count, &mut rng), format!("前 {region} 字节内改 {count} 处"))
        }
        "scattered_bytes" => {
            let count = 1 << rng.below(15);
            (scramble(source, len, count, &mut rng), format!("全文改 {count} 处"))
        }
        "enlarged_size" => enlarge(base, &mut rng),
        "very_short" => {
            let keep = 1 + rng.below(1024.min(len));
            (source[..keep.min(len)].to_vec(), format!("只有前 {keep} 字节"))
        }
        "zeros" => (vec![0; len], "全零，长度不变".into()),
        "empty" => (Vec::new(), "空文件".into()),
        _ => not_image(source, &mut rng),
    };
    BadFile { kind, base: base.id.clone(), change, data }
}

fn scramble(source: &[u8], region: usize, count: usize, rng: &mut Rng) -> Vec<u8> {
    let mut data = source.to_vec();
    for _ in 0..count {
        let at = rng.below(region.min(data.len()));
        data[at] = match rng.below(4) {
            0 => 0x00,
            1 => 0xff,
            _ => rng.next() as u8,
        };
    }
    data
}

/// 找出相距 16 字节以内、字节序相同的一对宽高，换成大数
fn enlarge(base: &Base, rng: &mut Rng) -> (Vec<u8>, String) {
    let (w, h) = (base.size.0 as u16, base.size.1 as u16);
    let big = [0xffff, 0xfff0, 0x7fff, w.saturating_mul(2), w.saturating_add(4096)][rng.below(5)];
    let both = rng.below(2) == 0;
    let mut data = base.data.clone();
    let mut places = 0;
    for to_bytes in [u16::to_le_bytes as fn(u16) -> [u8; 2], u16::to_be_bytes] {
        let (w, h, big) = (to_bytes(w), to_bytes(h), to_bytes(big));
        for i in 0..data.len().saturating_sub(1) {
            if base.data[i..i + 2] != w {
                continue;
            }
            let from = i.saturating_sub(16);
            let to = (i + 18).min(data.len() - 1);
            if let Some(j) = (from..to).find(|j| base.data[*j..*j + 2] == h) {
                data[i..i + 2].copy_from_slice(&big);
                if both {
                    data[j..j + 2].copy_from_slice(&big);
                }
                places += 1;
            }
        }
    }
    let which = if both { "宽和高" } else { "宽" };
    (data, format!("{places} 处{which}改成 {big}"))
}

fn not_image(source: &[u8], rng: &mut Rng) -> (Vec<u8>, String) {
    match rng.below(3) {
        0 => {
            let start = source.windows(3).position(|w| w == [0xff, 0xd8, 0xff]).unwrap_or(0);
            let end = (start + 500_000).min(source.len());
            (source[start..end].to_vec(), "从第一个 JPEG 开头截取".into())
        }
        1 => {
            let mut pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec();
            pdf.extend((0..200_000).map(|_| rng.next() as u8));
            pdf.extend(b"\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n");
            (pdf, "PDF 内容".into())
        }
        _ => ("这不是照片，只是一段文字。\r\n".repeat(5000).into_bytes(), "文本内容".into()),
    }
}

/// 样张：`SHIMMER_SAMPLES_DIR` 指向的目录里、清单列出的文件。没设置时为 None。
pub struct Sample {
    pub id: String,
    pub file: String,
    pub path: PathBuf,
    pub megapixels: f64,
    pub sha256: String,
}

pub fn samples() -> Option<Vec<Sample>> {
    let dir = PathBuf::from(std::env::var_os("SHIMMER_SAMPLES_DIR")?);
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../testdata/samples/manifest.json");
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    let list = json["samples"].as_array().unwrap();
    Some(
        list.iter()
            .map(|s| {
                let file = s["file"].as_str().unwrap().to_string();
                Sample {
                    id: s["id"].as_str().unwrap().into(),
                    path: dir.join(&file),
                    file,
                    megapixels: s["megapixels"].as_f64().unwrap(),
                    sha256: s["sha256"].as_str().unwrap().into(),
                }
            })
            .collect(),
    )
}

/// 解一个文件：产品里由应用经文件访问层读，这里直接读
pub fn decode_file(d: &mut Decoder, path: &std::path::Path, want: Want) -> Result<Decoded, Failure> {
    let hint = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let data = std::fs::read(path).map_err(|e| Failure::Io(e.kind().to_string()))?;
    d.decode_bytes(&data, &hint, want, &CancelToken::new())
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// 本次运行的临时输出目录：`SHIMMER_TEST_OUT`，没设置时为 None（不写任何文件）
pub fn out_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("SHIMMER_TEST_OUT")?);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}
