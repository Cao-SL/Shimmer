// 由登记表生成调整面板要用到的计算：哪些操作出现在面板上、参数怎么显示、输入框里的文字怎么解析。
import type { EditDocument, NumberParamSpec, OpSpec, Operation, ParamSpec } from '../contract/edit.ts'

export const isNumberParam = (p: ParamSpec): p is NumberParamSpec => p.type === 'number'

/**
 * 调整面板显示的操作：内核有算法、能放进调整图层、参数全是数值（滑块能表示）。
 * 曲线、色轮这类需要专用控件的（N11）先不出现；按登记表的顺序排列。
 */
export function panelSpecs(registry: readonly OpSpec[]): OpSpec[] {
  return registry
    .filter((s) => s.implemented && s.layerKinds.includes('adjustment') && s.params.length > 0 && s.params.every(isNumberParam))
    .sort((a, b) => a.order - b.order)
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
export function formatParam(value: number, spec: NumberParamSpec): string {
  const text = Math.abs(value).toFixed(decimals(spec.step))
  const signed = spec.soft[0] < 0 && spec.soft[1] > 0
  if (Number(text) === 0) return text
  if (value < 0) return MINUS + text
  return signed ? `+${text}` : text
}

/** 解析输入框里的文字：允许 + 号、减号的几种写法、逗号小数点；不是数字时返回 null */
export function parseParam(text: string, spec: NumberParamSpec): number | null {
  const s = text.trim().replace(/[−–－]/g, '-').replace(/＋/g, '+').replace(',', '.')
  if (!/^[+-]?(\d+\.?\d*|\.\d+)$/.test(s)) return null
  const n = Number(s)
  if (!Number.isFinite(n)) return null
  const f = 10 ** decimals(spec.step)
  return Math.round(n * f) / f
}

/** 把值限制在硬范围内并按步长取整 */
export function clampParam(value: number, spec: NumberParamSpec): number {
  const f = 10 ** decimals(spec.step)
  const v = Math.round(value * f) / f
  return Math.min(spec.hard[1], Math.max(spec.hard[0], v))
}

export const outsideSoft = (value: number, spec: NumberParamSpec) => value < spec.soft[0] || value > spec.soft[1]

/** 一个操作里不等于默认值的参数（编辑记录里的摘要） */
export function changedParams(op: Operation, spec: OpSpec | undefined): { spec: NumberParamSpec; value: number }[] {
  if (!spec) return []
  const out: { spec: NumberParamSpec; value: number }[] = []
  for (const p of spec.params) {
    const v = op.params[p.name]
    if (isNumberParam(p) && typeof v === 'number' && v !== p.default) out.push({ spec: p, value: v })
  }
  return out
}

/** 文档有没有改动：基础调整图层里有操作，或者有别的图层 */
export function isEdited(doc: EditDocument): boolean {
  return doc.layers.some((l) => l.kind !== 'adjustment' || !l.base || l.ops.length > 0)
}

/** 某个操作在某一层里的参数值；没有这个操作时取默认值 */
export function paramValue(ops: readonly Operation[], spec: OpSpec, param: NumberParamSpec): number {
  const v = ops.find((o) => o.type === spec.type)?.params[param.name]
  return typeof v === 'number' ? v : param.default
}
