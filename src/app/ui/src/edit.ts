// 空壳页面和通用操作接口之间的几个纯函数（CORE-20261216-01）：从登记表取曝光滑块的名称和范围，
// 从文档取当前曝光，以及撤销、重做的快捷键。正式的调整面板由主界面（N08）实现。
//
// 类型来自 contract-gen 生成的 contract/shimmer-contract.ts，不要在这里手写契约的形状。
import type { EditDocument, ParamKind, RegistryExport, Text } from './contract/shimmer-contract.ts'

export const TONE = 'adjust.tone'
export const EXPOSURE = 'exposure'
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
  const content = doc.layers.find((l) => l.id === BASE_LAYER)?.content
  if (!content || content.kind !== 'adjustment') return fallback
  const op = content.operations?.find((o) => o.type === TONE)
  const v = op?.enabled === false ? undefined : op?.params?.[EXPOSURE]
  return typeof v === 'number' ? v : fallback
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
