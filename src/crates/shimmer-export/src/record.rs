//! 导出设置 → 项目里的导出记录。**只有这一个转换函数**：契约补上缺的字段（设计文档第 9 节）后只改这里。
use crate::{
    job::Exported,
    settings::{ColorSpace, ExportSettings, Format, SizeMode},
};
use sha2::{Digest, Sha256};
use shimmer_contract::{
    CommandError, EditDocument,
    project::{ExportFileFormat, ExportRecord},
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

/// 转成契约的记录。现在的契约记不了这种格式时返回 None（WebP，等契约变更），调用方不写记录。
pub fn to_record(settings: &ExportSettings, done: Done<'_>) -> Option<ExportRecord> {
    let file_format = match settings.format {
        Format::Jpeg => ExportFileFormat::Jpeg,
        Format::Png => ExportFileFormat::Png,
        Format::Tiff => ExportFileFormat::Tiff,
        Format::Webp => return None,
    };
    Some(ExportRecord {
        id: shimmer_io::random_id(),
        photo_id: done.photo_id.to_owned(),
        variant_id: done.variant_id.to_owned(),
        exported_at: done.exported_at,
        path: done.exported.path.as_path().to_string_lossy().into_owned(),
        file_format,
        long_edge: (settings.size.mode != SizeMode::Original).then(|| done.exported.width.max(done.exported.height)),
        quality: settings.lossy_quality(),
        color_space: color_space_name(settings.color_space).to_owned(),
        bit_depth: settings.depth(),
        render_version: RENDER_VERSION.to_string(),
        document_hash: done.document_hash,
        extra: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_contract::project::{ExportLogFile, load_export_log, save_export_log};
    use shimmer_io::ExportDir;

    #[test]
    fn 记录按契约能写能读_webp现在不记() {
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
        let original = make(&s).unwrap();
        assert_eq!((original.long_edge, original.quality, original.bit_depth), (None, None, 16));
        s.size.mode = SizeMode::ShortEdge;
        assert_eq!(make(&s).unwrap().long_edge, Some(2048));
        s.format = Format::Jpeg;
        let jpeg = make(&s).unwrap();
        assert_eq!((jpeg.file_format, jpeg.quality, jpeg.bit_depth), (ExportFileFormat::Jpeg, Some(90), 8));
        s.format = Format::Webp;
        assert!(make(&s).is_none());

        let mut log = ExportLogFile::new();
        log.records.push(original);
        assert_eq!(load_export_log(&save_export_log(&log).unwrap()).unwrap().value, log);
        // 文档变了，哈希就变
        let mut d = EditDocument::new();
        let a = document_hash(&d).unwrap();
        assert_eq!(a, document_hash(&d.clone()).unwrap());
        d.layers.clear();
        assert_ne!(document_hash(&d).ok(), Some(a));
    }
}
