// 由 shimmer-contract 的 contract-gen 从 JSON Schema 生成，不要手改。
// 来源：docs/03-规范/契约/*.schema.json；重新生成：cargo run -p shimmer-contract --bin contract-gen -- --write
/* eslint-disable */

/** 打开后能不能改。 */
export type Access = {
  mode: "editable";
} | {
  /** 给用户看的说明（中文）。 */
  message: string;
  mode: "readOnly";
  /** 为什么只读。 */
  reason: ReadOnlyReason;
};

/** 资产引用。资产用内容的 SHA-256 命名，单独存放（见工程文件契约），文档里只放引用。 */
export interface AssetRef {
  /** `sha256:` 加 64 位小写十六进制。 */
  hash: string;
  height?: number | null;
  /** `image/png` 或 `application/json`。 */
  mediaType: string;
  /** 图像资产的像素尺寸。 */
  width?: number | null;
  [key: string]: unknown;
}

export interface BitmapShape {
  /** 灰度图像资产（PNG）。按画布范围铺满。 */
  asset: AssetRef;
  [key: string]: unknown;
}

/** 混合模式。公式和计算所用的编码在内核设计（N06）里定，由金样固定。 */
export type BlendMode = "normal" | "multiply" | "screen" | "overlay" | "softLight" | "darken" | "lighten" | "color" | "luminosity";

/** 画笔笔画的集合。 */
export interface BrushShape {
  strokes: BrushStroke[];
  [key: string]: unknown;
}

/** 一笔。 */
export interface BrushStroke {
  /** 擦除笔画。 */
  erase?: boolean;
  /** 流量 0～1。 */
  flow?: number;
  /** 硬度 0～1。 */
  hardness?: number;
  points: [number, number][];
  /** 笔刷半径，按原图长边归一化。 */
  radius: number;
  [key: string]: unknown;
}

/** 画布范围：原图坐标里的矩形（左上角 + 宽高）。存在文档里，所以和其他对象一样保留不认识的字段。 */
export interface CanvasRect {
  height: number;
  width: number;
  x: number;
  y: number;
  [key: string]: unknown;
}

/** 一个选项。 */
export interface ChoiceOption {
  label: Text;
  value: string;
}

/** 过曝和欠曝比例（0～1）。 */
export interface Clipping {
  over: number;
  under: number;
}

/**
 * 颜色范围：色相 `hue`（度，0～360）前后 `hueWidth`（度，0～180）内、饱和度不低于
 * `minSaturation`（0～1）的颜色，`softness`（0～1）控制过渡。
 */
export interface ColorRange {
  hue: number;
  hueWidth: number;
  minSaturation?: number;
  softness?: number;
  [key: string]: unknown;
}

/** 相机色彩。 */
export interface ColorSettings {
  /** 相机色彩配置的名称；`"auto"` 表示按文件自动选择。 */
  profile?: string;
  /** RAW 的白平衡（绝对值）。已经成像的图（JPEG 等）忽略这一项，用调整图层里的相对白平衡。 */
  whiteBalance?: WhiteBalanceSetting;
  [key: string]: unknown;
}

