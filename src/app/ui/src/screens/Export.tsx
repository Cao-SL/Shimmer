// 导出（IO-20261216-03）：导出窗口、窗口底部的进度条、没导出来的照片列表。
// 进度条占布局里的一行，不盖住胶片条和检查器；一批一行。
import { type ReactNode, useEffect, useId, useState } from 'react'
import {
  COLOR_SPACES,
  EXPORT_FORMATS,
  EXPORT_REASONS,
  type ExportFormat,
  type ExportReason,
  type ExportStatus,
  METADATA_MODES,
  SHARPEN_LEVELS,
  SHARPEN_MEDIA,
  SIZE_MODES,
} from '../contract/export.ts'
import type { MessageKey } from '../i18n.ts'
import { DEFAULT_EXPORT, type ExportDialogState, SIZE_LIMITS, exampleName, isOver, withSizeMode } from '../model/export.ts'
import type { SliderSpec } from '../model/params.ts'
import { formatBytes } from '../ui/bytes.ts'
import { Banner, Button, Dialog, IconButton, Segmented, Select, Switch } from '../ui/controls.tsx'
import { useApp, useExport, useServices } from '../ui/context.tsx'
import { Icon } from '../ui/icons.tsx'
import { errorText } from '../ui/notices.tsx'
import { SliderRow } from '../ui/SliderRow.tsx'

const QUALITY: SliderSpec = { hard: [1, 100], soft: [1, 100], default: DEFAULT_EXPORT.quality, step: 1 }
/** 格式的名字各种语言都一样 */
const FORMAT_NAMES: Record<ExportFormat, string> = { jpeg: 'JPEG', png: 'PNG', tiff: 'TIFF', webp: 'WebP' }

const reasonKey = (r: string): MessageKey => `export.reason.${(EXPORT_REASONS as readonly string[]).includes(r) ? (r as ExportReason) : 'other'}`

export function ExportDialog() {
  const { exports, t } = useServices()
  const dialog = useExport((s) => s.dialog)
  const form = useId()
  const [sizeOk, setSizeOk] = useState(true)
  const n = dialog?.photos.length ?? 0
  // 打开时焦点放在格式上，不停在滚动区域上。可用的格式问回来以后，原来选中的可能变成不可用，焦点跟着丢，再放一次
  const open = !!dialog
  const known = !!dialog?.info
  useEffect(() => {
    const el = document.getElementById(form)
    if (open && !el?.querySelector(':focus:enabled')) el?.querySelector<HTMLElement>('[tabindex="0"]:enabled')?.focus()
  }, [open, known, form])
  const canStart = !!dialog?.info && dialog.info.formats.includes(dialog.settings.format) && !dialog.starting && sizeOk
  return (
    <Dialog
      open={open}
      className="export-dialog"
      title={n > 1 ? t('export.titleMany', { n }) : t('export.title')}
      onClose={() => {
        if (!dialog?.starting) exports.close()
      }}
      actions={
        <>
          {dialog && <ExportSummary dialog={dialog} />}
          <Button disabled={dialog?.starting} onClick={() => exports.close()}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" form={form} variant="primary" busy={dialog?.starting} disabled={!canStart}>
            {t('export.start')}
          </Button>
        </>
      }
    >
      {dialog && (
        <form
          id={form}
          className="export-form"
          noValidate
          onSubmit={(e) => {
            e.preventDefault()
            if (canStart) void exports.start()
          }}
        >
          <ExportFields dialog={dialog} onSizeOk={setSizeOk} />
        </form>
      )}
    </Dialog>
  )
}

function Row({ label, children, hint }: { label: string; children: ReactNode; hint?: ReactNode }) {
  return (
    <div className="xrow">
      <span className="xrow-label">{label}</span>
      <div className="xrow-main">
        <div className="xrow-control">{children}</div>
        {hint && <span className="hint">{hint}</span>}
      </div>
    </div>
  )
}

