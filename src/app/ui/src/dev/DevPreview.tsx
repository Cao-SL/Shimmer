// 预览测试页：骨架阶段的界面（测试图 + 曝光滑块），经外壳的预览通道显示 Rust 内核的画面。
// 保留它是为了：自动构建里的预览测速（外壳以测速模式启动时直接进这一页）、第二段接通真实预览时对照。
// 只有 src/dev/、src/platform.ts、src/preview.ts、src/backend/tauri/ 可以调用外壳命令。
import { invoke } from '@tauri-apps/api/core'
import { useEffect, useMemo, useRef, useState } from 'react'
import { runBench } from '../bench.ts'
import type { Reply } from '../contract/shimmer-contract.ts'
import { BASE_LAYER, EXPOSURE, TONE } from '../edit.ts'
import { translator } from '../i18n.ts'
import { pickLocale } from '../locale.ts'
import { type AppInfo, inShell, logError, windowReady } from '../platform.ts'
import { type EngineStatus, type FrameRecord, Preview } from '../preview.ts'

const RANGE = { min: -5, max: 5, step: 0.01 }

interface PendingEdit {
  value: number
  coalesce: string
  seq: number
  release: boolean
}

export function DevPreview({ info, standalone }: { info: AppInfo | null; standalone?: boolean }) {
  const canvas = useRef<HTMLCanvasElement>(null)
  const slider = useRef<HTMLInputElement>(null)
  const preview = useRef<Preview>(null)
  const started = useRef(false)
  const [status, setStatus] = useState<EngineStatus>({ state: 'starting' })
  const [frame, setFrame] = useState<FrameRecord>()
  const [exposure, setExposure] = useState(0)
  const [benchRunning, setBenchRunning] = useState(false)

  const locale = pickLocale(navigator.languages, info?.lang)
  const t = useMemo(() => translator(locale), [locale])

  useEffect(() => {
    if (standalone) {
      document.documentElement.lang = locale
      document.title = t('app.title')
    }
  }, [locale, t, standalone])

  useEffect(() => {
    // 开发模式下 React 会把副作用跑两次，预览只连接一次
    if (started.current || !info || !inShell) return
    started.current = true
    void (async () => {
      const ready = new Preview(info.preview, canvas.current!)
      preview.current = ready
      let shown = !standalone
      ready.onStatus = (s) => {
        setStatus(s)
        if (s.state === 'ready') ready.submit(true)
        if (s.state === 'failed' && standalone) void windowReady(t('app.title'))
      }
      ready.onFrame = (f) => {
        setFrame(f)
        if (!shown) {
          shown = true
          void windowReady(t('app.title')).then(() => info.bench && bench(ready, info.bench))
        }
      }
      await ready.start()
    })().catch((e: unknown) => logError(String(e)))
  }, [info, standalone, t])

  async function bench(p: Preview, opts: { repeats: number; seconds: number }) {
    setBenchRunning(true)
    const result = await runBench(p, slider.current!, opts.repeats, opts.seconds)
    await invoke('bench_save', { result })
  }

  // 外壳按编辑文档出图（CORE-20261216-02）：先改测试图的文档，有了回复再请求画面。
  // 一次拖动一个合并键；还没发出去的只留最新的一条。
  const gesture = useRef<string>(undefined)
  const pending = useRef<PendingEdit>(undefined)
  const pumping = useRef(false)
  const pump = async () => {
    if (pumping.current) return
    pumping.current = true
    try {
      for (let next = pending.current; next; next = pending.current) {
        pending.current = undefined
        const cmd = { cmd: 'setOperation', layerId: BASE_LAYER, type: TONE, params: { [EXPOSURE]: next.value }, coalesce: next.coalesce }
        const reply = JSON.parse(await invoke<string>('edit_command', { request: JSON.stringify(cmd) })) as Reply
        if (!reply.ok) logError(`预览测试页的修改没有成功：${reply.error?.code}`)
        preview.current?.request(next.seq, next.release)
      }
    } catch (e) {
      logError(String(e))
    } finally {
      pumping.current = false
    }
  }
  const submit = (value: number, release: boolean) => {
    const seq = preview.current?.mark(release)
    if (seq === undefined) return
    const coalesce = (gesture.current ??= crypto.randomUUID())
    if (release) gesture.current = undefined
    pending.current = { value, coalesce, seq, release: release || (pending.current?.release ?? false) }
    void pump()
  }

  const statusLine = () => {
    if (!inShell) return t('preview.needsShell')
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
    <div className="dev-preview">
      <header className="toolbar">
        {!standalone && (
          <a className="btn btn-ghost" href="#/settings">
            {t('editor.back')}
          </a>
        )}
        <span className="dev-preview-title">{t('app.title')}</span>
        <span className="hint">{t('toolbar.testImage')}</span>
      </header>
      <main className="dev-preview-canvas">
        <canvas ref={canvas} className="dev-preview-image" aria-label={t('toolbar.testImage')} />
      </main>
      <aside className="dev-preview-inspector" aria-label={t('inspector.title')}>
        <h2 className="dev-preview-heading">{t('inspector.title')}</h2>
        <section>
          <h3 className="hint">{t('inspector.light')}</h3>
          <div className="slider-row">
            <label htmlFor="exposure" className="slider-label">
              {t('adjust.exposure')}
            </label>
            <input
              ref={slider}
              id="exposure"
              type="range"
              className="slider"
              min={RANGE.min}
              max={RANGE.max}
              step={RANGE.step}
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
              title={t('adjust.resetHint')}
            />
            <output htmlFor="exposure" className="num hint">
              {exposure > 0 ? '+' : ''}
              {exposure.toFixed(2)}
            </output>
          </div>
        </section>
      </aside>
      <footer className="dev-preview-status" role="status">
        {benchRunning ? t('bench.running') : statusLine()}
      </footer>
    </div>
  )
}
