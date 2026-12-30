// 照片所在的位置断开、文件夹不见了时的提示条，和整批重新关联的对话框（IO-20261216-01）。
import type { LocationState, ProjectSummary, StorageKind } from '../contract/project.ts'
import { Banner, Button, Dialog } from './controls.tsx'
import { useApp, useServices } from './context.tsx'
import { Icon } from './icons.tsx'

/** 每一类最多列出这么多个文件名 */
const LISTED = 50

export function StorageIcon({ storage }: { storage: StorageKind }) {
  return storage === 'network' ? <Icon.shared /> : storage === 'removable' ? <Icon.removable /> : <Icon.local />
}

/** 位置出了问题时的一条提示；正常时什么都没有 */
export function LocationBanner({ project, state, readOnly }: { project: ProjectSummary; state: LocationState; readOnly: boolean }) {
  const { app, t } = useServices()
  const busy = useApp((s) => s.relink !== null)
  if (state === 'online') return null
  const text =
    state === 'missing'
      ? t(project.kind === 'loose' ? 'location.missingLoose' : 'location.missing')
      : t(project.storage === 'network' ? 'location.offlineNetwork' : project.storage === 'removable' ? 'location.offlineRemovable' : 'location.offline')
  return (
    <Banner
      tone="warning"
      icon={state === 'offline' ? <Icon.offline /> : undefined}
      actions={
        <>
          <Button variant="ghost" onClick={() => app.rescan()}>
            {t('action.retry')}
          </Button>
          {!readOnly && (
            <Button variant="ghost" disabled={busy} onClick={() => void app.relinkFolder()}>
              {t('relink.open')}
            </Button>
          )}
        </>
      }
    >
      {text}
    </Banner>
  )
}

function Names({ title, names }: { title: string; names: readonly string[] }) {
  const { t, locale } = useServices()
  if (!names.length) return null
  return (
    <li>
      <b>{title}</b>
      <span className="relink-names" data-user="">
        {names.slice(0, LISTED).join('\n')}
      </span>
      {names.length > LISTED && <span>{t('relink.more', { n: (names.length - LISTED).toLocaleString(locale) })}</span>}
    </li>
  )
}

export function RelinkDialog() {
  const { app, t, locale } = useServices()
  const relink = useApp((s) => s.relink)
  const report = relink && relink.phase !== 'running' ? relink.report : null
  const confirm = relink?.phase === 'confirm' ? relink : null
  const busy = !!confirm?.applying
  const n = (x: number) => x.toLocaleString(locale)
  const close = () => (report ? app.dismissRelink() : app.cancelRelink())
  const again = (
    <Button disabled={busy} onClick={() => void app.relinkFolder()}>
      {t('relink.again')}
    </Button>
  )
  return (
    <Dialog
      open={relink !== null}
      title={t(!report ? 'relink.running' : confirm ? 'relink.confirm' : report.applied ? 'relink.done' : 'relink.none')}
      onClose={close}
      actions={
        confirm ? (
          <>
            <Button disabled={busy} onClick={close}>
              {t('action.cancel')}
            </Button>
            {again}
            <Button variant="primary" disabled={busy} onClick={() => void app.confirmRelink()}>
              {t('relink.apply')}
            </Button>
          </>
        ) : report ? (
          <>
            {!report.applied && again}
            <Button variant="primary" onClick={close}>
              {t('action.dismiss')}
            </Button>
          </>
        ) : (
          <Button onClick={close}>{t('action.cancel')}</Button>
        )
      }
    >
      {relink?.phase === 'running' && (
        <div className="unsaved" role="status">
          <p>{relink.total ? t('relink.progress', { done: n(relink.done), total: n(relink.total) }) : t('relink.listing')}</p>
          <progress className="progress" max={relink.total || 1} value={relink.total ? relink.done : undefined} aria-label={t('relink.running')} />
        </div>
      )}
      {report && (
        <div className="unsaved" data-testid="relink-report">
          <p>{report.matched ? t(confirm ? 'relink.found' : 'relink.matched', { n: n(report.matched), total: n(report.total) }) : t('relink.noneBody')}</p>
          {confirm && report.matched * 2 < report.total && <p>{t('relink.few')}</p>}
          <ul>
            <Names title={t('relink.changed', { n: n(report.changed.length) })} names={report.changed} />
            <Names title={t('relink.missing', { n: n(report.missing.length) })} names={report.missing} />
            <Names title={t('relink.unreadable', { n: n(report.unreadable.length) })} names={report.unreadable} />
          </ul>
        </div>
      )}
    </Dialog>
  )
}
