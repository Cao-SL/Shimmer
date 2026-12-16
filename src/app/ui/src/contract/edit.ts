// 编辑文档、操作登记表、通用操作接口的数据形状。
//
// 【临时】按 CORE-20261216-01 需求计划 2.4 的规则手写，第二段换成 N05 由 shimmer-contract 生成的
// TypeScript 类型，届时删除本文件，界面其余代码只改 import。字段名以 N05 的契约文档为准。
//
// 全部字段都是只读的：界面拿到的文档只用来显示，改文档只能发"改"类命令（铁律 3、2.4 第 14 条），
// tools/dev/check-ui-boundary.mjs 另有静态检查。

/** 中英文两种写法。登记表里的名称和说明用它，界面按当前语言取 */
export type Localized = Readonly<Record<'zh-CN' | 'en', string>>

export const EDIT_DOCUMENT_VERSION = '1.0'

// ---------- 编辑文档 ----------

export type SourceKind = 'user' | 'preset' | 'sync' | 'ai'
export interface OpSource {
  readonly kind: SourceKind
  /** 预设名、AI 对话编号等，不解释 */
  readonly ref?: string
}

export type ParamValue = number | boolean | string | readonly unknown[]

/** 需要定位的操作的目标：几何快照必有，语义引用可选（留给 N16） */
export interface Target {
  readonly geometry: Readonly<Record<string, unknown>>
  readonly semantic?: { readonly id: string; readonly part?: string }
}

export interface Operation {
  /** "种类.名称"，例如 adjust.tone */
  readonly type: string
  readonly version: number
  readonly enabled: boolean
  readonly params: Readonly<Record<string, ParamValue>>
  readonly source: OpSource
  readonly userModified: boolean
  readonly target?: Target
}

export const BLEND_MODES = ['normal', 'multiply', 'screen', 'overlay', 'soft-light', 'darken', 'lighten', 'color', 'luminosity'] as const
export type BlendMode = (typeof BLEND_MODES)[number]

export type MaskPartKind = 'brush' | 'linear' | 'radial' | 'luminance-range' | 'color-range' | 'bitmap'
export interface MaskPart {
  readonly kind: MaskPartKind
  readonly mode: 'add' | 'subtract'
  readonly feather: number
  readonly invert: boolean
  /** 各部分自己的几何数据（原图坐标，0～1） */
  readonly data: Readonly<Record<string, unknown>>
}
export interface Mask {
  readonly parts: readonly MaskPart[]
}

export type LayerKind = 'adjustment' | 'retouch' | 'pixel'

interface LayerBase {
  readonly id: string
  /** 用户起的名字；基础调整图层为空，界面显示"基础调整" */
  readonly name: string
  readonly enabled: boolean
  /** 0～1 */
  readonly opacity: number
  readonly blend: BlendMode
  readonly mask?: Mask
  readonly source: OpSource
}

export interface AdjustmentLayer extends LayerBase {
  readonly kind: 'adjustment'
  /** 最底下的基础调整图层：没有蒙版，不能删除和移动 */
  readonly base?: boolean
  readonly ops: readonly Operation[]
}
export interface RetouchLayer extends LayerBase {
  readonly kind: 'retouch'
  readonly ops: readonly Operation[]
}
export interface AssetRef {
  /** 内容哈希 */
  readonly hash: string
  readonly mediaType: string
}
export interface PixelLayer extends LayerBase {
  readonly kind: 'pixel'
  readonly asset: AssetRef
  readonly transform: { readonly x: number; readonly y: number; readonly scale: number; readonly rotation: number }
}
export type Layer = AdjustmentLayer | RetouchLayer | PixelLayer

export interface Develop {
  readonly decode: Readonly<Record<string, unknown>>
  readonly cameraProfile: string
  readonly lensCorrection: boolean
}
export interface Geometry {
  readonly crop: { readonly x: number; readonly y: number; readonly w: number; readonly h: number } | null
  readonly rotation: number
  readonly flipH: boolean
  readonly flipV: boolean
}

/** 一张照片的一种修法 */
export interface EditDocument {
  readonly formatVersion: string
  readonly develop: Develop
  /** 从下到上 */
  readonly layers: readonly Layer[]
  readonly geometry: Geometry
}

// ---------- 操作登记表 ----------

export type ParamUnit = 'ev' | 'percent' | 'kelvin' | 'degree' | 'none'
export interface NumberParamSpec {
  readonly name: string
  /** 显示名。CORE-01 2.4 第 9 条没有写参数的显示名，界面需要它（提给 N05，见 UI-主界面 第 6 节） */
  readonly label: Localized
  readonly type: 'number'
  readonly unit: ParamUnit
  /** 超出就拒绝 */
  readonly hard: readonly [number, number]
  /** 滑块的范围；超出给提示但允许 */
  readonly soft: readonly [number, number]
  /** 等于"不改变画面" */
  readonly default: number
  readonly step: number
}
/** 曲线的点、色轮这类需要专用控件的参数（N11），界面现在不为它们生成控件 */
export interface OtherParamSpec {
  readonly name: string
  readonly label: Localized
  readonly type: 'points' | 'color' | 'enum' | 'boolean'
  readonly default: ParamValue
}
export type ParamSpec = NumberParamSpec | OtherParamSpec

