//! 格式版本、兼容判断和"旧版 → 新版"的单向升级（铁律 9）。
//!
//! 规则（契约 2.4 第 1、16 条）：
//! - 版本写成 `"主.次"`。次版本只做向后兼容的新增，不兼容的变化升主版本。
//! - 比程序新的文件（主或次版本更大）：能读就只读打开，不能写回；读不了就返回 `unsupportedVersion`。
//! - 比程序旧的文件：按登记的升级步骤一步步升到当前版本，并在 `upgradedFrom` 里记下原版本。
//!   缺少某一步时返回 `unsupportedVersion`，不猜。
//! - 0.1 测试版发布之前是草案期：还没有任何用户文件，所以没有登记任何升级步骤。

use crate::error::{CommandError, ErrorCode};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::fmt;

/// 格式版本 `主.次`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FormatVersion {
    pub major: u32,
    pub minor: u32,
}

impl FormatVersion {
    pub const fn new(major: u32, minor: u32) -> Self {
        Self { major, minor }
    }

    /// 解析 `"1.0"` 这样的写法；别的写法返回 `None`。
    pub fn parse(text: &str) -> Option<Self> {
        let (a, b) = text.split_once('.')?;
        let ok = |s: &str| !s.is_empty() && s.len() <= 9 && s.bytes().all(|c| c.is_ascii_digit());
        if !ok(a) || !ok(b) {
            return None;
        }
        Some(Self::new(a.parse().ok()?, b.parse().ok()?))
    }

    /// 文件版本 `self` 相对于程序版本 `current` 的关系。
    pub fn compat(self, current: FormatVersion) -> Compat {
        if self == current {
            Compat::Current
        } else if self < current {
            Compat::Older
        } else if self.major == current.major {
            Compat::NewerMinor
        } else {
            Compat::NewerMajor
        }
    }
}

impl fmt::Display for FormatVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl Serialize for FormatVersion {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for FormatVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom(format!("版本号应写成\"主.次\"，实际是 {text:?}")))
    }
}

impl JsonSchema for FormatVersion {
    fn schema_name() -> Cow<'static, str> {
        "FormatVersion".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^[0-9]{1,9}\\.[0-9]{1,9}$",
            "description": "格式版本，写成\"主.次\"，如 \"1.0\"。"
        })
    }
}

/// 文件版本与程序版本的关系。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compat {
    Current,
    /// 比程序旧：需要升级。
    Older,
    /// 主版本相同、次版本更新：只读打开。
    NewerMinor,
    /// 主版本更新：尽量只读打开，读不了就拒绝。
    NewerMajor,
}

/// 打开后能不能改。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Access {
    /// 可以修改和保存。
    #[default]
    Editable,
    /// 只读：不能修改，也不能写回文件。
    ReadOnly {
        /// 为什么只读。
        reason: ReadOnlyReason,
        /// 给用户看的说明（中文）。
        message: String,
    },
}

impl Access {
    pub fn is_read_only(&self) -> bool {
        matches!(self, Access::ReadOnly { .. })
    }
}

/// 只读的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReadOnlyReason {
    /// 文件来自更新版本的程序。
    NewerVersion,
    /// 文件内容违反了契约里的规则（例如缺少基础调整图层），不能安全地修改。
    InvalidDocument,
    /// 项目正被另一个窗口或程序打开。由打开项目的一方（N07）判断后调用
    /// [`crate::Engine::set_read_only`] 设置，本包不检查文件锁。
    ProjectLocked,
}

/// 一步升级：把 `from` 版本的 JSON 对象原地改成 `to` 版本。
#[derive(Clone, Copy)]
pub struct Migration {
    /// 文件种类，如 `"shimmer.edit"`。
    pub format: &'static str,
    pub from: FormatVersion,
    pub to: FormatVersion,
    /// 升级函数。只改结构，不得丢掉不认识的字段。失败时返回原因。
    pub apply: fn(&mut Map<String, Value>) -> Result<(), String>,
}

impl fmt::Debug for Migration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Migration({} {} → {})", self.format, self.from, self.to)
    }
}

/// 本程序登记的全部升级步骤。草案期为空（还没有任何旧版本的用户文件）。
pub const MIGRATIONS: &[Migration] = &[];

