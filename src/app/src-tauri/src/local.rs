//! 本机的两个小文件（UI-20261216-02，都在程序数据目录里，不进项目包）：
//!
//! - `settings.json`：界面的设置。格式、版本和升级由界面定（`src/app/ui/src/model/settings.ts`），这里原样读写；
//!   内容坏了时给界面一个不是对象的值，界面据此提示并且不写回（铁律 9）。
//! - `local.json`：外壳记住的事——打开过的项目在哪里（编号 → 项目包）、用户改过的项目存放位置。
//!   界面只拿到编号和用来显示的说明，不拿到路径。来自更新版本时只读不写；坏了时先留一份副本再重新记。
//!
//! 这两个文件用单独的一个 [`Fs`]：用户打开了包含程序数据目录的文件夹（例如整个盘）时，照片文件夹的写保护
//! 不应挡住设置。这里只写这几个写死的文件名，碰不到照片。
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use shimmer_io::{ErrorKind, Fs, IoError, Opts, SourcePath, WritableRoot, time::now_rfc3339};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

const SETTINGS_FILE: &str = "settings.json";
const LOCAL_FILE: &str = "local.json";
const LOCAL_BACKUP: &str = "local.bad.json";
const LOCAL_VERSION: u64 = 1;
const MAX_BYTES: u64 = 8 << 20;
/// 最多记多少个项目（超过时丢最久没打开的；项目包本身不动）
const MAX_PROJECTS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectKind {
    Folder,
    Loose,
}

