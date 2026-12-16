import { invoke } from '@tauri-apps/api/core'
import { useEffect, useMemo, useRef, useState } from 'react'
import { runBench } from './bench.ts'
import { translator } from './i18n.ts'
import { pickLocale } from './locale.ts'
import { type EngineStatus, type FrameRecord, Preview, type PreviewKind } from './preview.ts'

interface AppInfo {
  version: string
  lang: string | null
  preview: PreviewKind
  bench: { repeats: number; seconds: number } | null
}

const EXPOSURE = { min: -5, max: 5, step: 0.01 }

const reportError = (e: unknown) => void invoke('log_error', { message: String(e) }).catch(() => {})

export function App() {
  const canvas = useRef<HTMLCanvasElement>(null)
  const slider = useRef<HTMLInputElement>(null)
  const preview = useRef<Preview>(null)
  const started = useRef(false)
  const [info, setInfo] = useState<AppInfo>()
  const [status, setStatus] = useState<EngineStatus>({ state: 'starting' })
  const [frame, setFrame] = useState<FrameRecord>()
  const [exposure, setExposure] = useState(0)
  const [benchRunning, setBenchRunning] = useState(false)

  const locale = pickLocale(navigator.languages, info?.lang)
  const t = useMemo(() => translator(locale), [locale])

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
        if (s.state === 'ready') ready.submit({ exposure: Number(slider.current?.value ?? 0) }, true)
        if (s.state === 'failed') void showWindow(app)
      }
      ready.onFrame = (f) => {
        setFrame(f)
        if (!shown) {
          shown = true
          void showWindow(app).then(() => app.bench && bench(ready, app.bench))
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

  const submit = (value: number, release: boolean) => preview.current?.submit({ exposure: value }, release)

  const statusLine = () => {
    if (status.state === 'starting') return t('status.starting')
    if (status.state === 'failed') return t('status.failed', { message: status.message })
    const parts = [
      t('status.renderer', { renderer: status.renderer }),
      info && t('status.preview', { preview: t(`preview.${info.preview}`) }),
      t('status.source', { width: status.sourceWidth, height: status.sourceHeight }),
      frame && t('status.frame', { width: frame.width, height: frame.height, renderMs: frame.renderMs.toFixed(1) }),
    ]
    return parts.filter(Boolean).join(' · ')
  }

  return (
    <div className="app">
      <header className="toolbar">
        <span className="toolbar-title">{t('app.title')}</span>
        <span className="toolbar-file">{t('toolbar.testImage')}</span>
      </header>
      <main className="canvas-area">
        <canvas ref={canvas} className="preview" aria-label={t('toolbar.testImage')} />
      </main>
      <aside className="inspector" aria-label={t('inspector.title')}>
        <h2 className="inspector-title">{t('inspector.title')}</h2>
        <section className="group">
          <h3 className="group-title">{t('inspector.light')}</h3>
          <div className="adjust">
            <label htmlFor="exposure" className="adjust-label">
              {t('adjust.exposure')}
            </label>
            <input
              ref={slider}
              id="exposure"
              type="range"
              min={EXPOSURE.min}
              max={EXPOSURE.max}
              step={EXPOSURE.step}
              value={exposure}
              disabled={status.state !== 'ready'}
              onInput={(e) => {
                const v = Number(e.currentTarget.value)
                setExposure(v)
                submit(v, false)
              }}
              onChange={() => {}}
              onPointerUp={(e) => submit(Number(e.currentTarget.value), true)}
              onKeyUp={(e) => submit(Number(e.currentTarget.value), true)}
              onDoubleClick={() => {
                setExposure(0)
                submit(0, true)
              }}
              title={t('adjust.reset')}
            />
            <output htmlFor="exposure" className="adjust-value">
              {exposure > 0 ? '+' : ''}
              {exposure.toFixed(2)}
            </output>
          </div>
        </section>
      </aside>
      <footer className="statusbar" role="status">
        {benchRunning ? t('bench.running') : statusLine()}
      </footer>
    </div>
  )
}
