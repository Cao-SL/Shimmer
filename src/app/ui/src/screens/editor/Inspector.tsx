// 检查器：调整、记录两个页签（0.1 没有 AI 页签）。
// 调整：由登记表生成，分组可折叠，每组可复位；有不止一个调整图层时可以选要调整的图层。
// 记录：固定的"原图"一项，然后是各图层的编辑步骤（开关、删除、复位）；多于一个图层时按图层分组，
// 图层的名称、不透明度、混合方式可以改（UI-02 2.1）。
import { useEffect, useRef, useState } from 'react'
import { BLEND_MODES, type BlendMode, type Layer, type OpSpec, type Operation } from '../../contract/edit.ts'
import type { MessageKey } from '../../i18n.ts'
import { newGesture } from '../../model/editor.ts'
import { changedParams, formatParam, isNumberParam, panelSpecs, paramValue } from '../../model/params.ts'
import { Banner, Group, IconButton, Select, Tabs, cx } from '../../ui/controls.tsx'
import { useApp, useEditor, useServices } from '../../ui/context.tsx'
import { tokenColor } from '../../ui/hooks.ts'
import { Icon } from '../../ui/icons.tsx'
import { SliderRow } from '../../ui/SliderRow.tsx'

export type InspectorTab = 'adjust' | 'record'

