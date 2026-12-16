//! "开放"的取值：本程序认识的取值有类型，不认识的（来自更新版本的文件）原样保留。
//!
//! 契约 2.4 第 3 条：每个对象都保留不认识的字段，不认识的类型原样保留。字段靠各结构体里的
//! `extra` 保留；取值靠这里的两种包装：
//!
//! - [`open_str_enum!`]：字符串枚举（混合模式、图层种类等），不认识的字符串存进 `Unknown`。
//! - [`Open<T>`]：带 `kind` 之类标签的对象（图层内容、蒙版形状），标签不认识时整个对象存进 `Unknown`。

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::borrow::Cow;

/// 定义一个开放的字符串枚举：已知取值各是一个变体，其余字符串存进 `Unknown`，写出时原样写回。
/// JSON Schema 只列出已知取值（schema 描述的是本版本）。
#[macro_export]
macro_rules! open_str_enum {
    (
        $(#[doc = $doc:literal])*
        $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $text:literal ),+ $(,)?
        }
    ) => {
        $(#[doc = $doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $( $(#[$vmeta])* $variant, )+
            /// 本程序不认识的取值（来自更新的版本），原样保留。
            Unknown(String),
        }

        impl $name {
            /// 本版本认识的全部取值。
            pub const KNOWN: &'static [&'static str] = &[$($text),+];

            /// 写进文件的字符串。
            pub fn as_str(&self) -> &str {
                match self {
                    $( Self::$variant => $text, )+
                    Self::Unknown(s) => s,
                }
            }

            /// 从字符串得到取值；不认识的进 `Unknown`，不报错。
            pub fn parse(text: &str) -> Self {
                match text {
                    $( $text => Self::$variant, )+
                    other => Self::Unknown(other.to_owned()),
                }
            }

            /// 是否是本版本认识的取值。
            pub fn is_known(&self) -> bool {
                !matches!(self, Self::Unknown(_))
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = <String as ::serde::Deserialize>::deserialize(d)?;
                Ok(Self::parse(&text))
            }
        }

        impl ::schemars::JsonSchema for $name {
            fn schema_name() -> ::std::borrow::Cow<'static, str> {
                ::std::borrow::Cow::Borrowed(stringify!($name))
            }
            fn json_schema(_: &mut ::schemars::SchemaGenerator) -> ::schemars::Schema {
                let mut schema = ::schemars::json_schema!({
                    "type": "string",
                    "enum": [$($text),+],
                });
                let doc: &str = concat!($($doc, "\n",)* "");
                let doc = doc.lines().map(str::trim).collect::<Vec<_>>().join("\n");
                if !doc.trim().is_empty() {
                    schema.insert("description".into(), doc.trim().into());
                }
                schema
            }
        }
    };
}

/// 带标签的对象，用一个字段（如 `kind`）区分种类。`T` 是本版本认识的种类组成的枚举
/// （serde 的内部标签枚举）。
pub trait TaggedKinds: Serialize + DeserializeOwned + JsonSchema {
    /// 标签字段名，如 `"kind"`。
    const TAG: &'static str;
    /// 本版本认识的标签取值。
    const KNOWN: &'static [&'static str];
    /// 这个值的标签。
    fn tag(&self) -> &'static str;
}

/// 认识的种类按类型读入；不认识的整个对象原样保留，写出时原样写回。
#[derive(Clone, Debug, PartialEq)]
pub enum Open<T> {
    /// 本版本认识的种类。
    Known(T),
    /// 不认识的种类（来自更新的版本）：整个对象原样保留。
    Unknown(Map<String, Value>),
}

impl<T: TaggedKinds> Open<T> {
    /// 认识的种类返回 `Some`。
    pub fn known(&self) -> Option<&T> {
        match self {
            Open::Known(v) => Some(v),
            Open::Unknown(_) => None,
        }
    }

    /// 认识的种类返回 `Some`（可改）。
    pub fn known_mut(&mut self) -> Option<&mut T> {
        match self {
            Open::Known(v) => Some(v),
            Open::Unknown(_) => None,
        }
    }

    /// 标签取值；不认识的种类返回文件里写的标签。
    pub fn tag(&self) -> &str {
        match self {
            Open::Known(v) => v.tag(),
            Open::Unknown(map) => map.get(T::TAG).and_then(Value::as_str).unwrap_or(""),
        }
    }
}

impl<T: TaggedKinds> From<T> for Open<T> {
    fn from(v: T) -> Self {
        Open::Known(v)
    }
}

impl<T: TaggedKinds> Serialize for Open<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Open::Known(v) => v.serialize(s),
            Open::Unknown(map) => map.serialize(s),
        }
    }
}

impl<'de, T: TaggedKinds> Deserialize<'de> for Open<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(d)?;
        let Value::Object(map) = value else {
            return Err(D::Error::custom(format!("应为对象，带 `{}` 字段", T::TAG)));
        };
        let Some(tag) = map.get(T::TAG).and_then(Value::as_str) else {
            return Err(D::Error::custom(format!("缺少字符串字段 `{}`", T::TAG)));
        };
        if T::KNOWN.contains(&tag) {
            T::deserialize(Value::Object(map)).map(Open::Known).map_err(D::Error::custom)
        } else {
            Ok(Open::Unknown(map))
        }
    }
}

impl<T: TaggedKinds> JsonSchema for Open<T> {
    fn schema_name() -> Cow<'static, str> {
        T::schema_name()
    }
    fn inline_schema() -> bool {
        true
    }
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        generator.subschema_for::<T>()
    }
}
