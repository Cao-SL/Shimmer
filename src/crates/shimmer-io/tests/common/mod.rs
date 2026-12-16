//! 集成测试的公共工具：临时目录、程序生成的测试文件、目录快照。
//! 测试只在自己建的临时目录里用程序生成的文件，不读任何真实照片。
#![allow(dead_code)]
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

/// 临时目录：优先放在 `SHIMMER_TEST_TMP` 指定的位置（开发机上指向 `.tmp\<ChangeId>\<RunId>\`），
/// 否则放在系统临时目录。drop 时删除。
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let base = std::env::var_os("SHIMMER_TEST_TMP").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let p = base.join(format!("{name}-{}", shimmer_io::random_id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 生成确定的伪随机字节（不同的 seed 内容不同），当作"照片"内容。
pub fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// 生成一个混放的"照片文件夹"：RAW、JPEG、视频、文本、Mac 的附属文件、子文件夹。
/// 返回其中照片文件的名字。
pub fn make_photo_folder(dir: &Path) -> Vec<String> {
    let photos = ["IMG_0001.ARW", "IMG_0001.JPG", "DSC_0002.NEF", "照片 三.jpeg", "🌸花.png", "IMG_0004.dng"];
    for (i, name) in photos.iter().enumerate() {
        std::fs::write(dir.join(name), bytes(i as u64 + 1, 200_000 + i * 1000)).unwrap();
    }
    std::fs::write(dir.join("C0001.MP4"), bytes(100, 300_000)).unwrap();
    std::fs::write(dir.join("说明.txt"), "测试文件夹").unwrap();
    std::fs::write(dir.join("._IMG_0001.ARW"), bytes(101, 4096)).unwrap();
    std::fs::write(dir.join(".DS_Store"), bytes(102, 6148)).unwrap();
    std::fs::create_dir_all(dir.join("子文件夹")).unwrap();
    std::fs::write(dir.join("子文件夹").join("IMG_9999.JPG"), bytes(103, 1000)).unwrap();
    photos.iter().map(|s| s.to_string()).collect()
}

/// 目录快照：相对路径 → 完整内容。用来证明"一个字节都没变、一个文件都没多"。
pub fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn go(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            if e.file_type().unwrap().is_dir() {
                out.insert(p.strip_prefix(root).unwrap().join(""), Vec::new());
                go(root, &p, out);
            } else {
                out.insert(p.strip_prefix(root).unwrap().to_path_buf(), std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    go(dir, dir, &mut out);
    out
}

/// 断言 `f` 在 `limit` 内返回。
pub fn within<T>(limit: Duration, f: impl FnOnce() -> T) -> T {
    let t0 = std::time::Instant::now();
    let r = f();
    let el = t0.elapsed();
    assert!(el <= limit, "用了 {el:?}，超过 {limit:?}");
    r
}