export interface OpSpec {
  readonly type: string
  readonly version: number
  /** 能放在哪种图层里 */
  readonly layerKinds: readonly LayerKind[]
  /** 图层内的处理顺序 */
  readonly order: number
  readonly name: Localized
  readonly description: Localized
  readonly params: readonly ParamSpec[]
  /** 内核在运行时报告有没有算法；没有算法的操作界面上不出现（2.4 第 11 条） */
  readonly implemented: boolean
}

// ---------- 通用操作接口 ----------

export interface DocRef {
  readonly photoId: string
  readonly variantId: string
}

/** 原图坐标下的一块区域，0～1 */
export interface Region {
  readonly x: number
  readonly y: number
  readonly w: number
  readonly h: number
}

interface ModifyBase {
  readonly doc: DocRef
  /**
   * 合并键：连续几条带相同合并键的"改"命令合成一步撤销历史（一次拖动从按下到松手算一步）。
   * CORE-01 2.4 第 12 条只说了"把几条命令合成一步"；拖动过程中逐条合并的方式要 N05 定，见 UI-主界面 第 6 节。
   */
  readonly coalesce?: string
}

export type ModifyCommand =
  | (ModifyBase & { readonly cmd: 'layer.add'; readonly layer: { readonly kind: LayerKind; readonly name: string }; readonly index?: number })
  | (ModifyBase & { readonly cmd: 'layer.remove'; readonly layerId: string })
  | (ModifyBase & { readonly cmd: 'layer.move'; readonly layerId: string; readonly index: number })
  | (ModifyBase & {
      readonly cmd: 'layer.set'
      readonly layerId: string
      readonly props: { readonly name?: string; readonly enabled?: boolean; readonly opacity?: number; readonly blend?: BlendMode }
    })
  | (ModifyBase & {
      readonly cmd: 'op.set'
      readonly layerId: string
      readonly type: string
      /** 只给要改的参数；这一层没有这种调整时按登记表的默认值新建 */
      readonly params?: Readonly<Record<string, ParamValue>>
      readonly enabled?: boolean
      /** 参数全部回到默认值 */
      readonly reset?: boolean
    })
  | (ModifyBase & { readonly cmd: 'op.remove'; readonly layerId: string; readonly type: string })
  | (ModifyBase & { readonly cmd: 'mask.set'; readonly layerId: string; readonly mask: Mask | null })
  | (ModifyBase & { readonly cmd: 'develop.set'; readonly develop: Partial<Develop> })
  | (ModifyBase & { readonly cmd: 'geometry.set'; readonly geometry: Partial<Geometry> })

export type BatchCommand = ModifyBase & { readonly cmd: 'batch'; readonly commands: readonly ModifyCommand[] }

export type QueryCommand =
  | { readonly cmd: 'registry.list' }
  | { readonly cmd: 'document.get'; readonly doc: DocRef }
  | { readonly cmd: 'history.get'; readonly doc: DocRef }

export type HistoryCommand = { readonly cmd: 'undo'; readonly doc: DocRef } | { readonly cmd: 'redo'; readonly doc: DocRef }

/** 处理到哪里为止："none" 只做冲洗（看原图），"all" 全部图层，数字表示处理到这个下标的图层为止（含） */
export type LayerLimit = 'none' | 'all' | number

export type ViewCommand =
  | {
      readonly cmd: 'view.preview'
      readonly doc: DocRef
      readonly region: Region
      readonly width: number
      readonly height: number
      readonly layers: LayerLimit
    }
  | { readonly cmd: 'view.measure'; readonly doc: DocRef; readonly region: Region; readonly what: 'histogram'; readonly layers: LayerLimit }

export type Command = QueryCommand | ModifyCommand | BatchCommand | HistoryCommand | ViewCommand

// ---------- 结果 ----------

export interface HistoryState {
  readonly canUndo: boolean
  readonly canRedo: boolean
  readonly undoDepth: number
  readonly redoDepth: number
}

/** 打开文档时的状态。版本比程序新的文档只读（2.4 第 16 条、铁律 9） */
export interface DocumentState {
  readonly document: EditDocument
  readonly revision: number
  readonly history: HistoryState
  readonly readOnly: null | { readonly reason: 'newer-version'; readonly version: string } | { readonly reason: 'project-locked' }
  /** 不认识的操作类型：原样保留、渲染时跳过，界面要让用户看到 */
  readonly unknownOps: readonly string[]
}

export interface Warning {
  readonly code: 'param.outside-soft-range'
  readonly field: string
}

export interface ModifyResult extends DocumentState {
  readonly warnings: readonly Warning[]
}

export interface PreviewFrame {
  readonly width: number
  readonly height: number
  /** RGBA，每像素 4 字节 */
  readonly pixels: Uint8ClampedArray<ArrayBuffer>
  readonly renderMs: number
}

export interface Histogram {
  /** 各 256 格 */
  readonly r: readonly number[]
  readonly g: readonly number[]
  readonly b: readonly number[]
  readonly luma: readonly number[]
}

export interface CommandResultMap {
  'registry.list': readonly OpSpec[]
  'document.get': DocumentState
  'history.get': HistoryState
  'view.preview': PreviewFrame
  'view.measure': Histogram
}
export type ResultOf<C extends Command> = C['cmd'] extends keyof CommandResultMap ? CommandResultMap[C['cmd']] : ModifyResult
