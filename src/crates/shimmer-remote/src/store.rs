//! 两边各自存在本地的配对记录：设备上是"谁配对过"，开发机上是"配对过哪些设备"。
//!
//! 都是带格式名和版本号的 JSON。不认识的版本、不认识的字段、读坏的内容一律报错并**停止写入**，不用空白内容
//! 盖掉（铁律 9）。长期密钥经 [`crate::secret`] 保护后再存。
use crate::{
    crypto::Key,
    proto::{ErrorCode, RemoteError},
    secret::{self, Sealed},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use shimmer_io::{ErrorKind, Fs, Opts, WritablePath, WritableRoot, time::now_rfc3339};
use std::sync::Mutex;

const MAX_BYTES: u64 = 1 << 20;
/// 最多记多少个。正常只有一两个；有上限是为了不让文件无限长大
pub const MAX_CLIENTS: usize = 32;
const FORMAT_VERSION: u32 = 1;

fn storage(m: impl std::fmt::Display) -> RemoteError {
    RemoteError::new(ErrorCode::Storage, m.to_string())
}

/// 名字只用来给人看：去掉控制字符、方向控制符和路径里才有的符号，限制长度。
pub fn clean_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| c.is_alphanumeric() || " -_.()（）".contains(*c)).take(40).collect();
    let kept = kept.trim();
    if kept.is_empty() { "未命名".into() } else { kept.into() }
}

fn load<T: DeserializeOwned + Versioned>(fs: &Fs, path: &WritablePath) -> Result<Option<T>, RemoteError> {
    let bytes = match fs.read_all(path, MAX_BYTES, Opts::default()).wait() {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(storage(format!("读不了配对记录：{}", e.kind().label()))),
    };
    #[derive(Deserialize)]
    struct Head {
        format: String,
        version: u32,
    }
    let head: Head = serde_json::from_slice(&bytes).map_err(|_| storage("配对记录读不懂，没有改动它"))?;
    if head.format != T::FORMAT || head.version != FORMAT_VERSION {
        return Err(storage(format!("配对记录的格式版本是 {}，这个版本的程序不认识，没有改动它", head.version)));
    }
    serde_json::from_slice(&bytes).map(Some).map_err(|_| storage("配对记录里有不认识的内容，没有改动它"))
}

fn save<T: Serialize>(fs: &Fs, path: &WritablePath, value: &T) -> Result<(), RemoteError> {
    let mut data = serde_json::to_vec_pretty(value).map_err(storage)?;
    data.push(b'\n');
    let write = || {
        if let Some(dir) = path.parent() {
            fs.create_dir_all(&dir, Opts::default()).wait()?;
        }
        fs.write_atomic(path, data, Opts::default()).wait()
    };
    write().map_err(|e| storage(format!("写不了配对记录：{}", e.kind().label())))?;
    #[cfg(unix)]
    owner_only(path).map_err(|e| storage(format!("设不了配对记录的权限：{}", e.kind())))?;
    Ok(())
}

/// 除了 Windows，密钥是不加密存的，文件只给本人读写。
#[cfg(unix)]
fn owner_only(path: &WritablePath) -> std::io::Result<()> {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};
    std::fs::set_permissions(path.as_path(), Permissions::from_mode(0o600))
}

trait Versioned {
    const FORMAT: &'static str;
}

// ---------------------------------------------------------------- 设备一侧

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClientRow {
    id: String,
    name: String,
    paired_at: String,
    last_seen_at: Option<String>,
    key: Sealed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClientsFile {
    format: String,
    version: u32,
    clients: Vec<ClientRow>,
}

impl Versioned for ClientsFile {
    const FORMAT: &'static str = "shimmer-paired-clients";
}

/// 界面上列出的一个已配对客户端。不含密钥。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientView {
    pub id: String,
    pub name: String,
    pub paired_at: String,
    pub last_seen_at: Option<String>,
}

/// 设备上的 `remote/clients.json`。
pub struct ClientStore {
    fs: Fs,
    path: WritablePath,
    clients: Mutex<Vec<ClientRow>>,
}

impl ClientStore {
    pub fn open(fs: Fs, root: &WritableRoot) -> Result<Self, RemoteError> {
        let path = root.join("clients.json").map_err(|_| storage("数据目录不可用"))?;
        let clients = load::<ClientsFile>(&fs, &path)?.map(|f| f.clients).unwrap_or_default();
        Ok(Self { fs, path, clients: Mutex::new(clients) })
    }

