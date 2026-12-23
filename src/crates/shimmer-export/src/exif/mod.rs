//! 拍摄信息（EXIF）：从原文件里读出来、按选项筛一遍、重新写一份。
//!
//! "只保留拍摄参数"用**白名单**：只有清单里的字段、而且类型和长度都对得上才写进新文件，其余一概不带。
//! 位置、相机和镜头的序列号、所有者姓名、缩略图、厂商私有数据块因此都不会漏过去——包括以后才出现的新字段。
pub mod read;

use crate::settings::{ColorSpace, MetadataMode};

/// 标签编号（只列代码里用到名字的）
pub mod tag {
    pub const X_RESOLUTION: u16 = 0x011A;
    pub const Y_RESOLUTION: u16 = 0x011B;
    pub const RESOLUTION_UNIT: u16 = 0x0128;
    pub const ORIENTATION: u16 = 0x0112;
    pub const SOFTWARE: u16 = 0x0131;
    pub const EXIF_IFD: u16 = 0x8769;
    pub const GPS_IFD: u16 = 0x8825;
    pub const EXIF_VERSION: u16 = 0x9000;
    pub const DATE_TIME_ORIGINAL: u16 = 0x9003;
    pub const MAKER_NOTE: u16 = 0x927C;
    pub const COLOR_SPACE: u16 = 0xA001;
    pub const PIXEL_WIDTH: u16 = 0xA002;
    pub const PIXEL_HEIGHT: u16 = 0xA003;
    pub const INTEROP_IFD: u16 = 0xA005;
}

/// 一个字段。数据统一存成小端。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub tag: u16,
    pub kind: u16,
    pub data: Vec<u8>,
}

impl Entry {
    pub const BYTE: u16 = 1;
    pub const ASCII: u16 = 2;
    pub const SHORT: u16 = 3;
    pub const LONG: u16 = 4;
    pub const RATIONAL: u16 = 5;
    pub const UNDEFINED: u16 = 7;
    pub const SRATIONAL: u16 = 10;

    /// 一项占几个字节；不认识的类型为 None
    pub fn unit(kind: u16) -> Option<usize> {
        Some(match kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        })
    }

    pub fn count(&self) -> usize {
        self.data.len() / Self::unit(self.kind).unwrap_or(1)
    }

    pub fn ascii(tag: u16, text: &str) -> Self {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        Self { tag, kind: Self::ASCII, data }
    }
    pub fn short(tag: u16, v: u16) -> Self {
        Self { tag, kind: Self::SHORT, data: v.to_le_bytes().to_vec() }
    }
    pub fn long(tag: u16, v: u32) -> Self {
        Self { tag, kind: Self::LONG, data: v.to_le_bytes().to_vec() }
    }
    pub fn rational(tag: u16, n: u32, d: u32) -> Self {
        Self { tag, kind: Self::RATIONAL, data: [n.to_le_bytes(), d.to_le_bytes()].concat() }
    }

    /// 文字内容（去掉结尾的 0 和空格）
    pub fn text(&self) -> Option<&str> {
        if self.kind != Self::ASCII {
            return None;
        }
        let end = self.data.iter().position(|&b| b == 0).unwrap_or(self.data.len());
        std::str::from_utf8(&self.data[..end]).ok().map(str::trim)
    }
}

/// 三个目录的字段：主目录、拍摄参数、位置。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exif {
    pub ifd0: Vec<Entry>,
    pub exif: Vec<Entry>,
    pub gps: Vec<Entry>,
}

/// 主目录里"全部保留"时带走的：都是描述性的。其余（尺寸、条带、厂商私有等）说的是原文件自己的结构，
/// 抄到新文件里是错的。
const IFD0_ALL: &[u16] = &[
    0x010E, // 图片说明
    0x010F, 0x0110, // 厂商、型号
    0x0132, // 修改时间
    0x013B, // 作者
    0x013C, // 所用电脑
    0x4746, 0x4749, // 星级
    0x8298, // 版权
    0x9C9B, 0x9C9C, 0x9C9D, 0x9C9E, 0x9C9F, // Windows 的标题、备注、作者、关键字、主题
];

