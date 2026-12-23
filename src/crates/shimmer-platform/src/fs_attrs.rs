//! 文件夹有没有被系统标成隐藏。
//!
//! 应用启动时把 [`is_hidden`] 装进 `shimmer_io::FsConfig::hidden_attribute`，扫描照片文件夹时据此不列出隐藏的子文件夹
//! （UI-20261216-02 变更单 2）。名字以 `.` 开头的由访问层自己判断，两个平台一样，不在这里。
use shimmer_io::backend::EntryMetadata;

/// Windows：带"隐藏"属性。属性随列目录一起拿到，这里只看，不碰磁盘。
#[cfg(windows)]
pub fn is_hidden(m: &EntryMetadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

/// 别的系统：总是"没有"。macOS 访达里的隐藏标记（`UF_HIDDEN`）不在变更单 2 的范围内，没有处理。
#[cfg(not(windows))]
pub fn is_hidden(_: &EntryMetadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::{EntryKind, Fs, FsConfig, ScanOptions, SourcePath};
    use std::path::Path;

    #[test]
    #[cfg_attr(not(windows), ignore = "只有 Windows 有这个属性")]
    fn 带隐藏属性的文件夹不列成子文件夹_隐藏的照片照旧_直接扫描照常() {
        let dir = std::env::var_os("SHIMMER_TEST_TMP")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("shimmer-platform-hidden-{}", shimmer_io::random_id()));
        let hidden = dir.join("藏起来的");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::create_dir(dir.join("a")).unwrap();
        std::fs::write(hidden.join("y.jpg"), b"y").unwrap();
        std::fs::write(dir.join("x.jpg"), b"x").unwrap();
        let fs = Fs::new(FsConfig { hidden_attribute: Some(is_hidden), ..FsConfig::default() });
        // 子文件夹的名字、照片的名字
        let list = |d: &Path| {
            let (entries, _) = fs.scan_folder(&SourcePath::new(d), ScanOptions::default()).collect().unwrap();
            let (folders, files): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.kind == EntryKind::Folder);
            let names = |v: Vec<shimmer_io::ScanEntry>| {
                let mut n: Vec<_> = v.into_iter().map(|e| e.name).collect();
                n.sort();
                n
            };
            (names(folders), names(files))
        };
        assert_eq!(list(&dir).0, ["a", "藏起来的"], "设属性之前两个都列出");
        for p in [&hidden, &dir.join("x.jpg")] {
            assert!(std::process::Command::new("attrib").arg("+h").arg(p).status().unwrap().success());
        }
        assert_eq!(list(&dir), (vec!["a".to_owned()], vec!["x.jpg".to_owned()]));
        assert_eq!(list(&hidden).1, ["y.jpg"], "自己直接选它照常");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
