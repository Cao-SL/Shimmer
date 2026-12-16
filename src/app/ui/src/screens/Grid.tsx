// 照片网格（UI-02 2.1）：缩略图、星级、旗标，按星级和旗标筛选，按文件名或拍摄时间排序；
// 视频和不支持的文件只显示文件名，可以隐藏；离线、打不开、内容被替换的照片有标记。
// 自己做虚拟滚动：只画看得见的几行，一万张也只有几十个单元格（V8）。
// 键盘：方向键、Home/End、PageUp/PageDown 移动，回车打开，0～5 打星，P/X/U 旗标（讨论稿 UI-01 5.7）。
import { type CSSProperties, useEffect, useMemo, useRef, useState } from 'react'
import type { PhotoEntry, PhotoFlag } from '../contract/project.ts'
import { filterSort, gridLayout, moveIndex, visibleRows } from '../model/grid.ts'
import { type FlagFilter, type SortKey, THUMB_SIZES } from '../model/settings.ts'
import { Banner, Button, EmptyState, FlagView, IconButton, Select, Spinner, Stars, cx } from '../ui/controls.tsx'
import { useApp, useServices } from '../ui/context.tsx'
import { tokenPx, useElementSize, useShortcuts } from '../ui/hooks.ts'
import { Icon } from '../ui/icons.tsx'
import { errorText } from '../ui/notices.tsx'
import { Thumb } from '../ui/Thumb.tsx'

export function GridScreen({ projectId }: { projectId: string }) {
  const { app, t, locale } = useServices()
  const project = useApp((s) => (s.project?.summary.id === projectId ? s.project : null))
  const opening = useApp((s) => s.opening)
  const prefs = useApp((s) => s.settings.grid)
  const photos = useMemo(() => (project ? filterSort(project.photos, prefs) : []), [project?.photos, prefs])
  const total = project?.photos.length ?? 0

  if (!project) {
    return (
      <section className="view">
        <header className="toolbar">
          <h1>{t('nav.photos')}</h1>
        </header>
        <div className="content center">{opening ? <Spinner label={t('grid.opening')} /> : null}</div>
      </section>
    )
  }

  const name = project.summary.kind === 'loose' ? t('project.loose') : project.summary.name
  const filtered = prefs.minRating > 0 || prefs.flag !== 'all' || !prefs.showOther
  const openEditor = (p: PhotoEntry) => {
    if (p.kind !== 'photo') return
    app.navigate({ name: 'editor', projectId, photoId: p.id })
  }

  return (
    <section className="view" aria-labelledby="grid-title">
      <header className="toolbar grid-toolbar">
        <h1 id="grid-title" data-user="">
          {name}
        </h1>
        <span className="hint num toolbar-count">
          {project.scan === 'scanning' ? (
            <Spinner label={t('grid.scanning', { n: total.toLocaleString(locale) })} />
          ) : (
            t('grid.count', { shown: photos.length.toLocaleString(locale), total: total.toLocaleString(locale) })
          )}
        </span>
        <span className="spacer" />
        <span className="hint toolbar-label">{t('grid.minRating')}</span>
        <Stars value={prefs.minRating} onChange={(minRating) => app.updateGrid({ minRating })} />
        <Select<FlagFilter>
          label={t('grid.flagFilter')}
          value={prefs.flag}
          onChange={(flag) => app.updateGrid({ flag })}
          options={[
            { value: 'all', label: t('grid.flag.all') },
            { value: 'pick', label: t('grid.flag.pick') },
            { value: 'not-reject', label: t('grid.flag.notReject') },
            { value: 'reject', label: t('grid.flag.reject') },
          ]}
        />
        <Select<SortKey>
          label={t('grid.sort')}
          value={prefs.sort}
          onChange={(sort) => app.updateGrid({ sort })}
          options={[
            { value: 'name', label: t('grid.sort.name') },
            { value: 'time', label: t('grid.sort.time') },
          ]}
        />
        <IconButton label={t('grid.showOther')} pressed={prefs.showOther} onClick={() => app.updateGrid({ showOther: !prefs.showOther })}>
          <Icon.video />
        </IconButton>
        <span className="sep" />
        <input
          type="range"
          className="slider toolbar-size"
          min={THUMB_SIZES.min}
          max={THUMB_SIZES.max}
          step={THUMB_SIZES.step}
          value={prefs.thumbSize}
          aria-label={t('grid.thumbSize')}
          title={t('grid.thumbSize')}
          style={{ '--fill-from': '0%', '--fill-to': `${((prefs.thumbSize - THUMB_SIZES.min) / (THUMB_SIZES.max - THUMB_SIZES.min)) * 100}%` } as CSSProperties}
          onChange={(e) => app.updateGrid({ thumbSize: Number(e.currentTarget.value) })}
        />
      </header>
      {project.readOnly && (
        <Banner tone="warning" icon={<Icon.lock />}>
          {t(project.readOnly === 'locked' ? 'grid.readOnlyLocked' : 'grid.readOnlyNewer')}
        </Banner>
      )}
      {project.scan === 'failed' && project.photos.length > 0 && project.scanError && (
        <Banner
          tone="error"
          actions={
            <Button variant="ghost" onClick={() => app.rescan()}>
              {t('action.retry')}
            </Button>
          }
        >
          {t('grid.scanPartial')} {errorText(t, project.scanError)}
        </Banner>
      )}
      {project.scan === 'failed' && project.photos.length === 0 ? (
        <div className="content center">
          <EmptyState
            tone="error"
            icon={project.scanError?.code === 'offline' ? <Icon.offline /> : <Icon.error />}
            title={t(project.scanError?.code === 'offline' ? 'grid.offlineTitle' : 'grid.scanFailedTitle')}
            body={project.scanError ? errorText(t, project.scanError) : undefined}
            actions={
              <>
                <Button variant="primary" onClick={() => app.rescan()}>
                  {t('action.retry')}
                </Button>
                <Button onClick={() => app.closeProject()}>{t('action.backHome')}</Button>
              </>
            }
          />
        </div>
      ) : project.scan === 'done' && total === 0 ? (
        <div className="content center">
          <EmptyState icon={<Icon.folder />} title={t('grid.emptyTitle')} body={t('grid.emptyBody')} actions={<Button onClick={() => void app.openFolder()}>{t('home.openFolder')}</Button>} />
        </div>
      ) : photos.length === 0 && total > 0 ? (
        <div className="content center">
          <EmptyState
            icon={<Icon.grid />}
            title={t('grid.noMatchTitle')}
            body={t('grid.noMatchBody')}
            actions={
              filtered && (
                <Button onClick={() => app.updateGrid({ minRating: 0, flag: 'all', showOther: true })}>{t('grid.clearFilters')}</Button>
              )
            }
          />
        </div>
      ) : (
        <PhotoGrid projectId={projectId} photos={photos} selected={project.selected} readOnly={!!project.readOnly} onOpen={openEditor} />
      )}
    </section>
  )
}

