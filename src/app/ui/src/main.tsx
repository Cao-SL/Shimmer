import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import '../tokens/tokens.css'
import './styles/base.css'
import './styles/controls.css'
import './styles/layout.css'
import './styles/editor.css'
import './styles/export.css'
import './styles.css'
import { App } from './App.tsx'
import { errorReporter } from './errorReport.ts'
import { logError } from './platform.ts'
import { ErrorBoundary } from './ui/ErrorPage.tsx'

// 程序错误都记一条日志。渲染时的错误由 ErrorBoundary 换成出错页；
// 其他的（事件处理、异步）界面照常能用，只记下来
const report = errorReporter(logError)
window.addEventListener('error', (e) => {
  // 尺寸观察器在一帧里没通知完，浏览器会这样报一声，不是错误
  if (!e.error && e.message.startsWith('ResizeObserver loop')) return
  report('error', e.error)
})
window.addEventListener('unhandledrejection', (e) => report('promise', e.reason))

createRoot(document.getElementById('root')!, { onCaughtError: (e) => report('render', e) }).render(
  <StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </StrictMode>,
)
