// 检查器：调整、记录两个页签（0.1 没有 AI 页签）。
// 调整：由登记表生成，分组可折叠，每组可复位；有不止一个调整图层时可以选要调整的图层。
// 记录：固定的"原图"一项，然后是各图层的编辑步骤（开关、删除、复位）；多于一个图层时按图层分组，
// 图层的名称、不透明度、混合方式可以改（UI-02 2.1）。
// 文档里这个版本不认识的内容（来自更新的浮光）以 getDocument 结果里的 unknown 列表为准，
// 标成"本程序不认识"，只能删除，不能开关和调整（CORE-契约与通用接口 3.5）。
import { useEffect, useRef, useState } from 'react'
import type { BlendMode, Layer, Operation, OperationSpec, RegistryExport, UnknownContent } from '../../contract/shimmer-contract.ts'
import type { MessageKey } from '../../i18n.ts'
import { type DocView, newGesture } from '../../model/editor.ts'
import { BASE_LAYER_ID, changedParams, formatParam, isNumberParam, layerKind, layerOps, localized, opParam, panelSpecs, sliderSpec } from '../../model/params.ts'
import { Banner, Group, IconButton, Select, Tabs, cx } from '../../ui/controls.tsx'
import { useApp, useEditor, useServices } from '../../ui/context.tsx'
import { tokenColor } from '../../ui/hooks.ts'
import { Icon } from '../../ui/icons.tsx'
import { SliderRow } from '../../ui/SliderRow.tsx'

export type InspectorTab = 'adjust' | 'record'

/** 这份文档现在能不能改：文档本身只读（来自更新的版本、内容有问题），或者项目被另一个窗口占用 */
function useReadOnly(): boolean {
  const docReadOnly = useEditor((s) => s.doc?.access.mode === 'readOnly')
  const projectReadOnly = useApp((s) => !!s.project?.readOnly)
  return docReadOnly || projectReadOnly
}

export function Inspector({ tab, onTab, onGesture }: { tab: InspectorTab; onTab: (t: InspectorTab) => void; onGesture: (active: boolean) => void }) {
  const { t } = useServices()
  const doc = useEditor((s) => s.doc)
  const status = useEditor((s) => s.status)
  const projectLocked = useApp((s) => s.project?.readOnly === 'locked')
  const access = doc?.access
  return (
    <aside className="inspector" aria-label={t('inspector.label')}>
      <div className="inspector-tabs">
        <Tabs<InspectorTab>
          label={t('inspector.label')}
          idPrefix="insp"
          value={tab}
          onChange={onTab}
          tabs={[
            { value: 'adjust', label: t('inspector.adjust'), icon: <Icon.adjust /> },
            { value: 'record', label: t('inspector.record'), icon: <Icon.recent /> },
          ]}
        />
      </div>
      {access?.mode === 'readOnly' ? (
        <Banner tone="warning" icon={<Icon.lock />}>
          {access.reason === 'newerVersion' ? t('editor.readOnlyNewer', { version: doc!.document.formatVersion }) : t('editor.readOnlyInvalid')}
        </Banner>
      ) : (
        projectLocked && (
          <Banner tone="warning" icon={<Icon.lock />}>
            {t('editor.readOnlyLocked')}
          </Banner>
        )
      )}
      {doc && doc.unknown.length > 0 && <Banner tone="info">{t('editor.unknownContent', { n: doc.unknown.length })}</Banner>}
      <div className="pane" role="tabpanel" id={`insp-panel-${tab}`} aria-labelledby={`insp-tab-${tab}`} tabIndex={-1}>
        {status !== 'ready' || !doc ? null : tab === 'adjust' ? <AdjustPane onGesture={onGesture} /> : <RecordPane />}
      </div>
    </aside>
  )
}

// ---------- 调整 ----------