/// 主目录里算"拍摄参数"的
const IFD0_SHOOTING: &[u16] = &[0x010F, 0x0110];

/// 拍摄参数的白名单：(标签, 允许的类型, 最多几项)。文字类最多 128 字节。
/// 这里没有、也不得加入：序列号（A431、A435）、所有者（A430）、用户注释（9286）、图片唯一编号（A420）、
/// 厂商私有数据块（927C）、位置。
const SHOOTING: &[(u16, &[u16], usize)] = &[
    (0x829A, &[Entry::RATIONAL], 1), // 快门
    (0x829D, &[Entry::RATIONAL], 1), // 光圈
    (0x8822, &[Entry::SHORT], 1),    // 曝光程序
    (0x8827, &[Entry::SHORT], 3),    // 感光度
    (0x8830, &[Entry::SHORT], 1),    // 感光度类型
    (0x8831, &[Entry::LONG], 1),     // 标准输出感光度
    (0x8832, &[Entry::LONG], 1),     // 推荐曝光指数
    (0x8833, &[Entry::LONG], 1),     // ISO 速度
    (0x9003, &[Entry::ASCII], 20),   // 拍摄时间
    (0x9004, &[Entry::ASCII], 20),   // 数字化时间
    (0x9010, &[Entry::ASCII], 7),    // 时区
    (0x9011, &[Entry::ASCII], 7),
    (0x9012, &[Entry::ASCII], 7),
    (0x9201, &[Entry::SRATIONAL], 1), // 快门（APEX）
    (0x9202, &[Entry::RATIONAL], 1),  // 光圈（APEX）
    (0x9203, &[Entry::SRATIONAL], 1), // 亮度
    (0x9204, &[Entry::SRATIONAL], 1), // 曝光补偿
    (0x9205, &[Entry::RATIONAL], 1),  // 镜头最大光圈
    (0x9206, &[Entry::RATIONAL], 1),  // 对焦距离
    (0x9207, &[Entry::SHORT], 1),     // 测光
    (0x9208, &[Entry::SHORT], 1),     // 光源
    (0x9209, &[Entry::SHORT], 1),     // 闪光灯
    (0x920A, &[Entry::RATIONAL], 1),  // 焦距
    (0x9290, &[Entry::ASCII], 10),    // 秒的小数部分
    (0x9291, &[Entry::ASCII], 10),
    (0x9292, &[Entry::ASCII], 10),
    (0xA20E, &[Entry::RATIONAL], 1), // 焦平面分辨率
    (0xA20F, &[Entry::RATIONAL], 1),
    (0xA210, &[Entry::SHORT], 1),
    (0xA215, &[Entry::RATIONAL], 1),           // 曝光指数
    (0xA217, &[Entry::SHORT], 1),              // 感光方式
    (0xA300, &[Entry::UNDEFINED], 1),          // 来源
    (0xA301, &[Entry::UNDEFINED], 1),          // 场景类型
    (0xA401, &[Entry::SHORT], 1),              // 特殊处理
    (0xA402, &[Entry::SHORT], 1),              // 曝光模式
    (0xA403, &[Entry::SHORT], 1),              // 白平衡
    (0xA404, &[Entry::RATIONAL], 1),           // 数码变焦
    (0xA405, &[Entry::SHORT, Entry::LONG], 1), // 等效焦距
    (0xA406, &[Entry::SHORT], 1),              // 场景
    (0xA407, &[Entry::SHORT], 1),              // 增益
    (0xA408, &[Entry::SHORT], 1),              // 对比度
    (0xA409, &[Entry::SHORT], 1),              // 饱和度
    (0xA40A, &[Entry::SHORT], 1),              // 锐度
    (0xA40C, &[Entry::SHORT], 1),              // 拍摄距离范围
    (0xA432, &[Entry::RATIONAL], 4),           // 镜头规格
    (0xA433, &[Entry::ASCII], 128),            // 镜头厂商
    (0xA434, &[Entry::ASCII], 128),            // 镜头型号
];