function ExportFields({ dialog, onSizeOk }: { dialog: ExportDialogState; onSizeOk: (ok: boolean) => void }) {
  const { exports, t } = useServices()
  const { settings: s, info } = dialog
  const photo = useApp((a) => a.project?.photos.find((p) => p.id === dialog.photos[0]?.photoId))
  const lossy = s.format === 'jpeg' || (s.format === 'webp' && !s.webpLossless)
  const missing = info ? EXPORT_FORMATS.filter((f) => !info.formats.includes(f)) : []
  return (
    <>
      {dialog.settingsNewer && <Banner tone="info">{t('export.settingsNewer')}</Banner>}
      <Row label={t('export.format')} hint={missing.length > 0 && t('export.formatMissing', { formats: missing.map((f) => FORMAT_NAMES[f]).join(', ') })}>
        <Segmented
          label={t('export.format')}
          value={s.format}
          onChange={(format) => exports.update({ format })}
          options={EXPORT_FORMATS.map((f) => ({ value: f, label: FORMAT_NAMES[f], disabled: missing.includes(f) }))}
        />
      </Row>
      {s.format === 'webp' && (
        <Row label={t('export.lossless')} hint={t('export.losslessHint')}>
          <Switch label={t('export.lossless')} checked={s.webpLossless} onChange={(webpLossless) => exports.update({ webpLossless })} />
        </Row>
      )}
      {lossy && <SliderRow label={t('export.quality')} spec={QUALITY} value={s.quality} wide onChange={(quality) => exports.update({ quality })} />}
      {(s.format === 'png' || s.format === 'tiff') && (
        <Row label={t('export.bitDepth')} hint={s.bitDepth === 16 && t('export.bitDepthHint')}>
          <Segmented
            label={t('export.bitDepth')}
            value={String(s.bitDepth)}
            onChange={(v) => exports.update({ bitDepth: Number(v) })}
            options={[
              { value: '8', label: t('export.bits', { n: 8 }) },
              { value: '16', label: t('export.bits', { n: 16 }) },
            ]}
          />
        </Row>
      )}
      {s.format === 'tiff' && (
        <Row label={t('export.tiffCompress')}>
          <Switch label={t('export.tiffCompress')} checked={s.tiffCompress} onChange={(tiffCompress) => exports.update({ tiffCompress })} />
        </Row>
      )}
      <Row label={t('export.colorSpace')} hint={s.colorSpace !== 'srgb' && t('export.colorSpaceHint')}>
        <Select
          label={t('export.colorSpace')}
          value={s.colorSpace}
          onChange={(colorSpace) => exports.update({ colorSpace })}
          options={COLOR_SPACES.map((c) => ({ value: c, label: t(`export.colorSpace.${c}`) }))}
        />
      </Row>
      <SizeRow dialog={dialog} onOk={onSizeOk} />
      <Row label={t('export.sharpen')}>
        <Select
          label={t('export.sharpen')}
          value={s.sharpen.level}
          onChange={(level) => exports.update({ sharpen: { ...s.sharpen, level } })}
          options={SHARPEN_LEVELS.map((v) => ({ value: v, label: t(`export.sharpen.${v}`) }))}
        />
        <Segmented
          label={t('export.medium')}
          value={s.sharpen.medium}
          onChange={(medium) => exports.update({ sharpen: { ...s.sharpen, medium } })}
          options={SHARPEN_MEDIA.map((v) => ({ value: v, label: t(`export.medium.${v}`), disabled: s.sharpen.level === 'off' }))}
        />
      </Row>
      <Row label={t('export.metadata')} hint={t(`export.metadataHint.${s.metadata}`)}>
        <Select
          label={t('export.metadata')}
          value={s.metadata}
          onChange={(metadata) => exports.update({ metadata })}
          options={METADATA_MODES.map((v) => ({ value: v, label: t(`export.metadata.${v}`) }))}
        />
      </Row>
      <Row
        label={t('export.fileName')}
        hint={
          photo && (
            <span className="ellipsis" data-user="">
              {t('export.example', { name: exampleName(s, photo) })}
            </span>
          )
        }
      >
        <input
          type="text"
          className="field"
          aria-label={t('export.fileName')}
          value={s.nameTemplate}
          maxLength={200}
          spellCheck={false}
          onChange={(e) => exports.update({ nameTemplate: e.currentTarget.value })}
        />
        {(['name', 'seq', 'date'] as const).map((k) => (
          <button key={k} type="button" className="chip" aria-label={t(`export.insert.${k}`)} title={t(`export.insert.${k}`)} onClick={() => exports.update({ nameTemplate: `${s.nameTemplate}{${k}}` })}>
            {t(`export.token.${k}`)}
          </button>
        ))}
      </Row>
      <Row label={t('export.folder')} hint={t('export.folderHint')}>
        <span className="srow-value ellipsis" title={info?.target.label} data-user="" data-user-attr="">
          {info?.target.label ?? '…'}
        </span>
        <Button disabled={!info} onClick={() => void exports.pickFolder()}>
          {t('settings.change')}
        </Button>
      </Row>
    </>
  )
}

