// 胶片条：同一项目里（按网格的筛选和排序）的照片，横向只画看得见的部分。
import { useLayoutEffect, useMemo, useRef, useState } from 'react'
import type { PhotoEntry } from '../../contract/project.ts'
import { cx } from '../../ui/controls.tsx'
import { useServices } from '../../ui/context.tsx'
import { tokenPx, useElementSize } from '../../ui/hooks.ts'
import { Thumb } from '../../ui/Thumb.tsx'

const OVERSCAN = 4

export function Filmstrip({ projectId, photos, current, onPick }: { projectId: string; photos: readonly PhotoEntry[]; current: string; onPick: (id: string) => void }) {
  const { t } = useServices()
  const scroller = useRef<HTMLDivElement>(null)
  const size = useElementSize(scroller)
  const [scrollLeft, setScrollLeft] = useState(0)
  const m = useMemo(() => {
    const h = tokenPx('--size-filmstrip') - tokenPx('--space-4')
    return { itemW: Math.round((h * 3) / 2), gap: tokenPx('--space-2'), pad: tokenPx('--space-4'), h }
  }, [])
  const step = m.itemW + m.gap
  const index = photos.findIndex((p) => p.id === current)
  const first = Math.max(0, Math.floor((scrollLeft - m.pad) / step) - OVERSCAN)
  const last = Math.min(photos.length - 1, Math.ceil((scrollLeft + size.width) / step) + OVERSCAN)
  const edge = Math.round(m.itemW * (window.devicePixelRatio || 1))

  useLayoutEffect(() => {
    const el = scroller.current
    if (!el || index < 0) return
    const left = m.pad + index * step
    if (left < el.scrollLeft || left + m.itemW > el.scrollLeft + el.clientWidth) el.scrollLeft = left - (el.clientWidth - m.itemW) / 2
  }, [index, step, m])

  return (
    <div ref={scroller} className="filmstrip" onScroll={(e) => setScrollLeft(e.currentTarget.scrollLeft)}>
      <div className="filmstrip-track" role="list" aria-label={t('editor.filmstrip')} style={{ width: m.pad * 2 + photos.length * step - m.gap }}>
        {photos.slice(first, last + 1).map((p, i) => {
          const at = first + i
          return (
            <div role="listitem" key={p.id} className="filmstrip-slot" style={{ transform: `translateX(${m.pad + at * step}px)`, width: m.itemW, height: m.h }}>
              <button
                type="button"
                className={cx('filmstrip-item', p.id === current && 'is-current')}
                aria-current={p.id === current || undefined}
                aria-label={p.fileName}
                data-user-attr=""
                title={p.fileName}
                tabIndex={p.id === current ? 0 : -1}
                onClick={() => onPick(p.id)}
              >
                <Thumb projectId={projectId} photo={p} edge={edge} />
              </button>
            </div>
          )
        })}
      </div>
    </div>
  )
}