    /// 先写文件，写成了才算数；写不成时内存里的也不变。
    fn change<R>(&self, f: impl FnOnce(&mut Vec<ClientRow>) -> Result<R, RemoteError>) -> Result<R, RemoteError> {
        let mut now = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = now.clone();
        let r = f(&mut next)?;
        let file = ClientsFile { format: ClientsFile::FORMAT.into(), version: FORMAT_VERSION, clients: next };
        save(&self.fs, &self.path, &file)?;
        *now = file.clients;
        Ok(r)
    }

    /// 登记一个新客户端，返回它的编号。
    pub fn add(&self, name: &str, key: &Key) -> Result<ClientView, RemoteError> {
        let row = ClientRow {
            id: hex(&crate::crypto::random::<16>()),
            name: clean_name(name),
            paired_at: now_rfc3339(),
            last_seen_at: None,
            key: secret::seal(key).map_err(|_| storage("系统没能保护密钥，没有保存"))?,
        };
        self.change(|c| {
            if c.len() >= MAX_CLIENTS {
                return Err(storage("已配对的客户端太多，先撤销几个"));
            }
            c.push(row.clone());
            Ok(row.view())
        })
    }

    /// 撤销。返回有没有这个客户端。
    pub fn remove(&self, id: &str) -> Result<Option<ClientView>, RemoteError> {
        self.change(|c| {
            let at = c.iter().position(|c| c.id == id);
            Ok(at.map(|at| c.remove(at).view()))
        })
    }

    pub fn list(&self) -> Vec<ClientView> {
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).iter().map(ClientRow::view).collect()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|c| c.id == id)
    }

    pub fn find(&self, id: &str) -> Option<(ClientView, Key)> {
        let row = self.clients.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.id == id).cloned()?;
        let key = secret::open(&row.key).ok()?;
        Some((row.view(), key))
    }

    /// 记下最近一次连接的时间。
    pub fn touch(&self, id: &str) -> Result<(), RemoteError> {
        self.change(|c| {
            if let Some(c) = c.iter_mut().find(|c| c.id == id) {
                c.last_seen_at = Some(now_rfc3339());
            }
            Ok(())
        })
    }
}

