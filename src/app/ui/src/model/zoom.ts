// 画布的缩放和平移的计算。纯函数，node --test 直接测；画布本身在 screens/editor/Canvas.tsx。
import type { Rect } from '../contract/shimmer-contract.ts'

export type Zoom = 'fit' | number

/** 缩放的档位：一个原图像素占几个设备像素（1 表示 100%） */
export const ZOOM_STEPS = [0.05, 0.1, 0.125, 0.25, 1 / 3, 0.5, 2 / 3, 1, 2, 4] as const

export interface View {
  /** 显示比例：一个原图像素占几个设备像素 */
  readonly scale: number
  /** 视野中心（原图坐标 0～1） */
  readonly cx: number
  readonly cy: number
}

/** 原图的尺寸、画布的尺寸（CSS 像素）、一个 CSS 像素有几个设备像素 */
export interface Frame {
  readonly srcW: number
  readonly srcH: number
  readonly hostW: number
  readonly hostH: number
  readonly dpr: number
}

export interface Geometry {
  /** 看得见的原图区域 */
  readonly region: Rect
  /** 画面在画布里的位置和大小（CSS 像素） */
  readonly cssW: number
  readonly cssH: number
  readonly offX: number
  readonly offY: number
}

/** 适合窗口时的显示比例：四周留 pad（CSS 像素） */
export function fitScale(f: Frame, pad: number): number {
  const w = f.hostW - pad * 2
  const h = f.hostH - pad * 2
  return w > 0 && h > 0 ? Math.min((w * f.dpr) / f.srcW, (h * f.dpr) / f.srcH) : 0
}

/** 由显示比例和视野中心算出要请求的区域和画面的位置 */
export function computeGeometry(v: View, f: Frame): Geometry {
  if (!v.scale || !f.hostW || !f.hostH) return { region: { x: 0, y: 0, width: 1, height: 1 }, cssW: 0, cssH: 0, offX: 0, offY: 0 }
  const fullW = (f.srcW * v.scale) / f.dpr
  const fullH = (f.srcH * v.scale) / f.dpr
  const w = Math.min(1, f.hostW / fullW)
  const h = Math.min(1, f.hostH / fullH)
  const c = clampCenter(v, w, h)
  const region = { x: c.cx - w / 2, y: c.cy - h / 2, width: w, height: h }
  const cssW = Math.round(fullW * w)
  const cssH = Math.round(fullH * h)
  return { region, cssW, cssH, offX: Math.round((f.hostW - cssW) / 2), offY: Math.round((f.hostH - cssH) / 2) }
}

/** 视野不超出原图 */
export function clampCenter(c: { readonly cx: number; readonly cy: number }, w: number, h: number) {
  return { cx: Math.min(1 - w / 2, Math.max(w / 2, c.cx)), cy: Math.min(1 - h / 2, Math.max(h / 2, c.cy)) }
}

/** 比现在大（d > 0）或小的下一档；没有了就是 null。现在的比例可以不在档位上（适合窗口时） */
export function nextStep(scale: number, d: number): number | null {
  // 差不到千分之一算同一档
  return (d > 0 ? ZOOM_STEPS.find((s) => s > scale * 1.001) : ZOOM_STEPS.findLast((s) => s < scale * 0.999)) ?? null
}

/**
 * 换显示比例，画布上 (x, y) 处（CSS 像素，相对画布左上角）的那一点原图留在原地。返回新的视野中心。
 * 点在画面外面时按最近的边算。
 */
export function zoomAt(v: View, scale: number, x: number, y: number, f: Frame): { cx: number; cy: number } {
  const from = computeGeometry(v, f)
  const to = computeGeometry({ ...v, scale }, f)
  if (!from.cssW || !from.cssH) return { cx: v.cx, cy: v.cy }
  const unit = (n: number) => Math.min(1, Math.max(0, n))
  const px = from.region.x + unit((x - from.offX) / from.cssW) * from.region.width
  const py = from.region.y + unit((y - from.offY) / from.cssH) * from.region.height
  const { width: w, height: h } = to.region
  return clampCenter({ cx: px - ((x - to.offX) / to.cssW) * w + w / 2, cy: py - ((y - to.offY) / to.cssH) * h + h / 2 }, w, h)
}
