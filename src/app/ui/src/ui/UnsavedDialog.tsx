// 关项目、关窗口时有内容写不进硬盘：说清楚是哪些、为什么，由用户决定再试一次还是放弃。
import { useEffect, useRef } from 'react'
import { Button, Dialog } from './controls.tsx'
import { useApp, useServices } from './context.tsx'
import { errorText } from './notices.tsx'

export function UnsavedDialog() {
  const { app, t, locale } = useServices()
  const ask = useApp((s) => s.unsaved)
  const body = useRef<HTMLDivElement>(null)
  const open = ask !== null
  // <dialog> 打开时焦点给第一个按钮，那是"放弃"：换到"再试一次"
  useEffect(() => {
    if (open) body.current?.closest('dialog')?.querySelector<HTMLElement>('.btn-primary')?.focus()
  }, [open])
  return (
    <Dialog
      open={open}
      title={t('unsaved.title')}
      onClose={() => app.keepUnsaved()}
      actions={
        <>
          <Button variant="danger" disabled={ask?.busy} onClick={() => void app.retryUnsaved(true)}>
            {t('unsaved.discard')}
          </Button>
          <Button disabled={ask?.busy} onClick={() => app.keepUnsaved()}>
            {t('unsaved.keep')}
          </Button>
          {/* 忙的时候不用 disabled：焦点会丢 */}
          <Button variant="primary" busy={ask?.busy} onClick={() => void app.retryUnsaved()}>
            {t('unsaved.retry')}
          </Button>
        </>
      }
    >
      <div ref={body} className="unsaved">
        <p>{t(ask?.scope === 'window' ? 'unsaved.leadWindow' : 'unsaved.leadProject')}</p>
        <ul>
          {ask?.items.map((i) => (
            <li key={i.projectId}>
              <b data-user="">{i.project?.kind === 'loose' ? t('project.loose') : i.project?.name}</b>
              {i.photoIds.length > 0 && <span>{t('unsaved.photos', { n: i.photoIds.length.toLocaleString(locale) })}</span>}
              {i.marks && <span>{t('unsaved.marks')}</span>}
              <span>{errorText(t, i.error)}</span>
            </li>
          ))}
        </ul>
        <p role="status">{ask?.again && !ask.busy ? t('unsaved.again') : null}</p>
      </div>
    </Dialog>
  )
}
