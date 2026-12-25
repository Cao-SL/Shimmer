# CORE 契约与通用接口（给其他模块的用法说明）

来源：`CORE-20261216-01`（N05）。正式定义在 `docs/03-规范/契约/`，本文只讲"有哪些类型、怎么调用、哪些稳定、哪些还会变"。代码在 `src/crates/shimmer-contract/`，是这些数据形状的唯一模型模块（铁律 4）：其他包引用它，不复制。

## 1. 包的边界

- `shimmer-contract` 不依赖其他 shimmer 包，也不依赖平台、网络、大模型相关的库，不读写磁盘（只有 `contract-gen` 这个开发工具读写契约目录）。
- 依赖：`serde`、`serde_json`、`schemars`（1.x，用来从类型生成 JSON Schema）。
- 它包含**不含图像处理的文档引擎** `Engine`：校验、执行命令、撤销重做、读写 JSON。图像处理（预览、测量）由内核实现 `Viewer` 接口后接进来。

## 2. 主要类型

| 类型 | 模块 | 说明 |
|---|---|---|
| `EditDocument` | `document` | 一张照片的一种修法：冲洗设置 `develop`、图层 `layers`（第 0 层固定是基础调整图层 `base`）、输出几何 `geometry`、`nextId` |
| `Layer` / `LayerContent` | `document` | 图层的共同属性（名称、开关、不透明度、混合模式、蒙版、来源）+ 内容：调整 `adjustment` / 修复 `retouch` 带操作列表，像素 `pixel` 带图像资产 |
| `Operation` / `ParamValue` | `document` | 一步操作：`type`（如 `adjust.tone`）、`params`（名字 → 值的表）、`source`、`userModified`、`target` |
| `Mask` / `MaskPart` / `MaskShape` | `document` | 蒙版：若干部分相加或相减；形状有画笔、线性渐变、径向渐变、亮度范围、颜色范围、位图 |
| `CanvasRect` / `Rect` | `document` | 原图坐标里的矩形。`CanvasRect` 存在文档里（`canvas`），和其他对象一样带 `extra`；`Rect` 只用作命令参数（`region`），可复制，多余的字段会被拒绝。用 `canvas.rect()` 取范围 |
| `AssetRef` | `document` | 资产引用：`sha256:<64位十六进制>` + 媒体类型；文件名 `<十六进制>.<扩展名>` |
| `Registry` / `OperationSpec` / `ParamSpec` | `registry` | 操作登记表：每种操作的中英文名称和说明、参数类型、硬范围、建议范围、默认值 |
| `Command` / `Outcome` / `Reply` | `command` | 通用操作接口的命令和回复 |
| `CommandError` / `ErrorCode` / `Warning` | `error` | 结构化错误（错误码 + 出错字段 + 参数 + 中文说明）和警告 |
| `Engine` | `engine` | 文档引擎 |
| `ProjectFile` / `PhotoEditsFile` / `ExportLogFile` | `project` | 工程文件：`project.json`、`photos/<编号>/edit.json`、`exports.json` |
| `FormatVersion` / `Access` / `Migration` | `version` | 格式版本、能否修改、升级步骤 |

坐标约定：原图坐标，横竖各归一化到 0～1（左上角 0,0）；长度（半径等）按长边归一化。输出几何（裁剪、旋转、翻转）只在最后生效，图层和蒙版都在原图坐标里。

不认识的内容：每个对象都带 `extra`（JSON 里多出来的字段原样保留）；不认识的图层种类、蒙版形状用 `Open::Unknown` 原样保留；不认识的操作类型、混合模式按字符串保留，并在 `DocumentReport::unknown` 里标出来。界面可以据此显示"这一步本程序不认识"。

## 3. 怎么调用

### 3.1 文档引擎（N06、N08 用）

```rust
use shimmer_contract::{Engine, Registry};
use std::sync::Arc;

let registry = Arc::new(Registry::builtin());
let mut engine = Engine::new(registry.clone());            // 新文档
// 或 Engine::open_json(registry, &text)?                   // 读文件里的编辑文档

// JSON 进、JSON 出：界面（Tauri 命令）、远程调试、自动测试都走这一条
let reply: String = engine.handle_json(r#"{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{"exposure":0.5}}"#);
// 回复：{"apiVersion":"1.0","ok":true,"result":{"kind":"edited","revision":1,"changed":true,"canUndo":true,"canRedo":false,"access":{"mode":"editable"}}}

// Rust 里直接调用
let outcome = engine.execute(&command)?;                   // Result<Outcome, CommandError>
let doc = engine.document();                               // 当前文档，给内核渲染
let text = engine.save_json()?;                            // 写出；只读时返回 readOnly 错误
```