/** 一条命令。JSON 里用 `cmd` 字段区分，多余的字段会被拒绝（防止拼错的字段被悄悄忽略）。 */
export type Command = {
  cmd: "listOperations";
} | {
  cmd: "getDocument";
} | {
  cmd: "getHistory";
} | {
  cmd: "addLayer";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  /** 放在第几层（从下往上数，0 是基础调整，所以最小是 1）；省略表示放在最上面。 */
  index?: number | null;
  layer: NewLayer;
} | {
  cmd: "removeLayer";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  layerId: string;
} | {
  cmd: "moveLayer";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  index: number;
  layerId: string;
} | {
  blendMode?: BlendMode | null;
  cmd: "setLayer";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  enabled?: boolean | null;
  layerId: string;
  name?: string | null;
  opacity?: number | null;
  /** 只用于像素图层：替换图像和位置。 */
  pixel?: PixelContent | null;
} | {
  cmd: "setMask";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  layerId: string;
  mask?: Mask | null;
} | {
  cmd: "setOperation";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  enabled?: boolean | null;
  layerId: string;
  opId?: string | null;
  params?: {
    [key: string]: ParamValue;
  };
  source?: Source | null;
  /** 目标；给出时整体替换原来的目标。 */
  target?: Target | null;
  type: string;
} | {
  cmd: "removeOperation";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  layerId: string;
  opId?: string | null;
  type?: string | null;
} | {
  cmd: "setDevelop";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  develop: DevelopSettings;
} | {
  cmd: "setGeometry";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  geometry: OutputGeometry;
} | {
  cmd: "batch";
  /** 合并键（可选）：历史最上面一步带着同一个键、之后没有别的修改和撤销重做时，这次修改并进那一步（拖动滑块时用）。 */
  coalesce?: string | null;
  /** 至少一条；只能是修改命令，不能再放 batch。 */
  commands: Command[];
  /** 历史里显示的名字；省略时用默认名字。 */
  label?: string | null;
} | {
  cmd: "undo";
} | {
  cmd: "redo";
} | {
  cmd: "renderPreview";
  height: number;
  /** 画面上的一块区域（原图坐标）。 */
  region: Rect;
  /** 看哪一步的画面；省略表示修图结果（全部图层和输出几何）。 */
  stage?: Stage;
  /** 目标像素宽高，1～16384。 */
  width: number;
} | {
  cmd: "measure";
  /** 要量什么，至少一项。 */
  metrics: Metric[];
  /** 区域（原图坐标）；省略表示整个画布。 */
  region?: Rect | null;
  /** 看哪一步的画面；省略表示修图结果（全部图层和输出几何）。 */
  stage?: Stage;
};

/** 命令或读入失败时返回的错误。 */
export interface CommandError {
  /** 翻译用的参数，如 `{"min": -5, "max": 5, "value": 9}`。 */
  args?: {
    [key: string]: unknown;
  };
  code: ErrorCode;
  /** 出错的字段，如 `params.exposure`、`commands[2].layerId`。 */
  field?: string | null;
  /** 默认的中文说明。 */
  message: string;
}

/** 快照里的一条轮廓。 */
export interface Contour {
  closed?: boolean;
  id?: string | null;
  points: [number, number][];
  [key: string]: unknown;
}

/**
 * 裁剪框：中心点（原图坐标）、宽高（分别占原图宽、高的比例，沿裁剪框自己的方向量）、
 * 拉直角度（度，顺时针为正，−45～45）。
 */
export interface Crop {
  angle?: number;
  center: [number, number];
  height: number;
  width: number;
  [key: string]: unknown;
}

/** 解码选项。 */
export interface DecodeSettings {
  /** RAW 高光的处理方式。 */
  highlights?: HighlightMode;
  [key: string]: unknown;
}

/** 冲洗设置：解码选项、相机色彩、镜头校正。默认值等于"按相机拍摄时的设置，不做额外校正"。 */
export interface DevelopSettings {
  color?: ColorSettings;
  decode?: DecodeSettings;
  lens?: LensSettings;
  [key: string]: unknown;
}

/** 编辑文档。 */
export interface EditDocument {
  /** 画布范围（原图坐标）。不扩图时是 `{x:0, y:0, width:1, height:1}`。 */
  canvas?: CanvasRect;
  /** 冲洗设置：最先做的事，一份文档只有一组。 */
  develop?: DevelopSettings;
  /** 固定为 `"shimmer.edit"`。 */
  format: string;
  /** 格式版本。 */
  formatVersion: FormatVersion;
  /** 输出几何：最后做的事，一份文档只有一组。 */
  geometry?: OutputGeometry;
  /** 图层列表，从下到上。第一个固定是基础调整图层。 */
  layers: Layer[];
  /**
   * 下一个自动编号。命令没有给编号时，按这个计数器依次生成 `L<n>`（图层）、`op<n>`（操作），
   * 保证同一段命令重放时编号相同。
   */
  nextId?: number;
  /** 升级记录：这份文档是从哪些旧版本升上来的，按升级顺序。没有升级过时省略。 */
  upgradedFrom?: FormatVersion[];
  [key: string]: unknown;
}

