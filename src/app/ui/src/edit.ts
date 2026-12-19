// 空壳应用和通用操作接口之间的纯函数：
// - CORE-20261216-01：曝光滑块的名称和范围、从文档取曝光、撤销重做的快捷键；
// - CORE-20261216-02：按登记表生成整个调整面板（内核已有算法、能放进调整图层的操作里的数字参数），
//   从文档取各滑块的值，RAW 的白平衡（绝对色温，写进冲洗设置）与滑块位置的换算，以及每次拖动要发的命令。
// 正式的调整面板由主界面（N08）实现。
//
// 类型来自 contract-gen 生成的 contract/shimmer-contract.ts，不要在这里手写契约的形状。
import type {
  Command,
  DevelopSettings,
  EditDocument,
  ParamKind,
  RegistryExport,
  Text,
  WhiteBalanceSetting,
} from './contract/shimmer-contract.ts'

export const TONE = 'adjust.tone'
export const EXPOSURE = 'exposure'
export const WHITE_BALANCE = 'adjust.whiteBalance'
export const TEMPERATURE = 'temperature'
export const TINT = 'tint'
/** 基础调整图层的编号（契约《编辑文档》） */
export const BASE_LAYER = 'base'

export type NumberParam = Extract<ParamKind, { type: 'number' }>

export interface SliderSpec {
  label: Text
  value: NumberParam
}

/** 登记表里的曝光参数；找不到或不是数字时返回 undefined */
export function exposureSpec(registry: RegistryExport): SliderSpec | undefined {
  const param = registry.operations.find((op) => op.type === TONE)?.params.find((p) => p.name === EXPOSURE)
  if (!param || param.value.type !== 'number') return undefined
  return { label: param.label, value: param.value }
}

/** 文档里基础调整图层的曝光；没有设置过或这一步被关闭时是登记表的默认值 */
export function exposureOf(doc: EditDocument, fallback: number): number {
  return paramOf(doc, TONE, EXPOSURE, fallback)
}

/** 文档里基础调整图层某种调整的一个数字参数；没有设置过或这一步被关闭时是 fallback */
export function paramOf(doc: EditDocument, op: string, param: string, fallback: number): number {
  const content = doc.layers.find((l) => l.id === BASE_LAYER)?.content
  if (!content || content.kind !== 'adjustment') return fallback
  const found = content.operations?.find((o) => o.type === op)
  const v = found?.enabled === false ? undefined : found?.params?.[param]
  return typeof v === 'number' ? v : fallback
}

/** 一个滑块：哪种调整的哪个参数 */
export interface Slider extends SliderSpec {
  op: string
  param: string
}

/** 一组滑块：一种调整 */
export interface SliderGroup {
  op: string
  name: Text
  sliders: Slider[]
}

/**
 * 按登记表生成调整面板：内核已有算法（`implemented`）、能放进调整图层的操作，按处理顺序（`order`）排列；
 * 每种操作里的数字参数按登记表里的顺序各一个滑块。其他类型的参数（曲线、选项等）这一版不出滑块。
 */
export function sliderGroups(registry: RegistryExport): SliderGroup[] {
  return registry.operations
    .filter((op) => op.implemented && op.layerKinds.includes('adjustment'))
    .sort((a, b) => a.order - b.order)
    .map((op) => ({
      op: op.type,
      name: op.name,
      sliders: op.params.flatMap((p) =>
        p.value.type === 'number' ? [{ op: op.type, param: p.name, label: p.label, value: p.value }] : [],
      ),
    }))
    .filter((g) => g.sliders.length > 0)
}

/** 滑块的键，"调整.参数" */
export const sliderKey = (s: { op: string; param: string }) => `${s.op}.${s.param}`

/**
 * RAW 的白平衡（外壳的 photo_open 返回）：拍摄时的色温、色调和绝对值的范围。
 * 已经成像的图（JPEG、PNG、TIFF、测试图）没有这一项，色温、色调滑块是相对值，写进调整图层。
 */
export interface RawWhiteBalance {
  asShotKelvin: number
  asShotTint: number
  kelvin: [number, number]
  tint: [number, number]
}

