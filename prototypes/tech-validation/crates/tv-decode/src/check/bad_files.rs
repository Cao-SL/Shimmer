//! 用固定随机种子在内存里生成坏文件。每个文件只由种子和序号决定，可以单独重现。

use crate::Sample;

pub struct BadFile {
    pub kind: &'static str,
    pub sample: String,
    /// 改了什么，用于重现和分析
    pub change: String,
    pub data: Vec<u8>,
}

/// SplitMix64
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// 0..n
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// 每 40 个一组的种类分配
const KINDS: [(&str, usize); 8] = [
    ("truncated", 9),
    ("header_bytes", 10),
    ("scattered_bytes", 9),
    ("enlarged_size", 6),
    ("very_short", 2),
    ("zeros", 1),
    ("empty", 1),
    ("not_raw", 2),
];

pub fn make(seed: u64, index: usize, samples: &[Sample]) -> BadFile {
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
    // 同一种类轮流用不同的样张
    let sample = &samples[(index + index / 40) % samples.len()];
    let source = &sample.data;
    let len = source.len();

    let (data, change) = match kind {
        "truncated" => {
            let keep = 1 + rng.below(len - 1);
            (
                source[..keep].to_vec(),
                format!("保留前 {keep} / {len} 字节"),
            )
        }
        "header_bytes" => {
            // 64 KB 以内基本都是文件头和元数据
            let region = 1 << (9 + rng.below(8));
            let count = 1 + rng.below(64);
            (
                scramble(source, region, count, &mut rng),
                format!("前 {region} 字节内改 {count} 处"),
            )
        }
        "scattered_bytes" => {
            let count = 1 << rng.below(15);
            (
                scramble(source, len, count, &mut rng),
                format!("全文改 {count} 处"),
            )
        }
        "enlarged_size" => enlarge(sample, &mut rng),
        "very_short" => {
            let keep = 1 + rng.below(1024);
            (source[..keep].to_vec(), format!("只有前 {keep} 字节"))
        }
        "zeros" => (vec![0; len], "全零，长度不变".into()),
        "empty" => (Vec::new(), "空文件".into()),
        _ => not_raw(source, &mut rng),
    };
    BadFile {
        kind,
        sample: sample.id.clone(),
        change,
        data,
    }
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

/// 各家格式存放尺寸的位置不同，但宽和高总是挨得很近：
/// 找出相距 16 字节以内、字节序相同的一对宽高，全部换成大数。
fn enlarge(sample: &Sample, rng: &mut Rng) -> (Vec<u8>, String) {
    let (w, h) = (sample.raw_size.0 as u16, sample.raw_size.1 as u16);
    let big = [
        0xffff,
        0xfff0,
        0x7fff,
        w.saturating_mul(2),
        w.saturating_add(4096),
    ][rng.below(5)];
    let both = rng.below(2) == 0;
    let mut data = sample.data.clone();
    let mut places = 0;
    for to_bytes in [u16::to_le_bytes as fn(u16) -> [u8; 2], u16::to_be_bytes] {
        let (w, h, big) = (to_bytes(w), to_bytes(h), to_bytes(big));
        for i in 0..data.len().saturating_sub(1) {
            if sample.data[i..i + 2] != w {
                continue;
            }
            let from = i.saturating_sub(16);
            let to = (i + 18).min(data.len() - 1);
            if let Some(j) = (from..to).find(|j| sample.data[*j..*j + 2] == h) {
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

fn not_raw(source: &[u8], rng: &mut Rng) -> (Vec<u8>, String) {
    match rng.below(3) {
        0 => {
            // 相机内嵌的 JPEG：从第一个 JPEG 开头起取一段
            let start = source
                .windows(3)
                .position(|w| w == [0xff, 0xd8, 0xff])
                .unwrap_or(0);
            let end = (start + 500_000).min(source.len());
            (source[start..end].to_vec(), "JPEG 内容".into())
        }
        1 => {
            let mut pdf =
                b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec();
            pdf.extend((0..200_000).map(|_| rng.next() as u8));
            pdf.extend(b"\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n");
            (pdf, "PDF 内容".into())
        }
        _ => (
            "这不是照片，只是一段文字。\r\n".repeat(5000).into_bytes(),
            "文本内容".into(),
        ),
    }
}