/** 修改、撤销、重做的结果。 */
export interface EditResult {
  /**
   * 能不能修改。修改成功时总是可修改；放在这里是为了让界面每次都拿到同一组状态。
   * 只读时修改、撤销、重做都会失败，错误码 `readOnly`，`args.reason` 是原因。
   */
  access: Access;
  canRedo: boolean;
  canUndo: boolean;
  /** 文档有没有变化。设成和原来一样的值时为 false，也不进历史。 */
  changed: boolean;
  /** 这次修改并进了历史最上面那一步（见命令的 `coalesce`），没有新开一步。 */
  coalesced?: boolean;
  /** 这条命令新建的图层和操作的编号，按建立顺序。 */
  createdIds?: string[];
  /** 文档的修订号：每次文档变化（含撤销、重做）加 1。 */
  revision: number;
  /** 执行后文档里不认识的内容（原样保留，渲染时跳过），与 `getDocument` 的 `unknown` 相同。 */
  unknown?: UnknownContent[];
  /** 提示（例如超出建议范围）。 */
  warnings?: Warning[];
}

/** 错误码。新增错误码属于向后兼容的新增（次版本）；调用方遇到不认识的错误码按"失败"处理。 */
export type ErrorCode = "invalidJson" | "truncatedJson" | "tooDeep" | "invalidCommand" | "wrongFormat" | "unsupportedVersion" | "readOnly" | "invalidDocument" | "unknownLayer" | "duplicateId" | "invalidId" | "baseLayerLocked" | "layerKindMismatch" | "unknownOperationType" | "operationNotAllowed" | "operationNotFound" | "duplicateOperation" | "unknownParam" | "paramTypeMismatch" | "paramOutOfRange" | "notFinite" | "invalidValue" | "pixelAssetRequired" | "invalidAsset" | "invalidIndex" | "notEditCommand" | "nothingToUndo" | "nothingToRedo" | "notImplemented" | "viewerFailed" | "unknownDocument";

/** TIFF 的压缩方式：none 不压缩，deflate 无损压缩。 */
export type ExportCompression = "none" | "deflate";

/** 导出的文件格式。 */
export type ExportFileFormat = "jpeg" | "png" | "tiff" | "webp";

/** 导出记录 `exports.json`。 */
export interface ExportLogFile {
  /** 固定为 `"shimmer.exports"`。 */
  format: string;
  formatVersion: FormatVersion;
  records?: ExportRecord[];
  upgradedFrom?: FormatVersion[];
  [key: string]: unknown;
}

/** 成片里保留哪些拍摄信息：all 全部，shooting 只留拍摄参数，none 不保留。 */
export type ExportMetadata = "all" | "shooting" | "none";

/** 一次导出。 */
export interface ExportRecord {
  /** 每通道位数：8 或 16。 */
  bitDepth: number;
  /** 输出色彩空间名称，如 `sRGB`。 */
  colorSpace: string;
  /** 压缩方式，只对 TIFF 有意义；省略表示旧记录，不知道。 */
  compression?: ExportCompression | null;
  /** 导出时编辑文档的 SHA-256（`sha256:` 加十六进制），用来判断导出之后有没有再改过。 */
  documentHash?: string | null;
  /** 是否允许放大；省略表示 `false`。 */
  enlarge?: boolean | null;
  /** 导出时间，RFC 3339（UTC）。 */
  exportedAt: string;
  fileFormat: ExportFileFormat;
  /** 成片的像素高（≥1）；省略表示旧记录，不知道。 */
  height?: number | null;
  id: string;
  /** 长边像素；省略表示原尺寸。 */
  longEdge?: number | null;
  /** 是否无损，只对 WebP 有意义；省略时有 `quality` 为有损，否则无损。 */
  lossless?: boolean | null;
  /** 拍摄信息保留哪一档；省略表示旧记录，不知道。 */
  metadata?: ExportMetadata | null;
  /** 导出文件的绝对路径。 */
  path: string;
  photoId: string;
  /** 有损格式的质量 1～100。 */
  quality?: number | null;
  /** 内核的渲染版本号（N06）：算法改动让结果变化时升级。 */
  renderVersion: string;
  /** 输出锐化的强度；省略表示旧记录，不知道。 */
  sharpenLevel?: ExportSharpenLevel | null;
  /** 输出锐化针对的用途；省略表示锐化关闭，或旧记录。 */
  sharpenMedium?: ExportSharpenMedium | null;
  /** 缩放方式；省略时有 `longEdge` 按长边，否则原尺寸。 */
  sizeMode?: ExportSizeMode | null;
  /** 像素数或百分比，看 `sizeMode`；原尺寸时没有。 */
  sizeValue?: number | null;
  variantId: string;
  /** 成片的像素宽（≥1）；省略表示旧记录，不知道。 */
  width?: number | null;
  [key: string]: unknown;
}