/** 大小、剩余空间和提醒：在按钮上方，内容再长、滚到哪里都看得见 */
function ExportSummary({ dialog }: { dialog: ExportDialogState }) {
  const { t, locale } = useServices()
  const { estimate: e, error } = dialog
  const short = e && e.freeBytes !== null && e.bytes > e.freeBytes
  return (
    <>
      {error && <Banner tone="error">{errorText(t, error)}</Banner>}
      {short && <Banner tone="warning">{t(e.exact ? 'export.noSpace' : 'export.maybeNoSpace')}</Banner>}
      {!!e?.tooLarge && <Banner tone="warning">{t('export.tooLarge', { n: e.tooLarge })}</Banner>}
      <span className="hint num export-estimate" role="status">
        {e &&
          [
            e.size && t('export.pixels', { width: e.size[0], height: e.size[1] }),
            t(e.exact ? 'export.sizeExact' : 'export.sizeAbout', { size: formatBytes(e.bytes, locale) }),
            e.freeBytes !== null && t('export.free', { size: formatBytes(e.freeBytes, locale) }),
          ]
            .filter(Boolean)
            .join(' · ')}
      </span>
    </>
  )
}

function SizeRow({ dialog, onOk }: { dialog: ExportDialogState; onOk: (ok: boolean) => void }) {
  const { exports, t } = useServices()
  const s = dialog.settings
  const { min, max } = SIZE_LIMITS[s.size.mode]
  // 输入到一半的数字留在本地，合法了才算数
  const [text, setText] = useState(String(s.size.value))
  useEffect(() => setText(String(s.size.value)), [s.size.mode, s.size.value])
  const n = Number(text)
  const ok = s.size.mode === 'original' || (/^\d+$/.test(text.trim()) && n >= min && n <= max)
  useEffect(() => onOk(ok), [ok, onOk])
  const enlarges = s.size.mode === 'percent' && s.size.value > 100
  return (
    <Row label={t('export.size')} hint={!ok ? <span className="is-invalid">{t('adjust.invalidValue', { min, max })}</span> : enlarges && !s.size.enlarge && t('export.enlargeNeeded')}>
      <Select label={t('export.size')} value={s.size.mode} onChange={(mode) => exports.update(withSizeMode(s, mode))} options={SIZE_MODES.map((m) => ({ value: m, label: t(`export.size.${m}`) }))} />
      {s.size.mode !== 'original' && (
        <>
          <input
            type="text"
            inputMode="numeric"
            className="field num export-number"
            aria-label={t(s.size.mode === 'percent' ? 'export.percentValue' : 'export.pixelValue')}
            aria-invalid={!ok}
            value={text}
            onChange={(e) => {
              const v = e.currentTarget.value
              setText(v)
              const x = Number(v)
              if (/^\d+$/.test(v.trim()) && x >= min && x <= max) exports.update({ size: { ...s.size, value: x } })
            }}
          />
          <span className="hint">{s.size.mode === 'percent' ? '%' : t('export.px')}</span>
          <label className="export-check">
            <Switch label={t('export.enlarge')} checked={s.size.enlarge} onChange={(enlarge) => exports.update({ size: { ...s.size, enlarge } })} />
            <span>{t('export.enlarge')}</span>
          </label>
        </>
      )}
    </Row>
  )
}

