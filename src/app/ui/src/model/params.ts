// 由登记表生成调整面板要用到的计算：哪些操作出现在面板上、参数怎么显示、输入框里的文字怎么解析；
// 以及从编辑文档里取图层、操作的小工具。类型全部来自契约（shimmer-contract.ts）。
import type { Locale } from '../locale.ts'
import type { EditDocument, Layer, Operation, OperationSpec, ParamKind, ParamSpec, ParamValue, Text } from '../contract/shimmer-contract.ts'
import { type CurvePoints, samePoints } from './curve.ts'

export type NumberKind = Extract<ParamKind, { type: 'number' }>
export type CurveKind = Extract<ParamKind, { type: 'curve' }>

/** 滑块要用的几个数：硬范围（输入框能输的）、建议范围（滑轨两端）、默认值、步长 */
export interface SliderSpec {
  readonly hard: readonly [number, number]
  readonly soft: readonly [number, number]
  readonly default: number
  readonly step: number
  /** 绝对色温（RAW）：滑块按对数刻度，读数带 K */
  readonly kelvin?: boolean
}

export const isNumberParam = (p: ParamSpec): p is ParamSpec & { value: NumberKind } => p.value.type === 'number'

export const isCurveParam = (p: ParamSpec): p is ParamSpec & { value: CurveKind } => p.value.type === 'curve'

export function sliderSpec(p: ParamSpec): SliderSpec | null {
  const v = p.value
  if (v.type !== 'number') return null
  return { hard: [v.min, v.max], soft: [v.softMin, v.softMax], default: v.default, step: v.step }
}

/** 登记表里的中英文 */
export const localized = (text: Text, locale: Locale) => (locale === 'zh-CN' ? text.zh : text.en)

/**
 * 调整面板显示的操作：内核有算法、能放进调整图层、参数都有控件能表示（数值用滑块、曲线用曲线编辑器）。
 * HSL、颜色分级也全是数值，面板给它们换了专门的排法（screens/editor/tools.tsx）。按登记表的顺序排列。
 */
export function panelSpecs(operations: readonly OperationSpec[]): OperationSpec[] {
  return operations
    .filter((s) => s.implemented && s.layerKinds.includes('adjustment') && s.params.length > 0 && s.params.every((p) => isNumberParam(p) || isCurveParam(p)))
    .sort((a, b) => a.order - b.order)
}

/** 一直都有的三组默认展开；后来加的默认收起，面板不会一下子变得很长 */
const OPEN_BY_DEFAULT: readonly string[] = ['adjust.whiteBalance', 'adjust.tone', 'adjust.color']
const openMark = (type: string) => `open:${type}`

/** 设置里的 collapsedGroups 记的是和默认不同的：默认展开的记类型名（收起了），默认收起的记 "open:类型名"（展开了） */
export const isGroupOpen = (saved: readonly string[], type: string) => (OPEN_BY_DEFAULT.includes(type) ? !saved.includes(type) : saved.includes(openMark(type)))

export function toggleGroup(saved: readonly string[], type: string): string[] {
  const mark = OPEN_BY_DEFAULT.includes(type) ? type : openMark(type)
  return saved.includes(mark) ? saved.filter((x) => x !== mark) : [...saved, mark]
}

/** 名称占多宽的位置，整组一起定，滑轨才对得齐。英文至少宽一档，有很长的（如 Highlights luminance）再宽一档；
 * 中文有超过五个字的（如"绿原色饱和度"）时宽一档 */
export function labelWidth(spec: OperationSpec, locale: 'zh-CN' | 'en'): boolean | 'long' {
  const longest = Math.max(0, ...spec.params.map((p) => localized(p.label, locale).length))
  if (locale === 'en') return longest > 13 ? 'long' : true
  return longest > 5
}

/** 小数位数跟着步长走：步长 0.01 显示两位 */
export function decimals(step: number): number {
  if (step >= 1) return 0
  const s = String(step)
  const i = s.indexOf('.')
  return i < 0 ? 0 : Math.min(4, s.length - i - 1)
}

const MINUS = '−'

/** 两头对称的参数（例如 −100～100）显示正负号；负号用真正的减号 */
export function formatParam(value: number, spec: SliderSpec): string {
  if (spec.kelvin) return `${Math.round(value)} K`
  const text = Math.abs(value).toFixed(decimals(spec.step))
  const signed = spec.soft[0] < 0 && spec.soft[1] > 0
  if (Number(text) === 0) return text
  if (value < 0) return MINUS + text
  return signed ? `+${text}` : text
}

