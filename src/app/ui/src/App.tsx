import { invoke } from '@tauri-apps/api/core'
import { useEffect, useMemo, useRef, useState } from 'react'
import { AdjustPanel, type PreviewRequests } from './AdjustPanel.tsx' // CORE-20261216-02：按登记表生成的调整面板
import { runBench } from './bench.ts'
import { type MessageKey, translator } from './i18n.ts'
import { pickLocale } from './locale.ts'
import { openFailureReason } from './openFailure.ts'
import { type EngineStatus, type FrameRecord, Preview, type PreviewKind } from './preview.ts'
import { type PhotoInfo, openPhoto } from './shell.ts'

interface AppInfo {
  version: string
  lang: string | null
  preview: PreviewKind
  bench: { repeats: number; seconds: number } | null
  /** 调试构建带了 --open：界面就绪后直接打开那张照片 */
  startupPhoto: boolean
}

/** 画面上方的提示：打不开（error）或解码时的提示（warning） */
interface Notice {
  kind: 'error' | 'warning'
  text: string
}

const reportError = (e: unknown) => void invoke('log_error', { message: String(e) }).catch(() => {})

export function App() {
  const canvas = useRef<HTMLCanvasElement>(null)
  const slider = useRef<HTMLInputElement>(null)
  const preview = useRef<Preview>(null)
  const started = useRef(false)
  const [info, setInfo] = useState<AppInfo>()
  const [status, setStatus] = useState<EngineStatus>({ state: 'starting' })
  const [frame, setFrame] = useState<FrameRecord>()
  const [benchRunning, setBenchRunning] = useState(false)
  const [photo, setPhoto] = useState<PhotoInfo | null>(null)
  const [photoKey, setPhotoKey] = useState(0)
  const [opening, setOpening] = useState(false)
  const [notices, setNotices] = useState<Notice[]>([])

  const locale = pickLocale(navigator.languages, info?.lang)
  const t = useMemo(() => translator(locale), [locale])
  // 异步流程里用最新的语言
  const tRef = useRef(t)
  tRef.current = t

  useEffect(() => {
    document.documentElement.lang = locale
    document.title = t('app.title')
  }, [locale, t])

  useEffect(() => {
    // 开发模式下 React 会把副作用跑两次，预览只连接一次
    if (started.current) return
    started.current = true
    void (async () => {
      const app = await invoke<AppInfo>('app_info')
      const ready = new Preview(app.preview, canvas.current!)
      preview.current = ready
      setInfo(app)
      let shown = false
      ready.onStatus = (s) => {
        setStatus(s)
        // 渲染器就绪、换了照片：按当前文档出一张清晰图
        if (s.state === 'ready') ready.submit(true)
        if (s.state === 'failed') void showWindow(app)
      }
      ready.onFrame = (f) => {
        setFrame(f)
        if (!shown) {
          shown = true
          void showWindow(app).then(async () => {
            if (app.startupPhoto) await open(true)
            if (app.bench) await bench(ready, app.bench)
          })
        }
      }
      await ready.start()
    })().catch(reportError)
  }, [])

  async function showWindow(app: AppInfo) {
    const title = translator(pickLocale(navigator.languages, app.lang))('app.title')
    await invoke('window_ready', { title })
  }

  async function bench(p: Preview, opts: { repeats: number; seconds: number }) {
    setBenchRunning(true)
    const result = await runBench(p, slider.current!, opts.repeats, opts.seconds)
    await invoke('bench_save', { result })
  }

  /** 打开照片：成功后换掉画面、面板重新取值；打不开时提示原因，原来的照片和修改不受影响 */
  async function open(startup = false) {
    const tr = tRef.current
    setOpening(true)
    try {
      const opened = await openPhoto({ title: tr('open.dialogTitle'), filter: tr('open.filterName'), startup })
      if (!opened) return
      setPhoto(opened)
      setPhotoKey((k) => k + 1)
      setNotices(opened.warnings.map((w) => ({ kind: 'warning', text: tr('open.warning', { warning: w }) })))
    } catch (e) {
      // 外壳只给原因代码，按语言取一句话（不显示解码库的原文）
      const reason: MessageKey = `open.reason.${openFailureReason(e)}`
      setNotices([{ kind: 'error', text: tr('open.failed', { reason: tr(reason) }) }])
    } finally {
      setOpening(false)
    }
  }

  const requests = useMemo<PreviewRequests>(
    () => ({
      mark: (release) => preview.current?.mark(release) ?? 0,
      request: (seq, release) => preview.current?.request(seq, release),
    }),
    [],
  )

  const statusLine = () => {
    if (status.state === 'starting') return t('status.starting')
    if (status.state === 'failed') return t('status.failed', { message: status.message })
    const size = { width: status.sourceWidth, height: status.sourceHeight }
    const parts = [
      t('status.renderer', { renderer: status.renderer }),
      info && t('status.preview', { preview: t(`preview.${info.preview}`) }),
      status.photo ? t('status.photo', size) : t('status.source', size),
      frame && t('status.frame', { width: frame.width, height: frame.height, renderMs: frame.renderMs.toFixed(1) }),
    ]
    return parts.filter(Boolean).join(' · ')
  }

  const ready = status.state === 'ready'
  const fileName = opening ? t('toolbar.opening') : (photo?.name ?? t('toolbar.testImage'))

  return (
    <div className="app">
      <header className="toolbar">
        <span className="toolbar-title">{t('app.title')}</span>
        <button type="button" className="button" disabled={!ready || opening} onClick={() => void open()}>
          {t('toolbar.open')}
        </button>
        <span className="toolbar-file">{fileName}</span>
      </header>
      <main className="canvas-area">
        <canvas ref={canvas} className="preview" aria-label={photo?.name ?? t('toolbar.testImage')} />
        {notices.length > 0 && (
          <div className="notices">
            {notices.map((n, i) => (
              <div key={i} className={`notice notice-${n.kind}`} role={n.kind === 'error' ? 'alert' : 'status'}>
                <span className="notice-text">{n.text}</span>
                <button
                  type="button"
                  className="notice-close"
                  aria-label={t('notice.dismiss')}
                  title={t('notice.dismiss')}
                  onClick={() => setNotices((all) => all.filter((x) => x !== n))}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        )}
      </main>
      <aside className="inspector" aria-label={t('inspector.title')}>
        <h2 className="inspector-title">{t('inspector.title')}</h2>
        <AdjustPanel
          photoKey={photoKey}
          raw={photo?.raw ?? null}
          disabled={!ready || opening}
          locale={locale}
          t={t}
          exposureRef={slider}
          preview={requests}
          onError={reportError}
        />
      </aside>
      <footer className="statusbar" role="status">
        {benchRunning ? t('bench.running') : statusLine()}
      </footer>
    </div>
  )
}
