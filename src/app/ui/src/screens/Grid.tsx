// 照片网格（UI-02 2.1）：缩略图、星级、旗标，按星级和旗标筛选，按文件名或拍摄时间排序；
// 视频和不支持的文件只显示文件名，可以隐藏；离线、打不开、内容被替换的照片有标记。
// 子文件夹排在照片前面，双击或回车进入；从上一层来的可以用工具栏的返回按钮或 Esc 回去（变更单 1）。
// 自己做虚拟滚动：只画看得见的几行，一万张也只有几十个单元格（V8）。
// 多选只用来导出：Ctrl（⌘）点、Shift 点、Shift+方向键、Ctrl+A；打星和旗标仍只对当前这一张（IO-20261216-03）。
// 键盘：方向键、Home/End、PageUp/PageDown 移动，回车打开，0～5 打星，P/X/U 旗标，Esc 先取消多选、再回上一层（讨论稿 UI-01 5.7）。
import { type CSSProperties, type PointerEvent as ReactPointerEvent, useEffect, useMemo, useRef, useState } from 'react'
import type { FolderItem, PhotoItem, PhotoFlag } from '../contract/project.ts'
import type { MessageKey } from '../i18n.ts'
import { filterSort, mergePairs, gridLayout, moveIndex, sortFolders, visibleRows } from '../model/grid.ts'
import { type FlagFilter, type SortKey, THUMB_SIZES } from '../model/settings.ts'
import { shortcutById, shortcutText } from '../shortcuts.ts'
import { Banner, Button, EmptyState, FlagToggle, FlagView, IconButton, Select, Spinner, Stars, cx } from '../ui/controls.tsx'
import { useApp, useServices } from '../ui/context.tsx'
import { tokenPx, useElementSize, useShortcuts } from '../ui/hooks.ts'
import { Icon } from '../ui/icons.tsx'
import { errorText } from '../ui/notices.tsx'
import { ExportButton } from './Export.tsx'
import { LocationBanner } from '../ui/Locations.tsx'
import { Thumb } from '../ui/Thumb.tsx'

type GridItem = FolderItem | PhotoItem
const NONE: ReadonlySet<string> = new Set()

