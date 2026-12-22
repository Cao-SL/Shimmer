// 画布：适合窗口、100%、放大缩小、拖动平移；按住看原图；左右分屏对比（UI-02 2.1）。
// 每次只向后端要看得见的那一块、按屏幕像素的大小（CORE-01 2.4 第 15 条的"预览"命令），
// 拖滑块时要一半分辨率的，松手后再要清晰的。请求一次只发一个，新的覆盖还没发的。
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { PreviewFrame } from '../../backend/api.ts'
import type { Rect } from '../../contract/shimmer-contract.ts'
import { type ShimmerError, toShimmerError } from '../../contract/errors.ts'
import type { PhotoItem } from '../../contract/project.ts'
import { Button, EmptyState, Spinner } from '../../ui/controls.tsx'
import { useEditor, useServices } from '../../ui/context.tsx'
import { tokenPx, useElementSize } from '../../ui/hooks.ts'
import { Icon } from '../../ui/icons.tsx'
import { errorText } from '../../ui/notices.tsx'
import { drawFrame } from '../../ui/Thumb.tsx'

export type Zoom = 'fit' | number
export type CompareMode = 'off' | 'hold' | 'split'

/** 缩放的档位：每个 CSS 像素对应几个原图像素的倒数（1 表示 100%，按设备像素算） */
export const ZOOM_STEPS = [0.05, 0.1, 0.125, 0.25, 1 / 3, 0.5, 2 / 3, 1, 2, 4] as const

export interface CanvasHandle {
  zoom: Zoom
  setZoom: (z: Zoom) => void
}

interface View {
  /** 显示比例：一个原图像素占几个设备像素 */
  scale: number
  /** 视野中心（原图坐标 0～1） */
  cx: number
  cy: number
}

