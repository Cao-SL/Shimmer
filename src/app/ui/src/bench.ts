// 测量拖动延迟（只在用 bench 功能编译、带 --bench-drag 启动时运行），方法沿用 ARCH-20261216-03：
// 每个滑块事件从事件处理开始，到第一张序号不小于它的画面画完后的第一个 rAF 为止（严格口径），
// 95 分位用最近秩法。这里用脚本在滑块上直接发事件（技术验证里没有浏览器输入管线时的同一做法），
// 不含鼠标事件进入浏览器之前的那段时间。只记录，不设门槛。
import type { FrameRecord, InputRecord, Preview } from './preview.ts'

export interface Summary {
  n: number
  median: number
  p95: number
  max: number
}

const round = (v: number) => Math.round(v * 10) / 10
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

export function summarize(values: number[]): Summary {
  const v = values.filter(Number.isFinite).sort((a, b) => a - b)
  const at = (q: number) => round(v[Math.max(0, Math.ceil(q * v.length) - 1)] ?? NaN)
  return { n: v.length, median: at(0.5), p95: at(0.95), max: at(1) }
}

/** 每个事件到第一张序号不小于它的画面上屏；一直没有画面的记为 Infinity */
export function eventLatency(inputs: InputRecord[], frames: FrameRecord[]): number[] {
  const shown = [...frames].sort((a, b) => a.seq - b.seq)
  const earliest = shown.map((f) => f.tRaf1)
  for (let i = earliest.length - 2; i >= 0; i--) earliest[i] = Math.min(earliest[i], earliest[i + 1])
  let i = 0
  return [...inputs]
    .sort((a, b) => a.seq - b.seq)
    .map((e) => {
      while (i < shown.length && shown[i].seq < e.seq) i++
      return (earliest[i] ?? Infinity) - e.t
    })
}

interface Drag {
  inputs: InputRecord[]
  frames: FrameRecord[]
  rafHz: number
  visible: boolean
}

async function dragOnce(preview: Preview, slider: HTMLInputElement, seconds: number): Promise<Drag> {
  const recording: Drag = { inputs: [], frames: [], rafHz: 0, visible: document.visibilityState === 'visible' }
  preview.recording = recording
  const onHide = () => (recording.visible = false)
  document.addEventListener('visibilitychange', onHide)
  let rafs = 0
  let raf = requestAnimationFrame(function tick() {
    rafs++
    raf = requestAnimationFrame(tick)
  })
  const [min, max] = [Number(slider.min), Number(slider.max)]
  const start = performance.now()
  // 60 Hz 来回拖，两秒一个来回
  for (let i = 0; i < seconds * 60; i++) {
    const phase = (i / 60) % 2
    slider.value = String(min + (max - min) * (phase < 1 ? phase : 2 - phase))
    slider.dispatchEvent(new Event('input', { bubbles: true }))
    await sleep(Math.max(0, start + ((i + 1) * 1000) / 60 - performance.now()))
  }
  slider.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }))
  const release = recording.inputs.at(-1)
  const deadline = performance.now() + 10_000
  while (release && !recording.frames.some((f) => f.seq >= release.seq) && performance.now() < deadline) await sleep(20)
  recording.rafHz = round((rafs * 1000) / (performance.now() - start))
  cancelAnimationFrame(raf)
  document.removeEventListener('visibilitychange', onHide)
  preview.recording = null
  return recording
}

export async function runBench(preview: Preview, slider: HTMLInputElement, repeats: number, seconds: number) {
  const drags: Drag[] = []
  for (let i = 0; i < repeats; i++) {
    drags.push(await dragOnce(preview, slider, seconds))
    await sleep(300)
  }
  const moves = drags.flatMap((d) => eventLatency(d.inputs.filter((e) => !e.release), d.frames))
  const sharp = drags.map((d) => {
    const release = d.inputs.find((e) => e.release)
    return release ? (eventLatency([release], d.frames)[0] ?? Infinity) : Infinity
  })
  const dragFrames = drags.flatMap((d) => d.frames.filter((f) => Math.max(f.width, f.height) <= 1280))
  return {
    method: 'ARCH-20261216-03 严格口径：滑块事件处理开始 → 画完后的第一个 rAF；脚本发事件',
    preview: preview.kind,
    repeats,
    seconds,
    events: moves.length,
    missing: [...moves, ...sharp].filter((v) => !Number.isFinite(v)).length,
    visible: drags.every((d) => d.visible),
    rafHz: summarize(drags.map((d) => d.rafHz)),
    inputToUpdate: summarize(moves),
    releaseToSharp: summarize(sharp),
    dragFrames: dragFrames.length,
    renderMs: summarize(dragFrames.map((f) => f.renderMs)),
    queueMs: summarize(dragFrames.map((f) => f.queueMs)),
    drawMs: summarize(dragFrames.map((f) => f.tDrawn - f.tReceived)),
    userAgent: navigator.userAgent,
    devicePixelRatio: window.devicePixelRatio,
  }
}