function PhotoGrid({
  projectId,
  photos,
  selected,
  readOnly,
  onOpen,
}: {
  projectId: string
  photos: readonly PhotoEntry[]
  selected: string | null
  readOnly: boolean
  onOpen: (p: PhotoEntry) => void
}) {
  const { app, t } = useServices()
  const thumbSize = useApp((s) => s.settings.grid.thumbSize)
  const scroller = useRef<HTMLDivElement>(null)
  const size = useElementSize(scroller)
  const [scrollTop, setScrollTop] = useState(0)
  const frame = useRef(0)
  const metrics = useMemo(
    () => ({ gap: tokenPx('--space-4'), pad: tokenPx('--space-5'), info: tokenPx('--size-control-sm') + tokenPx('--space-1') }),
    [],
  )
  const width = Math.max(0, size.width - metrics.pad * 2)
  const layout = gridLayout(width, thumbSize, metrics.gap, metrics.info, photos.length)
  const { first, last } = visibleRows(Math.max(0, scrollTop - metrics.pad), size.height, layout.rowHeight, layout.rows)
  const index = selected ? photos.findIndex((p) => p.id === selected) : -1
  const dpr = window.devicePixelRatio || 1
  const edge = Math.round(layout.cellWidth * dpr)

  // 选中的照片滚进视野
  const reveal = (i: number) => {
    const el = scroller.current
    if (!el || i < 0) return
    const row = Math.floor(i / layout.columns)
    const top = metrics.pad + row * layout.rowHeight
    const bottom = top + layout.rowHeight - metrics.gap
    if (top < el.scrollTop) el.scrollTop = top - metrics.pad
    else if (bottom > el.scrollTop + el.clientHeight) el.scrollTop = bottom - el.clientHeight + metrics.pad
  }

  useEffect(() => {
    if (index >= 0) reveal(index)
    // 只在选中项变化时滚动
  }, [selected])

  const current = index >= 0 ? photos[index] : undefined
  const mark = (p: PhotoEntry | undefined, f: (p: PhotoEntry) => void) => {
    if (p && p.kind === 'photo') f(p)
  }

  useShortcuts('grid', (id) => {
    if (id.startsWith('rate')) mark(current, (p) => void app.setRating(p.id, Number(id.slice(4))))
    else if (id === 'flagPick' || id === 'flagReject' || id === 'flagNone') {
      const flag: PhotoFlag = id === 'flagPick' ? 'pick' : id === 'flagReject' ? 'reject' : 'none'
      mark(current, (p) => void app.setFlag(p.id, flag))
    } else return false
  })

  return (
    <div
      ref={scroller}
      className="content grid-scroller"
      onScroll={(e) => {
        const top = e.currentTarget.scrollTop
        cancelAnimationFrame(frame.current)
        frame.current = requestAnimationFrame(() => setScrollTop(top))
      }}
    >
      <div
        role="listbox"
        aria-label={t('grid.label')}
        aria-multiselectable="false"
        aria-activedescendant={current ? `cell-${current.id}` : undefined}
        tabIndex={0}
        className="grid"
        style={{ height: layout.totalHeight }}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && current) {
            e.preventDefault()
            onOpen(current)
            return
          }
          const pageRows = Math.max(1, Math.floor(size.height / layout.rowHeight))
          const next = moveIndex(index, e.key, layout.columns, photos.length, pageRows)
          if (next !== index || ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'].includes(e.key)) {
            if (next === index && index >= 0) return
            e.preventDefault()
            if (next >= 0) app.select(photos[next]!.id)
          }
        }}
        onFocus={() => {
          if (index < 0 && photos.length) app.select(photos[0]!.id)
        }}
      >
        {Array.from({ length: Math.max(0, last - first + 1) }, (_, r) => first + r).flatMap((row) =>
          photos.slice(row * layout.columns, (row + 1) * layout.columns).map((p, c) => (
            <Cell
              key={p.id}
              projectId={projectId}
              photo={p}
              edge={edge}
              selected={p.id === selected}
              readOnly={readOnly}
              style={{
                transform: `translate(${c * (layout.cellWidth + metrics.gap)}px, ${row * layout.rowHeight}px)`,
                width: layout.cellWidth,
              }}
              onSelect={() => app.select(p.id)}
              onOpen={() => onOpen(p)}
            />
          )),
        )}
      </div>
    </div>
  )
}