/// 一份文件的头部检查和升级结果。
#[derive(Debug)]
pub(crate) struct Prepared {
    pub map: Map<String, Value>,
    pub access: Access,
    /// 升级前的版本；没有升级时为 `None`。
    pub upgraded_from: Option<FormatVersion>,
}

/// 检查 `format` 和 `formatVersion`，必要时升级到 `current`。
///
/// 升级成功后把原版本追加到 `upgradedFrom` 列表，并把 `formatVersion` 改为当前版本。
pub(crate) fn prepare(
    mut map: Map<String, Value>,
    format: &str,
    current: FormatVersion,
    migrations: &[Migration],
) -> Result<Prepared, CommandError> {
    match map.get("format").and_then(Value::as_str) {
        Some(f) if f == format => {}
        Some(other) => {
            return Err(CommandError::new(ErrorCode::WrongFormat, format!("文件种类是 {other:?}，应为 {format:?}"))
                .with_field("format")
                .with_arg("expected", format)
                .with_arg("actual", other));
        }
        None => {
            return Err(CommandError::new(ErrorCode::WrongFormat, format!("缺少 format 字段，应为 {format:?}"))
                .with_field("format")
                .with_arg("expected", format));
        }
    }
    let version = map.get("formatVersion").and_then(Value::as_str).and_then(FormatVersion::parse).ok_or_else(|| {
        CommandError::new(ErrorCode::InvalidDocument, "formatVersion 缺失或不是\"主.次\"的写法")
            .with_field("formatVersion")
    })?;

    match version.compat(current) {
        Compat::Current => Ok(Prepared { map, access: Access::Editable, upgraded_from: None }),
        Compat::NewerMinor | Compat::NewerMajor => Ok(Prepared {
            map,
            access: Access::ReadOnly {
                reason: ReadOnlyReason::NewerVersion,
                message: format!(
                    "这份文件来自更新版本的浮光（格式 {version}，本程序支持到 {current}），只能查看，不能修改和保存"
                ),
            },
            upgraded_from: None,
        }),
        Compat::Older => {
            let mut at = version;
            while at < current {
                let step = migrations.iter().find(|m| m.format == format && m.from == at).ok_or_else(|| {
                    CommandError::new(ErrorCode::UnsupportedVersion, format!("不支持从格式 {at} 升级（{format}）"))
                        .with_field("formatVersion")
                        .with_arg("version", at.to_string())
                })?;
                if step.to <= at || step.to > current {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedVersion,
                        format!("升级步骤登记错误：{step:?}"),
                    ));
                }
                (step.apply)(&mut map).map_err(|why| {
                    CommandError::new(
                        ErrorCode::UnsupportedVersion,
                        format!("从 {} 升级到 {} 失败：{why}", step.from, step.to),
                    )
                })?;
                at = step.to;
            }
            map.insert("formatVersion".into(), Value::String(current.to_string()));
            let list = map.entry("upgradedFrom").or_insert_with(|| Value::Array(Vec::new()));
            match list {
                Value::Array(items) => items.push(Value::String(version.to_string())),
                _ => {
                    return Err(CommandError::new(ErrorCode::InvalidDocument, "upgradedFrom 应为列表")
                        .with_field("upgradedFrom"));
                }
            }
            Ok(Prepared { map, access: Access::Editable, upgraded_from: Some(version) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 版本解析() {
        assert_eq!(FormatVersion::parse("1.0"), Some(FormatVersion::new(1, 0)));
        assert_eq!(FormatVersion::parse("12.34"), Some(FormatVersion::new(12, 34)));
        for bad in ["", "1", "1.", ".1", "1.0.0", "a.b", "-1.0", "1.0 ", "9999999999.0", "+1.0"] {
            assert_eq!(FormatVersion::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn 兼容关系() {
        let cur = FormatVersion::new(1, 2);
        assert_eq!(FormatVersion::new(1, 2).compat(cur), Compat::Current);
        assert_eq!(FormatVersion::new(1, 1).compat(cur), Compat::Older);
        assert_eq!(FormatVersion::new(0, 9).compat(cur), Compat::Older);
        assert_eq!(FormatVersion::new(1, 3).compat(cur), Compat::NewerMinor);
        assert_eq!(FormatVersion::new(2, 0).compat(cur), Compat::NewerMajor);
    }
}
