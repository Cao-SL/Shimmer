//! JSON 的读写：固定的写出格式，以及把解析错误翻成错误码。
//!
//! 写出格式固定为"两个空格缩进、`\n` 换行、末尾一个换行"，结构体字段按定义顺序，映射按键排序；
//! 浮点数用 serde_json 的最短往返写法。因此同一份数据写出来逐字节相同（计划 3.1"数字"）。

use crate::error::{CommandError, ErrorCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

/// 每个对象里不认识的字段，读入时收进来，写出时原样写回。
pub type Extra = BTreeMap<String, Value>;

/// JSON 嵌套深度上限（serde_json 的默认值）。超过时返回 `tooDeep`。
pub const MAX_DEPTH: usize = 128;

/// 按固定格式写出。
pub fn to_canonical_json<T: Serialize + ?Sized>(value: &T) -> String {
    // 契约类型的键都是字符串，序列化不会失败；失败说明类型定义有错，属于程序缺陷。
    let mut text = serde_json::to_string_pretty(value).expect("契约类型的序列化不会失败");
    text.push('\n');
    text
}

/// 把任意 JSON 值按固定格式写出，所有对象的键按字典序排列（与 serde_json 是否保留插入顺序无关）。
pub fn canonical_value_json(value: &Value) -> String {
    to_canonical_json(&sorted(value))
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let ordered: BTreeMap<&String, Value> = map.iter().map(|(k, v)| (k, sorted(v))).collect();
            Value::Object(ordered.into_iter().map(|(k, v)| (k.clone(), v)).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// 解析 JSON 文本。错误翻成 `truncatedJson`、`tooDeep` 或 `invalidJson`，不会崩溃。
pub fn parse_value(text: &str) -> Result<Value, CommandError> {
    serde_json::from_str::<Value>(text).map_err(|e| {
        let detail = e.to_string();
        let code = if e.is_eof() {
            ErrorCode::TruncatedJson
        } else if detail.contains("recursion limit") {
            ErrorCode::TooDeep
        } else {
            ErrorCode::InvalidJson
        };
        CommandError::new(code, format!("JSON 读不了：{detail}"))
            .with_arg("line", e.line())
            .with_arg("column", e.column())
    })
}

/// 从 JSON 值得到类型；失败时返回给定的错误码，说明里带 serde 的原因。
pub(crate) fn from_value<T: DeserializeOwned>(value: Value, code: ErrorCode) -> Result<T, CommandError> {
    T::deserialize(value).map_err(|e| CommandError::new(code, format!("内容不符合契约：{e}")))
}

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn is_true(b: &bool) -> bool {
    *b
}

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn default_one() -> f64 {
    1.0
}

/// 二进制数据在 JSON 里写成标准 Base64（RFC 4648，带补位）。
pub mod base64 {
    use super::*;

    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(data: &[u8]) -> String {
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let bytes = text.as_bytes();
        if !bytes.len().is_multiple_of(4) {
            return None;
        }
        let value = |c: u8| -> Option<u32> {
            Some(match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            } as u32)
        };
        let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
        let chunks = bytes.chunks(4).count();
        for (index, chunk) in bytes.chunks(4).enumerate() {
            let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
            if pad > 2 || (pad > 0 && index + 1 != chunks) {
                return None;
            }
            let mut n = 0u32;
            for &c in &chunk[..4 - pad] {
                n = (n << 6) | value(c)?;
            }
            n <<= 6 * pad as u32;
            let got = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            out.extend_from_slice(&got[..3 - pad]);
        }
        Some(out)
    }

    pub fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode(data))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        decode(&text).ok_or_else(|| serde::de::Error::custom("不是合法的 Base64"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn 往返() {
            let cases: [(&[u8], &str); 5] =
                [(b"", ""), (b"f", "Zg=="), (b"fo", "Zm8="), (b"foo", "Zm9v"), (b"foobar", "Zm9vYmFy")];
            for (raw, text) in cases {
                assert_eq!(encode(raw), text);
                assert_eq!(decode(text).as_deref(), Some(raw));
            }
            let all: Vec<u8> = (0..=255).collect();
            assert_eq!(decode(&encode(&all)), Some(all));
            for bad in ["Z", "Zg=", "Z===", "Zg==Zg==", "Zm9*"] {
                assert_eq!(decode(bad), None, "{bad}");
            }
        }
    }
}