export function Canvas({
  photo,
  zoom,
  onZoom,
  compare,
  split,
  onSplit,
  lowRes,
}: {
  photo: PhotoItem
  zoom: Zoom
  onZoom: (z: Zoom) => void
  compare: CompareMode
  split: number
  onSplit: (x: number) => void
  lowRes: boolean
}) {
  const { editor, t } = useServices()
  const status = useEditor((s) => s.status)
  const docError = useEditor((s) => s.error)
  const revision = useEditor((s) => s.doc?.revision ?? 0)
  const host = useRef<HTMLDivElement>(null)
  const size = useElementSize(host)
  const after = useRef<HTMLCanvasElement>(null)
  const before = useRef<HTMLCanvasElement>(null)
  const [center, setCenter] = useState({ cx: 0.5, cy: 0.5 })
  const [frameError, setFrameError] = useState<ShimmerError | null>(null)
  const [drawn, setDrawn] = useState(false)
  const dpr = window.devicePixelRatio || 1
  // 打开之后以解码出来的尺寸为准；打开之前列表里可能还没有尺寸，先按 3:2 摆个位置
  const info = useEditor((s) => s.photo)
  const srcW = info?.width ?? photo.width ?? 3000
  const srcH = info?.height ?? photo.height ?? 2000

  // ---------- 几何 ----------
  // 适合窗口时四周留一圈边距（和样稿一样），放大后铺满画布
  const pad = tokenPx('--space-5')
  const fitScale = size.width > pad * 2 && size.height > pad * 2 ? Math.min(((size.width - pad * 2) * dpr) / srcW, ((size.height - pad * 2) * dpr) / srcH) : 0
  const scale = zoom === 'fit' ? fitScale : zoom
  const view: View = { scale, ...center }
  const geom = computeGeometry(view, srcW, srcH, size.width, size.height, dpr)

  useEffect(() => {
    if (zoom === 'fit') setCenter({ cx: 0.5, cy: 0.5 })
  }, [zoom])

  // ---------- 请求预览 ----------
  const busy = useRef(false)
  const dirty = useRef(false)
  const latest = useRef({ geom, compare, lowRes, revision })
  latest.current = { geom, compare, lowRes, revision }

  const render = useCallback(async () => {
    if (busy.current) {
      dirty.current = true
      return
    }
    busy.current = true
    try {
      do {
        dirty.current = false
        const { geom: g, compare: c, lowRes: low } = latest.current
        const ref = editor.state.ref
        if (g.cssW < 1 || g.cssH < 1) break
        const k = low ? 0.5 : 1
        const w = Math.max(1, Math.round(g.cssW * dpr * k))
        const h = Math.max(1, Math.round(g.cssH * dpr * k))
        try {
          const edited = c === 'hold' ? null : await editor.preview(g.region, w, h, 'all')
          const original = c === 'off' ? null : await editor.preview(g.region, w, h, 'none')
          // 这期间换了照片：这一帧是上一张的，不画
          if (dirty.current || editor.state.ref !== ref) continue
          paint(after.current, edited ?? original)
          paint(before.current, c === 'split' ? original : null)
          setFrameError(null)
          setDrawn(true)
        } catch (e) {
          if (editor.state.ref === ref) setFrameError(toShimmerError(e))
        }
      } while (dirty.current)
    } finally {
      busy.current = false
    }
  }, [editor, dpr])

  const key = `${geom.region.x},${geom.region.y},${geom.region.width},${geom.region.height},${geom.cssW},${geom.cssH}`
  useEffect(() => {
    if (status === 'ready') void render()
  }, [status, render, key, compare, lowRes, revision])

  useEffect(() => setDrawn(false), [photo.id])

  // ---------- 平移和滚轮缩放 ----------
  const drag = useRef<{ x: number; y: number; cx: number; cy: number } | null>(null)
  const canPan = geom.region.width < 1 || geom.region.height < 1
  const onWheel = (e: React.WheelEvent) => {
    if (!scale) return
    const i = nearestStep(scale)
    const next = e.deltaY < 0 ? ZOOM_STEPS[Math.min(ZOOM_STEPS.length - 1, i + 1)]! : ZOOM_STEPS[Math.max(0, i - 1)]!
    if (next <= fitScale && e.deltaY > 0) onZoom('fit')
    else onZoom(next)
  }

  const errorMessage = docError ?? frameError
  if (photo.status === 'offline' || photo.status === 'unreadable' || status === 'failed' || (frameError && !drawn)) {
    const offline = photo.status === 'offline' || errorMessage?.code === 'not-found'
    return (
      <div className="canvas" ref={host}>
        <EmptyState
          tone="error"
          icon={offline ? <Icon.offline /> : <Icon.imageOff />}
          title={t(offline ? 'editor.originalMissing' : photo.status === 'unreadable' || errorMessage?.code === 'photoUnopenable' ? 'editor.unreadable' : 'editor.loadFailed')}
          body={offline ? t('editor.originalMissingBody') : errorMessage ? errorText(t, errorMessage) : undefined}
          actions={
            status === 'failed' || frameError ? (
              <Button
                onClick={() => {
                  setFrameError(null)
                  // cancelled：后端已经换到别的照片，要重新打开这一张
                  if (status === 'failed' || frameError?.code === 'cancelled') editor.retry()
                  else void render()
                }}
              >
                {t('action.retry')}
              </Button>
            ) : undefined
          }
        />
      </div>
    )
  }

  return (
    <div
      className="canvas"
      ref={host}
      data-pan={canPan || undefined}
      onWheel={onWheel}
      onPointerDown={(e) => {
        if (!canPan || e.button !== 0) return
        e.currentTarget.setPointerCapture(e.pointerId)
        drag.current = { x: e.clientX, y: e.clientY, cx: center.cx, cy: center.cy }
      }}
      onPointerMove={(e) => {
        const d = drag.current
        if (!d) return
        const dx = ((e.clientX - d.x) * dpr) / (scale * srcW)
        const dy = ((e.clientY - d.y) * dpr) / (scale * srcH)
        setCenter(clampCenter({ cx: d.cx - dx, cy: d.cy - dy }, geom.region.width, geom.region.height))
      }}
      onPointerUp={() => (drag.current = null)}
      onDoubleClick={() => onZoom(zoom === 'fit' ? 1 : 'fit')}
    >
      <div
        className="stage"
        style={{ width: geom.cssW, height: geom.cssH, transform: `translate(${geom.offX}px, ${geom.offY}px)` }}
        role="img"
        data-user-attr=""
        aria-label={t(compare === 'hold' ? 'editor.showingOriginal' : 'editor.canvasLabel', { name: photo.fileName })}
      >
        <canvas ref={after} className="stage-layer" />
        <canvas ref={before} className="stage-layer stage-before" hidden={compare !== 'split'} style={{ clipPath: `inset(0 ${(1 - split) * 100}% 0 0)` }} />
        {!drawn && (
          <div className="stage-loading">
            <Spinner label={t('editor.loading')} />
          </div>
        )}
      </div>
      {compare === 'hold' && <div className="badge-before">{t('editor.before')}</div>}
      {compare === 'split' && <SplitHandle geom={geom} split={split} onSplit={onSplit} />}
      {frameError && drawn && <div className="canvas-error" role="alert">{errorText(t, frameError)}</div>}
    </div>
  )
}