- 每条修改命令要么整体成功，要么返回错误、文档不变。成功后 `revision` 加一（没有实际变化时不加，也不进历史）。
- `batch` 把几条修改命令合成历史里的一步，用于"AI 一次给出的一组操作"或"一次改好几项"。
- 拖动滑块用合并键 `coalesce`：一次拖动生成一个键（如 `crypto.randomUUID()`），拖动中每一下都发带这个键的修改，文档跟着变，历史里只算一步；松手后下一次拖动换新键。中间有别的修改、撤销、重做时不再合并；拖回原值时这一步自动消失。规则见契约《通用操作接口》第 2 节。
- 修改、撤销、重做的回复带齐界面要的状态：`revision`、`changed`、`coalesced`、`canUndo`、`canRedo`、`access`（可否修改及只读原因）、`unknown`（不认识的内容）、`warnings`、`createdIds`。界面靠它刷新状态，不必每次再发 `getDocument`；需要文档内容（例如撤销后滑块的新值）时才发。
- 只读：版本更新（`newerVersion`）和内容违反规则（`invalidDocument`）由引擎打开时判断，写在 `access` 里；只读时修改、撤销、重做返回 `readOnly` 错误，`args.reason` 是原因。"项目被别的窗口占用"的只读由项目层（N07）给出，不进 `access`。
- 撤销重做：`{"cmd":"undo"}`、`{"cmd":"redo"}`；`getHistory` 列出历史。历史最多 10000 步，未改动的图层在各步之间共享内存。
- 新建操作从登记表的默认值开始，默认值保证不改变画面；`params` 只写要改的参数。
- 结果里的 `warnings`：超出建议范围（仍然执行）、非用户来源改了用户手动改过的步骤。

### 3.2 登记表（N06、N08 用）

```rust
let spec = registry.get("adjust.tone").unwrap();
let exposure = spec.param("exposure").unwrap();            // 名称、说明、范围、默认值、步长
registry.export();                                         // 导出给界面：{"cmd":"listOperations"} 的结果相同
```

- 界面的滑块、范围、名称、提示全部从登记表来，不在界面代码里再写一遍。

界面用到的字段（`listOperations` 结果 `result.registry` 里，JSON 字段名）：

| 要什么 | JSON 位置 | 说明 |
|---|---|---|
| 操作 | `operations[].type` | 如 `adjust.tone`；`operations[].name.zh` / `.en` 是操作的显示名，`implemented` 表示内核有没有算法 |
| 参数名 | `operations[].params[].name` | 文档里 `params` 的键，如 `exposure` |
| 中英文显示名 | `params[].label.zh`、`params[].label.en` | 说明文字在 `params[].description.zh` / `.en` |
| 取值种类 | `params[].value.type` | `number`、`bool`、`choice`、`curve`、`point`、`asset`；下面几项只在 `number` 时有 |
| 单位 | `params[].value.unit` | `none`（无单位强度）、`ev`（曝光档）、`kelvin`、`degrees`、`pixels` |
| 步长 | `params[].value.step` | 滑块一格 |
| 硬范围 | `params[].value.min`、`params[].value.max` | 超出返回 `paramOutOfRange` |
| 建议范围 | `params[].value.softMin`、`params[].value.softMax` | 滑块的两端；超出仍然执行，结果里有警告 `outsideSuggestedRange` |
| 默认值 | `params[].value.default` | 等于"不改变画面"；双击复位用它 |

`choice` 的选项在 `params[].value.options[]`（`value`、`label.zh`、`label.en`），`curve` 的点数上限在 `params[].value.maxPoints`，值是 `[[x, y], …]`，x、y 在 0～1，x 严格递增，至少两个点。TypeScript 里对应生成的 `RegistryExport`、`OperationSpec`、`ParamSpec`、`ParamKind`（`Extract<ParamKind, { type: 'number' }>` 是数字参数）。
- 登记表现在是 1.1（`CORE-20261225-02`：新增 `adjust.calibration`、`adjust.blackWhite`、`adjust.grain`，曲线、HSL、颜色分级有了算法）。`order` 就是内核在一层里实际计算的先后，见《操作登记表》第 2.1 节。
- `Registry::unregister` 从登记表里去掉一种操作，测试用它模拟"只认识旧登记表"的程序。
- `OperationSpec::implemented` 表示内核有没有这一步的算法。内核接入时调用 `Registry::set_implemented(["adjust.tone", ...])`；没有算法的操作照常可以存、可以撤销，只是画面没有变化。