/// "全部保留"时，拍摄参数目录里不带的：由我们重写的，或说的是原文件结构的。
/// 厂商私有数据块里的偏移是按原文件的位置写的，挪到新文件里就坏了，所以"全部保留"也不带（设计文档第 6 节）。
const EXIF_SKIP: &[u16] = &[
    tag::EXIF_VERSION,
    tag::MAKER_NOTE,
    tag::COLOR_SPACE,
    tag::PIXEL_WIDTH,
    tag::PIXEL_HEIGHT,
    tag::INTEROP_IFD,
    0x9101, // 各通道的含义
    0x9102, // 每像素压缩后位数
    0xA000, // FlashPix 版本
    0xA20B,
    0xA20C,
    0xA302, // 空间频率响应、彩色滤镜排列
    0xA40B, // 设备设置
];

/// 整份拍摄信息的上限。JPEG 的一段最多 65533 字节，留出余量；四种格式用同一条规则
const MAX_BYTES: usize = 60_000;

/// 新文件自己的信息。
#[derive(Clone, Copy, Debug)]
pub struct NewFile {
    pub width: u32,
    pub height: u32,
    pub color_space: ColorSpace,
    pub ppi: u32,
}

/// 写进文件的软件名和版本
pub fn software() -> String {
    format!("Shimmer {}", env!("CARGO_PKG_VERSION"))
}

fn allowed(e: &Entry, list: &[(u16, &[u16], usize)]) -> bool {
    list.iter().any(|(t, kinds, max)| *t == e.tag && kinds.contains(&e.kind) && (1..=*max).contains(&e.count()))
}

/// 文字只留到第一个 0 为止：有的相机在后面塞别的东西。
/// 不是 UTF-8 的（老软件按 Latin-1、GBK 写的作者、版权）：`raw_text` 为真时原样保留字节，否则不要。
fn tidy(e: &Entry, raw_text: bool) -> Option<Entry> {
    if e.kind != Entry::ASCII {
        return Some(e.clone());
    }
    let mut data = match e.text() {
        Some(t) => t.as_bytes().to_vec(),
        None if raw_text => e.data.split(|&b| b == 0).next()?.trim_ascii().to_vec(),
        None => return None,
    };
    (!data.is_empty()).then(|| {
        data.push(0);
        Entry { data, ..*e }
    })
}

impl Exif {
    /// 按选项生成新文件的拍摄信息。`source` 是从原文件读到的（读不到时给空的）。
    pub fn build(source: &Exif, mode: MetadataMode, new: NewFile) -> Self {
        let mut out = Exif {
            ifd0: vec![
                // 像素已经转正了，不能再带原来的方向
                Entry::short(tag::ORIENTATION, 1),
                Entry::rational(tag::X_RESOLUTION, new.ppi, 1),
                Entry::rational(tag::Y_RESOLUTION, new.ppi, 1),
                Entry::short(tag::RESOLUTION_UNIT, 2),
                Entry::ascii(tag::SOFTWARE, &software()),
            ],
            exif: vec![
                Entry { tag: tag::EXIF_VERSION, kind: Entry::UNDEFINED, data: b"0232".to_vec() },
                // 1 = sRGB，65535 = 其他（以内嵌的色彩配置为准）
                Entry::short(tag::COLOR_SPACE, if new.color_space == ColorSpace::Srgb { 1 } else { 0xFFFF }),
                Entry::long(tag::PIXEL_WIDTH, new.width),
                Entry::long(tag::PIXEL_HEIGHT, new.height),
            ],
            gps: Vec::new(),
        };
        let (ifd0, exif, gps): (Vec<&Entry>, Vec<&Entry>, &[Entry]) = match mode {
            MetadataMode::None => (Vec::new(), Vec::new(), &[]),
            MetadataMode::Shooting => (
                source
                    .ifd0
                    .iter()
                    .filter(|e| IFD0_SHOOTING.contains(&e.tag) && e.kind == Entry::ASCII && e.data.len() <= 128)
                    .collect(),
                source.exif.iter().filter(|e| allowed(e, SHOOTING)).collect(),
                &[],
            ),
            MetadataMode::All => (
                source
                    .ifd0
                    .iter()
                    .filter(|e| {
                        IFD0_ALL.contains(&e.tag) && matches!(e.kind, Entry::BYTE | Entry::ASCII | Entry::SHORT)
                    })
                    .collect(),
                source.exif.iter().filter(|e| !EXIF_SKIP.contains(&e.tag)).collect(),
                &source.gps,
            ),
        };
        let mut room = MAX_BYTES - 512;
        let mut take = |to: &mut Vec<Entry>, from: &mut dyn Iterator<Item = &Entry>| {
            for e in from {
                let Some(e) = tidy(e, mode == MetadataMode::All) else { continue };
                let size = 12 + e.data.len() + e.data.len() % 2;
                // 装不下的（多半是很长的注释）跳过，后面的照样写；同一个标签只写一次
                if size <= room && !to.iter().any(|x| x.tag == e.tag) {
                    room -= size;
                    to.push(e);
                }
            }
        };
        take(&mut out.ifd0, &mut ifd0.into_iter());
        take(&mut out.exif, &mut exif.into_iter());
        take(&mut out.gps, &mut gps.iter());
        for dir in [&mut out.ifd0, &mut out.exif, &mut out.gps] {
            dir.sort_by_key(|e| e.tag);
        }
        out
    }

