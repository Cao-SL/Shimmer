//! 长期密钥存盘时的保护。
//!
//! - Windows：用系统的数据保护接口（DPAPI，绑定当前用户）加密后再存。把文件拷到别的电脑、别的账号，或者
//!   拆下硬盘来读，都解不开；以同一个用户身份运行的程序仍然能解（它本来就能做这个用户能做的一切）。
//! - macOS 和其他：只靠用户目录的访问权限（用户目录下的应用数据默认只有本人可读）。以后可以换成钥匙串。
//!
//! 平台差异按规则应放在 `shimmer-platform`；放在这里是因为开发机上的命令行工具也要用，而 `shimmer-platform`
//! 会把整套桌面界面库带进来（登记在 `ARCH-远程调试通道.md`）。
use crate::crypto::{CryptoError, Key};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// 存盘的形式
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sealed {
    /// `dpapi` 或 `none`
    pub protection: String,
    /// Base64
    pub data: String,
}

pub fn seal(key: &Key) -> Result<Sealed, CryptoError> {
    let (protection, data) = os::protect(key.as_bytes())?;
    Ok(Sealed { protection: protection.into(), data: BASE64_STANDARD.encode(data) })
}

pub fn open(s: &Sealed) -> Result<Key, CryptoError> {
    let data = Zeroizing::new(BASE64_STANDARD.decode(&s.data).map_err(|_| CryptoError)?);
    Key::from_bytes(&os::unprotect(&s.protection, &data)?)
}

#[cfg(windows)]
mod os {
    use super::*;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData},
    };

    const NAME: &str = "dpapi";
    /// 混进去的固定内容：别的程序用 DPAPI 存的东西不会被误当成这里的
    const PURPOSE: &[u8] = b"shimmer-remote long-term key";

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr().cast_mut() }
    }

    /// 取出系统分配的结果，清零后还回去
    fn take(out: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
        // SAFETY: 调用成功时系统给出 cbData 字节的有效内存，由调用方用 LocalFree 释放，这里只释放一次
        unsafe {
            let s = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let v = Zeroizing::new(s.to_vec());
            zeroize::Zeroize::zeroize(s);
            LocalFree(out.pbData.cast());
            v
        }
    }

    pub fn protect(plain: &[u8]) -> Result<(&'static str, Vec<u8>), CryptoError> {
        let (input, purpose) = (blob(plain), blob(PURPOSE));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: 输入指向本函数里有效的切片，系统只读它们；输出由 take 接管
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &purpose,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() { Err(CryptoError) } else { Ok((NAME, take(out).to_vec())) }
    }

    pub fn unprotect(protection: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        if protection != NAME {
            return Err(CryptoError);
        }
        let (input, purpose) = (blob(data), blob(PURPOSE));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: 同上
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &purpose,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() { Err(CryptoError) } else { Ok(take(out)) }
    }
}

#[cfg(not(windows))]
mod os {
    use super::*;

    const NAME: &str = "none";

    pub fn protect(plain: &[u8]) -> Result<(&'static str, Vec<u8>), CryptoError> {
        Ok((NAME, plain.to_vec()))
    }

    pub fn unprotect(protection: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        if protection == NAME { Ok(Zeroizing::new(data.to_vec())) } else { Err(CryptoError) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 存了能读回_改过或换了保护方式就读不出() {
        let key = Key::from_bytes(&crate::crypto::random::<32>()).unwrap();
        let s = seal(&key).unwrap();
        assert!(open(&s).unwrap().same(&key));
        assert!(open(&Sealed { protection: "keychain".into(), ..s.clone() }).is_err());
        assert!(open(&Sealed { data: "!!".into(), ..s.clone() }).is_err());
        if cfg!(windows) {
            assert_eq!(s.protection, "dpapi");
            let plain = BASE64_STANDARD.encode(key.as_bytes());
            assert!(!s.data.contains(&plain[..20]), "存盘的不是明文");
            let mut raw = BASE64_STANDARD.decode(&s.data).unwrap();
            let n = raw.len();
            raw[n / 2] ^= 1;
            assert!(open(&Sealed { data: BASE64_STANDARD.encode(raw), ..s }).is_err());
        }
    }
}