/// 打开过的一个项目。名称、张数、封面是最后一次看到的样子，项目所在的盘连不上时照着显示。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Known {
    pub package: PathBuf,
    pub kind: ProjectKind,
    pub name: String,
    /// 照片文件夹（散图没有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PathBuf>,
    #[serde(default)]
    pub photo_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    pub last_opened: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalFile {
    version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    projects_dir: Option<PathBuf>,
    /// 上一次导出到哪里（IO-20261216-03）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    export_dir: Option<PathBuf>,
    #[serde(default)]
    projects: BTreeMap<String, Known>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

pub struct LocalStore {
    fs: Fs,
    root: WritableRoot,
    state: Mutex<LocalFile>,
    /// `local.json` 来自更新版本：只在内存里记，不写回
    read_only: bool,
}

impl LocalStore {
    pub fn open(fs: Fs, root: &Path) -> Self {
        let root = WritableRoot::cache(root);
        let read = |name: &str| -> Result<Vec<u8>, IoError> {
            fs.read_all(&root.join(name)?, MAX_BYTES, Opts::default()).wait()
        };
        let empty = || LocalFile { version: LOCAL_VERSION, ..LocalFile::default() };
        let (state, read_only) = match read(LOCAL_FILE) {
            Err(e) if e.kind() == ErrorKind::NotFound => (empty(), false),
            Err(e) => {
                // 读不出来（被占用等）：这次不写，免得把原来的盖掉
                log::warn!("本机记录读不出来，这次不写：{}", e.kind().label());
                (empty(), true)
            }
            Ok(bytes) => match parse_local(&bytes) {
                Ok(f) => (f, false),
                Err(true) => {
                    log::warn!("本机记录来自更新版本的浮光，这次不写");
                    (empty(), true)
                }
                Err(false) => {
                    log::warn!("本机记录坏了，留一份副本后重新记");
                    let kept = root.join(LOCAL_BACKUP).and_then(|p| fs.write_atomic(&p, bytes, Opts::default()).wait());
                    (empty(), kept.is_err())
                }
            },
        };
        Self { fs, root, state: Mutex::new(state), read_only }
    }

    fn lock(&self) -> MutexGuard<'_, LocalFile> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self, name: &str, data: Vec<u8>) -> Result<(), IoError> {
        self.fs.write_atomic(&self.root.join(name)?, data, Opts::default()).wait()
    }

    /// 设置文件的内容；没有时为 null。不是 JSON 时给一个空字符串（界面按"设置文件坏了"处理，不写回）。
    pub fn load_settings(&self) -> Result<Value, IoError> {
        match self.fs.read_all(&self.root.join(SETTINGS_FILE)?, MAX_BYTES, Opts::default()).wait() {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::new()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Value::Null),
            Err(e) => Err(e),
        }
    }

    pub fn save_settings(&self, value: &Value) -> Result<(), IoError> {
        self.write(SETTINGS_FILE, serde_json::to_vec_pretty(value).unwrap_or_default())
    }

    /// 用户改过的项目存放位置
    pub fn projects_dir(&self) -> Option<PathBuf> {
        self.lock().projects_dir.clone()
    }

    pub fn set_projects_dir(&self, dir: &Path) -> Result<(), IoError> {
        self.update(|f| f.projects_dir = Some(dir.to_path_buf()))
    }

    /// 上一次导出到的文件夹
    pub fn export_dir(&self) -> Option<PathBuf> {
        self.lock().export_dir.clone()
    }

    pub fn set_export_dir(&self, dir: &Path) -> Result<(), IoError> {
        self.update(|f| f.export_dir = Some(dir.to_path_buf()))
    }

    pub fn known(&self, id: &str) -> Option<Known> {
        self.lock().projects.get(id).cloned()
    }

    /// 打开过的、照片文件夹是 `same` 的项目包
    pub fn package_of(&self, same: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        let f = self.lock();
        let mut hits: Vec<&Known> = f.projects.values().filter(|k| k.source.as_deref().is_some_and(&same)).collect();
        hits.sort_by(|a, b| b.last_opened.cmp(&a.last_opened));
        hits.first().map(|k| k.package.clone())
    }

    /// 打开了一个项目：记下它在哪里。写不进去只记一条警告，不影响打开。
    pub fn remember(&self, id: &str, known: Known) {
        let r = self.update(|f| {
            f.projects.insert(id.to_owned(), Known { last_opened: now_rfc3339(), ..known });
            while f.projects.len() > MAX_PROJECTS {
                let Some(oldest) =
                    f.projects.iter().min_by_key(|(_, k)| k.last_opened.clone()).map(|(id, _)| id.clone())
                else {
                    break;
                };
                f.projects.remove(&oldest);
            }
        });
        if let Err(e) = r {
            log::warn!("本机记录写不进去：{}", e.kind().label());
        }
    }

    fn update(&self, f: impl FnOnce(&mut LocalFile)) -> Result<(), IoError> {
        let mut state = self.lock();
        f(&mut state);
        if self.read_only {
            return Ok(());
        }
        // 拿着锁写：两次写不会颠倒先后
        self.write(LOCAL_FILE, serde_json::to_vec_pretty(&*state).unwrap_or_default())
    }

    /// 只读地读一个别处的文件（项目包里的描述）
    pub fn read_file(&self, path: PathBuf) -> Result<Vec<u8>, IoError> {
        self.fs.read_all(&SourcePath::new(path), 256 << 20, Opts::default()).wait()
    }

    /// 在不在。`limit` 内问不出来（盘没插、共享目录断了）按不在算
    pub fn exists(&self, path: &Path, limit: Duration) -> bool {
        self.fs.exists(&SourcePath::new(path), Opts::default().timeout(limit)).wait().unwrap_or(false)
    }
}

/// Err(true)：来自更新版本；Err(false)：坏了
fn parse_local(bytes: &[u8]) -> Result<LocalFile, bool> {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| false)?;
    match v.get("version").and_then(Value::as_u64) {
        Some(n) if n > LOCAL_VERSION => Err(true),
        Some(n) if n >= 1 => serde_json::from_value(v).map_err(|_| false),
        _ => Err(false),
    }
}

/// 只用来显示的位置说明：最后两级名字，不含上面的部分（里面常有用户名）。
pub fn label(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            std::path::Component::Prefix(p) => {
                let s = p.as_os_str().to_string_lossy().into_owned();
                Some(s.trim_start_matches(r"\\").trim_end_matches(':').to_owned())
            }
            _ => None,
        })
        .collect();
    parts[parts.len().saturating_sub(2)..].join(" › ")
}

