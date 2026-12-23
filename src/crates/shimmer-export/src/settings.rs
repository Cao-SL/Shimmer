//! 导出设置，以及由它算出的目标尺寸、体积估算。
//!
//! 这份结构会存进本机设置（"上一次的导出设置"），所以带版本号，不认识的字段原样留着。
use crate::error::{ExportError, Reason, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use shimmer_core::output::OutputSpace;

/// 设置的版本。
pub const SETTINGS_VERSION: u32 = 1;
/// 输出像素数的上限：放大时也不超过它。经典 TIFF 的偏移是 32 位，16 位 RGB 到这里约 2.4 GB，还放得下
pub const MAX_OUTPUT_PIXELS: u64 = 400_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Jpeg,
    Png,
    Tiff,
    Webp,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Jpeg, Format::Png, Format::Tiff, Format::Webp];

    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png => "png",
            Format::Tiff => "tif",
            Format::Webp => "webp",
        }
    }

    /// 单边最多多少像素
    pub fn max_edge(self) -> u32 {
        match self {
            Format::Jpeg => 65_535,
            Format::Webp => 16_383,
            Format::Png | Format::Tiff => i32::MAX as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorSpace {
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProPhotoRgb,
}

impl ColorSpace {
    pub const ALL: [ColorSpace; 4] =
        [ColorSpace::Srgb, ColorSpace::DisplayP3, ColorSpace::AdobeRgb, ColorSpace::ProPhotoRgb];

    pub fn output(self) -> OutputSpace {
        match self {
            ColorSpace::Srgb => OutputSpace::Srgb,
            ColorSpace::DisplayP3 => OutputSpace::DisplayP3,
            ColorSpace::AdobeRgb => OutputSpace::AdobeRgb,
            ColorSpace::ProPhotoRgb => OutputSpace::ProPhoto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SizeMode {
    Original,
    LongEdge,
    ShortEdge,
    Percent,
}

/// 目标尺寸。`value` 是像素数或百分比，看 `mode`；原始尺寸时不用它。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Size {
    pub mode: SizeMode,
    pub value: u32,
    /// 允许放大超过原始尺寸
    pub enlarge: bool,
}

impl Default for Size {
    fn default() -> Self {
        Self { mode: SizeMode::Original, value: 2048, enlarge: false }
    }
}

/// a·n/d 四舍五入，至少 1
fn scale(a: u32, n: u32, d: u32) -> u64 {
    ((u64::from(a) * u64::from(n) + u64::from(d) / 2) / u64::from(d)).max(1)
}

impl Size {
    /// 由修好的照片的尺寸算出导出的尺寸。整数运算，两个平台结果相同。
    pub fn target(self, width: u32, height: u32) -> Result<(u32, u32)> {
        let (long, short) = (width.max(height), width.min(height));
        let (n, d) = match self.mode {
            SizeMode::Original => (1, 1),
            SizeMode::LongEdge => (self.value, long),
            SizeMode::ShortEdge => (self.value, short),
            SizeMode::Percent => (self.value, 100),
        };
        if n == 0 || d == 0 {
            return Err(ExportError::new(Reason::TooLarge, "目标尺寸是 0"));
        }
        if n == d || (n > d && !self.enlarge) {
            return Ok((width, height));
        }
        let (w, h) = (scale(width, n, d), scale(height, n, d));
        if w * h > MAX_OUTPUT_PIXELS || w.max(h) > u64::from(u32::MAX) {
            return Err(ExportError::new(Reason::TooLarge, format!("目标尺寸 {w}x{h} 太大")));
        }
        Ok((w as u32, h as u32))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharpenLevel {
    Off,
    Low,
    Medium,
    High,
}

/// 成片给谁看：屏幕，还是打印。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Medium {
    Screen,
    Print,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Sharpen {
    pub level: SharpenLevel,
    pub medium: Medium,
}

impl Default for Sharpen {
    fn default() -> Self {
        Self { level: SharpenLevel::Low, medium: Medium::Screen }
    }
}

/// 拍摄信息怎么处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetadataMode {
    /// 全部保留
    All,
    /// 只保留拍摄参数（白名单），没有位置、序列号、姓名、缩略图
    Shooting,
    /// 全部去掉（只写软件名和版本）
    None,
}

/// 导出设置。各种格式的选项都留着，切换格式再切回来时不丢。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportSettings {
    pub version: u32,
    pub format: Format,
    /// 1～100，JPEG 和有损 WebP 用
    pub quality: u8,
    /// 8 或 16，PNG 和 TIFF 用；JPEG、WebP 固定 8 位
    pub bit_depth: u8,
    /// TIFF 用无损压缩
    pub tiff_compress: bool,
    pub webp_lossless: bool,
    pub color_space: ColorSpace,
    pub size: Size,
    pub sharpen: Sharpen,
    pub metadata: MetadataMode,
    /// 文件名模板，不含扩展名（见 `name.rs`）
    pub name_template: String,
    /// 不认识的字段（新版本写的），原样带着
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            format: Format::Jpeg,
            quality: 90,
            bit_depth: 8,
            tiff_compress: true,
            webp_lossless: false,
            color_space: ColorSpace::Srgb,
            size: Size::default(),
            sharpen: Sharpen::default(),
            metadata: MetadataMode::Shooting,
            name_template: crate::name::DEFAULT_TEMPLATE.into(),
            extra: Map::new(),
        }
    }
}

impl ExportSettings {
    /// 实际写进文件的位深
    pub fn depth(&self) -> u8 {
        match self.format {
            Format::Png | Format::Tiff if self.bit_depth == 16 => 16,
            _ => 8,
        }
    }

    /// 有损格式的质量；无损时没有
    pub fn lossy_quality(&self) -> Option<u8> {
        match self.format {
            Format::Jpeg => Some(self.quality.clamp(1, 100)),
            Format::Webp if !self.webp_lossless => Some(self.quality.clamp(1, 100)),
            _ => None,
        }
    }

    /// 目标尺寸，并核对格式的上限
    pub fn target_size(&self, width: u32, height: u32) -> Result<(u32, u32)> {
        let (w, h) = self.size.target(width, height)?;
        if w.max(h) > self.format.max_edge() {
            return Err(ExportError::new(
                Reason::TooLarge,
                format!("{w}x{h} 超过 {:?} 单边 {} 的上限", self.format, self.format.max_edge()),
            ));
        }
        Ok((w, h))
    }

    /// 估算文件大小（字节）。不压缩的 TIFF 是准数；其余是经验值，只用来提前提醒。
    ///
    /// 有损格式按每像素字节数算：体积随量化步长的 0.585 次方下降（步长减半，体积约 1.5 倍），质量 90 起
    /// JPEG 存完整色差，再乘 1.3。对 7 张样张、质量 60～95，估算是实际的 0.68～2.2 倍，多数略偏大
    /// （设计文档 5.3）；画面里细节越多，实际越大。
    pub fn estimate_bytes(&self, width: u32, height: u32) -> SizeEstimate {
        let raw = u64::from(width) * u64::from(height) * 3 * u64::from(self.depth() / 8);
        let exact = self.format == Format::Tiff && !self.tiff_compress;
        let bytes = match self.lossy_quality() {
            Some(q) => {
                let step = f64::from(crate::encode::quant_percent(q)).max(2.0) / 100.0;
                let kind = match self.format {
                    // WebP 同一质量数字下比 JPEG 小；只有一张样张的数据
                    Format::Webp => 0.75,
                    _ if crate::encode::full_chroma(q) => 1.3,
                    _ => 1.0,
                };
                (raw as f64 / 3.0 * 0.1 * step.powf(-0.585) * kind) as u64
            }
            None => raw,
        };
        SizeEstimate { bytes: bytes + 64 * 1024, exact }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeEstimate {
    pub bytes: u64,
    /// 至少要这么多，空间不够就一定失败
    pub exact: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(mode: SizeMode, value: u32, enlarge: bool, w: u32, h: u32) -> (u32, u32) {
        Size { mode, value, enlarge }.target(w, h).unwrap()
    }

    #[test]
    fn 尺寸计算_含奇数和极端长宽比() {
        use SizeMode::*;
        assert_eq!(size(Original, 0, false, 7008, 4672), (7008, 4672));
        assert_eq!(size(LongEdge, 2048, false, 7008, 4672), (2048, 1365));
        assert_eq!(size(LongEdge, 2048, false, 4672, 7008), (1365, 2048));
        assert_eq!(size(ShortEdge, 1080, false, 7008, 4672), (1620, 1080));
        assert_eq!(size(Percent, 50, false, 7009, 4673), (3505, 2337));
        assert_eq!(size(Percent, 33, false, 3, 1), (1, 1));
        // 极端长宽比：短边不会变成 0
        assert_eq!(size(LongEdge, 100, false, 30_000, 1), (100, 1));
        assert_eq!(size(ShortEdge, 10, false, 30_001, 33), (9091, 10));
        assert_eq!(size(LongEdge, 1, false, 1, 1), (1, 1));
        // 默认不放大
        for (m, v) in [(LongEdge, 9000), (ShortEdge, 9000), (Percent, 200)] {
            assert_eq!(size(m, v, false, 301, 201), (301, 201), "{m:?}");
        }
        assert_eq!(size(Percent, 200, true, 301, 201), (602, 402));
        assert_eq!(size(LongEdge, 602, true, 301, 201), (602, 402));
        assert_eq!(size(ShortEdge, 402, true, 201, 301), (402, 602));
    }

    #[test]
    fn 尺寸不合法或太大时报错() {
        let t = |mode, value| Size { mode, value, enlarge: true }.target(6000, 4000).unwrap_err().reason;
        assert_eq!(t(SizeMode::LongEdge, 0), Reason::TooLarge);
        assert_eq!(t(SizeMode::Percent, 1000), Reason::TooLarge);
        assert_eq!(t(SizeMode::LongEdge, u32::MAX), Reason::TooLarge);
        let s = ExportSettings { format: Format::Webp, ..Default::default() };
        assert_eq!(s.target_size(16_383, 100).unwrap(), (16_383, 100));
        assert_eq!(s.target_size(16_384, 100).unwrap_err().reason, Reason::TooLarge);
        let s = ExportSettings { format: Format::Jpeg, ..s };
        assert_eq!(s.target_size(65_535, 100).unwrap(), (65_535, 100));
        assert_eq!(s.target_size(65_536, 100).unwrap_err().reason, Reason::TooLarge);
    }

    #[test]
    fn 设置能往返_缺的取默认_不认识的留着() {
        let s: ExportSettings =
            serde_json::from_str(r#"{"version":1,"format":"tiff","bitDepth":16,"futureOption":{"a":1}}"#).unwrap();
        assert_eq!((s.format, s.depth(), s.quality), (Format::Tiff, 16, 90));
        let back = serde_json::to_value(&s).unwrap();
        assert_eq!(back["futureOption"]["a"], 1);
        assert_eq!(back["metadata"], "shooting");
        assert_eq!(serde_json::from_value::<ExportSettings>(back).unwrap(), s);
    }

    #[test]
    fn jpeg_的体积估算与样张差不太多() {
        // (质量, 样张里每像素最少、最多多少字节)，来自设计文档 5.3 的 7 张
        for (quality, least, most) in [(60, 0.052, 0.160), (80, 0.083, 0.243), (90, 0.179, 0.488), (95, 0.290, 0.715)] {
            let s = ExportSettings { quality, ..Default::default() };
            let per_pixel = s.estimate_bytes(7028, 4688).bytes as f64 / (7028.0 * 4688.0);
            assert!((least..=2.3 * least).contains(&per_pixel), "质量 {quality}：{per_pixel}");
            assert!(per_pixel >= 0.65 * most, "质量 {quality}：{per_pixel}");
        }
        // 质量越高越大，极端的质量也给得出数
        let all: Vec<u64> = (1..=100)
            .map(|quality| ExportSettings { quality, ..Default::default() }.estimate_bytes(6000, 4000).bytes)
            .collect();
        assert!(all.is_sorted() && all[0] > 0 && all[99] < 6000 * 4000 * 3);
    }

    #[test]
    fn 位深和质量按格式取() {
        let mut s = ExportSettings { bit_depth: 16, ..Default::default() };
        assert_eq!((s.depth(), s.lossy_quality()), (8, Some(90)));
        s.format = Format::Png;
        assert_eq!((s.depth(), s.lossy_quality()), (16, None));
        s.format = Format::Webp;
        assert_eq!((s.depth(), s.lossy_quality()), (8, Some(90)));
        s.webp_lossless = true;
        assert_eq!(s.lossy_quality(), None);
    }
}