function Cell({
  projectId,
  photo,
  edge,
  selected,
  readOnly,
  style,
  onSelect,
  onOpen,
}: {
  projectId: string
  photo: PhotoEntry
  edge: number
  selected: boolean
  readOnly: boolean
  style: CSSProperties
  onSelect: () => void
  onOpen: () => void
}) {
  const { app, t } = useServices()
  const isPhoto = photo.kind === 'photo'
  const status =
    photo.status === 'offline'
      ? { icon: <Icon.offline />, text: t('photo.offline') }
      : photo.status === 'unreadable'
        ? { icon: <Icon.error />, text: t('photo.unreadable') }
        : photo.status === 'replaced'
          ? { icon: <Icon.warning />, text: t('photo.replaced') }
          : null
  const kindLabel = photo.kind === 'video' ? t('photo.video') : photo.kind === 'other' ? t('photo.unsupported') : null
  return (
    <div
      id={`cell-${photo.id}`}
      role="option"
      aria-selected={selected}
      aria-label={[photo.fileName, kindLabel, status?.text].filter(Boolean).join(', ')}
      className={cx('cell', selected && 'is-selected', !isPhoto && 'is-other')}
      style={style}
      data-photo={photo.id}
      data-user-attr=""
      onPointerDown={onSelect}
      onDoubleClick={onOpen}
    >
      <div className="thumb">
        <Thumb projectId={projectId} photo={photo} edge={edge} />
        <span className="badges">
          <span className="badge">{photo.format}</span>
          {kindLabel && <span className="badge">{kindLabel}</span>}
          {status && (
            <span className="badge badge-status" title={status.text}>
              {status.icon}
              <span>{status.text}</span>
            </span>
          )}
        </span>
        {photo.edited && (
          <span className="badge badge-edited" title={t('photo.edited')} aria-label={t('photo.edited')} role="img">
            <Icon.adjust />
          </span>
        )}
      </div>
      <div className="cell-info">
        <span className="cell-name" title={photo.fileName} data-user="" data-user-attr="">
          {photo.fileName}
        </span>
        {isPhoto && (
          <>
            {readOnly ? <Stars value={photo.rating} compact /> : <Stars value={photo.rating} focusable={false} compact onChange={(n) => void app.setRating(photo.id, n)} />}
            <FlagView flag={photo.flag} />
          </>
        )}
      </div>
    </div>
  )
}
