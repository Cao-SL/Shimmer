//! 导出设置 → 项目里的导出记录。**只有这一个转换函数**；每个字段怎么填见设计文档第 9 节。
use crate::{
    job::Exported,
    settings::{ColorSpace, ExportSettings, Format, Medium, MetadataMode, SharpenLevel, SizeMode},
};
use sha2::{Digest, Sha256};
use shimmer_contract::{
    CommandError, EditDocument,
    project::{
        ExportCompression, ExportFileFormat, ExportMetadata, ExportRecord, ExportSharpenLevel, ExportSharpenMedium,
        ExportSizeMode,
    },
    save_edit_document,
};
use shimmer_core::RENDER_VERSION;

/// 编辑文档的哈希，记在导出记录里，用来看导出之后有没有再改过。
pub fn document_hash(doc: &EditDocument) -> Result<String, CommandError> {
    let text = save_edit_document(doc)?;
    let hex: String = Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("sha256:{hex}"))
}

/// 色彩空间在记录里的名字
pub fn color_space_name(c: ColorSpace) -> &'static str {
    match c {
        ColorSpace::Srgb => "sRGB",
        ColorSpace::DisplayP3 => "Display P3",
        ColorSpace::AdobeRgb => "Adobe RGB",
        ColorSpace::ProPhotoRgb => "ProPhoto RGB",
    }
}

/// 一次成功的导出。
pub struct Done<'a> {
    pub photo_id: &'a str,
    pub variant_id: &'a str,
    pub document_hash: Option<String>,
    pub exported_at: String,
    pub exported: &'a Exported,
}

/// 转成契约的记录。对这次导出没有意义的字段不写。
pub fn to_record(settings: &ExportSettings, done: Done<'_>) -> ExportRecord {
    let file_format = match settings.format {
        Format::Jpeg => ExportFileFormat::Jpeg,
        Format::Png => ExportFileFormat::Png,
        Format::Tiff => ExportFileFormat::Tiff,
        Format::Webp => ExportFileFormat::Webp,
    };
    let size_mode = match settings.size.mode {
        SizeMode::Original => ExportSizeMode::Original,
        SizeMode::LongEdge => ExportSizeMode::LongEdge,
        SizeMode::ShortEdge => ExportSizeMode::ShortEdge,
        SizeMode::Percent => ExportSizeMode::Percent,
    };
    let sharpen_level = match settings.sharpen.level {
        SharpenLevel::Off => ExportSharpenLevel::Off,
        SharpenLevel::Low => ExportSharpenLevel::Low,
        SharpenLevel::Medium => ExportSharpenLevel::Medium,
        SharpenLevel::High => ExportSharpenLevel::High,
    };
    let sharpen_medium = match settings.sharpen.medium {
        Medium::Screen => ExportSharpenMedium::Screen,
        Medium::Print => ExportSharpenMedium::Print,
    };
    let metadata = match settings.metadata {
        MetadataMode::All => ExportMetadata::All,
        MetadataMode::Shooting => ExportMetadata::Shooting,
        MetadataMode::None => ExportMetadata::None,
    };
    let compression = if settings.tiff_compress { ExportCompression::Deflate } else { ExportCompression::None };
    let resized = settings.size.mode != SizeMode::Original;
    ExportRecord {
        id: shimmer_io::random_id(),
        photo_id: done.photo_id.to_owned(),
        variant_id: done.variant_id.to_owned(),
        exported_at: done.exported_at,
        path: done.exported.path.as_path().to_string_lossy().into_owned(),
        file_format,
        width: Some(done.exported.width),
        height: Some(done.exported.height),
        size_mode: Some(size_mode),
        size_value: resized.then_some(settings.size.value),
        // 按别的方式缩放也写成片的长边：只认这个字段的读取方仍看得懂
        long_edge: resized.then(|| done.exported.width.max(done.exported.height)),
        enlarge: Some(settings.size.enlarge),
        quality: settings.lossy_quality(),
        lossless: (settings.format == Format::Webp).then_some(settings.webp_lossless),
        compression: (settings.format == Format::Tiff).then_some(compression),
        sharpen_level: Some(sharpen_level),
        sharpen_medium: (settings.sharpen.level != SharpenLevel::Off).then_some(sharpen_medium),
        metadata: Some(metadata),
        color_space: color_space_name(settings.color_space).to_owned(),
        bit_depth: settings.depth(),
        render_version: RENDER_VERSION.to_string(),
        document_hash: done.document_hash,
        extra: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_contract::project::{ExportLogFile, load_export_log, save_export_log};
    use shimmer_io::ExportDir;

    #[test]
    fn 记录按契约能写能读_webp也记() {
        let exported =
            Exported { path: ExportDir::new("out").file("a.tif").unwrap(), width: 1365, height: 2048, bytes: 1 };
        let make = |s: &ExportSettings| {
            to_record(
                s,
                Done {
                    photo_id: "p1",
                    variant_id: "v1",
                    document_hash: Some(document_hash(&EditDocument::new()).unwrap()),
                    exported_at: "2026-12-16T00:00:00Z".into(),
                    exported: &exported,
                },
            )
        };
        let mut s = ExportSettings { format: Format::Tiff, bit_depth: 16, ..Default::default() };
        s.color_space = ColorSpace::ProPhotoRgb;
        s.tiff_compress = false;
        let tiff = make(&s);
        assert_eq!((tiff.long_edge, tiff.quality, tiff.bit_depth), (None, None, 16));
        assert_eq!((tiff.width, tiff.height), (Some(1365), Some(2048)));
        assert_eq!((&tiff.size_mode, tiff.size_value), (&Some(ExportSizeMode::Original), None), "原尺寸不写数值");
        assert_eq!((&tiff.compression, tiff.lossless), (&Some(ExportCompression::None), None));
        assert_eq!(tiff.sharpen_medium, Some(ExportSharpenMedium::Screen));

        s.size = crate::settings::Size { mode: SizeMode::ShortEdge, value: 1365, enlarge: true };
        s.sharpen.level = SharpenLevel::Off;
        s.metadata = MetadataMode::None;
        s.format = Format::Jpeg;
        let jpeg = make(&s);
        assert_eq!((&jpeg.file_format, jpeg.quality, jpeg.bit_depth), (&ExportFileFormat::Jpeg, Some(90), 8));
        assert_eq!((jpeg.long_edge, jpeg.size_value, jpeg.enlarge), (Some(2048), Some(1365), Some(true)));
        assert_eq!((&jpeg.sharpen_level, &jpeg.sharpen_medium), (&Some(ExportSharpenLevel::Off), &None));
        assert_eq!((jpeg.lossless, &jpeg.compression), (None, &None), "只对别的格式有意义的不写");
        assert_eq!(jpeg.metadata, Some(ExportMetadata::None));

        s.format = Format::Webp;
        let webp = make(&s);
        assert_eq!((&webp.file_format, webp.quality, webp.lossless), (&ExportFileFormat::Webp, Some(90), Some(false)));
        s.webp_lossless = true;
        assert_eq!((make(&s).quality, make(&s).lossless), (None, Some(true)));

        let mut log = ExportLogFile::new();
        log.records.extend([tiff, jpeg, webp]);
        assert_eq!(load_export_log(&save_export_log(&log).unwrap()).unwrap().value, log);
        // 文档变了，哈希就变
        let mut d = EditDocument::new();
        let a = document_hash(&d).unwrap();
        assert_eq!(a, document_hash(&d.clone()).unwrap());
        d.layers.clear();
        assert_ne!(document_hash(&d).ok(), Some(a));
    }
}
