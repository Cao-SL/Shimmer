//! 随机编号：照片编号、临时文件名、锁的实例编号。
//!
//! 不引入随机数库：标准库的 `RandomState` 每个线程用系统随机数做种子，
//! 再混入时间、进程号和计数器，得到 128 位的随机编号。只用于"不重复"，不用于安全。
use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn random_u64(salt: u64) -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(salt);
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    h.write_u128(now.as_nanos());
    h.finish()
}

/// 128 位随机编号，32 个小写十六进制字符。
pub fn random_id() -> String {
    format!("{:016x}{:016x}", random_u64(1), random_u64(2))
}

/// 64 位随机编号，16 个小写十六进制字符（临时文件名用）。
pub fn short_random_id() -> String {
    format!("{:016x}", random_u64(3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn 编号不重复且格式固定() {
        let ids: HashSet<String> = (0..10_000).map(|_| random_id()).collect();
        assert_eq!(ids.len(), 10_000);
        assert!(ids.iter().all(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())));
    }
}