/** 解析输入框里的文字：允许 + 号、减号的几种写法、逗号小数点；不是数字时返回 null */
export function parseParam(text: string, spec: SliderSpec): number | null {
  const plain = spec.kelvin ? text.replace(/\s*k\s*$/i, '') : text
  const s = plain.trim().replace(/[−–－]/g, '-').replace(/＋/g, '+').replace(',', '.')
  if (!/^[+-]?(\d+\.?\d*|\.\d+)$/.test(s)) return null
  const n = Number(s)
  if (!Number.isFinite(n)) return null
  const f = 10 ** decimals(spec.step)
  return Math.round(n * f) / f
}

/** 把值限制在硬范围内并按步长取整 */
export function clampParam(value: number, spec: SliderSpec): number {
  const f = 10 ** decimals(spec.step)
  const v = Math.round(value * f) / f
  return Math.min(spec.hard[1], Math.max(spec.hard[0], v))
}

export const outsideSoft = (value: number, spec: SliderSpec) => value < spec.soft[0] || value > spec.soft[1]

// ---------- 文档 ----------

export const BASE_LAYER_ID = 'base'

/**
 * 图层种类。运行时可能是这个版本不认识的种类（来自更新的版本），所以返回 string，
 * 是否认识以 getDocument 结果里的 unknown 列表为准（CORE-契约与通用接口 3.5）。
 */
export const layerKind = (l: Layer): string => (l.content as { kind: string }).kind

/** 调整图层、修复图层里的操作；其他种类（像素图层、不认识的种类）没有 */
export function layerOps(l: Layer): readonly Operation[] {
  const c = l.content as { kind: string; operations?: Operation[] }
  return c.kind === 'adjustment' || c.kind === 'retouch' ? (c.operations ?? []) : []
}

/** 参数的当前值；没给的取默认值 */
export function opParam(op: Operation | undefined, p: ParamSpec & { value: NumberKind }): number {
  const v = op?.params?.[p.name]
  return typeof v === 'number' ? v : p.value.default
}

const isPoints = (v: ParamValue | undefined): v is [number, number][] => Array.isArray(v) && v.length > 1 && v.every((p) => Array.isArray(p))

/** 曲线的当前点列；没给的取默认值 */
export function opCurve(op: Operation | undefined, p: ParamSpec & { value: CurveKind }): CurvePoints {
  const v = op?.params?.[p.name]
  return isPoints(v) ? v : p.value.default
}

/** 一个和默认值不同的参数：数值，或者曲线 */
export type ParamChange = { readonly param: ParamSpec } & ({ readonly slider: SliderSpec; readonly value: number } | { readonly points: CurvePoints })

/** 一个操作里不等于默认值的参数（编辑记录里的摘要） */
export function changedParams(op: Operation, spec: OperationSpec | undefined): ParamChange[] {
  if (!spec) return []
  const out: ParamChange[] = []
  for (const p of spec.params) {
    const s = sliderSpec(p)
    const v = op.params?.[p.name]
    if (s && typeof v === 'number' && v !== s.default) out.push({ param: p, slider: s, value: v })
    else if (isCurveParam(p) && isPoints(v) && !samePoints(v, p.value.default)) out.push({ param: p, points: v })
  }
  return out
}

/** 参数全部回到默认值（复位用；契约里没有专门的复位命令，发一条把每个参数设成默认值的 setOperation） */
export function defaultParams(spec: OperationSpec): Record<string, ParamValue> {
  const out: Record<string, ParamValue> = {}
  for (const p of spec.params) if (p.value.type === 'number' || p.value.type === 'curve') out[p.name] = p.value.default
  return out
}

/** 冲洗设置有没有改过。界面只改得了白平衡，所以只看它 */
export const isDevelopEdited = (doc: EditDocument) => (doc.develop?.color?.whiteBalance?.mode ?? 'asShot') !== 'asShot'

/** 文档有没有改动：改过冲洗设置，基础调整图层里有操作，或者有别的图层 */
export function isEdited(doc: EditDocument): boolean {
  return isDevelopEdited(doc) || doc.layers.some((l) => l.id !== BASE_LAYER_ID || layerOps(l).length > 0)
}
