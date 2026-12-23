//! 导出（N09，`IO-20261216-03`）：把修好的照片写成 PNG、TIFF、WebP（JPEG 待接）。
//!
//! 设计说明见 `docs/02-设计/IO-导出.md`。平台无关；写文件全部经过 `shimmer_io` 的导出入口，
//! 只新建、不覆盖。
//!
//! 一张照片的流程：内核按块出线性像素（[`render`]）→ 缩放（[`resample`]）→ 输出锐化（[`sharpen`]）→
//! 目标色彩空间 → 编码（[`encode`]）→ 临时文件 → 换成正式名字。
pub mod encode;
pub mod error;
pub mod exif;
pub mod job;
pub mod name;
mod par;
pub mod queue;
pub mod record;
pub mod render;
pub mod resample;
pub mod settings;
pub mod sharpen;

pub use error::{ExportError, Reason};
pub use settings::ExportSettings;
