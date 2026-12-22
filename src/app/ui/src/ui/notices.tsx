// 提示条：窗口底部居中，最多叠 4 条；错误类的不自动消失太快，带"重试"之类的动作。
import { useEffect } from 'react'
import { isKnownError, messageArgs, type ShimmerError } from '../contract/errors.ts'
import type { Translate } from '../i18n.ts'
import { openFailureReason } from '../openFailure.ts'
import type { Notice } from '../model/app.ts'
import { cx } from './controls.tsx'
import { useApp, useServices } from './context.tsx'
import { Icon } from './icons.tsx'

const AUTO_DISMISS_MS = { success: 4000, info: 6000, warning: 9000, error: 12000 } as const

/** 错误的说明文字：按错误码取；这个版本不认识的错误码（来自更新的内核）按"失败"处理，显示错误码 */
export function errorText(t: Translate, error: ShimmerError): string {
  if (!isKnownError(error.code)) return t('error.unknownCode', { code: error.code })
  if (error.code === 'photoUnopenable') return t('error.photoUnopenable', { reason: t(`open.reason.${openFailureReason(error.args?.reason)}`) })
  return t(`error.${error.code}`, messageArgs(error.args))
}

export function noticeText(t: Translate, n: Pick<Notice, 'key' | 'vars' | 'error'>): string {
  const main = t(n.key, n.vars)
  return n.error ? `${main} ${errorText(t, n.error)}` : main
}

function NoticeItem({ notice }: { notice: Notice }) {
  const { app, t } = useServices()
  useEffect(() => {
    if (notice.sticky) return
    const timer = setTimeout(() => app.dismiss(notice.id), AUTO_DISMISS_MS[notice.tone])
    return () => clearTimeout(timer)
  }, [app, notice])
  const icon = notice.tone === 'error' ? <Icon.error /> : notice.tone === 'warning' ? <Icon.warning /> : notice.tone === 'success' ? <Icon.check /> : <Icon.info />
  return (
    <div className={cx('toast', `toast-${notice.tone}`)} role={notice.tone === 'error' ? 'alert' : 'status'} data-notice={notice.key} data-code={notice.error?.code}>
      {icon}
      <span className="toast-text">{noticeText(t, notice)}</span>
      {notice.action && (
        <button
          type="button"
          className="toast-action"
          onClick={() => {
            app.dismiss(notice.id)
            notice.action!.run()
          }}
        >
          {t(notice.action.key)}
        </button>
      )}
      <button type="button" className="toast-close" aria-label={t('action.dismiss')} title={t('action.dismiss')} onClick={() => app.dismiss(notice.id)}>
        <Icon.close />
      </button>
    </div>
  )
}

export function Notices() {
  const notices = useApp((s) => s.notices)
  return (
    <div className="toasts" aria-live="polite">
      {notices.map((n) => (
        <NoticeItem key={n.id} notice={n} />
      ))}
    </div>
  )
}