export function Inspector({ tab, onTab, onGesture }: { tab: InspectorTab; onTab: (t: InspectorTab) => void; onGesture: (active: boolean) => void }) {
  const { t } = useServices()
  const doc = useEditor((s) => s.doc)
  const status = useEditor((s) => s.status)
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
      {doc?.readOnly && (
        <Banner tone="warning" icon={<Icon.lock />}>
          {doc.readOnly.reason === 'newer-version' ? t('editor.readOnlyNewer', { version: doc.readOnly.version }) : t('editor.readOnlyLocked')}
        </Banner>
      )}
      {doc && doc.unknownOps.length > 0 && <Banner tone="info">{t('editor.unknownOps', { n: doc.unknownOps.length })}</Banner>}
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
  const english = locale === 'en'
  const layers = doc.document.layers.filter((l) => l.kind === 'adjustment')
  const [layerId, setLayerId] = useState(layers[0]?.id ?? 'base')
  const layer = layers.find((l) => l.id === layerId) ?? layers[0]
  const specs = panelSpecs(registry)
  const readOnly = !!doc.readOnly
  if (!layer || layer.kind !== 'adjustment') return null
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
            options={layers.map((l, i) => ({ value: l.id, label: layerName(t, l, i) }))}
          />
        </div>
      )}
      {specs.map((spec) => {
        const op = layer.ops.find((o) => o.type === spec.type)
        const modified = !!op && changedParams(op, spec).length > 0
        return (
          <Group
            key={spec.type}
            title={spec.name[locale]}
            open={!collapsed.includes(spec.type)}
            onToggle={() => toggle(spec.type)}
            modified={modified}
            actions={
              <button type="button" className="chip" disabled={!modified || readOnly} onClick={() => editor.resetOp(layer.id, spec.type)} aria-label={t('adjust.resetGroup', { name: spec.name[locale] })}>
                {t('adjust.reset')}
              </button>
            }
          >
            {spec.params.filter(isNumberParam).map((p) => (
              <SliderRow
                key={p.name}
                label={p.label[locale]}
                spec={p}
                wide={english}
                disabled={readOnly || (!!op && !op.enabled)}
                value={paramValue(layer.ops, spec, p)}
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

const HIST_BINS = 256

/** 直方图：亮度加红绿蓝三个通道，每次画面清晰后更新 */
function Histogram() {
  const { editor, t } = useServices()
  const revision = useEditor((s) => s.doc?.revision ?? 0)
  const ref = useRef<HTMLCanvasElement>(null)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    let live = true
    const timer = setTimeout(() => {
      editor.histogram('all').then(
        (h) => {
          const c = ref.current
          if (!live || !c) return
          setFailed(false)
          const w = (c.width = c.clientWidth * (window.devicePixelRatio || 1))
          const hh = (c.height = c.clientHeight * (window.devicePixelRatio || 1))
          const g = c.getContext('2d')
          if (!g) return
          g.clearRect(0, 0, w, hh)
          const max = Math.max(1, ...h.luma.slice(1, HIST_BINS - 1), ...h.r.slice(1, HIST_BINS - 1), ...h.g.slice(1, HIST_BINS - 1), ...h.b.slice(1, HIST_BINS - 1))
          const draw = (bins: readonly number[], color: string, alpha: number) => {
            g.globalAlpha = alpha
            g.fillStyle = color
            g.beginPath()
            g.moveTo(0, hh)
            bins.forEach((v, i) => g.lineTo((i / (HIST_BINS - 1)) * w, hh - Math.min(1, v / max) * hh))
            g.lineTo(w, hh)
            g.closePath()
            g.fill()
          }
          g.globalCompositeOperation = 'source-over'
          draw(h.luma, tokenColor('--color-text-tertiary'), 0.5)
          g.globalCompositeOperation = 'screen'
          draw(h.r, tokenColor('--channel-r'), 0.55)
          draw(h.g, tokenColor('--channel-g'), 0.55)
          draw(h.b, tokenColor('--channel-b'), 0.55)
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

const SOURCE_KEYS: Record<Operation['source']['kind'], MessageKey> = {
  user: 'record.source.user',
  preset: 'record.source.preset',
  sync: 'record.source.sync',
  ai: 'record.source.ai',
}

export const layerName = (t: ReturnType<typeof useServices>['t'], l: Layer, index: number) =>
  l.name || (l.kind === 'adjustment' && l.base ? t('record.baseLayer') : t('record.layerN', { n: index + 1 }))

function RecordPane() {
  const { editor, t } = useServices()
  const doc = useEditor((s) => s.doc)!
  const layers = doc.document.layers
  const multi = layers.length > 1
  const readOnly = !!doc.readOnly
  const empty = layers.every((l) => l.kind === 'pixel' || l.ops.length === 0) && !multi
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
        multi ? (
          <LayerBlock key={l.id} layer={l} index={i} readOnly={readOnly} />
        ) : (
          <Steps key={l.id} layer={l} readOnly={readOnly} />
        ),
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
  const { editor, t } = useServices()
  const base = layer.kind === 'adjustment' && !!layer.base
  const name = layerName(t, layer, index)
  const [editing, setEditing] = useState<string | null>(null)
  const gesture = useRef<string | null>(null)
  const blendKey = (b: BlendMode) => `blend.${b}` as const
  return (
    <section className={cx('layer', !layer.enabled && 'is-off')} aria-label={name} data-user-attr="">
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
              if (editing.trim() !== layer.name) editor.setLayer(layer.id, { name: editing.trim() })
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
          <button type="button" className="layer-name" disabled={readOnly || base} title={base ? undefined : t('record.rename')} onClick={() => setEditing(layer.name)}>
            <span className="ellipsis" data-user={layer.name ? '' : undefined}>
              {name}
            </span>
          </button>
        )}
        <IconButton
          label={layer.enabled ? t('record.hideLayer') : t('record.showLayer')}
          className="sm"
          disabled={readOnly}
          onClick={() => editor.setLayer(layer.id, { enabled: !layer.enabled })}
        >
          {layer.enabled ? <Icon.eye /> : <Icon.eyeOff />}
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
              value={Math.round(layer.opacity * 100)}
              disabled={readOnly}
              style={{ '--fill-from': '0%', '--fill-to': `${layer.opacity * 100}%` } as React.CSSProperties}
              onPointerDown={() => (gesture.current = newGesture())}
              onPointerUp={() => (gesture.current = null)}
              onKeyDown={() => (gesture.current ??= newGesture())}
              onKeyUp={() => (gesture.current = null)}
              onChange={(e) => editor.setLayer(layer.id, { opacity: Number(e.currentTarget.value) / 100 }, gesture.current)}
            />
            <output className="num layer-opacity">{Math.round(layer.opacity * 100)}%</output>
          </label>
          <Select<BlendMode>
            label={t('record.blend')}
            hideLabel={false}
            value={layer.blend}
            disabled={readOnly}
            onChange={(blend) => editor.setLayer(layer.id, { blend })}
            options={BLEND_MODES.map((b) => ({ value: b, label: t(blendKey(b)) }))}
          />
        </div>
      )}
      <Steps layer={layer} readOnly={readOnly} />
    </section>
  )
}

function Steps({ layer, readOnly }: { layer: Layer; readOnly: boolean }) {
  const { t } = useServices()
  const registry = useEditor((s) => s.registry)
  if (layer.kind === 'pixel') return null
  if (!layer.ops.length) return <p className="hint record-empty">{t('record.layerEmpty')}</p>
  return (
    <ul className="list">
      {layer.ops.map((op) => (
        <Step key={op.type} layerId={layer.id} op={op} spec={registry.find((s) => s.type === op.type)} readOnly={readOnly} />
      ))}
    </ul>
  )
}

function Step({ layerId, op, spec, readOnly }: { layerId: string; op: Operation; spec: OpSpec | undefined; readOnly: boolean }) {
  const { editor, t, locale } = useServices()
  const title = spec ? spec.name[locale] : t('record.unknownOp')
  const changed = changedParams(op, spec)
  const summary = spec
    ? changed.length
      ? changed.map((c) => `${c.spec.label[locale]} ${formatParam(c.value, c.spec)}`).join(' · ')
      : t('record.noChange')
    : t('record.unknownOpHint', { type: op.type })
  return (
    <li className={cx('item', !op.enabled && 'is-off')}>
      <span className="item-text">
        <b>
          {title}
          <span className={cx('tag', op.source.kind === 'ai' && 'tag-accent')}>{t(SOURCE_KEYS[op.source.kind])}</span>
        </b>
        <small title={summary}>{summary}</small>
      </span>
      <IconButton
        label={op.enabled ? t('record.disable', { name: title }) : t('record.enable', { name: title })}
        className="sm"
        disabled={readOnly}
        onClick={() => editor.setOpEnabled(layerId, op.type, !op.enabled)}
      >
        {op.enabled ? <Icon.eye /> : <Icon.eyeOff />}
      </IconButton>
      {spec && (
        <IconButton label={t('record.resetStep', { name: title })} className="sm" disabled={readOnly || !changed.length} onClick={() => editor.resetOp(layerId, op.type)}>
          <Icon.reset />
        </IconButton>
      )}
      <IconButton label={t('record.delete', { name: title })} className="sm" disabled={readOnly} onClick={() => editor.removeOp(layerId, op.type)}>
        <Icon.trash />
      </IconButton>
    </li>
  )
}