### 3.3 内核接入"看"类命令（N06 用）

```rust
impl shimmer_contract::Viewer for MyKernel {
    fn render_preview(&mut self, doc: &EditDocument, region: &Rect, size: (u32, u32), stage: &Stage)
        -> Result<PreviewImage, CommandError> { ... }
    fn measure(&mut self, doc: &EditDocument, region: &Rect, metrics: &[Metric], stage: &Stage)
        -> Result<Measurements, CommandError> { ... }
}
engine.set_viewer(Box::new(kernel));
```

`Stage` 说明看哪一步的画面（JSON 字段 `stage`，省略为 `full`）：

- `Stage::Full`：修图结果，冲洗设置按文档、全部图层（关闭的跳过）、输出几何生效；
- `Stage::Original`：原图，冲洗设置取默认值（`EditDocument::new()` 的 `develop`）、一个图层都不处理（含基础调整图层）、输出几何照常生效，和修图结果取景、尺寸相同，用于按住看原图、左右对比和 AI 的前后比较；
- `Stage::UpToLayer { layer_id }`：冲洗设置按文档，处理到这一层为止（含），不做输出几何。

（2026-12-16 起由原来的 `up_to_layer: Option<&str>` 改为 `stage: &Stage`；JSON 的 `upToLayer` 字段换成 `stage: {kind: "upToLayer", layerId}`。）

引擎先检查区域、尺寸、图层编号，再调用 `Viewer`。没接入时这两条命令返回 `notImplemented`。界面的实时预览不走这条路（走平台层的预览显示接口），这两条给 AI、自动测试和远程调试用。

### 3.4 工程文件（N07 用）

```rust
use shimmer_contract::project::*;
let loaded = load_project(&text)?;          // Loaded { value, access, upgraded_from }
let text = save_project(&loaded.value)?;    // 来自更新版本的文件拒绝写回（readOnly）
let edits = load_photo_edits(&text)?;       // 里面每份编辑文档也各自检查版本
let log = load_export_log(&text)?;
layout::asset_path(photo_id, &asset)        // "photos/<编号>/assets/<十六进制>.png"
```

磁盘读写、原子写入、自动保存、照片指纹的算法都在 N07；本包只管格式。读到版本更新的文件时 `access` 是只读，调用方负责不写回并提示用户；同一项目里其他文件照常工作。

### 3.5 界面（N08 用）

TypeScript 类型由 schema 生成：`src/app/ui/src/contract/shimmer-contract.ts`（放在界面工程里，界面直接 import）。不要手改；类型变了运行 `cargo run -p shimmer-contract --bin contract-gen -- --write`。

外壳的入口是 Tauri 命令 `edit_command`：参数 `{ request: string, doc?: { photoId: string, variantId: string } }`，`request` 是一条命令的 JSON 文本，返回一条回复的 JSON 文本（`src/app/src-tauri/src/edit.rs`，内部就是 `Engine::handle`）。`doc` 格式不对（缺字段、多字段）时 `invoke` 直接被拒绝，不返回回复。空壳页面的用法见 `src/app/ui/src/AdjustPanel.tsx`（按登记表生成的滑块面板；`CORE-20261216-02` 由原来的曝光滑块 `ExposureEdit.tsx` 改名扩展而来）、`src/app/ui/src/shell.ts`（命令队列）和 `src/app/ui/src/edit.ts`（纯函数，有单元测试）：

```ts
const reply = JSON.parse(await invoke<string>('edit_command', { request: JSON.stringify(cmd) })) as Reply
```

哪份文档：

