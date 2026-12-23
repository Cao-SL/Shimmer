//! 导出记录（变更单 2）：旧记录照常读写、新字段读写往返、不认识的值和字段原样保留、取值检查。

use crate::common::example;
use serde_json::{Value, json};
use shimmer_contract::project::{
    ExportCompression, ExportFileFormat, ExportMetadata, ExportSharpenLevel, ExportSharpenMedium, ExportSizeMode,
    load_export_log, save_export_log,
};
use shimmer_contract::{Access, ErrorCode};

/// 变更单 2 之前写出的文件：JPEG 按长边、PNG 原尺寸各一条，只有原来的字段。写死在这里，不随示例变。
const OLD: &str = r#"{
  "format": "shimmer.exports",
  "formatVersion": "1.0",
  "records": [
    {
      "id": "e1",
      "photoId": "p1",
      "variantId": "v2",
      "exportedAt": "2026-12-16T09:15:00Z",
      "path": "D:\\导出\\a.jpg",
      "fileFormat": "jpeg",
      "longEdge": 2560,
      "quality": 90,
      "colorSpace": "sRGB",
      "bitDepth": 8,
      "renderVersion": "1",
      "documentHash": "sha256:fcde2b2edba56bf408601fb721fe9b5c338d10ee429ea04fae5511b68fbf8fb9"
    },
    {
      "id": "e2",
      "photoId": "p1",
      "variantId": "v1",
      "exportedAt": "2026-12-16T09:16:00Z",
      "path": "D:\\导出\\a.png",
      "fileFormat": "png",
      "colorSpace": "Display P3",
      "bitDepth": 16,
      "renderVersion": "1"
    }
  ]
}
"#;

/// 十个新字段，各给一个合法值。
fn new_fields() -> Value {
    json!({
        "width": 1620, "height": 1080, "sizeMode": "shortEdge", "sizeValue": 1080, "enlarge": true,
        "sharpenLevel": "high", "sharpenMedium": "print", "metadata": "shooting", "lossless": false,
        "compression": "deflate"
    })
}

/// 旧文件的第一条记录加上（或改成）给定的字段。
fn with(fields: &Value) -> Value {
    let mut v: Value = serde_json::from_str(OLD).unwrap();
    for (k, x) in fields.as_object().unwrap() {
        v["records"][0][k] = x.clone();
    }
    v
}

fn roundtrip(text: &str) -> String {
    let loaded = load_export_log(text).unwrap();
    assert_eq!(loaded.access, Access::Editable);
    save_export_log(&loaded.value).unwrap()
}

#[test]
fn 旧记录读入再写出逐字节不变() {
    assert_eq!(roundtrip(OLD), OLD);
    let log = load_export_log(OLD).unwrap().value;
    assert!(log.upgraded_from.is_empty(), "旧记录不用升级");
    for r in &log.records {
        assert!(r.extra.is_empty());
        // 省略就是省略，不当成某个默认值。
        assert_eq!((r.width, r.height, r.size_value, r.enlarge, r.lossless), (None, None, None, None, None));
        assert_eq!((&r.size_mode, &r.compression, &r.metadata), (&None, &None, &None));
        assert_eq!((&r.sharpen_level, &r.sharpen_medium), (&None, &None));
    }
}

#[test]
fn 新字段读写往返() {
    let original = with(&new_fields());
    let log = load_export_log(&original.to_string()).unwrap().value;
    let r = &log.records[0];
    assert!(r.extra.is_empty(), "新字段应进各自的位置：{:?}", r.extra);
    assert_eq!((r.width, r.height, r.size_value), (Some(1620), Some(1080), Some(1080)));
    assert_eq!((r.enlarge, r.lossless), (Some(true), Some(false)));
    assert_eq!(r.size_mode, Some(ExportSizeMode::ShortEdge));
    assert_eq!(r.sharpen_level, Some(ExportSharpenLevel::High));
    assert_eq!(r.sharpen_medium, Some(ExportSharpenMedium::Print));
    assert_eq!(r.metadata, Some(ExportMetadata::Shooting));
    assert_eq!(r.compression, Some(ExportCompression::Deflate));
    let saved = save_export_log(&log).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&saved).unwrap(), original);
    assert_eq!(roundtrip(&saved), saved);

    // 每个字段单独出现：只写出它自己，不带出别的字段。
    for (k, x) in new_fields().as_object().unwrap() {
        let original = with(&json!({ k: x }));
        let saved: Value = serde_json::from_str(&roundtrip(&original.to_string())).unwrap();
        assert_eq!(saved, original, "{k}");
    }
    // 写明的 false 也照写，与省略区分开。
    let original = with(&json!({ "enlarge": false }));
    assert_eq!(serde_json::from_str::<Value>(&roundtrip(&original.to_string())).unwrap(), original);
}