function AdjustPane({ onGesture }: { onGesture: (active: boolean) => void }) {
  const { app, editor, t, locale } = useServices()
  const doc = useEditor((s) => s.doc)!
  const registry = useEditor((s) => s.registry)
  const collapsed = useApp((s) => s.settings.collapsedGroups)
  const readOnly = useReadOnly()
  const english = locale === 'en'
  const layers = doc.document.layers.filter((l) => layerKind(l) === 'adjustment')
  const [layerId, setLayerId] = useState(layers[0]?.id ?? BASE_LAYER_ID)
  const layer = layers.find((l) => l.id === layerId) ?? layers[0]
  const specs = panelSpecs(registry?.operations ?? [])
  if (!layer) return null
  const ops = layerOps(layer)
  const toggle = (type: string) =>
    app.updateSettings({ collapsedGroups: collapsed.includes(type) ? collapsed.filter((c) => c !== type) : [...collapsed, type] })

  return (
    <>
      <Histogram />
      {layers.length > 1 && (
        <div className="layer-picker">
          <Select
            label={t('inspector.targetLayer')}
            hideLabel={false}
            value={layer.id}
            onChange={setLayerId}
            options={layers.map((l) => ({ value: l.id, label: layerName(t, l, doc.document.layers.indexOf(l)) }))}
          />
        </div>
      )}
      {specs.map((spec) => {
        const op = ops.find((o) => o.type === spec.type)
        // 同类型但版本比这个程序新的操作不认识，不能调
        const unknown = !!op && isUnknownOp(doc, layer.id, op)
        const modified = !!op && changedParams(op, spec).length > 0
        const name = localized(spec.name, locale)
        return (
          <Group
            key={spec.type}
            title={name}
            open={!collapsed.includes(spec.type)}
            onToggle={() => toggle(spec.type)}
            modified={modified}
            actions={
              <button
                type="button"
                className="chip"
                disabled={!modified || readOnly || unknown}
                onClick={() => op && editor.resetOp(layer.id, op)}
                aria-label={t('adjust.resetGroup', { name })}
              >
                {t('adjust.reset')}
              </button>
            }
          >
            {spec.params.filter(isNumberParam).map((p) => (
              <SliderRow
                key={p.name}
                label={localized(p.label, locale)}
                spec={sliderSpec(p)!}
                wide={english}
                disabled={readOnly || unknown || (!!op && op.enabled === false)}
                value={opParam(op, p)}
                onGesture={onGesture}
                onChange={(v, gesture) => editor.setParams(layer.id, spec.type, { [p.name]: v }, gesture)}
              />
            ))}
          </Group>
        )
      })}
    </>
  )
}

/** 直方图：亮度加红绿蓝三个通道，每次文档变化、画面清晰后更新 */
function Histogram() {
  const { editor, t } = useServices()
  const revision = useEditor((s) => s.doc?.revision ?? 0)
  const ref = useRef<HTMLCanvasElement>(null)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    let live = true
    const timer = setTimeout(() => {
      editor.histogram().then(
        (h) => {
          const c = ref.current
          if (!live || !c) return
          setFailed(false)
          const w = (c.width = c.clientWidth * (window.devicePixelRatio || 1))
          const hh = (c.height = c.clientHeight * (window.devicePixelRatio || 1))
          const g = c.getContext('2d')
          if (!g) return
          g.clearRect(0, 0, w, hh)
          const n = h.bins
          const inner = (a: readonly number[]) => a.slice(1, n - 1)
          const max = Math.max(1, ...inner(h.luminance), ...inner(h.red), ...inner(h.green), ...inner(h.blue))
          const draw = (bins: readonly number[], color: string, alpha: number) => {
            g.globalAlpha = alpha
            g.fillStyle = color
            g.beginPath()
            g.moveTo(0, hh)
            bins.forEach((v, i) => g.lineTo((i / Math.max(1, n - 1)) * w, hh - Math.min(1, v / max) * hh))
            g.lineTo(w, hh)
            g.closePath()
            g.fill()
          }
          g.globalCompositeOperation = 'source-over'
          draw(h.luminance, tokenColor('--color-text-tertiary'), 0.5)
          g.globalCompositeOperation = 'screen'
          draw(h.red, tokenColor('--channel-r'), 0.55)
          draw(h.green, tokenColor('--channel-g'), 0.55)
          draw(h.blue, tokenColor('--channel-b'), 0.55)
          g.globalAlpha = 1
          g.globalCompositeOperation = 'source-over'
        },
        () => live && setFailed(true),
      )
    }, 120)
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [editor, revision])
  return (
    <div className="histogram">
      <canvas ref={ref} role="img" aria-label={t('inspector.histogram')} hidden={failed} />
      {failed && <span className="hint">{t('inspector.histogramFailed')}</span>}
    </div>
  )
}

// ---------- 记录 ----------