/** 输出锐化的强度：off 关闭，low 低，medium 中，high 高。 */
export type ExportSharpenLevel = "off" | "low" | "medium" | "high";

/** 输出锐化针对的用途：screen 屏幕，print 打印。 */
export type ExportSharpenMedium = "screen" | "print";

/** 导出时怎么定成片尺寸：original 原尺寸，longEdge 按长边，shortEdge 按短边，percent 按百分比。 */
export type ExportSizeMode = "original" | "longEdge" | "shortEdge" | "percent";

/** 照片指纹（`IO-20261216-01` 5.3）。各项的算法在 N07 定。 */
export interface Fingerprint {
  /** 机型。 */
  camera?: string | null;
  /** 拍摄时间（照片元数据，原样）。 */
  captureTime?: string | null;
  /** 完整哈希（后台计算，算完之前省略）。 */
  fullHash?: string | null;
  height?: number | null;
  /** 文件修改时间，RFC 3339。 */
  modifiedAt: string;
  /** 快速哈希（文件头尾各取一段）。 */
  quickHash: string;
  /** 文件大小（字节）。 */
  size: number;
  /** 摆正后的像素宽高。 */
  width?: number | null;
  [key: string]: unknown;
}

/** 格式版本，写成"主.次"，如 "1.0"。 */
export type FormatVersion = string;

/** 几何快照：点、轮廓、控制点，全部是原图坐标。大的数据放资产。 */
export interface GeometrySnapshot {
  /** 生成这份快照时所用的分析结果的版本（不解释）。 */
  analysis?: string | null;
  /** 放不进文档的大数据（如液化的笔画）。 */
  asset?: AssetRef | null;
  /** 轮廓，如身体的边缘。 */
  contours?: Contour[];
  /** 命名的控制点，如脸部关键点 `jawLeft`。 */
  controlPoints?: {
    [key: string]: [number, number];
  };
  /** 点，如修复画笔的斑点。 */
  points?: SnapshotPoint[];
  [key: string]: unknown;
}

/** RAW 高光的处理方式：clip 截断，blend 混合，reconstruct 重建。 */
export type HighlightMode = "clip" | "blend" | "reconstruct";

/** 直方图：每组 `bins` 个计数。 */
export interface Histogram {
  bins: number;
  blue: number[];
  green: number[];
  luminance: number[];
  red: number[];
}

/** 历史里的一步。 */
export interface HistoryEntry {
  /** 产生这一步的命令名。 */
  command: string;
  /** 显示用的名字：`batch` 的 `label`，或命令名加对象（如 `setOperation adjust.tone`）。 */
  label: string;
}

/** 修改历史。 */
export interface HistoryView {
  canRedo: boolean;
  canUndo: boolean;
  /** 全部步骤，从旧到新。 */
  entries: HistoryEntry[];
  /** 当前处在第几步之后（0 表示全部撤销）。`entries[..position]` 已生效，其余可重做。 */
  position: number;
}

