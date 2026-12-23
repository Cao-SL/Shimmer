//! 契约的唯一模型模块（铁律 4）。
//!
//! 编辑文档、操作登记表、通用操作接口、工程文件的数据形状只在这里定义，其他包引用它，不各自复制
//! 一份。JSON Schema 和界面用的 TypeScript 类型由这里生成（`contract-gen`），手改会被检查拦下。
//!
//! 还包含不含图像处理的**文档引擎**（[`Engine`]）：按登记表校验、执行命令、撤销重做、读写 JSON。
//! 对外只有一套通用调用接口：界面、自动测试、远程调试和 AI 用的是同一套，这里不写任何只为 AI
//! 准备的逻辑。
//!
//! 本包不依赖任何其他 shimmer 包，不依赖平台、网络和大模型相关的库。契约类型和文档引擎不做输入输出；
//! 唯一的例外是开发工具 [`generate`]（供 `contract-gen` 用），它读写仓库里的生成文件。
//! 契约说明见 `docs/03-规范/契约/`，给其他模块的用法说明见 `docs/02-设计/CORE-契约与通用接口.md`。

pub mod open;

mod builtin;
pub mod command;
pub mod document;
pub mod engine;
pub mod error;
pub mod generate;
pub mod json;
pub mod load;
pub mod project;
pub mod registry;
pub mod validate;
pub mod version;

pub use command::{API_VERSION, Command, EditResult, Metric, NewLayer, Outcome, Reply, Stage, Viewer};
pub use document::{
    AssetRef, BASE_LAYER_ID, BlendMode, CanvasRect, EDIT_FORMAT, EDIT_VERSION, EditDocument, Layer, LayerContent,
    LayerKind, Mask, MaskPart, MaskShape, Operation, ParamValue, Point, Rect, Source, SourceKind, Target,
};
pub use engine::Engine;
pub use error::{CommandError, ErrorCode, Warning, WarningCode};
pub use load::{Loaded, load_edit_document, save_edit_document};
pub use registry::{OperationSpec, ParamKind, ParamSpec, Registry, RegistryExport};
pub use validate::{DocumentReport, UnknownContent};
pub use version::{Access, FormatVersion, Migration};