const SOURCE_KEYS: Record<string, MessageKey> = {
  user: 'record.source.user',
  preset: 'record.source.preset',
  sync: 'record.source.sync',
  ai: 'record.source.ai',
}

const unknownOf = (doc: DocView, layerId: string, op: Operation): UnknownContent | undefined =>
  doc.unknown.find((u) => u.layerId === layerId && u.opId === op.id && (u.what === 'operationType' || u.what === 'operationVersion'))
const isUnknownOp = (doc: DocView, layerId: string, op: Operation) => !!unknownOf(doc, layerId, op)
const unknownLayerPart = (doc: DocView, layerId: string, what: UnknownContent['what']) => doc.unknown.find((u) => u.layerId === layerId && u.what === what)

export const layerName = (t: ReturnType<typeof useServices>['t'], l: Layer, index: number) =>
  l.name || (l.id === BASE_LAYER_ID ? t('record.baseLayer') : t('record.layerN', { n: index + 1 }))

/** 登记表里混合模式的选项和显示名 */
function blendOptions(registry: RegistryExport | null) {
  const p = registry?.layerProperties.find((x) => x.name === 'blendMode')
  return p && p.value.type === 'choice' ? p.value.options : []
}

function RecordPane() {
  const { editor, t } = useServices()
  const doc = useEditor((s) => s.doc)!
  const readOnly = useReadOnly()
  const layers = doc.document.layers
  const multi = layers.length > 1
  const empty = !multi && layers.every((l) => layerOps(l).length === 0)
  return (
    <div className="record">
      <ul className="list" aria-label={t('record.label')}>
        <li className="item is-fixed">
          <Icon.image />
          <span className="item-text">
            <b>{t('record.original')}</b>
            <small>{t('record.originalHint')}</small>
          </span>
        </li>
      </ul>
      {empty && <p className="hint record-empty">{t('record.empty')}</p>}
      {layers.map((l, i) =>
        multi ? <LayerBlock key={l.id} layer={l} index={i} readOnly={readOnly} /> : <Steps key={l.id} layer={l} readOnly={readOnly} />,
      )}
      {!empty && !readOnly && (
        <div className="record-actions">
          <button type="button" className="chip" onClick={() => editor.resetAll()}>
            <Icon.reset />
            {t('record.resetAll')}
          </button>
        </div>
      )}
    </div>
  )
}

function LayerBlock({ layer, index, readOnly }: { layer: Layer; index: number; readOnly: boolean }) {
  const { editor, t, locale } = useServices()
  const doc = useEditor((s) => s.doc)!
  const registry = useEditor((s) => s.registry)
  const base = layer.id === BASE_LAYER_ID
  const name = layerName(t, layer, index)
  const enabled = layer.enabled !== false
  const opacity = layer.opacity ?? 1
  const blend = layer.blendMode ?? 'normal'
  const [editing, setEditing] = useState<string | null>(null)
  const gesture = useRef<string | null>(null)
  const unknownBlend = unknownLayerPart(doc, layer.id, 'blendMode')
  const options = blendOptions(registry).map((o) => ({ value: o.value as BlendMode, label: localized(o.label, locale) }))
  if (unknownBlend) options.unshift({ value: blend, label: t('record.unknownValue', { name: unknownBlend.name }) })
  return (
    <section className={cx('layer', !enabled && 'is-off')} aria-label={name} data-user-attr="">
      <div className="layer-head">
        <Icon.layers />
        {editing !== null ? (
          <input
            className="field layer-name-input"
            aria-label={t('record.layerName')}
            value={editing}
            autoFocus
            maxLength={200}
            onChange={(e) => setEditing(e.currentTarget.value)}
            onBlur={() => {
              if (editing.trim() !== (layer.name ?? '')) editor.setLayer(layer.id, { name: editing.trim() })
              setEditing(null)
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter') e.currentTarget.blur()
              if (e.key === 'Escape') {
                e.stopPropagation()
                setEditing(null)
              }
            }}
          />
        ) : (
          <button type="button" className="layer-name" disabled={readOnly || base} title={base ? undefined : t('record.rename')} onClick={() => setEditing(layer.name ?? '')}>
            <span className="ellipsis" data-user={layer.name ? '' : undefined}>
              {name}
            </span>
          </button>
        )}
        <IconButton
          label={enabled ? t('record.hideLayer') : t('record.showLayer')}
          className="sm"
          disabled={readOnly}
          onClick={() => editor.setLayer(layer.id, { enabled: !enabled })}
        >
          {enabled ? <Icon.eye /> : <Icon.eyeOff />}
        </IconButton>
      </div>
      {!base && (
        <div className="layer-props">
          <label className="layer-prop">
            <span className="slider-label">{t('record.opacity')}</span>
            <input
              type="range"
              className="slider"
              min={0}
              max={100}
              step={1}
              value={Math.round(opacity * 100)}
              disabled={readOnly}
              style={{ '--fill-from': '0%', '--fill-to': `${opacity * 100}%` } as React.CSSProperties}
              onPointerDown={() => (gesture.current = newGesture())}
              onPointerUp={() => (gesture.current = null)}
              onKeyDown={() => (gesture.current ??= newGesture())}
              onKeyUp={() => (gesture.current = null)}
              onChange={(e) => editor.setLayer(layer.id, { opacity: Number(e.currentTarget.value) / 100 }, gesture.current)}
            />
            <output className="num layer-opacity">{Math.round(opacity * 100)}%</output>
          </label>
          <Select<BlendMode>
            label={t('record.blend')}
            hideLabel={false}
            value={blend}
            disabled={readOnly}
            onChange={(blendMode) => editor.setLayer(layer.id, { blendMode })}
            options={options}
          />
        </div>
      )}
      <Steps layer={layer} readOnly={readOnly} />
    </section>
  )
}