// ---------- 进度条 ----------

export function ExportBar() {
  const { t } = useServices()
  const jobs = useExport((s) => s.jobs)
  const [shown, setShown] = useState<number | null>(null)
  if (!jobs.length) return null
  const failed = jobs.find((j) => j.id === shown)
  return (
    <section className="export-bar" aria-label={t('export.progress')}>
      {jobs.map((j) => (
        <ExportRow key={j.id} job={j} onShowFailures={() => setShown(j.id)} />
      ))}
      <Dialog open={!!failed?.failures.length} title={t('export.failedTitle')} onClose={() => setShown(null)} actions={<Button onClick={() => setShown(null)}>{t('action.dismiss')}</Button>}>
        <ul className="export-failures" tabIndex={0} aria-label={t('export.failedTitle')}>
          {failed?.failures.map((f, i) => (
            <li key={`${f.photoId}-${i}`} data-reason={f.reason}>
              <span className="ellipsis" title={f.fileName} data-user="" data-user-attr="">
                {f.fileName}
              </span>
              <span className="hint">{t(reasonKey(f.reason))}</span>
            </li>
          ))}
        </ul>
      </Dialog>
    </section>
  )
}

function ExportRow({ job, onShowFailures }: { job: ExportStatus; onShowFailures: () => void }) {
  const { exports, t } = useServices()
  const failed = job.failures.length
  const over = isOver(job)
  const percent = Math.round(job.progress * 100)
  if (!over) {
    const text = job.phase === 'waiting' ? t('export.waiting', { n: job.total }) : t('export.running', { n: Math.min(job.total, job.succeeded + failed + 1), total: job.total })
    return (
      <div className="export-row" data-export={job.phase}>
        <Icon.spinner className="spin" />
        <span className="num export-row-text">{text}</span>
        <span className="hint ellipsis export-row-name" data-user="">
          {job.current?.fileName}
        </span>
        <progress className="progress" max={100} value={percent} aria-label={text} />
        <Button variant="ghost" onClick={() => exports.cancel(job.id)}>
          {t('action.cancel')}
        </Button>
      </div>
    )
  }
  const text =
    job.phase === 'cancelled'
      ? t('export.cancelled', { ok: job.succeeded, total: job.total })
      : failed
        ? t('export.partly', { ok: job.succeeded, bad: failed })
        : t('export.done', { ok: job.succeeded })
  return (
    <div className="export-row" data-export={job.phase}>
      {failed ? <Icon.warning /> : job.phase === 'cancelled' ? <Icon.info /> : <Icon.check />}
      <span className="export-row-text" role="status">
        {text}
        {job.unrecorded > 0 && ` ${t('export.unrecorded', { n: job.unrecorded })}`}
      </span>
      <span className="spacer" />
      {failed > 0 && (
        <Button variant="ghost" onClick={onShowFailures}>
          {t('export.showFailed')}
        </Button>
      )}
      {job.succeeded > 0 && (
        <Button variant="ghost" onClick={() => void exports.reveal(job.id)}>
          {t('export.reveal')}
        </Button>
      )}
      <IconButton label={t('action.dismiss')} onClick={() => exports.dismiss(job.id)}>
        <Icon.close />
      </IconButton>
    </div>
  )
}

/** 导出哪些的按钮：工具栏上用 */
export function ExportButton({ count, shortcut, onClick }: { count: number; shortcut: string; onClick: () => void }) {
  const { t } = useServices()
  const label = count > 1 ? t('export.buttonMany', { n: count }) : t('export.button')
  return (
    <Button className="export-button" icon={<Icon.export />} disabled={count === 0} title={`${label} (${shortcut})`} onClick={onClick}>
      {label}
    </Button>
  )
}
