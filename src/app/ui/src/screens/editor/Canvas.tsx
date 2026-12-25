// 画布：适合窗口、100%、放大缩小、拖动平移；按住看原图；左右分屏对比（UI-02 2.1）。
// 每次只向后端要看得见的那一块、按屏幕像素的大小（CORE-01 2.4 第 15 条的"预览"命令），
// 拖滑块时要一半分辨率的，松手后再要清晰的。请求一次只发一个，新的覆盖还没发的。
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { PreviewFrame } from '../../backend/api.ts'
import { type ShimmerError, toShimmerError } from '../../contract/errors.ts'
import type { OpenProgress, PhotoItem } from '../../contract/project.ts'
import { openFailureReason } from '../../openFailure.ts'
import { type Frame, type Geometry, type View, type Zoom, clampCenter, computeGeometry, fitScale, nextStep, zoomAt } from '../../model/zoom.ts'
import { formatBytes } from '../../ui/bytes.ts'
import { Button, EmptyState, Spinner } from '../../ui/controls.tsx'
import { useEditor, useServices } from '../../ui/context.tsx'
import { tokenPx, useElementSize } from '../../ui/hooks.ts'
import { Icon } from '../../ui/icons.tsx'
import { errorText } from '../../ui/notices.tsx'
import { drawFrame } from '../../ui/Thumb.tsx'

export type CompareMode = 'off' | 'hold' | 'split'

export function Canvas({
  photo,
  zoom,
  onZoom,
  fitRef,
  compare,
  split,
  onSplit,
  lowRes,
}: {
  photo: PhotoItem
  zoom: Zoom
  onZoom: (z: Zoom) => void
  /** 适合窗口时的显示比例，工具栏的放大、缩小从它算起 */
  fitRef: RefObject<number>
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
  const progress = useEditor((s) => s.progress)
  const srcW = info?.width ?? photo.width ?? 3000
  const srcH = info?.height ?? photo.height ?? 2000

  // ---------- 几何 ----------
  // 适合窗口时四周留一圈边距（和样稿一样），放大后铺满画布
  const frame: Frame = { srcW, srcH, hostW: size.width, hostH: size.height, dpr }
  const fit = fitScale(frame, tokenPx('--space-5'))
  const scale = zoom === 'fit' ? fit : zoom
  const view: View = { scale, ...center }
  const geom = computeGeometry(view, frame)
  useLayoutEffect(() => {
    fitRef.current = fit
  }, [fitRef, fit])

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
  // 以鼠标所在的位置为中心；往小滚到适合窗口为止
  const onWheel = (e: React.WheelEvent) => {
    const next = scale && e.deltaY ? nextStep(scale, -e.deltaY) : null
    if (next === null) return
    if (e.deltaY > 0 && next <= fit) {
      if (scale > fit) onZoom('fit')
      return
    }
    const box = e.currentTarget.getBoundingClientRect()
    const to = zoomAt(view, next, e.clientX - box.left, e.clientY - box.top, frame)
    setCenter(to)
    if (drag.current) drag.current = { x: e.clientX, y: e.clientY, ...to }
    onZoom(next)
  }

  const errorMessage = docError ?? frameError
  // 照片标着离线也照样去打开：本机有副本就能接着修。打不开时按外壳给的原因说
  if (status === 'failed' || (frameError && !drawn)) {
    const reason = errorMessage?.code === 'photoUnopenable' ? openFailureReason(errorMessage.args?.reason) : null
    const missing = reason === 'missing' || errorMessage?.code === 'not-found'
    const offline = reason === 'offline' || reason === 'noResponse'
    const title = missing ? 'editor.originalMissing' : offline ? 'editor.locationOffline' : reason ? 'editor.unreadable' : errorMessage?.code === 'cancelled' ? 'editor.openCancelled' : 'editor.loadFailed'
    const body = missing ? t('editor.originalMissingBody') : offline ? t('editor.locationOfflineBody') : errorMessage && errorMessage.code !== 'cancelled' ? errorText(t, errorMessage) : undefined
    return (
      <div className="canvas" ref={host}>
        <EmptyState
          tone="error"
          icon={offline ? <Icon.offline /> : <Icon.imageOff />}
          title={t(title)}
          body={body}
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
            <Opening progress={status === 'loading' ? progress : null} onCancel={() => editor.cancelOpen()} />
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

/** 正在打开：平时一个转圈；照片在网络位置或移动盘上时写明在连接还是在复制，可以不等了 */
function Opening({ progress, onCancel }: { progress: OpenProgress | null; onCancel: () => void }) {
  const { t, locale } = useServices()
  if (!progress || progress.phase === 'decoding') return <Spinner label={t('editor.loading')} />
  const { phase } = progress
  const label = t(phase === 'connecting' ? 'editor.connecting' : 'editor.copying')
  return (
    <div className="open-progress" data-phase={phase}>
      <Spinner label={label} />
      {phase === 'copying' && (
        <>
          <progress className="progress" max={progress.total || 1} value={progress.done} aria-label={label} />
          <span className="hint num">
            {formatBytes(progress.done, locale)} / {formatBytes(progress.total, locale)}
          </span>
        </>
      )}
      <Button onClick={onCancel}>{t('action.cancel')}</Button>
    </div>
  )
}
