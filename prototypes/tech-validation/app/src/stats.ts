// 把一组拖动的记录变成计划里 A1～A4 的数字
import { DRAG_EDGE, SHARP_EDGE, type FrameRecord, type InputEvent_ } from './preview'

export interface Summary {
  n: number
  median: number
  p95: number
  max: number
}

/** 95 分位用最近秩法：样本排序后第 ceil(0.95 n) 个 */
export function summarize(values: number[]): Summary {
  const v = values.filter(Number.isFinite).sort((a, b) => a - b)
  const at = (q: number) => round(v[Math.max(0, Math.ceil(q * v.length) - 1)] ?? NaN)
  return { n: v.length, median: at(0.5), p95: at(0.95), max: at(1) }
}

export const round = (v: number) => Math.round(v * 10) / 10

export interface Drag {
  events: InputEvent_[]
  frames: FrameRecord[]
  /** 测量期间画面是否一直可见 */
  visible: boolean
  rafHz: number
}

/** 每个滑块事件都算：到第一张包含它或更新参数的画面为止（被跳过的事件也计入等待） */
function eventLatency({ events, frames }: Drag, start: 't' | 'tMouse', end: 'tRaf1' | 'tRaf2') {
  const shown = [...frames].sort((a, b) => a.seq - b.seq)
  // 从后往前累计：序号不小于它的画面里最早的一张
  const earliest = shown.map((f) => f[end])
  for (let i = earliest.length - 2; i >= 0; i--) earliest[i] = Math.min(earliest[i], earliest[i + 1])
  let i = 0
  return events.map((e) => {
    while (i < shown.length && shown[i].seq < e.seq) i++
    return (earliest[i] ?? Infinity) - e[start]
  })
}

function stages(frames: FrameRecord[]) {
  return {
    queue: summarize(frames.map((f) => f.queueMs)),
    render: summarize(frames.map((f) => f.renderMs)),
    transport: summarize(frames.map(transportMs)),
    draw: summarize(frames.map((f) => f.tDrawn - f.tReceived)),
    waitFrame: summarize(frames.map((f) => f.tRaf1 - f.tDrawn)),
  }
}

/** 传图：提交到收到，减去 Rust 报告的排队和渲染。含请求去程，是偏大的估计 */
const transportMs = (f: FrameRecord) => f.tReceived - f.tRequest - f.queueMs - f.renderMs

function measure(drags: Drag[]) {
  const moves = drags.map((d) => ({ ...d, events: d.events.filter((e) => !e.release) }))
  const dragFrames = drags.flatMap((d) => d.frames.filter((f) => f.longEdge === DRAG_EDGE))
  const sharpFrames = drags.flatMap((d) => d.frames.filter((f) => f.longEdge === SHARP_EDGE))
  const strict = moves.flatMap((d) => eventLatency(d, 't', 'tRaf1'))
  const conservative = moves.flatMap((d) => eventLatency(d, 'tMouse', 'tRaf2'))
  const sharp = drags.map(({ events, frames }) => {
    const release = events.find((e) => e.release)
    const frame = release && frames.find((f) => f.seq === release.seq)
    return frame ? frame.tRaf1 - release.t : Infinity
  })
  const fps = drags.map(({ events, frames }) => {
    const release = events.find((e) => e.release)?.t ?? Infinity
    const updates = new Set(frames.filter((f) => f.tRaf1 <= release).map((f) => f.tRaf1))
    return (updates.size * 1000) / (release - events[0].t)
  })
  const missing = [...strict, ...sharp].filter((v) => !Number.isFinite(v)).length
  return {
    drags: drags.length,
    events: strict.length,
    trustedEvents: drags.flatMap((d) => d.events).filter((e) => e.trusted).length,
    frames: dragFrames.length,
    /** 一直没有对应画面的事件数，正常为 0 */
    missing,
    visible: drags.every((d) => d.visible),
    rafHz: summarize(drags.map((d) => d.rafHz)),
    a1InputToUpdate: summarize(strict),
    /** 保守值：从鼠标事件进入浏览器算起，到画完后的第二个 rAF */
    a1Conservative: summarize(conservative),
    inputDelay: summarize(moves.flatMap((d) => d.events.map((e) => e.t - e.tMouse))),
    a1RenderedOnly: summarize(dragFrames.map((f) => f.tRaf1 - f.tRequest)),
    a2Fps: { mean: round(fps.reduce((a, b) => a + b, 0) / fps.length), min: round(Math.min(...fps)) },
    a3ReleaseToSharp: summarize(sharp),
    drag: stages(dragFrames),
    sharp: stages(sharpFrames),
  }
}

export function analyze(drags: Drag[]) {
  const result = measure(drags)
  return { ...result, verdict: { noGpu: judge(result, LIMITS.noGpu), gpu: judge(result, LIMITS.gpu) } }
}

/** 计划 2.3 节 A 的两套标准，不得改动 */
export const LIMITS = {
  noGpu: { a1: 100, a2: 15, a3: 1000, a4: 33 },
  gpu: { a1: 50, a2: 30, a3: 200, a4: 16 },
}

function judge(r: ReturnType<typeof measure>, limit: typeof LIMITS.gpu) {
  const valid = r.visible && r.missing === 0
  const a1 = valid && r.a1InputToUpdate.p95 <= limit.a1
  const a2 = valid && r.a2Fps.mean >= limit.a2
  const a3 = valid && r.a3ReleaseToSharp.p95 <= limit.a3
  const a4 = valid && r.drag.transport.p95 <= limit.a4
  return { a1, a2, a3, a4, all: a1 && a2 && a3 && a4 }
}

export type Analysis = ReturnType<typeof analyze>