/** RAW 的色温、色调滑块改写冲洗设置，不走调整图层 */
export const isRawWhiteBalance = (s: { op: string }, raw: RawWhiteBalance | null | undefined) =>
  !!raw && s.op === WHITE_BALANCE

/** 文档里各滑块的当前值。RAW 的色温、色调取冲洗设置里的绝对值（拍摄时的设置就取拍摄值） */
export function valuesOf(doc: EditDocument, groups: SliderGroup[], raw: RawWhiteBalance | null | undefined) {
  const values: Record<string, number> = {}
  const wb = raw ? rawWhiteBalanceOf(doc, raw) : undefined
  for (const s of groups.flatMap((g) => g.sliders)) {
    values[sliderKey(s)] =
      wb && isRawWhiteBalance(s, raw)
        ? s.param === TEMPERATURE
          ? wb.kelvin
          : wb.tint
        : paramOf(doc, s.op, s.param, s.value.default)
  }
  return values
}

/** 冲洗设置里 RAW 的白平衡；拍摄时的设置（或没写）取拍摄值。自定义只给了色温时色调不生效，按拍摄值显示 */
export function rawWhiteBalanceOf(doc: EditDocument, raw: RawWhiteBalance) {
  const wb = doc.develop?.color?.whiteBalance
  if (wb?.mode !== 'custom' || typeof wb.temperature !== 'number') return { kelvin: raw.asShotKelvin, tint: raw.asShotTint }
  return { kelvin: wb.temperature, tint: typeof wb.tint === 'number' ? wb.tint : raw.asShotTint }
}

/**
 * 把 RAW 的色温、色调写进冲洗设置（其余设置原样保留）。和拍摄值几乎相同时写回"拍摄时的设置"，
 * 这样拖回原处或双击复位后文档和没动过一样。色温取整到 10 K，色调保留一位小数，都夹在范围内。
 */
export function withRawWhiteBalance(
  develop: DevelopSettings | undefined,
  kelvin: number,
  tint: number,
  raw: RawWhiteBalance,
): DevelopSettings {
  const clamp = (v: number, [lo, hi]: [number, number]) => Math.min(hi, Math.max(lo, v))
  const k = clamp(Math.round(kelvin / 10) * 10, raw.kelvin)
  const t = clamp(Math.round(tint * 10) / 10, raw.tint)
  const color = develop?.color ?? {}
  const { temperature: _t, tint: _n, mode: _m, ...rest } = color.whiteBalance ?? {}
  const asShot = Math.abs(k - raw.asShotKelvin) < 10 && Math.abs(t - raw.asShotTint) < 0.1
  const whiteBalance: WhiteBalanceSetting = asShot
    ? { ...rest, mode: 'asShot' }
    : { ...rest, mode: 'custom', temperature: k, tint: t }
  return { ...develop, color: { ...color, whiteBalance } }
}

/** 滑块位置的刻度数：RAW 的色温滑块按对数刻度从 0 到这个值 */
export const KELVIN_STEPS = 1000

/** 色温 → 滑块位置（对数刻度：低色温一端更细，与人眼对色温的感觉接近） */
export function kelvinToPosition(kelvin: number, [lo, hi]: [number, number]) {
  const p = (Math.log(kelvin / lo) / Math.log(hi / lo)) * KELVIN_STEPS
  return Math.min(KELVIN_STEPS, Math.max(0, Math.round(p)))
}

/** 滑块位置 → 色温（K），取整到 10 K */
export function positionToKelvin(position: number, [lo, hi]: [number, number]) {
  const k = lo * Math.exp((position / KELVIN_STEPS) * Math.log(hi / lo))
  return Math.min(hi, Math.max(lo, Math.round(k / 10) * 10))
}

