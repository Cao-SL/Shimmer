// 编辑页：工具栏、画布、检查器、胶片条（讨论稿 UI-01 5.4）。
import { useEffect, useMemo, useState } from 'react'
import type { PhotoFlag } from '../contract/project.ts'
import { filterSort } from '../model/grid.ts'
import { shortcutById, shortcutText } from '../shortcuts.ts'
import { Banner, Button, EmptyState, FlagButtons, IconButton, MenuButton, Spinner, Stars } from '../ui/controls.tsx'
import { useApp, useEditor, useServices } from '../ui/context.tsx'
import { useShortcuts } from '../ui/hooks.ts'
import { CompareIcon, Icon } from '../ui/icons.tsx'
import { Canvas, type CompareMode, ZOOM_STEPS, type Zoom, nearestStep } from './editor/Canvas.tsx'
import { Filmstrip } from './editor/Filmstrip.tsx'
import { Inspector, type InspectorTab } from './editor/Inspector.tsx'

export function EditorScreen({ projectId, photoId }: { projectId: string; photoId: string }) {
  const { app, editor, t, mac, locale } = useServices()
  const project = useApp((s) => (s.project?.summary.id === projectId ? s.project : null))
  const prefs = useApp((s) => s.settings.grid)
  const inspectorOpen = useApp((s) => s.settings.inspectorOpen)
  const engine = useApp((s) => s.engine)
  const history = useEditor((s) => (s.status === 'ready' ? s.doc?.history : undefined))
  const docReadOnly = useEditor((s) => s.doc?.access.mode === 'readOnly')
  const photo = project?.photos.find((p) => p.id === photoId)
  const strip = useMemo(() => (project ? filterSort(project.photos, prefs).filter((p) => p.kind === 'photo') : []), [project?.photos, prefs])
  // 修改记录读不了的照片没有修法，照样去打开，由后端说明原因
  const variantId = photo ? (photo.activeVariant ?? photo.variants[0]?.id ?? 'v1') : null
  const warnings = useEditor((s) => s.photo?.warnings)
  const [zoom, setZoom] = useState<Zoom>('fit')
  const [compare, setCompare] = useState<CompareMode>('off')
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

  // 按住 \ 看原图，松开回来
  useEffect(() => {
    const up = (e: KeyboardEvent) => {
      if (e.key === '\\') setCompare((c) => (c === 'hold' ? 'off' : c))
    }
    window.addEventListener('keyup', up)
    return () => window.removeEventListener('keyup', up)
  }, [])

  const go = (d: number) => {
    const i = strip.findIndex((p) => p.id === photoId)
    const next = strip[i + d]
    if (next) app.navigate({ name: 'editor', projectId, photoId: next.id })
  }
  const zoomBy = (d: number) => {
    const cur = zoom === 'fit' ? null : zoom
    const i = cur === null ? nearestStep(0.25) : nearestStep(cur)
    setZoom(ZOOM_STEPS[Math.min(ZOOM_STEPS.length - 1, Math.max(0, i + d))]!)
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
        if (!e.repeat) setCompare('hold')
        break
      case 'compareSplit':
        setCompare((c) => (c === 'split' ? 'off' : 'split'))
        break
      case 'prevPhoto':
        go(-1)
        break
      case 'nextPhoto':
        go(1)
        break
      case 'back':
        if (compare !== 'off') setCompare('off')
        else app.navigate({ name: 'grid', projectId })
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
        <span className="tag">{photo.format}</span>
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
        <IconButton label={t('editor.compareHold')} shortcut={sc('compareHold')} pressed={compare === 'hold'} onClick={() => setCompare((c) => (c === 'hold' ? 'off' : 'hold'))}>
          <CompareIcon />
        </IconButton>
        <IconButton label={t('editor.compareSplit')} shortcut={sc('compareSplit')} pressed={compare === 'split'} onClick={() => setCompare((c) => (c === 'split' ? 'off' : 'split'))}>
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
      </header>
      <div className="editor-stage">
        {engine.renderer === 'cpu' && (
          <Banner tone="info">{t(engine.reason === 'gpu-lost' ? 'editor.gpuLost' : 'editor.noGpu')}</Banner>
        )}
        {photo.status === 'replaced' && <Banner tone="warning">{t('editor.replaced')}</Banner>}
        {warnings && warnings.length > 0 && <Banner tone="warning">{t('open.warning', { warning: warnings.join(locale === 'zh-CN' ? '；' : '; ') })}</Banner>}
        {photo.kind === 'photo' ? (
          <Canvas
            key={`${photo.id}/${variantId}`}
            photo={photo}
            zoom={zoom}
            onZoom={setZoom}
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
        {t('editor.position', { n: (strip.findIndex((p) => p.id === photo.id) + 1).toLocaleString(locale), total: strip.length.toLocaleString(locale) })}
      </span>
    </div>
  )
}
