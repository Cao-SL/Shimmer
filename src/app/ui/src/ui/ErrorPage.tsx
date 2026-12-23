// 出错页：界面画不出来时代替整个页面，不留一个空白窗口（V10、铁律 9）。
// 这时什么都可能坏了，所以不依赖应用模型、设置和 ServicesContext，只用文字资源和两个基础控件。
import { Component, type ReactNode, useEffect } from 'react'
import { translator } from '../i18n.ts'
import { LOCALES, pickLocale } from '../locale.ts'
import { windowReady } from '../platform.ts'
import { Button, EmptyState } from './controls.tsx'
import { Icon } from './icons.tsx'

/** 出错之前界面用的语言（App 和 data-platform 一起写在 <html> 上）；还没来得及写时按系统语言 */
function currentLocale() {
  const { lang, dataset } = document.documentElement
  return (dataset.platform && LOCALES.find((l) => l === lang)) || pickLocale(navigator.languages)
}

function ErrorPage() {
  const t = translator(currentLocale())
  // 启动时就出错的话窗口还藏着，这里也要让它显示出来
  useEffect(() => void windowReady(t('app.title')).catch(() => {}), [t])
  // 从首页重新开始：停在原来的页面可能马上又出错
  const reload = () => {
    history.replaceState(null, '', '#/')
    location.reload()
  }
  return (
    <main className="error-page">
      <EmptyState
        tone="error"
        icon={<Icon.error />}
        title={t('crash.title')}
        body={t('crash.body')}
        actions={
          <Button variant="primary" onClick={reload}>
            {t('crash.reload')}
          </Button>
        }
      />
    </main>
  )
}

/** 错误由 createRoot 的 onCaughtError 记日志（main.tsx），这里只管换成出错页 */
export class ErrorBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  override state = { failed: false }
  static getDerivedStateFromError() {
    return { failed: true }
  }
  override render() {
    return this.state.failed ? <ErrorPage /> : this.props.children
  }
}