- 不带 `doc`：启动时新建的一份内存文档（空壳页面的测试图），不保存。`CORE-20261216-02` 起空壳应用里打开的照片也用它，每次成功打开一张照片，文档和撤销历史从头开始；登记表用 `shimmer_core::viewer::registry()`（标好内核已有算法的操作）。
- 带 `doc`：按照片编号 `photoId` 和版本编号 `variantId`（虚拟副本）找文档。查找、打开时读入、修改后自动保存由项目模块（N07）实现 `edit.rs` 里的 `DocumentStore`：

  ```rust
  pub trait DocumentStore: Send + Sync {
      fn engine(&self, doc: &DocRef, purpose: Purpose) -> Result<Arc<Mutex<Engine>>, CommandError>; // 找不到时 unknownDocument
      fn changed(&self, doc: &DocRef, engine: &Engine) {}                         // 文档变了之后调用，用于自动保存
  }
  ```

  启动时用 `EditSession::set_store(Arc::new(...))` 装上（`EditSession` 在 Tauri 状态里）。修改、撤销、重做成功且 `changed` 为 true 时外壳调用 `changed`；查、看类命令和没有变化的修改不调用。没有装上时带 `doc` 的命令返回 `unknownDocument`（`field: "doc"`）。编号的格式由 N07 定，外壳不解释。
  `purpose` 是这条命令要拿文档做什么：修改命令（含 `batch`）、`undo`、`redo` 是 `Purpose::Edit`，其余（含解析不了的命令，由引擎照常返回解析错误）是 `Purpose::View`。
  项目被另一个窗口占用这类只读由 N07 在这里给出：`View` 照样给引擎，`Edit` 返回 `readOnly`；引擎自己的只读（`newerVersion`、`invalidDocument`）不受影响。

命令和回复本身不因 `doc` 改变。撤销重做的快捷键：Windows 上 Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z，macOS 上 Command+Z / Shift+Command+Z（`edit.ts` 的 `historyShortcut`），发 `undo` / `redo` 后用 `getDocument` 刷新界面。

注意：生成的类型只描述本版本认识的内容。运行时文档里可能出现不认识的图层种类（`content.kind`）、蒙版形状、混合模式、操作类型（来自更新的版本），界面拿到 `getDocument` 结果后应以 `unknown` 列表为准，把这些项显示为"本程序不认识"，不要假定 `kind` 一定在联合类型里。

## 4. 错误

所有失败都是 `CommandError { code, field, args, message }`。`code` 是稳定的英文代号（如 `paramOutOfRange`、`baseLayerLocked`、`readOnly`），`field` 指出哪个字段（如 `params.exposure`、`commands[1].layerId`），`message` 是给人看的中文。界面按 `code` 决定怎么提示，不解析 `message`。完整列表见 `docs/03-规范/契约/通用操作接口.md`。

## 5. 哪些稳定，哪些还会变

稳定（改动要走变更单）：

- JSON 的整体形状：文档 → 图层 → 内容 → 操作 → 参数表；命令用 `cmd` 区分；回复 `{apiVersion, ok, result | error}`。
- 字段名（camelCase）、错误码名、操作类型名的写法（`<类别>.<名字>`）、图层种类、基础调整图层固定为第 0 层 `base`。
- `Engine` 的 `new` / `open_json` / `execute` / `handle_json` / `document` / `save_json`，`Registry::builtin` / `get` / `export`，`Viewer` 的两个方法。

还会变（契约草案期，首个对外测试版之前可以直接改，变化记在 `CORE-20261216-01` 执行记录或后续变更单里）：

- 各操作的参数名、范围、默认值：N06 落地算法时可能调整（例如色调里各参数的具体含义、曲线点数上限）。
- 白平衡：RAW 的绝对色温和色调在 `develop.color.whiteBalance`，`adjust.whiteBalance` 是相对调整（默认 0）。如果 N06 认为应该合并，走变更单。
- 混合模式的公式、蒙版各形状的精确渲染规则：由 N06 写进契约说明。
- `retouch.*`、`warp.*`、`adjust.skinSmooth`、`adjust.hsl`、`adjust.colorGrading`、`adjust.detail` 只登记了形状，算法在后续需求里做，参数可能还会调整。
- `PhotoEntry` 的指纹字段、`ExportRecord` 的字段：N07、N09 落地时可能增加（新增字段不算破坏）。`ExportRecord` 已按 `CORE-20261216-01` 变更单 2 加了 WebP 和十个可省略字段（成片尺寸、缩放方式、锐化、拍摄信息、压缩），字段表见契约《工程文件》第 4 节；省略时的含义以那张表为准；写着"旧记录，不知道"的，不要当成某个默认设置。
- `Viewer::measure` 的度量种类会增加。