/** 一个图层。种类相关的内容在 `content` 里。 */
export interface Layer {
  blendMode?: BlendMode;
  /** 种类相关的内容。 */
  content: LayerContent;
  enabled?: boolean;
  /** 文档内唯一的编号。基础调整图层固定为 `"base"`。 */
  id: string;
  /** 蒙版；省略表示整张图都受影响。 */
  mask?: Mask | null;
  /** 显示名称。 */
  name?: string;
  /** 不透明度 0～1。 */
  opacity?: number;
  /** 这个图层是谁加的。 */
  source?: Source;
  [key: string]: unknown;
}

/** 图层的内容，按 `kind` 区分。 */
export type LayerContent = OperationList & {
  kind: "adjustment";
} | OperationList & {
  kind: "retouch";
} | PixelContent & {
  kind: "pixel";
};

/** 图层种类：adjustment 调整图层，retouch 修复图层，pixel 像素图层。 */
export type LayerKind = "adjustment" | "retouch" | "pixel";

/** 一种图层的说明和它特有的属性。 */
export interface LayerKindSpec {
  description: Text;
  kind: LayerKind;
  name: Text;
  /** 这种图层特有的属性（如像素图层的位置、缩放、旋转）。 */
  properties: ParamSpec[];
}

/** 镜头校正。默认关闭。 */
export interface LensSettings {
  chromaticAberration?: boolean;
  distortion?: boolean;
  enabled?: boolean;
  /** 镜头配置名称；省略表示按文件自动识别。 */
  profile?: string | null;
  vignetting?: boolean;
  [key: string]: unknown;
}

export interface LinearGradient {
  end: [number, number];
  start: [number, number];
  [key: string]: unknown;
}

/** 亮度范围：`low`～`high` 之间完全选中，向外 `softness` 内过渡。取值都在 0～1。 */
export interface LuminanceRange {
  high: number;
  low: number;
  softness?: number;
  [key: string]: unknown;
}

/** 蒙版：若干部分按顺序加减组合。没有任何部分时等于"什么都不选"。 */
export interface Mask {
  parts: MaskPart[];
  [key: string]: unknown;
}

/** 蒙版部分的组合方式：add 加上，subtract 减去。 */
export type MaskMode = "add" | "subtract";

/** 蒙版的一部分。 */
export interface MaskPart {
  /** 羽化半径，按原图长边归一化，0～0.5。 */
  feather?: number;
  invert?: boolean;
  mode?: MaskMode;
  /** 形状，按 `kind` 区分。 */
  shape: MaskShape;
  [key: string]: unknown;
}

/** 蒙版形状。 */
export type MaskShape = BrushShape & {
  kind: "brush";
} | LinearGradient & {
  kind: "linearGradient";
} | RadialGradient & {
  kind: "radialGradient";
} | LuminanceRange & {
  kind: "luminanceRange";
} | ColorRange & {
  kind: "colorRange";
} | BitmapShape & {
  kind: "bitmap";
};

/** 平均颜色。 */
export interface MeanColor {
  /** 工作空间里的线性值。 */
  linear: [number, number, number];
  /** 换成 sRGB 8 位后的值。 */
  srgb8: [number, number, number];
}

/** 量出来的数字；只有请求了的项才有。 */
export interface Measurements {
  clipping?: Clipping | null;
  histogram?: Histogram | null;
  meanColor?: MeanColor | null;
}

/** 要量的一项。 */
export type Metric = {
  bins?: number;
  metric: "histogram";
} | {
  metric: "meanColor";
} | {
  metric: "clipping";
};

/** 新图层。 */
export interface NewLayer {
  blendMode?: BlendMode | null;
  enabled?: boolean | null;
  /** 编号；省略时自动生成 `L<n>`。 */
  id?: string | null;
  kind: LayerKind;
  mask?: Mask | null;
  /** 名称；省略时用图层种类的名称。 */
  name?: string | null;
  opacity?: number | null;
  /** 像素图层必填：图像资产和位置。 */
  pixel?: PixelContent | null;
  /** 省略表示用户。 */
  source?: Source | null;
}