    /// 一个目录的字节，偏移从 `base` 算起。条目须已按标签排好。
    pub fn directory(entries: &[Entry], base: u32) -> Vec<u8> {
        let mut at = base + 2 + entries.len() as u32 * 12 + 4;
        let mut head = (entries.len() as u16).to_le_bytes().to_vec();
        let mut tail = Vec::new();
        for e in entries {
            head.extend(e.tag.to_le_bytes());
            head.extend(e.kind.to_le_bytes());
            head.extend((e.count() as u32).to_le_bytes());
            if e.data.len() <= 4 {
                let mut inline = [0u8; 4];
                inline[..e.data.len()].copy_from_slice(&e.data);
                head.extend(inline);
            } else {
                head.extend(at.to_le_bytes());
                tail.extend_from_slice(&e.data);
                if e.data.len() % 2 == 1 {
                    tail.push(0);
                }
                at = base + 2 + entries.len() as u32 * 12 + 4 + tail.len() as u32;
            }
        }
        head.extend([0; 4]); // 没有下一个目录
        head.extend(tail);
        head
    }

    /// 完整的一块（TIFF 头 + 三个目录），PNG 的 eXIf、WebP 的 EXIF、JPEG 的 APP1 用。
    pub fn to_block(&self) -> Vec<u8> {
        let mut ifd0 = self.ifd0.clone();
        // 先放占位的指针，长度就定下来了
        ifd0.push(Entry::long(tag::EXIF_IFD, 0));
        if !self.gps.is_empty() {
            ifd0.push(Entry::long(tag::GPS_IFD, 0));
        }
        ifd0.sort_by_key(|e| e.tag);
        let exif_at = 8 + Self::directory(&ifd0, 8).len() as u32;
        let exif = Self::directory(&self.exif, exif_at);
        let gps_at = exif_at + exif.len() as u32;
        for e in &mut ifd0 {
            match e.tag {
                tag::EXIF_IFD => e.data = exif_at.to_le_bytes().to_vec(),
                tag::GPS_IFD => e.data = gps_at.to_le_bytes().to_vec(),
                _ => {}
            }
        }
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        out.extend(Self::directory(&ifd0, 8));
        out.extend(exif);
        if !self.gps.is_empty() {
            out.extend(Self::directory(&self.gps, gps_at));
        }
        out
    }

    /// 拍摄日期 `YYYYMMDD`；没有或不像日期时为 None
    pub fn capture_date(&self) -> Option<String> {
        let e = self.exif.iter().find(|e| e.tag == tag::DATE_TIME_ORIGINAL)?;
        let t = e.text()?.as_bytes();
        let digits: String = t.get(..10)?.iter().filter(|b| b.is_ascii_digit()).map(|&b| b as char).collect();
        (digits.len() == 8 && digits != "00000000").then_some(digits)
    }
}