/** 滑块的范围：RAW 的色温是位置刻度，RAW 的色调是绝对范围，其余是登记表的建议范围（硬范围由通用接口检查） */
export function sliderRange(s: Slider, raw: RawWhiteBalance | null | undefined) {
  if (raw && isRawWhiteBalance(s, raw)) {
    if (s.param === TEMPERATURE) return { min: 0, max: KELVIN_STEPS, step: 1 }
    return { min: raw.tint[0], max: raw.tint[1], step: s.value.step }
  }
  return { min: s.value.softMin, max: s.value.softMax, step: s.value.step }
}

/** 值 → 滑块位置；位置 → 值 */
export function toPosition(s: Slider, value: number, raw: RawWhiteBalance | null | undefined) {
  return raw && isRawWhiteBalance(s, raw) && s.param === TEMPERATURE ? kelvinToPosition(value, raw.kelvin) : value
}
export function fromPosition(s: Slider, position: number, raw: RawWhiteBalance | null | undefined) {
  return raw && isRawWhiteBalance(s, raw) && s.param === TEMPERATURE ? positionToKelvin(position, raw.kelvin) : position
}

/** 双击复位的值：RAW 的色温、色调复位到拍摄值，其余是登记表的默认值 */
export function defaultOf(s: Slider, raw: RawWhiteBalance | null | undefined) {
  if (raw && isRawWhiteBalance(s, raw)) return s.param === TEMPERATURE ? raw.asShotKelvin : raw.asShotTint
  return s.value.default
}

/** 显示的数值：小数位数随步长，正数带 "+"，不显示 "-0"；RAW 的色温显示成 "5200 K" */
export function formatValue(s: Slider, value: number, raw: RawWhiteBalance | null | undefined) {
  if (raw && isRawWhiteBalance(s, raw) && s.param === TEMPERATURE) return `${Math.round(value)} K`
  const step = String(s.value.step)
  const decimals = step.includes('.') ? step.length - step.indexOf('.') - 1 : 0
  const text = value.toFixed(decimals)
  if (Number(text) === 0) return (0).toFixed(decimals)
  return value > 0 ? `+${text}` : text
}

/**
 * 一次滑块改动要发的命令。`values` 是改动后各滑块的值（RAW 的白平衡要同时写色温和色调），
 * `develop` 是当前文档的冲洗设置（setDevelop 整组替换，其他项原样带上）。
 */
export function commandFor(
  s: Slider,
  values: Record<string, number>,
  coalesce: string,
  raw: RawWhiteBalance | null | undefined,
  develop: DevelopSettings | undefined,
): Command {
  if (raw && isRawWhiteBalance(s, raw)) {
    const k = values[sliderKey({ op: WHITE_BALANCE, param: TEMPERATURE })] ?? raw.asShotKelvin
    const t = values[sliderKey({ op: WHITE_BALANCE, param: TINT })] ?? raw.asShotTint
    return { cmd: 'setDevelop', develop: withRawWhiteBalance(develop, k, t, raw), coalesce }
  }
  return {
    cmd: 'setOperation',
    layerId: BASE_LAYER,
    type: s.op,
    params: { [s.param]: values[sliderKey(s)] ?? s.value.default },
    coalesce,
  }
}

/** 按界面语言取登记表里的文字 */
export const localized = (text: Text, locale: string) => (locale.startsWith('zh') ? text.zh : text.en)

export interface KeyInput {
  key: string
  ctrlKey: boolean
  metaKey: boolean
  shiftKey: boolean
  altKey: boolean
}

/**
 * 撤销、重做的快捷键（需求计划 2.2 第 2 条）：
 * Windows 上 Ctrl+Z 撤销，Ctrl+Y 或 Ctrl+Shift+Z 重做；macOS 上 Command+Z 撤销，Shift+Command+Z 重做。
 */
export function historyShortcut(e: KeyInput, mac: boolean): 'undo' | 'redo' | undefined {
  const mod = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey
  if (!mod || e.altKey) return undefined
  const key = e.key.toLowerCase()
  if (key === 'z') return e.shiftKey ? 'redo' : 'undo'
  if (key === 'y' && !mac && !e.shiftKey) return 'redo'
  return undefined
}

/** 会改变滑块取值的按键；只有它们松开时才把滑块的值写进文档 */
export const SLIDER_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'])
