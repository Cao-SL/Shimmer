//! 日志里的路径：只记扩展名和一个不可逆的短标识，不记完整路径（计划 3.3）。
//! 路径里常有用户名和人名；同一路径的标识相同，便于在日志里前后对照。
use std::{fmt, path::Path};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PathTag {
    ext: [u8; 8],
    ext_len: u8,
    hash: u32,
}

impl PathTag {
    pub fn of(path: &Path) -> Self {
        let mut ext = [0u8; 8];
        let mut ext_len = 0u8;
        if let Some(e) = path.extension().and_then(|e| e.to_str()) {
            // 扩展名只留 ASCII 字母数字，最多 8 个，避免把文件名的一部分带进日志
            for c in e.chars().filter(char::is_ascii_alphanumeric).take(8) {
                ext[ext_len as usize] = c.to_ascii_lowercase() as u8;
                ext_len += 1;
            }
        }
        let hash = twox_hash::XxHash3_64::oneshot(path.as_os_str().as_encoded_bytes()) as u32;
        Self { ext, ext_len, hash }
    }
}

impl fmt::Display for PathTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ext = std::str::from_utf8(&self.ext[..self.ext_len as usize]).unwrap_or("");
        if ext.is_empty() { write!(f, "#{:08x}", self.hash) } else { write!(f, "*.{ext}#{:08x}", self.hash) }
    }
}

impl fmt::Debug for PathTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 只有扩展名和短标识() {
        let t = PathTag::of(Path::new("/虚构/张三/旅行/IMG_0001.ARW")).to_string();
        assert!(t.starts_with("*.arw#") && t.len() == "*.arw#".len() + 8, "{t}");
        assert_eq!(t, PathTag::of(Path::new("/虚构/张三/旅行/IMG_0001.ARW")).to_string());
        assert_ne!(t, PathTag::of(Path::new("/虚构/张三/旅行/IMG_0002.ARW")).to_string());
        assert!(PathTag::of(Path::new("无扩展名")).to_string().starts_with('#'));
    }
}