/// 网络路径（`\\` 开头）按共享目录显示。映射成盘符的共享目录认不出来（专门处理在 N10）。
pub fn is_shared(path: &Path) -> bool {
    path.to_string_lossy().starts_with(r"\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::FsConfig;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let p = base.join(format!("{name}-{}", shimmer_io::random_id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn store(&self) -> LocalStore {
            LocalStore::open(Fs::new(FsConfig::default()), &self.0)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn known(package: &str, source: &str) -> Known {
        Known {
            package: PathBuf::from(package),
            kind: ProjectKind::Folder,
            name: "春游".into(),
            source: Some(PathBuf::from(source)),
            photo_count: 3,
            cover: Some("aa".into()),
            last_opened: String::new(),
            extra: Map::new(),
        }
    }

    #[test]
    fn 设置原样读写_坏了给界面能认出来的值() {
        let d = Dir::new("local-settings");
        let s = d.store();
        assert_eq!(s.load_settings().unwrap(), Value::Null, "还没有设置文件");
        let v = serde_json::json!({"version": 1, "language": "en", "future": {"a": 1}});
        s.save_settings(&v).unwrap();
        assert_eq!(d.store().load_settings().unwrap(), v);
        std::fs::write(d.0.join(SETTINGS_FILE), "{不是 JSON").unwrap();
        assert_eq!(s.load_settings().unwrap(), Value::String(String::new()));
    }

    #[test]
    fn 记住项目和存放位置_重开还在() {
        let d = Dir::new("local-known");
        let s = d.store();
        s.remember("p1", known("X:/项目/a.shimmer", "X:/照片/a"));
        s.set_projects_dir(Path::new("Y:/项目")).unwrap();
        let s = d.store();
        let k = s.known("p1").unwrap();
        assert_eq!((k.name.as_str(), k.photo_count), ("春游", 3));
        assert!(!k.last_opened.is_empty());
        assert_eq!(s.projects_dir().unwrap(), PathBuf::from("Y:/项目"));
        assert_eq!(s.package_of(|p| p == Path::new("X:/照片/a")).unwrap(), PathBuf::from("X:/项目/a.shimmer"));
        assert!(s.package_of(|p| p == Path::new("X:/照片/b")).is_none());
        assert!(s.known("没有").is_none());
    }

    #[test]
    fn 新版本的记录不覆盖_坏的留副本() {
        let d = Dir::new("local-newer");
        let newer = r#"{"version": 9, "projects": {}, "x": 1}"#;
        std::fs::write(d.0.join(LOCAL_FILE), newer).unwrap();
        let s = d.store();
        s.remember("p1", known("X:/a.shimmer", "X:/a"));
        assert!(s.known("p1").is_some(), "这次运行里照样记得");
        assert_eq!(std::fs::read_to_string(d.0.join(LOCAL_FILE)).unwrap(), newer);

        std::fs::write(d.0.join(LOCAL_FILE), "坏了").unwrap();
        let s = d.store();
        s.remember("p1", known("X:/a.shimmer", "X:/a"));
        assert_eq!(std::fs::read_to_string(d.0.join(LOCAL_BACKUP)).unwrap(), "坏了");
        assert!(d.store().known("p1").is_some());
    }

    #[test]
    fn 位置说明只有最后两级() {
        assert_eq!(label(&PathBuf::from("a").join("b").join("c")), "b › c");
        #[cfg(windows)]
        {
            assert_eq!(label(Path::new(r"D:\照片")), "D › 照片");
            assert_eq!(label(Path::new(r"D:\家里\相册\Pictures\2026")), "Pictures › 2026");
            assert!(is_shared(Path::new(r"\\nas\photo\a")) && !is_shared(Path::new(r"D:\a")));
        }
    }
}