impl ClientRow {
    fn view(&self) -> ClientView {
        ClientView {
            id: self.id.clone(),
            name: self.name.clone(),
            paired_at: self.paired_at.clone(),
            last_seen_at: self.last_seen_at.clone(),
        }
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- 开发机一侧

/// 开发机上记着的一台设备。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeviceRow {
    name: String,
    address: String,
    client_id: String,
    paired_at: String,
    key: Sealed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DevicesFile {
    format: String,
    version: u32,
    devices: Vec<DeviceRow>,
}

impl Versioned for DevicesFile {
    const FORMAT: &'static str = "shimmer-paired-devices";
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub name: String,
    pub address: String,
    pub paired_at: String,
}

/// 连接一台设备要用的东西
pub struct DeviceEntry {
    pub name: String,
    pub address: String,
    pub client_id: String,
    pub key: Key,
}

/// 开发机上的 `devices.json`。每次都重新读，命令行工具每条命令是一个单独的进程。
pub struct DeviceStore {
    fs: Fs,
    path: WritablePath,
}

impl DeviceStore {
    pub fn new(fs: Fs, root: &WritableRoot) -> Result<Self, RemoteError> {
        Ok(Self { fs, path: root.join("devices.json").map_err(|_| storage("配置目录不可用"))? })
    }

    fn rows(&self) -> Result<Vec<DeviceRow>, RemoteError> {
        Ok(load::<DevicesFile>(&self.fs, &self.path)?.map(|f| f.devices).unwrap_or_default())
    }

    fn write(&self, devices: Vec<DeviceRow>) -> Result<(), RemoteError> {
        let file = DevicesFile { format: DevicesFile::FORMAT.into(), version: FORMAT_VERSION, devices };
        save(&self.fs, &self.path, &file)
    }

    /// 核对文件读得懂、写得进去。配对前先做：配对码只能用一次，配对成了却存不下就白费了。
    pub fn check(&self) -> Result<(), RemoteError> {
        self.write(self.rows()?)
    }

    pub fn list(&self) -> Result<Vec<DeviceView>, RemoteError> {
        let view = |d: DeviceRow| DeviceView { name: d.name, address: d.address, paired_at: d.paired_at };
        Ok(self.rows()?.into_iter().map(view).collect())
    }

    /// 存一台。同名的换成新的。
    pub fn put(&self, name: &str, address: &str, client_id: &str, key: &Key) -> Result<(), RemoteError> {
        let mut rows = self.rows()?;
        rows.retain(|d| d.name != name);
        rows.push(DeviceRow {
            name: name.into(),
            address: address.into(),
            client_id: client_id.into(),
            paired_at: now_rfc3339(),
            key: secret::seal(key).map_err(|_| storage("系统没能保护密钥，没有保存"))?,
        });
        self.write(rows)
    }

    /// 设备换了地址
    pub fn set_address(&self, name: &str, address: &str) -> Result<bool, RemoteError> {
        let mut rows = self.rows()?;
        let Some(d) = rows.iter_mut().find(|d| d.name == name) else { return Ok(false) };
        d.address = address.into();
        self.write(rows)?;
        Ok(true)
    }

    pub fn remove(&self, name: &str) -> Result<bool, RemoteError> {
        let mut rows = self.rows()?;
        let before = rows.len();
        rows.retain(|d| d.name != name);
        let found = rows.len() < before;
        if found {
            self.write(rows)?;
        }
        Ok(found)
    }

    pub fn get(&self, name: &str) -> Result<Option<DeviceEntry>, RemoteError> {
        let Some(d) = self.rows()?.into_iter().find(|d| d.name == name) else { return Ok(None) };
        let key = secret::open(&d.key).map_err(|_| storage("这台电脑或这个账号解不开存着的密钥，请重新配对"))?;
        Ok(Some(DeviceEntry { name: d.name, address: d.address, client_id: d.client_id, key }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::FsConfig;

    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("shimmer-remote-{}", shimmer_io::random_id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn root(&self) -> WritableRoot {
            WritableRoot::cache(&self.0)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fs() -> Fs {
        Fs::new(FsConfig::default())
    }
    fn key() -> Key {
        Key::from_bytes(&crate::crypto::random::<32>()).unwrap()
    }

    #[test]
    fn 登记_查找_撤销_重新打开还在() {
        let d = Dir::new();
        let s = ClientStore::open(fs(), &d.root()).unwrap();
        let k = key();
        let v = s.add("开发机", &k).unwrap();
        assert!(s.find(&v.id).unwrap().1.same(&k));
        let again = ClientStore::open(fs(), &d.root()).unwrap();
        assert!(again.find(&v.id).unwrap().1.same(&k));
        again.touch(&v.id).unwrap();
        assert!(again.list()[0].last_seen_at.is_some());
        assert_eq!(again.remove(&v.id).unwrap().unwrap().name, "开发机");
        assert!(again.remove(&v.id).unwrap().is_none());
        assert!(ClientStore::open(fs(), &d.root()).unwrap().find(&v.id).is_none());
    }

    #[test]
    fn 数量有上限() {
        let d = Dir::new();
        let s = ClientStore::open(fs(), &d.root()).unwrap();
        for _ in 0..MAX_CLIENTS {
            s.add("x", &key()).unwrap();
        }
        assert_eq!(s.add("x", &key()).unwrap_err().code, ErrorCode::Storage);
    }

    #[test]
    fn 不认识的版本和坏文件_报错且不改动() {
        for body in [
            r#"{"format":"shimmer-paired-clients","version":2,"clients":[]}"#,
            r#"{"format":"shimmer-paired-clients","version":1,"clients":[],"new":1}"#,
            r#"{"format":"other","version":1,"clients":[]}"#,
            "{",
            "",
        ] {
            let d = Dir::new();
            let p = d.0.join("clients.json");
            std::fs::write(&p, body).unwrap();
            assert!(ClientStore::open(fs(), &d.root()).is_err(), "{body}");
            assert_eq!(std::fs::read_to_string(&p).unwrap(), body);
        }
    }

    #[test]
    fn 名字里不留路径和控制字符() {
        assert_eq!(clean_name("开发机 (AI)"), "开发机 (AI)");
        assert_eq!(clean_name("C:\\Photos\\x\n\u{202e}y"), "CPhotosxy");
        assert_eq!(clean_name("\u{0}/ "), "未命名");
        assert_eq!(clean_name(&"长".repeat(100)).chars().count(), 40);
    }

    #[test]
    fn 开发机一侧_存取和改地址() {
        let d = Dir::new();
        let s = DeviceStore::new(fs(), &d.root()).unwrap();
        s.check().unwrap();
        let k = key();
        s.put("gpu", "127.0.0.1:1", "id1", &k).unwrap();
        s.put("gpu", "127.0.0.1:2", "id2", &k).unwrap();
        assert_eq!(s.list().unwrap().len(), 1);
        assert!(s.set_address("gpu", "127.0.0.1:3").unwrap() && !s.set_address("no", "x").unwrap());
        let e = s.get("gpu").unwrap().unwrap();
        assert_eq!((e.address.as_str(), e.client_id.as_str()), ("127.0.0.1:3", "id2"));
        assert!(e.key.same(&k));
        assert!(s.remove("gpu").unwrap() && !s.remove("gpu").unwrap());
        assert!(s.get("gpu").unwrap().is_none());
    }
}
