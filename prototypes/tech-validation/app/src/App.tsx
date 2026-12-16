import { invoke } from '@tauri-apps/api/core'
import { useEffect, useRef, useState } from 'react'
import { type Combo, type Controls, DRAWS, type Env, RENDERERS, TRANSPORTS, rendererKinds, runAll } from './bench'
import { type DrawMethod, type FrameRecord, type Params, Preview, type Transport, sharedSupported } from './preview'
import { analyze } from './stats'

const SLIDERS: { key: keyof Params; label: string; min: number; max: number }[] = [
  { key: 'exposure', label: '曝光', min: -3, max: 3 },
  { key: 'contrast', label: '对比度', min: -1, max: 1 },
  { key: 'saturation', label: '饱和度', min: -1, max: 1 },
]
const FEELINGS = ['跟手', '能接受', '不能接受']

export function App() {
  const host = useRef<HTMLDivElement>(null)
  const preview = useRef<Preview>(null)
  const params = useRef<Params>({ exposure: 0, contrast: 0, saturation: 0 })
  const [env, setEnv] = useState<Env>()
  const [values, setValues] = useState(params.current)
  const [renderer, setRenderer] = useState('')
  const [transport, setTransport] = useState<Transport>(sharedSupported ? 'shared' : 'channel')
  const [draw, setDraw] = useState<DrawMethod>('putImageData')
  const [status, setStatus] = useState('正在准备 2400 万像素的测试图')
  const [busy, setBusy] = useState(true)
  const [last, setLast] = useState<FrameRecord>()
  const [saved, setSaved] = useState<{ name: string; data: { combos: Combo[] } & Record<string, unknown> }>()
  const [file, setFile] = useState('')

  const controls: Controls = {
    async setRenderer(kind) {
      const name = await invoke<string>('set_renderer', { kind })
      setRenderer(kind)
      preview.current!.submit(params.current, { trusted: false, release: true })
      return name
    },
    setTransport(t) {
      preview.current!.transport = t
      setTransport(t)
    },
    setDraw(d) {
      preview.current!.setDraw(d)
      setDraw(d)
    },
  }

  useEffect(() => {
    const p = new Preview(host.current!)
    preview.current = p
    void (async () => {
      const env = await invoke<Env>('environment')
      setEnv(env)
      await p.start()
      if (env.mode === 'crash') return showPattern(p)
      await controls.setRenderer(rendererKinds(env)[0])
      setStatus('')
      setBusy(false)
      if (env.mode === 'auto') await start(env)
      else p.onFrame = setLast
    })().catch((e) => report(`出错：${e}`))
  }, [])

  const report = (text: string) => {
    setStatus(text)
    void invoke('log', { text: `${text}（画面${document.visibilityState === 'visible' ? '可见' : '不可见'}）` })
  }

  async function start(env: Env) {
    setBusy(true)
    setFile('')
    const p = preview.current!
    p.onFrame = null
    const data = await runAll(env, p, controls, report)
    const name = `结果-拖动延迟-${new Date().toISOString().slice(0, 19).replace(/\D/g, '')}`
    setSaved({ name, data })
    setStatus('测试完成。请再亲手拖几下滑块，然后选择感受。')
    setFile(await invoke<string>('save', { name, result: data }))
    setBusy(false)
    p.onFrame = setLast
    p.reset()
  }

  async function saveFeeling(feeling: string) {
    const p = preview.current!
    // 把亲手拖动这段时间的实测数字和感受一起记下来
    const release = p.events.findLastIndex((e) => e.release)
    const events = p.events.slice(0, release + 1).map((e) => ({ ...e, release: false }))
    const measured = events.length ? analyze([{ events, frames: p.frames, visible: true, rafHz: 0 }]) : null
    const manual = { feeling, renderer, transport, draw, inputToUpdate: measured?.a1InputToUpdate, transportMs: measured?.drag.transport }
    const data = { ...saved!.data, manual }
    setFile(await invoke<string>('save', { name: saved!.name, result: data }))
    setSaved({ ...saved!, data })
    setStatus(`已记录：${feeling}`)
  }

  const change = (key: keyof Params, value: number, event: { trusted: boolean; release: boolean; tMouse: number }) => {
    params.current = { ...params.current, [key]: value }
    setValues(params.current)
    preview.current!.submit(params.current, event)
  }

  return (
    <div className="app">
      <div className="canvas" ref={host} />
      <aside className="panel">
        <h1>拖动延迟测试</h1>
        {SLIDERS.map(({ key, ...range }) => (
          <Slider key={key} {...range} value={values[key]} onValue={(v, e) => change(key, v, e)} />
        ))}
        <label>
          渲染器
          <select disabled={busy} value={renderer} onChange={(e) => void controls.setRenderer(e.target.value).catch((x) => setStatus(`出错：${x}`))}>
            {env && rendererKinds(env).map((k) => <option key={k} value={k}>{RENDERERS[k as keyof typeof RENDERERS]}</option>)}
          </select>
        </label>
        <label>
          传图方式
          <select disabled={busy} value={transport} onChange={(e) => controls.setTransport(e.target.value as Transport)}>
            {(Object.keys(TRANSPORTS) as Transport[]).filter((t) => t !== 'shared' || sharedSupported).map((t) => <option key={t} value={t}>{TRANSPORTS[t]}</option>)}
          </select>
        </label>
        <label>
          画布方式
          <select disabled={busy} value={draw} onChange={(e) => controls.setDraw(e.target.value as DrawMethod)}>
            {(Object.keys(DRAWS) as DrawMethod[]).map((d) => <option key={d} value={d}>{DRAWS[d]}</option>)}
          </select>
        </label>
        {last && (
          <p className="status">
            最近一帧：共 {(last.tRaf1 - last.tRequest).toFixed(0)} 毫秒（排队 {last.queueMs.toFixed(0)}，渲染 {last.renderMs.toFixed(0)}，传图{' '}
            {(last.tReceived - last.tRequest - last.queueMs - last.renderMs).toFixed(0)}，绘制 {(last.tDrawn - last.tReceived).toFixed(0)}）
          </p>
        )}
        <button className="primary" disabled={busy} onClick={() => void start(env!).catch((e) => setStatus(`出错：${e}`))}>
          开始测试
        </button>
        <p className="status" role="status">{status}</p>
        {saved && <Results combos={saved.data.combos} gpu={!!env?.adapters.some((a) => !a.software)} />}
        {saved && !busy && (
          <>
            <h2>亲手拖动的感受</h2>
            <div className="row">
              {FEELINGS.map((f) => <button key={f} onClick={() => void saveFeeling(f)}>{f}</button>)}
            </div>
          </>
        )}
        {file && <p>结果已保存到程序所在文件夹：<br />{file}</p>}
      </aside>
    </div>
  )
}

