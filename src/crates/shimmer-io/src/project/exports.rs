//! 项目里的导出记录 `exports.json`（N09，`IO-20261216-03`）：追加一条、读出全部。
//!
//! 每次追加都重新读一遍再原子地写回：导出不频繁，这样不用在内存里另存一份，也不会盖掉文件里
//! 不认识的字段。文件来自更新版本或读不懂时**不写**，把原因告诉调用方；成片已经导出成功，不受影响。
use super::{CLOSED_MESSAGE, MAX_JSON_BYTES, Project, ProjectError, ProjectErrorCode, Shared, lock};
use crate::{ErrorKind, Opts};
use shimmer_contract::{
    Access,
    error::ErrorCode,
    project::{self as pf, ExportLogFile, ExportRecord, layout},
};

fn load(sh: &Shared) -> Result<(ExportLogFile, Access), ProjectError> {
    let p = sh.root.join(layout::EXPORTS_FILE).map_err(|e| ProjectError::io(&e))?;
    let bytes = match sh.lib.fs.read_all(&p, MAX_JSON_BYTES, Opts::default()).wait() {
        Ok(b) => b,
        // 早先建的项目可能没有这个文件
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((ExportLogFile::new(), Access::Editable)),
        Err(e) => return Err(ProjectError::io(&e)),
    };
    let unreadable = |m: String| ProjectError::new(ProjectErrorCode::InvalidValue, m);
    let text = String::from_utf8(bytes).map_err(|_| unreadable("导出记录不是 UTF-8 文本，没有改动它".into()))?;
    match pf::load_export_log(&text) {
        Ok(l) => Ok((l.value, l.access)),
        Err(e) if e.code == ErrorCode::UnsupportedVersion => Err(ProjectError::new(
            ProjectErrorCode::ReadOnly,
            format!("导出记录来自更新版本的浮光，本程序读不懂，没有改动它（{}）", e.message),
        )),
        Err(e) => Err(unreadable(format!("导出记录损坏或不符合格式，没有改动它（{}）", e.message))),
    }
}

impl Project {
    /// 全部导出记录，按导出的先后。
    pub fn export_log(&self) -> Result<ExportLogFile, ProjectError> {
        load(&self.shared).map(|(f, _)| f)
    }

