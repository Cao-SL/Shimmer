// 编辑页：工具栏、画布、检查器、胶片条（讨论稿 UI-01 5.4）。
import { useEffect, useMemo, useRef, useState } from 'react'
import type { PhotoFlag } from '../contract/project.ts'
import { filterSort, isJpeg, mergePairs, neighborPhoto } from '../model/grid.ts'
import { type Zoom, nextStep } from '../model/zoom.ts'
import { openWarningText } from '../openWarning.ts'
import { shortcutById, shortcutText } from '../shortcuts.ts'
import { Banner, Button, EmptyState, FlagButtons, IconButton, MenuButton, Segmented, Spinner, Stars } from '../ui/controls.tsx'
import { useApp, useEditor, useServices } from '../ui/context.tsx'
import { LocationBanner } from '../ui/Locations.tsx'
import { useShortcuts } from '../ui/hooks.ts'
import { CompareIcon, Icon } from '../ui/icons.tsx'
import { ExportButton } from './Export.tsx'
import { Canvas, type CompareMode } from './editor/Canvas.tsx'
import { Filmstrip } from './editor/Filmstrip.tsx'
import { Inspector, type InspectorTab } from './editor/Inspector.tsx'

const NONE: ReadonlySet<string> = new Set()

export function EditorScreen({ projectId, photoId }: { projectId: string; photoId: string }) {
  const { app, editor, exports, t, mac, locale } = useServices()
  const project = useApp((s) => (s.project?.summary.id === projectId && !s.project.closed ? s.project : null))
  const prefs = useApp((s) => s.settings.grid)
  const inspectorOpen = useApp((s) => s.settings.inspectorOpen)
  const engine = useApp((s) => s.engine)
  const history = useEditor((s) => (s.status === 'ready' ? s.doc?.history : undefined))
  const docReadOnly = useEditor((s) => s.doc?.access.mode === 'readOnly')
  const photo = project?.photos.find((p) => p.id === photoId)
  const merged = useMemo(() => mergePairs(project?.photos ?? [], project?.jpeg ?? NONE, photoId), [project?.photos, project?.jpeg, photoId])
  const strip = useMemo(() => filterSort(merged.photos, prefs).filter((p) => p.kind === 'photo'), [merged, prefs])
  const twin = merged.hidden.get(photoId)
  // 修改记录读不了的照片没有修法，照样去打开，由后端说明原因
  const variantId = photo ? (photo.activeVariant ?? photo.variants[0]?.id ?? 'v1') : null
  const warnings = useEditor((s) => s.photo?.warnings)
  const [zoom, setZoom] = useState<Zoom>('fit')
  const fitScale = useRef(0)
  // 按住看原图、左右分屏分开记：按住时松开，还回到分屏
  const [holding, setHolding] = useState(false)
  const [splitView, setSplitView] = useState(false)
  const compare: CompareMode = holding ? 'hold' : splitView ? 'split' : 'off'
  const [split, setSplit] = useState(0.5)
  const [tab, setTab] = useState<InspectorTab>('adjust')
  const [dragging, setDragging] = useState(false)

  useEffect(() => {
    if (photo && photo.kind === 'photo' && variantId) void editor.open(projectId, photo.id, variantId)
  }, [editor, projectId, photo?.id, photo?.kind, variantId])

  useEffect(() => () => editor.close(), [editor])
  useEffect(() => {
    setZoom('fit')
    if (photo) app.select(photo.id)
  }, [photoId])

  // 记住看的是一对里的哪一张：回到网格、换到别的照片再回来都还是它
  useEffect(() => {
    if (twin) app.showHalf(photoId)
  }, [app, photoId, twin?.id])

  // 按住 \ 看原图，松开回来。认按下时的那个键（中途按了 Shift，松开时的字符会变）；
  // 按着的时候切到别的窗口，松开的事件收不到，窗口失去焦点就算松开
  const heldKey = useRef('')
  useEffect(() => {
    const up = (e: KeyboardEvent) => {
      if (e.code === heldKey.current) setHolding(false)
    }
    const release = () => setHolding(false)
    window.addEventListener('keyup', up)
    window.addEventListener('blur', release)
    return () => {
      window.removeEventListener('keyup', up)
      window.removeEventListener('blur', release)
    }
  }, [])

  const position = strip.findIndex((p) => p.id === photoId)
  const go = (d: 1 | -1) => {
    const next = project && neighborPhoto(merged.photos, prefs, strip, photoId, d)
    if (next) app.navigate({ name: 'editor', projectId, photoId: next.id })
  }
  // 从现在画面实际的大小算下一档；适合窗口时不一定在档位上
  const zoomBy = (d: 1 | -1) => {
    const now = zoom === 'fit' ? fitScale.current : zoom
    const next = now ? nextStep(now, d) : null
    if (next !== null) setZoom(next)
  }
  // 导出现在看着的这一种修法
  const exportThis = () => {
    if (photo?.kind === 'photo') void exports.open(projectId, [{ photoId: photo.id, variantId: photo.activeVariant }])
  }
  const setFlag = (flag: PhotoFlag) => photo && void app.setFlag(photo.id, flag)

  useShortcuts('editor', (id, e) => {
    switch (id) {
      case 'undo':
        editor.undo()
        break
      case 'redo':
      case 'redoAlt':
        editor.redo()
        break
      case 'compareHold':
        if (e.repeat) break
        heldKey.current = e.code
        setHolding(true)
        break
      case 'compareSplit':
        setSplitView((on) => !on)
        break
      case 'prevPhoto':
        go(-1)
        break
      case 'nextPhoto':
        go(1)
        break
      case 'back':
        if (compare !== 'off') {
          setHolding(false)
          setSplitView(false)
        } else app.navigate({ name: 'grid', projectId })
        break
      case 'zoomFit':
        setZoom('fit')
        break
      case 'zoom100':
        setZoom(1)
        break
      case 'zoomIn':
        zoomBy(1)
        break
      case 'zoomOut':
        zoomBy(-1)
        break
      case 'toggleInspector':
        app.updateSettings({ inspectorOpen: !inspectorOpen })
        break
      case 'export':
        exportThis()
        break
      case 'flagPick':
        setFlag('pick')
        break
      case 'flagReject':
        setFlag('reject')
        break
      case 'flagNone':
        setFlag('none')
        break
      default:
        if (id.startsWith('rate') && photo) void app.setRating(photo.id, Number(id.slice(4)))
        else return false
    }
  })

  const sc = (id: Parameters<typeof shortcutById>[0]) => shortcutText(shortcutById(id), mac)
  const back = () => app.navigate({ name: 'grid', projectId })

  if (!project || !photo) {
    return (
      <div className="editor">
        <header className="toolbar editor-toolbar">
          <IconButton label={t('editor.back')} shortcut="Esc" onClick={back}>
            <Icon.back />
          </IconButton>
        </header>
        <div className="canvas">
          {project && project.scan !== 'scanning' ? (
            <EmptyState icon={<Icon.imageOff />} title={t('editor.photoMissing')} actions={<Button onClick={back}>{t('editor.back')}</Button>} />
          ) : (
            <Spinner label={t('editor.loading')} />
          )}
        </div>
      </div>
    )
  }

  const variantIndex = photo.variants.findIndex((v) => v.id === variantId)
  const variantLabel = (i: number) => photo.variants[i]?.name || t('editor.variantN', { n: i + 1 })
  const zoomText = zoom === 'fit' ? t('editor.zoomFit') : `${Math.round(zoom * 100)}%`
  const readOnly = docReadOnly || !!project.readOnly

  return (
    <div className="editor" data-inspector={inspectorOpen ? 'open' : 'closed'}>
      <header className="toolbar editor-toolbar">
        <IconButton label={t('editor.back')} shortcut="Esc" onClick={back}>
          <Icon.back />
        </IconButton>
        <h1 className="editor-title" title={photo.fileName} data-user="" data-user-attr="">
          {photo.fileName}
        </h1>
        {twin ? (
          <Segmented
            label={t('editor.pair')}
            value={photo.id}
            onChange={(id) => id !== photo.id && app.navigate({ name: 'editor', projectId, photoId: id })}
            options={[photo, twin].sort((a, b) => Number(isJpeg(a)) - Number(isJpeg(b))).map((p) => ({ value: p.id, label: p.format }))}
          />
        ) : (
          <span className="tag">{photo.format}</span>
        )}
        {photo.kind === 'photo' && (
          <MenuButton
            label={t('editor.variants')}
            className="variant-button"
            items={[
              ...photo.variants.map((v, i) => ({
                id: v.id,
                label: variantLabel(i),
                checked: v.id === variantId,
                onSelect: () => void app.setActiveVariant(photo.id, v.id),
              })),
              {
                id: 'new',
                label: t('editor.newVariant'),
                icon: <Icon.plus />,
                separatorBefore: true,
                disabled: !!project.readOnly,
                onSelect: () => void app.createVariant(photo.id),
              },
            ]}
          >
            <span className="ellipsis">{variantLabel(Math.max(0, variantIndex))}</span>
          </MenuButton>
        )}
        {readOnly && (
          <span className="tag" title={t('editor.readOnly')}>
            <Icon.lock className="tag-icon" />
            {t('editor.readOnly')}
          </span>
        )}
        <span className="spacer" />
        <span className="editor-marks">
          <Stars value={photo.rating} onChange={project.readOnly ? undefined : (n) => void app.setRating(photo.id, n)} />
          {!project.readOnly && <FlagButtons flag={photo.flag} onChange={setFlag} />}
        </span>
        <span className="sep" />
        <IconButton label={t('editor.undo')} shortcut={sc('undo')} disabled={!history?.canUndo} onClick={() => editor.undo()}>
          <Icon.undo />
        </IconButton>
        <IconButton label={t('editor.redo')} shortcut={sc('redo')} disabled={!history?.canRedo} onClick={() => editor.redo()}>
          <Icon.redo />
        </IconButton>
        <span className="sep" />
        <IconButton
          label={t('editor.compareHold')}
          shortcut={sc('compareHold')}
          pressed={holding}
          onPointerDown={(e) => {
            if (e.button !== 0) return
            // 拖到按钮外面再松开也收得到
            e.currentTarget.setPointerCapture(e.pointerId)
            setHolding(true)
          }}
          onPointerUp={() => setHolding(false)}
          onLostPointerCapture={() => setHolding(false)}
          onKeyDown={(e) => {
            if (e.key === ' ' || e.key === 'Enter') setHolding(true)
          }}
          onKeyUp={(e) => {
            if (e.key === ' ' || e.key === 'Enter') setHolding(false)
          }}
          onBlur={() => setHolding(false)}
        >
          <CompareIcon />
        </IconButton>
        <IconButton label={t('editor.compareSplit')} shortcut={sc('compareSplit')} pressed={splitView} onClick={() => setSplitView((on) => !on)}>
          <Icon.split />
        </IconButton>
        <span className="sep" />
        <IconButton label={t('editor.zoomOut')} shortcut={sc('zoomOut')} onClick={() => zoomBy(-1)}>
          <Icon.zoomOut />
        </IconButton>
        <button type="button" className={zoom === 'fit' ? 'btn btn-ghost zoom-readout' : 'btn btn-ghost zoom-readout num'} title={t('editor.zoomToggle')} onClick={() => setZoom(zoom === 'fit' ? 1 : 'fit')}>
          {zoomText}
        </button>
        <IconButton label={t('editor.zoomIn')} shortcut={sc('zoomIn')} onClick={() => zoomBy(1)}>
          <Icon.zoomIn />
        </IconButton>
        <IconButton label={t('editor.zoomFitButton')} shortcut={sc('zoomFit')} pressed={zoom === 'fit'} onClick={() => setZoom('fit')}>
          <Icon.fit />
        </IconButton>
        <span className="sep" />
        <IconButton
          label={inspectorOpen ? t('editor.hideInspector') : t('editor.showInspector')}
          shortcut={sc('toggleInspector')}
          aria-expanded={inspectorOpen}
          onClick={() => app.updateSettings({ inspectorOpen: !inspectorOpen })}
        >
          {inspectorOpen ? <Icon.panelClose /> : <Icon.panelOpen />}
        </IconButton>
        <ExportButton count={photo.kind === 'photo' ? 1 : 0} shortcut={sc('export')} onClick={exportThis} />
      </header>
      <div className="editor-stage">
        <LocationBanner project={project.summary} state={project.location} readOnly={!!project.readOnly} />
        {engine.renderer === 'cpu' && (
          <Banner tone="info">{t(engine.reason === 'gpu-lost' ? 'editor.gpuLost' : 'editor.noGpu')}</Banner>
        )}
        {photo.status === 'replaced' && <Banner tone="warning">{t('editor.replaced')}</Banner>}
        {warnings && warnings.length > 0 && <Banner tone="warning">{t('open.warning', { warning: openWarningText(t, warnings, locale === 'zh-CN' ? '；' : '; ') })}</Banner>}
        {photo.kind === 'photo' ? (
          <Canvas
            key={`${photo.id}/${variantId}`}
            photo={photo}
            zoom={zoom}
            onZoom={setZoom}
            fitRef={fitScale}
            compare={compare}
            split={split}
            onSplit={setSplit}
            lowRes={dragging}
          />
        ) : (
          <div className="canvas">
            <EmptyState icon={<Icon.unsupported />} title={t('editor.notEditable')} actions={<Button onClick={back}>{t('editor.back')}</Button>} />
          </div>
        )}
      </div>
      {inspectorOpen && <Inspector tab={tab} onTab={setTab} onGesture={setDragging} />}
      <Filmstrip projectId={projectId} photos={strip} current={photo.id} onPick={(id) => app.navigate({ name: 'editor', projectId, photoId: id })} />
      <span className="sr-only" aria-live="polite">
        {position < 0
          ? t('editor.positionHidden', { total: strip.length.toLocaleString(locale) })
          : t('editor.position', { n: (position + 1).toLocaleString(locale), total: strip.length.toLocaleString(locale) })}
      </span>
    </div>
  )
}