function SplitHandle({ geom, split, onSplit }: { geom: Geometry; split: number; onSplit: (x: number) => void }) {
  const t = useServices().t
  const ref = useRef<HTMLDivElement>(null)
  const [dragging, setDragging] = useState(false)
  useLayoutEffect(() => {
    ref.current?.style.setProperty('--split-x', `${geom.offX + geom.cssW * split}px`)
  })
  return (
    <>
      <div className="split-label split-label-before" style={{ left: geom.offX }}>
        {t('editor.before')}
      </div>
      <div className="split-label split-label-after" style={{ right: `calc(100% - ${geom.offX + geom.cssW}px)` }}>
        {t('editor.after')}
      </div>
      <div
        ref={ref}
        className={dragging ? 'split-handle is-dragging' : 'split-handle'}
        role="separator"
        aria-orientation="vertical"
        aria-label={t('editor.splitHandle')}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(split * 100)}
        tabIndex={0}
        style={{ top: geom.offY, height: geom.cssH }}
        onPointerDown={(e) => {
          e.stopPropagation()
          e.currentTarget.setPointerCapture(e.pointerId)
          setDragging(true)
        }}
        onPointerMove={(e) => {
          if (!dragging) return
          const host = e.currentTarget.parentElement!.getBoundingClientRect()
          onSplit(Math.min(1, Math.max(0, (e.clientX - host.left - geom.offX) / geom.cssW)))
        }}
        onPointerUp={() => setDragging(false)}
        onKeyDown={(e) => {
          const step = e.shiftKey ? 0.1 : 0.02
          if (e.key === 'ArrowLeft') onSplit(Math.max(0, split - step))
          else if (e.key === 'ArrowRight') onSplit(Math.min(1, split + step))
          else if (e.key === 'Home') onSplit(0)
          else if (e.key === 'End') onSplit(1)
          else return
          e.preventDefault()
        }}
      />
    </>
  )
}

function paint(canvas: HTMLCanvasElement | null, frame: PreviewFrame | null) {
  if (canvas && frame) drawFrame(canvas, frame)
}

export interface Geometry {
  /** 看得见的原图区域 */
  region: Rect
  /** 画面在画布里的位置和大小（CSS 像素） */
  cssW: number
  cssH: number
  offX: number
  offY: number
}

/** 由显示比例和视野中心算出要请求的区域和画面的位置 */
export function computeGeometry(v: View, srcW: number, srcH: number, hostW: number, hostH: number, dpr: number): Geometry {
  if (!v.scale || !hostW || !hostH) return { region: { x: 0, y: 0, width: 1, height: 1 }, cssW: 0, cssH: 0, offX: 0, offY: 0 }
  const fullW = (srcW * v.scale) / dpr
  const fullH = (srcH * v.scale) / dpr
  const w = Math.min(1, hostW / fullW)
  const h = Math.min(1, hostH / fullH)
  const c = clampCenter(v, w, h)
  const region = { x: c.cx - w / 2, y: c.cy - h / 2, width: w, height: h }
  const cssW = Math.round(fullW * w)
  const cssH = Math.round(fullH * h)
  return { region, cssW, cssH, offX: Math.round((hostW - cssW) / 2), offY: Math.round((hostH - cssH) / 2) }
}

function clampCenter(c: { cx: number; cy: number }, w: number, h: number) {
  return { cx: Math.min(1 - w / 2, Math.max(w / 2, c.cx)), cy: Math.min(1 - h / 2, Math.max(h / 2, c.cy)) }
}

export function nearestStep(scale: number): number {
  let best = 0
  for (let i = 0; i < ZOOM_STEPS.length; i++) if (Math.abs(Math.log(ZOOM_STEPS[i]! / scale)) < Math.abs(Math.log(ZOOM_STEPS[best]! / scale))) best = i
  return best
}