/** 一步编辑操作。类型和参数由操作登记表规定。 */
export interface Operation {
  enabled?: boolean;
  /** 文档内唯一的编号。 */
  id: string;
  /** 操作版本：算法或参数含义改变时由登记表升级。 */
  opVersion?: number;
  /** 参数。键是登记表里的参数名。 */
  params?: {
    [key: string]: ParamValue;
  };
  /** 这一步是谁做的。 */
  source?: Source;
  /** 需要定位的操作的目标（修复画笔的点、液化的关键点等）。 */
  target?: Target | null;
  /** 操作类型，"种类.名称"，如 `adjust.tone`。 */
  type: string;
  /** 由别的来源（预设、同步、AI）建立之后，用户手动改过。之后非用户来源的修改会得到提示。 */
  userModified?: boolean;
  [key: string]: unknown;
}

/** 调整图层和修复图层的操作列表。 */
export interface OperationList {
  operations?: Operation[];
  [key: string]: unknown;
}

/** 一种操作的登记。 */
export interface OperationSpec {
  description: Text;
  /** 内核是否已有算法（运行时由内核报告）。没有算法的操作界面上不出现。 */
  implemented: boolean;
  /** 能放在哪种图层里。 */
  layerKinds: LayerKind[];
  /** 能否只作用于蒙版选中的局部（放进带蒙版的图层）。 */
  localizable: boolean;
  name: Text;
  /** 操作版本。 */
  opVersion: number;
  /** 图层内的处理顺序，小的先做。 */
  order: number;
  params: ParamSpec[];
  /** 是否需要目标（几何快照）。 */
  target: TargetRule;
  /** 类型名，"种类.名称"。 */
  type: string;
}

/** 命令的结果，按 `kind` 区分。 */
export type Outcome = {
  kind: "operations";
  registry: RegistryExport;
} | {
  access: Access;
  document: EditDocument;
  kind: "document";
  revision: number;
  /** 文档里不认识的内容（原样保留，渲染时跳过）。 */
  unknown?: UnknownContent[];
} | {
  history: HistoryView;
  kind: "history";
} | EditResult & {
  kind: "edited";
} | {
  image: PreviewImage;
  kind: "preview";
} | {
  kind: "measurements";
  measurements: Measurements;
};

/** 输出几何：裁剪（含拉直角度）→ 90° 旋转 → 翻转，按这个顺序。默认不改变画面。 */
export interface OutputGeometry {
  /** 裁剪；省略表示不裁剪。 */
  crop?: Crop | null;
  flipHorizontal?: boolean;
  flipVertical?: boolean;
  /** 顺时针转几个 90°，0～3。 */
  quarterTurns?: number;
  [key: string]: unknown;
}

/** 参数的取值规则，按 `type` 区分。 */
export type ParamKind = {
  default: number;
  max: number;
  min: number;
  softMax: number;
  softMin: number;
  step: number;
  type: "number";
  unit: Unit;
} | {
  default: boolean;
  type: "bool";
} | {
  default: string;
  options: ChoiceOption[];
  type: "choice";
} | {
  default: [number, number][];
  maxPoints: number;
  type: "curve";
} | {
  default: [number, number];
  type: "point";
} | {
  mediaTypes: string[];
  type: "asset";
};

/** 一个参数的登记。 */
export interface ParamSpec {
  description: Text;
  label: Text;
  /** 参数名（文档里的键），camelCase。 */
  name: string;
  /** 取值规则。 */
  value: ParamKind;
}

/** 参数取值：null、布尔、数字、选项字符串、点列表、点或资产引用，由登记表规定用哪一种。 */
export type ParamValue = null | boolean | number | string | [number, number][] | [number, number] | AssetRef;