export function GridScreen({ projectId }: { projectId: string }) {
  const { app, exports, t, mac, locale } = useServices()
  const project = useApp((s) => (s.project?.summary.id === projectId && !s.project.closed ? s.project : null))
  const opening = useApp((s) => s.opening)
  const prefs = useApp((s) => s.settings.grid)
  // 同时拍出的 RAW 和 JPEG 只占一格；张数、筛选、导出都按格子算
  const merged = useMemo(() => mergePairs(project?.photos ?? [], project?.jpeg ?? NONE), [project?.photos, project?.jpeg])
  const photos = useMemo(() => filterSort(merged.photos, prefs), [merged, prefs])
  const folders = useMemo(() => sortFolders(project?.folders ?? []), [project?.folders])
  const items = useMemo<GridItem[]>(() => [...folders, ...photos], [folders, photos])
  const total = merged.photos.length
  const parent = project?.parent ?? null

  // 筛掉的不导出：只算现在看得见的
  const picks = useMemo(() => app.exportPicks(photos), [app, photos, project?.selected, project?.multi])
  const doExport = () => void exports.open(projectId, picks)

  useShortcuts('grid', (id) => {
    if (id === 'export') doExport()
    else if (id === 'selectAll') app.selectAll(photos.filter((p) => p.kind === 'photo').map((p) => p.id))
    else if (id === 'upFolder' && project?.multi.length) app.select(project.selected)
    else if (id === 'upFolder' && parent) void app.openParent()
    else return false
  })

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
  const clearFilters = () => app.updateGrid({ minRating: 0, flag: 'all', showOther: true })
  const open = (item: GridItem) => {
    if (item.kind === 'folder') void app.openSubfolder(item)
    else if (item.kind === 'photo') app.navigate({ name: 'editor', projectId, photoId: item.id })
  }

  return (
    <section className="view" aria-labelledby="grid-title">
      <header className="toolbar grid-toolbar">
        {parent && (
          <IconButton label={t('grid.up')} shortcut="Esc" onClick={() => void app.openParent()}>
            <Icon.back />
          </IconButton>
        )}
        <h1 id="grid-title" data-user="">
          {name}
        </h1>
        <span className="hint num toolbar-count">
          {opening && (parent || folders.length > 0) ? (
            <Spinner label={t('grid.opening')} />
          ) : project.scan === 'scanning' ? (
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
        <IconButton label={t('grid.refresh')} disabled={project.scan === 'scanning'} onClick={() => app.rescan()}>
          <Icon.refresh />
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
        <ExportButton count={picks.length} shortcut={shortcutText(shortcutById('export'), mac)} onClick={doExport} />
      </header>
      {project.readOnly && (
        <Banner tone="warning" icon={<Icon.lock />}>
          {t(project.readOnly === 'locked' ? 'grid.readOnlyLocked' : 'grid.readOnlyNewer')}
        </Banner>
      )}
      <LocationBanner project={project.summary} state={project.location} readOnly={!!project.readOnly} />
      {project.scan === 'failed' && project.location === 'online' && total + folders.length > 0 && project.scanError && (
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
      {folders.length > 0 && photos.length === 0 && total > 0 && (
        <Banner
          tone="info"
          actions={
            filtered && (
              <Button variant="ghost" onClick={clearFilters}>
                {t('grid.clearFilters')}
              </Button>
            )
          }
        >
          {t('grid.onlyFolders')}
        </Banner>
      )}
      {project.scan === 'failed' && total + folders.length === 0 ? (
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
      ) : project.scan === 'done' && total === 0 && folders.length === 0 ? (
        <div className="content center">
          <EmptyState icon={<Icon.folder />} title={t('grid.emptyTitle')} body={t('grid.emptyBody')} actions={<Button onClick={() => void app.openFolder()}>{t('home.openFolder')}</Button>} />
        </div>
      ) : items.length === 0 && total > 0 ? (
        <div className="content center">
          <EmptyState
            icon={<Icon.grid />}
            title={t('grid.noMatchTitle')}
            body={t('grid.noMatchBody')}
            actions={
              filtered && (
                <Button onClick={clearFilters}>{t('grid.clearFilters')}</Button>
              )
            }
          />
        </div>
      ) : (
        <PhotoGrid projectId={projectId} items={items} hidden={merged.hidden} selected={project.selected} multi={project.multi} readOnly={!!project.readOnly} onOpen={open} />
      )}
    </section>
  )
}

/** 格子的元素编号；文件夹名里可能有空格，不能直接用 */
const cellId = (id: string) => `cell-${encodeURIComponent(id)}`

function PhotoGrid({
  projectId,
  items,
  hidden,
  selected,
  multi,
  readOnly,
  onOpen,
}: {
  projectId: string
  items: readonly GridItem[]
  hidden: ReadonlyMap<string, PhotoItem>
  selected: string | null
  multi: readonly string[]
  readOnly: boolean
  onOpen: (item: GridItem) => void
}) {
  const { app, t, mac } = useServices()
  const thumbSize = useApp((s) => s.settings.grid.thumbSize)
  const scroller = useRef<HTMLDivElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const size = useElementSize(scroller)
  const [scrollTop, setScrollTop] = useState(0)
  const frame = useRef(0)
  const metrics = useMemo(
    () => ({ gap: tokenPx('--space-4'), pad: tokenPx('--space-5'), info: tokenPx('--size-control-sm') + tokenPx('--space-1') }),
    [],
  )
  const width = Math.max(0, size.width - metrics.pad * 2)
  const layout = gridLayout(width, thumbSize, metrics.gap, metrics.info, items.length)
  const { first, last } = visibleRows(Math.max(0, scrollTop - metrics.pad), size.height, layout.rowHeight, layout.rows)
  const index = selected ? items.findIndex((p) => p.id === selected) : -1
  const dpr = window.devicePixelRatio || 1
  const edge = Math.round(layout.cellWidth * dpr)

  // 选中的照片或文件夹滚进视野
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
    // 只在选中项变化、或选中的那一项刚出现时滚动
  }, [selected, index >= 0])

  // 刚在上下层之间走过：焦点留在网格上，键盘可以接着走
  useEffect(() => {
    if (app.takeGridFocus()) list.current?.focus({ preventScroll: true })
  }, [app, projectId])

  // 焦点已经在网格上、内容才到：选中第一项，不然看不出焦点在哪里
  const empty = items.length === 0
  useEffect(() => {
    if (!empty && selected === null && document.activeElement === list.current) app.select(items[0]!.id)
  }, [app, projectId, empty])

  const current = index >= 0 ? items[index] : undefined
  const chosen = useMemo(() => new Set(multi), [multi])
  const order = useMemo(() => items.filter((p) => p.kind === 'photo').map((p) => p.id), [items])
  /** 点一格：带 Ctrl（⌘）加减，带 Shift 选一段；文件夹只能单选 */
  const pick = (p: GridItem, e: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) => {
    if (p.kind !== 'photo') app.select(p.id)
    else if (e.shiftKey) app.selectTo(p.id, order)
    else if (mac ? e.metaKey : e.ctrlKey) app.toggleSelected(p.id)
    else app.select(p.id)
  }
  const mark = (p: GridItem | undefined, f: (p: PhotoItem) => void) => {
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
        ref={list}
        role="listbox"
        aria-label={t('grid.label')}
        aria-multiselectable="true"
        aria-activedescendant={current ? cellId(current.id) : undefined}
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
          const next = moveIndex(index, e.key, layout.columns, items.length, pageRows)
          if (next !== index || ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'].includes(e.key)) {
            if (next === index && index >= 0) return
            e.preventDefault()
            if (next >= 0) pick(items[next]!, { ctrlKey: false, metaKey: false, shiftKey: e.shiftKey })
          }
        }}
        onFocus={() => {
          if (index < 0 && items.length) app.select(items[0]!.id)
        }}
      >
        {Array.from({ length: Math.max(0, last - first + 1) }, (_, r) => first + r).flatMap((row) =>
          items.slice(row * layout.columns, (row + 1) * layout.columns).map((p, c) => {
            const common = {
              selected: chosen.size ? chosen.has(p.id) : p.id === selected,
              current: p.id === selected,
              style: {
                transform: `translate(${c * (layout.cellWidth + metrics.gap)}px, ${row * layout.rowHeight}px)`,
                width: layout.cellWidth,
              },
              onSelect: (e: ReactPointerEvent) => pick(p, e),
              onOpen: () => onOpen(p),
            }
            return p.kind === 'folder' ? (
              <FolderCell key={p.id} folder={p} {...common} />
            ) : (
              <Cell key={p.id} projectId={projectId} photo={p} twin={hidden.get(p.id)} edge={edge} readOnly={readOnly} {...common} />
            )
          }),
        )}
      </div>
    </div>
  )
}