#[test]
fn 各枚举的取值与变更单一致且不认识的值原样保留() {
    let fields: [(&str, &[&str], &[&str]); 6] = [
        ("fileFormat", ExportFileFormat::KNOWN, &["jpeg", "png", "tiff", "webp"]),
        ("sizeMode", ExportSizeMode::KNOWN, &["original", "longEdge", "shortEdge", "percent"]),
        ("sharpenLevel", ExportSharpenLevel::KNOWN, &["off", "low", "medium", "high"]),
        ("sharpenMedium", ExportSharpenMedium::KNOWN, &["screen", "print"]),
        ("metadata", ExportMetadata::KNOWN, &["all", "shooting", "none"]),
        ("compression", ExportCompression::KNOWN, &["none", "deflate"]),
    ];
    for (field, known, want) in fields {
        assert_eq!(known, want, "{field}");
        for value in want.iter().copied().chain(["futureValue", "WebP"]) {
            let original = with(&json!({ field: value }));
            let saved: Value = serde_json::from_str(&roundtrip(&original.to_string())).unwrap();
            assert_eq!(saved, original, "{field} = {value}");
        }
    }
    let log = load_export_log(&with(&json!({ "fileFormat": "avif", "metadata": "gpsOnly" })).to_string()).unwrap();
    assert_eq!(log.value.records[0].file_format, ExportFileFormat::Unknown("avif".into()));
    assert_eq!(log.value.records[0].metadata, Some(ExportMetadata::Unknown("gpsOnly".into())));
}

#[test]
fn 不认识的字段与新字段并存时照旧保留() {
    let mut fields = new_fields();
    fields["futureField"] = json!({ "a": [1, 2], "b": null });
    fields["sizeModeV2"] = json!("fit");
    let original = with(&fields);
    let log = load_export_log(&original.to_string()).unwrap().value;
    assert_eq!(log.records[0].extra.keys().collect::<Vec<_>>(), ["futureField", "sizeModeV2"]);
    assert_eq!(serde_json::from_str::<Value>(&save_export_log(&log).unwrap()).unwrap(), original);
}

#[test]
fn 宽高和质量超出范围时报错并指出字段() {
    for (field, value) in [("width", 0), ("height", 0), ("quality", 0), ("quality", 101)] {
        let err = load_export_log(&with(&json!({ field: value })).to_string()).unwrap_err();
        assert_eq!((err.code, err.field), (ErrorCode::InvalidValue, Some(format!("records[0].{field}"))), "{value}");
    }
    for (field, value) in [("width", 1), ("height", 1), ("quality", 1), ("quality", 100)] {
        load_export_log(&with(&json!({ field: value })).to_string()).unwrap_or_else(|e| panic!("{field}={value}：{e}"));
    }
    // 写出时同样检查。
    let mut log = load_export_log(OLD).unwrap().value;
    log.records[1].width = Some(0);
    assert_eq!(save_export_log(&log).unwrap_err().field.as_deref(), Some("records[1].width"));
}

#[test]
fn 示例里旧记录和带新字段的记录各一条() {
    let log = load_export_log(&example("project/trip.shimmer/exports.json")).unwrap().value;
    let [old, new] = log.records.as_slice() else { panic!("示例应有两条记录") };
    assert_eq!((&old.file_format, &old.size_mode, old.width), (&ExportFileFormat::Jpeg, &None, None));
    assert_eq!((&new.file_format, new.width, new.height), (&ExportFileFormat::Webp, Some(1620), Some(1080)));
}