/** 一张照片的编辑文件 `photos/<编号>/edit.json`：当前修法和其他修法（虚拟副本）。 */
export interface PhotoEditsFile {
  /** 当前显示的修法的编号。 */
  activeVariant: string;
  /** 固定为 `"shimmer.photoEdits"`。 */
  format: string;
  formatVersion: FormatVersion;
  photoId: string;
  upgradedFrom?: FormatVersion[];
  /** 全部修法，至少一种。 */
  variants: Variant[];
  [key: string]: unknown;
}

/** 项目里的一张照片。 */
export interface PhotoEntry {
  /** 同时拍出的配对文件（RAW + JPEG 中的另一个）的绝对路径。 */
  companion?: string | null;
  /** 指纹：找不到文件或文件被替换时靠它重新关联。 */
  fingerprint: Fingerprint;
  flag?: PhotoFlag;
  /** 照片编号（加入项目时随机分配，与路径无关），也是 `photos/<编号>/` 的目录名。 */
  id: string;
  /** 原图的绝对路径（最后一次找到它的位置）。 */
  path: string;
  /** 星级 0～5。 */
  rating?: number;
  [key: string]: unknown;
}

/** 旗标：none 无，pick 选用，reject 排除。 */
export type PhotoFlag = "none" | "pick" | "reject";

/** 照片来源。 */
export interface PhotoSource {
  kind: PhotoSourceKind;
  /** 绝对路径（本机路径、映射盘符或 `\\` 网络路径）。 */
  path: string;
  [key: string]: unknown;
}

/** 照片来源的种类：folder 文件夹，files 单张照片。 */
export type PhotoSourceKind = "folder" | "files";

/** 像素图层的内容：一份图像资产，以及它放在哪里。 */
export interface PixelContent {
  /** 图像资产（无损格式）。 */
  asset: AssetRef;
  /** 图像中心在原图坐标里的位置。 */
  center?: [number, number];
  /** 旋转角度（度，顺时针为正）。 */
  rotation?: number;
  /** 缩放：1 表示图像的长边等于原图的长边。 */
  scale?: number;
  [key: string]: unknown;
}

/** 像素格式。 */
export type PixelFormat = "rgba8Srgb";

/** 预览图。 */
export interface PreviewImage {
  /** 像素数据，按行从上到下，Base64。 */
  data: string;
  height: number;
  pixelFormat: PixelFormat;
  width: number;
}

/** 项目描述 `project.json`。 */
export interface ProjectFile {
  /** 建立时间，RFC 3339（UTC），如 `2026-12-16T08:00:00Z`。 */
  createdAt: string;
  /** 固定为 `"shimmer.project"`。 */
  format: string;
  formatVersion: FormatVersion;
  /** 项目编号（建立时随机生成，与路径无关）。 */
  id: string;
  name: string;
  photos?: PhotoEntry[];
  /** 项目设置（各需求按需增加字段）。 */
  settings?: ProjectSettings;
  /** 照片来源：打开的文件夹或单张照片。 */
  sources?: PhotoSource[];
  upgradedFrom?: FormatVersion[];
  [key: string]: unknown;
}

/** 项目设置。 */
export type ProjectSettings = {
  [key: string]: unknown;
};

export interface RadialGradient {
  /** 旋转角度（度）。 */
  angle?: number;
  center: [number, number];
  /** 水平半径，按原图长边归一化。 */
  radiusX: number;
  /** 垂直半径，按原图长边归一化。 */
  radiusY: number;
  [key: string]: unknown;
}

/** 只读的原因。 */
export type ReadOnlyReason = "newerVersion" | "invalidDocument";

/**
 * 原图坐标里的矩形（左上角 + 宽高），只用作命令的参数，和命令一样拒绝多余的字段。
 * 存进文档的画布范围用 [`CanvasRect`]，那里不认识的字段要保留。
 */
export interface Rect {
  height: number;
  width: number;
  x: number;
  y: number;
}

/** 登记表导出的机器可读文件：界面、测试和以后生成大模型工具定义都读它。 */
export interface RegistryExport {
  /** 固定为 `"shimmer.registry"`。 */
  format: string;
  formatVersion: FormatVersion;
  /** 图层种类。 */
  layerKinds: LayerKindSpec[];
  /** 所有图层共有的属性：不透明度、混合模式。 */
  layerProperties: ParamSpec[];
  /** 蒙版形状的种类。 */
  maskShapes: ChoiceOption[];
  /** 全部操作，按"图层种类、处理顺序、类型名"排列。 */
  operations: OperationSpec[];
}

