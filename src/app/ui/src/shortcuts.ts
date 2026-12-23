// 快捷键表（讨论稿 UI-01 5.7）。以表的形式集中放，以后做自定义时只改这里的来源。
// 单个字母、数字的快捷键只在焦点不在输入框时生效；带 Ctrl/⌘ 的在哪里都生效。
import type { MessageKey } from './i18n.ts'

export type ShortcutId =
  | 'undo'
  | 'redo'
  | 'redoAlt'
  | 'compareHold'
  | 'compareSplit'
  | 'prevPhoto'
  | 'nextPhoto'
  | 'back'
  | 'upFolder'
  | 'zoomFit'
  | 'zoom100'
  | 'zoomIn'
  | 'zoomOut'
  | 'toggleInspector'
  | 'rate0'
  | 'rate1'
  | 'rate2'
  | 'rate3'
  | 'rate4'
  | 'rate5'
  | 'flagPick'
  | 'flagReject'
  | 'flagNone'
  | 'export'
  | 'selectAll'
  | 'open'
  | 'settings'

export interface Shortcut {
  readonly id: ShortcutId
  /** KeyboardEvent.key，比较时不分大小写 */
  readonly key: string
  /** Ctrl（Windows）或 ⌘（macOS） */
  readonly mod?: boolean
  readonly shift?: boolean
  readonly label: MessageKey
  /** 在哪些页面生效 */
  readonly scope: readonly ('grid' | 'editor' | 'global')[]
  /** 只在 Windows 上生效（和 CORE-20261216-01 需求计划 2.2 第 2 条一致：macOS 的重做只用 ⇧⌘Z） */
  readonly windowsOnly?: boolean
}

export const SHORTCUTS: readonly Shortcut[] = [
  { id: 'undo', key: 'z', mod: true, label: 'shortcut.undo', scope: ['editor'] },
  { id: 'redo', key: 'z', mod: true, shift: true, label: 'shortcut.redo', scope: ['editor'] },
  { id: 'redoAlt', key: 'y', mod: true, label: 'shortcut.redo', scope: ['editor'], windowsOnly: true },
  { id: 'compareHold', key: '\\', label: 'shortcut.compareHold', scope: ['editor'] },
  { id: 'compareSplit', key: 'y', label: 'shortcut.compareSplit', scope: ['editor'] },
  { id: 'prevPhoto', key: 'ArrowLeft', label: 'shortcut.prevPhoto', scope: ['editor'] },
  { id: 'nextPhoto', key: 'ArrowRight', label: 'shortcut.nextPhoto', scope: ['editor'] },
  { id: 'back', key: 'Escape', label: 'shortcut.back', scope: ['editor'] },
  { id: 'upFolder', key: 'Escape', label: 'shortcut.upFolder', scope: ['grid'] },
  { id: 'zoomFit', key: '0', mod: true, label: 'shortcut.zoomFit', scope: ['editor'] },
  { id: 'zoom100', key: '1', mod: true, label: 'shortcut.zoom100', scope: ['editor'] },
  { id: 'zoomIn', key: '=', mod: true, label: 'shortcut.zoomIn', scope: ['editor'] },
  { id: 'zoomOut', key: '-', mod: true, label: 'shortcut.zoomOut', scope: ['editor'] },
  { id: 'toggleInspector', key: 'i', mod: true, label: 'shortcut.toggleInspector', scope: ['editor'] },
  { id: 'rate0', key: '0', label: 'shortcut.rate0', scope: ['grid', 'editor'] },
  { id: 'rate1', key: '1', label: 'shortcut.rate', scope: ['grid', 'editor'] },
  { id: 'rate2', key: '2', label: 'shortcut.rate', scope: ['grid', 'editor'] },
  { id: 'rate3', key: '3', label: 'shortcut.rate', scope: ['grid', 'editor'] },
  { id: 'rate4', key: '4', label: 'shortcut.rate', scope: ['grid', 'editor'] },
  { id: 'rate5', key: '5', label: 'shortcut.rate', scope: ['grid', 'editor'] },
  { id: 'flagPick', key: 'p', label: 'shortcut.flagPick', scope: ['grid', 'editor'] },
  { id: 'flagReject', key: 'x', label: 'shortcut.flagReject', scope: ['grid', 'editor'] },
  { id: 'flagNone', key: 'u', label: 'shortcut.flagNone', scope: ['grid', 'editor'] },
  { id: 'export', key: 'e', mod: true, label: 'shortcut.export', scope: ['grid', 'editor'] },
  { id: 'selectAll', key: 'a', mod: true, label: 'shortcut.selectAll', scope: ['grid'] },
  { id: 'open', key: 'o', mod: true, label: 'shortcut.open', scope: ['global'] },
  { id: 'settings', key: ',', mod: true, label: 'shortcut.settings', scope: ['global'] },
]

export interface KeyLike {
  readonly key: string
  readonly ctrlKey: boolean
  readonly metaKey: boolean
  readonly shiftKey: boolean
  readonly altKey: boolean
}

/** 焦点在可以输入文字的地方 */
export function isTyping(target: EventTarget | null): boolean {
  if (!target || typeof (target as Element).closest !== 'function') return false
  const el = target as HTMLElement
  if (el.isContentEditable) return true
  if (el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') return true
  if (el.tagName === 'INPUT') {
    const type = (el as HTMLInputElement).type
    return !['range', 'checkbox', 'radio', 'button', 'submit'].includes(type)
  }
  return false
}

/** 找出按键对应的快捷键；mac 为 true 时用 ⌘ 当修饰键 */
export function matchShortcut(e: KeyLike, scope: 'grid' | 'editor' | 'other', mac: boolean, typing: boolean): ShortcutId | null {
  if (e.altKey) return null
  const mod = mac ? e.metaKey : e.ctrlKey
  const other = mac ? e.ctrlKey : e.metaKey
  if (other) return null
  for (const s of SHORTCUTS) {
    if (!s.scope.includes('global') && !s.scope.includes(scope as 'grid')) continue
    if (s.windowsOnly && mac) continue
    if (!!s.mod !== mod) continue
    // 不带修饰键的字母、数字在输入框里不算快捷键
    if (!s.mod && typing) continue
    const shiftOk = s.shift ? e.shiftKey : !e.shiftKey || s.key === '=' || s.key.length > 1
    if (!shiftOk) continue
    if (e.key.toLowerCase() === s.key.toLowerCase() || (s.key === '=' && e.key === '+')) return s.id
  }
  return null
}

/** 快捷键的显示写法，例如 Ctrl+Shift+Z、⌘⇧Z */
export function shortcutText(s: Shortcut, mac: boolean): string {
  const names: Record<string, string> = { ArrowLeft: '←', ArrowRight: '→', Escape: 'Esc', '\\': '\\', '=': '+' }
  const key = names[s.key] ?? s.key.toUpperCase()
  if (mac) return `${s.mod ? '⌘' : ''}${s.shift ? '⇧' : ''}${key}`
  return [s.mod ? 'Ctrl' : '', s.shift ? 'Shift' : '', key].filter(Boolean).join('+')
}

export const shortcutById = (id: ShortcutId) => SHORTCUTS.find((s) => s.id === id)!