function Steps({ layer, readOnly }: { layer: Layer; readOnly: boolean }) {
  const { t } = useServices()
  const doc = useEditor((s) => s.doc)!
  const registry = useEditor((s) => s.registry)
  const kind = layerKind(layer)
  const unknownKind = unknownLayerPart(doc, layer.id, 'layerKind')
  if (unknownKind) return <p className="hint record-empty">{t('record.unknownLayer', { kind: unknownKind.name })}</p>
  if (kind !== 'adjustment' && kind !== 'retouch') return null
  const ops = layerOps(layer)
  if (!ops.length) return <p className="hint record-empty">{t('record.layerEmpty')}</p>
  return (
    <ul className="list">
      {ops.map((op) => (
        <Step
          key={op.id}
          layerId={layer.id}
          op={op}
          spec={registry?.operations.find((s) => s.type === op.type)}
          unknown={unknownOf(doc, layer.id, op)}
          readOnly={readOnly}
        />
      ))}
    </ul>
  )
}

function Step({ layerId, op, spec, unknown, readOnly }: { layerId: string; op: Operation; spec: OperationSpec | undefined; unknown: UnknownContent | undefined; readOnly: boolean }) {
  const { editor, t, locale } = useServices()
  const known = spec && !unknown ? spec : undefined
  const title = known ? localized(known.name, locale) : t('record.unknownOp')
  const changed = changedParams(op, known)
  const enabled = op.enabled !== false
  const by = op.source?.by ?? 'user'
  const summary = known
    ? changed.length
      ? changed.map((c) => `${localized(c.param.label, locale)} ${formatParam(c.value, c.slider)}`).join(' · ')
      : t('record.noChange')
    : t('record.unknownOpHint', { type: op.type })
  return (
    <li className={cx('item', !enabled && 'is-off')}>
      <span className="item-text">
        <b>
          {title}
          <span className={cx('tag', by === 'ai' && 'tag-accent')}>{t(SOURCE_KEYS[by] ?? 'record.source.user')}</span>
        </b>
        <small title={summary}>{summary}</small>
      </span>
      {known && (
        <IconButton
          label={enabled ? t('record.disable', { name: title }) : t('record.enable', { name: title })}
          className="sm"
          disabled={readOnly}
          onClick={() => editor.setOpEnabled(layerId, op, !enabled)}
        >
          {enabled ? <Icon.eye /> : <Icon.eyeOff />}
        </IconButton>
      )}
      {known && (
        <IconButton label={t('record.resetStep', { name: title })} className="sm" disabled={readOnly || !changed.length} onClick={() => editor.resetOp(layerId, op)}>
          <Icon.reset />
        </IconButton>
      )}
      <IconButton label={t('record.delete', { name: title })} className="sm" disabled={readOnly} onClick={() => editor.removeOp(layerId, op)}>
        <Icon.trash />
      </IconButton>
    </li>
  )
}