/** 接口的回复：成功时有 `result`，失败时有 `error`。 */
export interface Reply {
  apiVersion: FormatVersion;
  error?: CommandError | null;
  ok: boolean;
  result?: Outcome | null;
}

/** 语义引用：一个不解释的实体编号和部位名（留给 N16）。 */
export interface SemanticRef {
  entity: string;
  part?: string | null;
  [key: string]: unknown;
}

/** 快照里的一个点。 */
export interface SnapshotPoint {
  center: [number, number];
  /** 每个点可以单独开关。 */
  enabled?: boolean;
  /** 点的编号（如分析结果里的斑点编号），可省略。 */
  id?: string | null;
  /** 半径，按原图长边归一化。 */
  radius: number;
  /** 修复时取样的位置；省略表示由内核自动选。 */
  sample?: [number, number] | null;
  [key: string]: unknown;
}

/** 来源：谁做的这一步，可带一个引用（预设编号、同步来源照片、对话意图编号等，不解释）。 */
export interface Source {
  by: SourceKind;
  ref?: string | null;
  [key: string]: unknown;
}

/** 来源：user 用户，preset 预设，sync 从别的照片同步，ai 大模型。 */
export type SourceKind = "user" | "preset" | "sync" | "ai";

/** "看"类命令看哪一步的画面（契约《通用操作接口》"看"一节）。 */
export type Stage = {
  kind: "full";
} | {
  kind: "original";
} | {
  kind: "upToLayer";
  layerId: string;
};

/** 需要定位的操作的目标：几何快照必有，语义引用可选。 */
export interface Target {
  /** 语义引用（留给图像理解 N16），只保存、不解释。 */
  semantic?: SemanticRef | null;
  /** 渲染真正使用的几何数据。 */
  snapshot: GeometrySnapshot;
  [key: string]: unknown;
}

/** 操作是否需要目标（几何快照）。 */
export type TargetRule = "none" | "optional" | "required";

/** 中英文两种文字。 */
export interface Text {
  en: string;
  zh: string;
}

/** 参数的单位。 */
export type Unit = "none" | "ev" | "kelvin" | "degrees" | "pixels";

/** 一处不认识的内容。 */
export interface UnknownContent {
  /** 所在图层。 */
  layerId: string;
  /** 文件里写的名字，如操作类型名。 */
  name: string;
  /** 所在操作（如果是操作）。 */
  opId?: string | null;
  /** 不认识的是什么。 */
  what: UnknownWhat;
}

/** 不认识的内容的种类。 */
export type UnknownWhat = "layerKind" | "blendMode" | "maskShape" | "operationType" | "operationVersion";

/** 一种修法。 */
export interface Variant {
  /** 编辑文档（带自己的格式版本）。 */
  document: EditDocument;
  id: string;
  name: string;
  [key: string]: unknown;
}

/** 命令成功时附带的提示。 */
export interface Warning {
  args?: {
    [key: string]: unknown;
  };
  code: WarningCode;
  field?: string | null;
  message: string;
}

/** 提示码：命令成功了，但有需要让用户知道的事。 */
export type WarningCode = "outsideSuggestedRange" | "overridesUserChange";

/** RAW 白平衡模式：asShot 拍摄时，auto 自动，custom 自定义。 */
export type WhiteBalanceMode = "asShot" | "auto" | "custom";

/**
 * RAW 白平衡。`asShot` 是拍摄时的设置（默认，不改变画面）；`custom` 时用 `temperature`（K，
 * 2000～50000）和 `tint`（−150～150）。
 */
export interface WhiteBalanceSetting {
  mode?: WhiteBalanceMode;
  temperature?: number | null;
  tint?: number | null;
  [key: string]: unknown;
}
