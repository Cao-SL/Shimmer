// 自动测试：像人一样拖滑块，逐个组合测量
import { invoke } from '@tauri-apps/api/core'
import { type DrawMethod, type Preview, type Transport, sharedSupported, webglRenderer } from './preview'
import { type Analysis, type Drag, analyze, round, summarize } from './stats'

export interface Env {
  mode: 'manual' | 'auto' | 'crash'
  os: string
  logicalCpus: number
  adapters: { name: string; backend: string; driver: string; software: boolean }[]
  webview: { version: string; customCrashReportingEnabled: boolean; browserArgs: string }
  crashUploadsEnabled: boolean | null
  repeats: number
  seconds: number
}

export interface Combo {
  renderer: string
  transport: Transport
  draw: DrawMethod
  result?: Analysis
  error?: string
}

export const RENDERERS = { gpu: '显卡', software: '软件 GPU（WARP）', cpu: 'CPU' }
export const TRANSPORTS: Record<Transport, string> = { shared: '共享内存', channel: 'Tauri 二进制通道', protocol: '自定义协议' }
export const DRAWS: Record<DrawMethod, string> = { putImageData: 'putImageData', webgl: 'WebGL 纹理', imageBitmap: 'createImageBitmap' }

export const rendererKinds = (env: Env) =>
  [env.adapters.some((a) => !a.software) && 'gpu', env.adapters.some((a) => a.software) && 'software', 'cpu'].filter(
    (k) => k !== false,
  )

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

/** 数 rAF 回调，返回停止函数，停止时给出实际频率和画面是否一直可见 */
function watchFrames() {
  const start = performance.now()
  let count = 0
  let visible = document.visibilityState === 'visible'
  let id = requestAnimationFrame(function tick() {
    count++
    id = requestAnimationFrame(tick)
  })
  const onChange = () => (visible = false)
  document.addEventListener('visibilitychange', onChange)
  return () => {
    cancelAnimationFrame(id)
    document.removeEventListener('visibilitychange', onChange)
    return { rafHz: round((count * 1000) / (performance.now() - start)), visible }
  }
}

/** 拖一次滑块：按住来回拖 seconds 秒再松手，等清晰图出来 */
async function dragOnce(preview: Preview, slider: HTMLInputElement, seconds: number): Promise<Drag> {
  preview.reset()
  const stop = watchFrames()
  const r = slider.getBoundingClientRect()
  const [x0, x1, y] = [r.left + 12, r.right - 12, r.top + r.height / 2]
  await invoke('drag', { x0, x1, y, seconds, hz: 60 }).catch(() => dragWithEvents(slider, seconds))
  const deadline = performance.now() + 10_000
  const sharpShown = () => {
    const release = preview.events.find((e) => e.release)
    return release && preview.frames.some((f) => f.seq === release.seq)
  }
  while (!sharpShown() && performance.now() < deadline) await sleep(20)
  return { events: preview.events, frames: preview.frames, ...stop() }
}

/** 没有浏览器输入管线可用的平台：直接在滑块上发事件 */
async function dragWithEvents(slider: HTMLInputElement, seconds: number) {
  const [min, max] = [Number(slider.min), Number(slider.max)]
  const start = performance.now()
  for (let i = 0; i < seconds * 60; i++) {
    const phase = (i / 120) % 2
    slider.value = String(min + (max - min) * (phase < 1 ? phase : 2 - phase))
    slider.dispatchEvent(new Event('input', { bubbles: true }))
    await sleep(Math.max(0, start + ((i + 1) * 1000) / 60 - performance.now()))
  }
  slider.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }))
}

async function measureCombo(preview: Preview, repeats: number, seconds: number, onProgress: (text: string) => void) {
  const sliders = [...document.querySelectorAll<HTMLInputElement>('input[type=range]')]
  const drags: Drag[] = []
  for (let i = 0; i < repeats; i++) {
    onProgress(`第 ${i + 1}/${repeats} 次拖动`)
    const drag = await dragOnce(preview, sliders[i % sliders.length], seconds)
    drags.push(drag)
    onProgress(`第 ${i + 1}/${repeats} 次完成：事件 ${drag.events.length}，画面 ${drag.frames.length}，刷新率 ${drag.rafHz}`)
    await sleep(300)
  }
  return analyze(drags)
}

export interface Controls {
  setRenderer(kind: string): Promise<string>
  setTransport(t: Transport): void
  setDraw(d: DrawMethod): void
}

export async function runAll(env: Env, preview: Preview, controls: Controls, onProgress: (text: string) => void) {
  // 一次空调用的往返时间，帮助判断传图耗时里有多少是调用本身
  const pings: number[] = []
  for (let i = 0; i < 50; i++) {
    const t = performance.now()
    await invoke('ping')
    pings.push(performance.now() - t)
  }
  const stop = watchFrames()
  await sleep(2000)
  const idle = stop()
  const environment = {
    os: env.os,
    logicalCpus: env.logicalCpus,
    adapters: env.adapters,
    webview: env.webview,
    crashUploadsEnabled: env.crashUploadsEnabled,
    webgl: webglRenderer(),
    devicePixelRatio,
    idleRafHz: idle.rafHz,
    pingMs: summarize(pings),
    repeats: env.repeats,
    secondsPerDrag: env.seconds,
  }

  const kinds = rendererKinds(env)
  const transports: Transport[] = sharedSupported ? ['shared', 'channel', 'protocol'] : ['channel', 'protocol']
  const drawTests: Combo[] = []
  const combos: Combo[] = []
  let draw: DrawMethod = 'putImageData'
  for (const kind of kinds) {
    onProgress(`准备${RENDERERS[kind as keyof typeof RENDERERS]}渲染器`)
    let renderer: string
    try {
      renderer = await controls.setRenderer(kind)
    } catch (e) {
      combos.push({ renderer: kind, transport: transports[0], draw, error: String(e) })
      continue
    }
    if (drawTests.length === 0) {
      // 先用第一个渲染器选出最快的画布方式，后面都用它
      controls.setTransport(transports[0])
      for (const d of Object.keys(DRAWS) as DrawMethod[]) {
        controls.setDraw(d)
        await sleep(500)
        const result = await measureCombo(preview, 3, env.seconds, (p) => onProgress(`比较画布方式 ${DRAWS[d]}，${p}`))
        drawTests.push({ renderer, transport: transports[0], draw: d, result })
      }
      draw = drawTests.reduce((a, b) => (b.result!.a1InputToUpdate.p95 < a.result!.a1InputToUpdate.p95 ? b : a)).draw
      controls.setDraw(draw)
    }
    for (const transport of transports) {
      controls.setTransport(transport)
      await sleep(500)
      const label = `${renderer}，${TRANSPORTS[transport]}`
      const result = await measureCombo(preview, env.repeats, env.seconds, (p) => onProgress(`${label}，${p}`))
      combos.push({ renderer, transport, draw, result })
    }
  }
  return { environment, limits: { note: '计划 2.3 节 A' }, drawTests, combos }
}