function FolderCell({ folder, selected, current, style, onSelect, onOpen }: { folder: FolderItem; selected: boolean; current: boolean; style: CSSProperties; onSelect: (e: ReactPointerEvent) => void; onOpen: () => void }) {
  const { t } = useServices()
  return (
    <div
      id={cellId(folder.id)}
      role="option"
      aria-selected={selected}
      aria-label={`${folder.name}, ${t('grid.folder')}`}
      className={cx('cell', 'is-folder', selected && 'is-selected', current && 'is-current')}
      style={style}
      data-user-attr=""
      onPointerDown={onSelect}
      onDoubleClick={onOpen}
    >
      <div className="thumb">
        <span className="thumb-img">
          <span className="thumb-icon">
            <Icon.folder />
          </span>
        </span>
      </div>
      <div className="cell-info">
        <span className="cell-name" title={folder.name} data-user="" data-user-attr="">
          {folder.name}
        </span>
      </div>
    </div>
  )
}

/** 角标上照片用不了的原因；没列出来的用笼统的说法 */
const REASON_TEXT: Readonly<Record<string, MessageKey>> = {
  offline: 'photo.disconnected',
  timeout: 'photo.disconnected',
  permission: 'photo.noPermission',
  busy: 'photo.busy',
}

function Cell({
  projectId,
  photo,
  twin,
  edge,
  selected,
  current,
  readOnly,
  style,
  onSelect,
  onOpen,
}: {
  projectId: string
  photo: PhotoItem
  /** 和它配对、没有显示的那一张 */
  twin: PhotoItem | undefined
  edge: number
  selected: boolean
  current: boolean
  readOnly: boolean
  style: CSSProperties
  onSelect: (e: ReactPointerEvent) => void
  onOpen: () => void
}) {
  const { app, t } = useServices()
  const isPhoto = photo.kind === 'photo'
  const status =
    photo.status === 'offline'
      ? { icon: <Icon.offline />, text: t(REASON_TEXT[photo.statusReason ?? ''] ?? 'photo.offline') }
      : photo.status === 'unreadable'
        ? { icon: <Icon.error />, text: t(REASON_TEXT[photo.statusReason ?? ''] ?? 'photo.unreadable') }
        : photo.status === 'replaced'
          ? { icon: <Icon.warning />, text: t('photo.replaced') }
          : null
  // 没有显示的那张改过也要看得出来
  const edited = photo.edited ? t('photo.edited') : twin?.edited ? t('photo.twinEdited', { format: twin.format }) : null
  const kindLabel = photo.kind === 'video' ? t('photo.video') : photo.kind === 'other' ? t('photo.unsupported') : null
  return (
    <div
      id={cellId(photo.id)}
      role="option"
      aria-selected={selected}
      aria-label={[photo.fileName, kindLabel, status?.text].filter(Boolean).join(', ')}
      className={cx('cell', selected && 'is-selected', current && 'is-current', !isPhoto && 'is-other')}
      style={style}
      data-photo={photo.id}
      data-user-attr=""
      onPointerDown={onSelect}
      // 连着点星级、旗标不是双击照片
      onDoubleClick={(e) => {
        if (!(e.target as Element).closest('button')) onOpen()
      }}
    >
      <div className="thumb">
        <Thumb projectId={projectId} photo={photo} edge={edge} />
        <span className="badges">
          {twin ? (
            <button
              type="button"
              tabIndex={-1}
              className="badge badge-pair"
              title={t('photo.switchTo', { format: twin.format })}
              aria-label={t('photo.switchTo', { format: twin.format })}
              onClick={() => app.showHalf(twin.id)}
            >
              {photo.format}
              <span className="badge-twin">+ {twin.format}</span>
            </button>
          ) : (
            <span className="badge">{photo.format}</span>
          )}
          {kindLabel && <span className="badge">{kindLabel}</span>}
          {status && (
            <span className="badge badge-status" title={status.text}>
              {status.icon}
              <span>{status.text}</span>
            </span>
          )}
        </span>
        {edited && (
          <span className="badge badge-edited" title={edited} aria-label={edited} role="img">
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
            {readOnly ? (
              <>
                <Stars value={photo.rating} compact />
                <FlagView flag={photo.flag} />
              </>
            ) : (
              <>
                <Stars value={photo.rating} focusable={false} compact onChange={(n) => void app.setRating(photo.id, n)} />
                <FlagToggle flag={photo.flag} onChange={(f) => void app.setFlag(photo.id, f)} />
              </>
            )}
          </>
        )}
      </div>
    </div>
  )
}