    /// 追加一条导出记录，写到磁盘才返回。会读写磁盘，不要在界面线程上调用。
    pub fn add_export_record(&self, record: ExportRecord) -> Result<(), ProjectError> {
        let sh = &self.shared;
        if let Some(r) = sh.read_only.as_ref().filter(|_| sh.locked_out()) {
            return Err(ProjectError::new(ProjectErrorCode::ReadOnly, r.message.clone()));
        }
        // 与自动保存共用一把锁：一次只写一份，两次追加也不会互相丢
        let _order = lock(&sh.save_lock);
        // 关闭先立标志、再等这把锁写最后一遍：到这里还没立，这一条就赶在关之前写完；立了就不写，
        // 项目锁可能已经放掉、别的程序在用
        if sh.closing() {
            return Err(ProjectError::new(ProjectErrorCode::ReadOnly, CLOSED_MESSAGE));
        }
        let (mut file, access) = load(sh)?;
        if let Access::ReadOnly { message, .. } = access {
            return Err(ProjectError::new(ProjectErrorCode::ReadOnly, message));
        }
        file.records.push(record);
        let text = pf::save_export_log(&file).map_err(|e| {
            ProjectError::new(ProjectErrorCode::InvalidValue, format!("导出记录不合格式：{}", e.message))
        })?;
        let p = sh.root.join(layout::EXPORTS_FILE).map_err(|e| ProjectError::io(&e))?;
        sh.lib.fs.write_atomic(&p, text.into_bytes(), Opts::default()).wait().map_err(|e| ProjectError::io(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Fs, FsConfig, Library, LibraryConfig, SourcePath};
    use shimmer_contract::project::{ExportFileFormat, ExportMetadata, ExportSharpenLevel, ExportSizeMode};
    use std::path::PathBuf;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn setup() -> (Dir, Library, SourcePath) {
        let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = Dir(base.join(format!("shimmer-exportlog-{}", crate::random_id())));
        std::fs::create_dir_all(d.0.join("photos")).unwrap();
        let lib = Library::new(Fs::new(FsConfig::default()), LibraryConfig::new(d.0.join("projects"), "test"));
        let photos = SourcePath::new(d.0.join("photos"));
        (d, lib, photos)
    }

    /// 从外面改这个文件：写在旁边再换上去，换成了才返回。
    /// 直接就地改写的话，Windows 上系统（多半是实时扫描）有时会占住它零点几秒到几秒，紧接着的追加重试约 0.3 秒就放弃，
    /// 排在后面的几条也跟着失败，测到的就不是"同时追加不丢"了
    fn replace_outside(file: &std::path::Path, text: &str) {
        let beside = file.with_extension("outside");
        std::fs::write(&beside, text).unwrap();
        let started = std::time::Instant::now();
        while let Err(e) = std::fs::rename(&beside, file) {
            assert!(started.elapsed().as_secs() < 30, "一直换不上去：{e}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn record(n: u32) -> ExportRecord {
        ExportRecord {
            id: format!("r{n}"),
            photo_id: "p".into(),
            variant_id: "v".into(),
            exported_at: "2026-12-16T00:00:00Z".into(),
            path: format!("X:/out/{n}.png"),
            file_format: ExportFileFormat::Png,
            width: Some(2048),
            height: Some(1365),
            size_mode: Some(ExportSizeMode::LongEdge),
            size_value: Some(2048),
            long_edge: Some(2048),
            enlarge: Some(false),
            quality: None,
            lossless: None,
            compression: None,
            sharpen_level: Some(ExportSharpenLevel::Off),
            sharpen_medium: None,
            metadata: Some(ExportMetadata::Shooting),
            color_space: "sRGB".into(),
            bit_depth: 8,
            render_version: "2".into(),
            document_hash: Some(format!("sha256:{}", "0".repeat(64))),
            extra: Default::default(),
        }
    }

    #[test]
    fn 追加后重开还在_同时追加不丢_不认识的字段留着() {
        let (_d, lib, photos) = setup();
        let p = lib.open_folder(&photos).unwrap();
        assert!(p.export_log().unwrap().records.is_empty());
        let file = p.package().join(layout::EXPORTS_FILE);
        // 同版本里多出来的字段（以后的小改动写的）
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        v["futureField"] = serde_json::json!({"a": 1});
        replace_outside(&file, &v.to_string());
        std::thread::scope(|s| {
            for n in 0..8 {
                let p = p.clone();
                s.spawn(move || p.add_export_record(record(n)).unwrap());
            }
        });
        p.close().unwrap();
        // 关了以后项目锁已经放掉，不能再写
        assert_eq!(p.add_export_record(record(8)).unwrap_err().code, ProjectErrorCode::ReadOnly);
        drop(p);
        let p = lib.open_folder(&photos).unwrap();
        let mut ids: Vec<_> = p.export_log().unwrap().records.into_iter().map(|r| r.id).collect();
        ids.sort();
        assert_eq!(ids, (0..8).map(|n| format!("r{n}")).collect::<Vec<_>>());
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(v["futureField"]["a"], 1);
        // 没有这个文件的旧项目
        std::fs::remove_file(&file).unwrap();
        p.add_export_record(record(9)).unwrap();
        assert_eq!(p.export_log().unwrap().records.len(), 1);
    }

    #[test]
    fn 更新版本或坏了的记录不改动_给出原因() {
        let (_d, lib, photos) = setup();
        let p = lib.open_folder(&photos).unwrap();
        let file = p.package().join(layout::EXPORTS_FILE);
        let mut newer: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        newer["formatVersion"] = "99.0".into();
        for (text, code) in
            [(newer.to_string(), ProjectErrorCode::ReadOnly), ("{坏了".to_owned(), ProjectErrorCode::InvalidValue)]
        {
            std::fs::write(&file, &text).unwrap();
            let e = p.add_export_record(record(1)).unwrap_err();
            assert_eq!(e.code, code, "{e}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "不能改动");
        }
    }

    #[test]
    fn 被别的窗口占用时不写() {
        let (_d, lib, photos) = setup();
        let p = lib.open_folder(&photos).unwrap();
        let package = p.package().to_path_buf();
        p.close().unwrap();
        // 同一进程里同一个项目只有一份，所以直接占住项目锁，等于别的窗口开着它
        let root = crate::WritableRoot::project_package(&package);
        let held = lib.fs().lock_project(&root, "test", Opts::default()).wait().unwrap();
        assert!(matches!(held, crate::LockOutcome::Acquired { .. }));
        let p = lib.open_folder(&photos).unwrap();
        assert!(p.read_only().is_some());
        assert_eq!(p.add_export_record(record(1)).unwrap_err().code, ProjectErrorCode::ReadOnly);
        assert!(p.export_log().unwrap().records.is_empty());
    }
}
