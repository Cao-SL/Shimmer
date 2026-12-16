// 几个通用的钩子：快捷键、元素尺寸、读取设计 token 的像素值。
import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { type ShortcutId, isTyping, matchShortcut } from '../shortcuts.ts'
import { useServices } from './context.tsx'

/** 读一个尺寸类 token 的像素值（例如 --space-4），布局计算用；不在代码里写死数字 */
export function tokenPx(name: string): number {
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim()
  const n = Number.parseFloat(v)
  return Number.isFinite(n) ? n : 0
}

/** 读颜色 token（画直方图之类用 canvas 画的东西） */
export function tokenColor(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim()
}

/** 这些元素自己用方向键，页面级的方向键快捷键让给它们 */
export function ownsArrows(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null
  if (!el || typeof el.closest !== 'function') return false
  if (el instanceof HTMLInputElement || el instanceof HTMLSelectElement || el instanceof HTMLTextAreaElement) return true
  return !!el.closest('[role="radiogroup"],[role="tablist"],[role="listbox"],[role="menu"],[role="separator"],[role="slider"]')
}

/**
 * 页面级快捷键。handler 返回 false 表示没处理（不阻止默认行为）。
 * 对话框打开时（原生 dialog 是模态的）不响应。
 */
export function useShortcuts(scope: 'grid' | 'editor' | 'other', handler: (id: ShortcutId, e: KeyboardEvent) => boolean | void, enabled = true) {
  const { mac } = useServices()
  const ref = useRef(handler)
  ref.current = handler
  useEffect(() => {
    if (!enabled) return
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || document.querySelector('dialog[open]')) return
      const id = matchShortcut(e, scope, mac, isTyping(e.target))
      if (!id) return
      if ((id === 'prevPhoto' || id === 'nextPhoto') && ownsArrows(e.target)) return
      if (ref.current(id, e) !== false) e.preventDefault()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [scope, mac, enabled])
}

/** 元素的内容尺寸（CSS 像素），随窗口变化更新 */
export function useElementSize<T extends HTMLElement>(ref: RefObject<T | null>): { width: number; height: number } {
  const [size, setSize] = useState({ width: 0, height: 0 })
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    const update = () => {
      const r = el.getBoundingClientRect()
      setSize((s) => (s.width === r.width && s.height === r.height ? s : { width: r.width, height: r.height }))
    }
    update()
    const ro = new ResizeObserver(update)
    ro.observe(el)
    return () => ro.disconnect()
  }, [ref])
  return size
}