function Slider(p: { label: string; min: number; max: number; value: number; onValue(v: number, e: { trusted: boolean; release: boolean; tMouse: number }): void }) {
  const ref = useRef<HTMLInputElement>(null)
  const handler = useRef(p.onValue)
  handler.current = p.onValue
  useEffect(() => {
    // 松手不用 change 事件：拖一圈回到原值时它不触发，清晰图就出不来
    const el = ref.current!
    let mouse: PointerEvent | null = null
    const onPointer = (e: PointerEvent) => (mouse = e)
    const onInput = (e: Event) =>
      handler.current(el.valueAsNumber, { trusted: e.isTrusted, release: false, tMouse: (mouse ?? e).timeStamp })
    const onRelease = (e: Event) => {
      mouse = null
      handler.current(el.valueAsNumber, { trusted: e.isTrusted, release: true, tMouse: e.timeStamp })
    }
    el.addEventListener('pointerdown', onPointer)
    el.addEventListener('pointermove', onPointer)
    el.addEventListener('input', onInput)
    el.addEventListener('pointerup', onRelease)
    el.addEventListener('keyup', onRelease)
    return () => {
      el.removeEventListener('pointerdown', onPointer)
      el.removeEventListener('pointermove', onPointer)
      el.removeEventListener('input', onInput)
      el.removeEventListener('pointerup', onRelease)
      el.removeEventListener('keyup', onRelease)
    }
  }, [])
  return (
    <label>
      <span>{p.label}<output>{p.value.toFixed(2)}</output></span>
      <input ref={ref} type="range" min={p.min} max={p.max} step={0.01} defaultValue={0} />
    </label>
  )
}

function Results({ combos, gpu }: { combos: Combo[]; gpu: boolean }) {
  return (
    <>
      <h2>结果（按{gpu ? '有显卡' : '没有显卡'}的标准；时间为 95 分位，毫秒）</h2>
      <table>
        <thead>
          <tr><th>组合</th><th>拖动</th><th>帧/秒</th><th>清晰图</th><th>传图</th></tr>
        </thead>
        <tbody>
          {combos.map((c, i) => {
            const r = c.result
            const v = r?.verdict[gpu ? 'gpu' : 'noGpu']
            const cls = (ok?: boolean) => (ok ? 'good' : 'bad')
            return (
              <tr key={i}>
                <td>{c.renderer}<br />{TRANSPORTS[c.transport]}</td>
                {r ? (
                  <>
                    <td className={cls(v?.a1)}>{r.a1InputToUpdate.p95}</td>
                    <td className={cls(v?.a2)}>{r.a2Fps.mean}</td>
                    <td className={cls(v?.a3)}>{r.a3ReleaseToSharp.p95}</td>
                    <td className={cls(v?.a4)}>{r.drag.transport.p95}</td>
                  </>
                ) : (
                  <td colSpan={4} className="bad">{c.error}</td>
                )}
              </tr>
            )
          })}
        </tbody>
      </table>
    </>
  )
}

/** 崩溃检查用：三种传图方式都画一遍独特图案，并不停重画 */
async function showPattern(p: Preview) {
  await invoke('set_renderer', { kind: 'pattern' })
  let shown = 0
  p.onFrame = () => {
    if (++shown % 6 === 0) void invoke('page_alive')
    p.transport = (['shared', 'channel', 'protocol'] as const)[shown % 3]
    p.reset()
    p.submit({ exposure: 0, contrast: 0, saturation: 0 }, { trusted: false, release: shown % 2 === 0 })
  }
  p.submit({ exposure: 0, contrast: 0, saturation: 0 }, { trusted: false, release: false })
}
