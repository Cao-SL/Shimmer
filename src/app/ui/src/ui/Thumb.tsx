// 缩略图：向 ThumbLoader 要像素，画进 canvas（Tauri 的内容安全策略不允许 data:/blob: 图片地址）。
// 视频、不支持的文件、打不开的照片显示图标；加载中显示底色。
import { useEffect, useRef, useState } from 'react'
import type { PhotoItem } from '../contract/project.ts'
import { loadThumb } from '../model/thumbs.ts'
import { cx } from './controls.tsx'
import { useApp, useServices } from './context.tsx'
import { Icon } from './icons.tsx'

export function drawFrame(canvas: HTMLCanvasElement, frame: { width: number; height: number; pixels: Uint8ClampedArray<ArrayBuffer> }) {
  if (canvas.width !== frame.width) canvas.width = frame.width
  if (canvas.height !== frame.height) canvas.height = frame.height
  canvas.getContext('2d')?.putImageData(new ImageData(frame.pixels, frame.width, frame.height), 0, 0)
}

export function Thumb({
  projectId,
  photo,
  edge,
  className,
  variantId = null,
}: {
  projectId: string
  photo: Pick<PhotoItem, 'id' | 'kind' | 'status'> & { variants?: PhotoItem['variants'] }
  edge: number
  className?: string
  variantId?: string | null
}) {
  const { thumbs } = useServices()
  const version = useApp((s) => s.thumbVersions[photo.id] ?? 0)
  const canvas = useRef<HTMLCanvasElement>(null)
  const [state, setState] = useState<'loading' | 'ready' | 'failed'>('loading')
  const drawable = photo.kind === 'photo' && photo.status !== 'unreadable'
  const bucket = Math.max(64, Math.ceil(edge / 64) * 64)

  useEffect(() => {
    if (!drawable) return
    const req = { projectId, photoId: photo.id, variantId, edge: bucket, version }
    const hit = thumbs.peek(req)
    if (hit && canvas.current) {
      drawFrame(canvas.current, hit)
      setState('ready')
      return
    }
    setState('loading')
    const job = loadThumb(thumbs, req)
    let live = true
    job.promise.then(
      (f) => {
        if (!live || !canvas.current) return
        drawFrame(canvas.current, f)
        setState('ready')
      },
      () => live && setState('failed'),
    )
    return () => {
      live = false
      job.cancel()
    }
  }, [thumbs, projectId, photo.id, variantId, bucket, version, drawable])

  const icon =
    photo.kind === 'video' ? <Icon.video /> : photo.kind === 'other' ? <Icon.unsupported /> : !drawable || state === 'failed' ? <Icon.imageOff /> : null
  return (
    <span className={cx('thumb-img', className, state === 'loading' && drawable && 'is-loading')}>
      {drawable && <canvas ref={canvas} hidden={state === 'failed'} />}
      {icon && <span className="thumb-icon">{icon}</span>}
    </span>
  )
}
