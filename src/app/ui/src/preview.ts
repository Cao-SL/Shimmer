// 预览区：请渲染线程出一帧，收到画面画到画布上。
// CORE-20261216-02 起请求里不带参数：外壳按请求到达时的编辑文档出图，所以要在修改命令有了回复之后再请求。
// 画面怎么从内核过来由外壳决定（shimmer-platform 的 preview 模块），这里按 kind 选对应的接收方式，
// 收到后的处理两种方式相同。帧头布局与 Rust 侧 FrameInfo::header 一致。
import { Channel, invoke } from '@tauri-apps/api/core'

export type PreviewKind = 'shared-buffer' | 'channel'
/** 拖动中用的预览尺寸，松手后用清晰尺寸 */
export const DRAG_EDGE = 1280
export const SHARP_EDGE = 2560
const HEADER_LEN = 32

/** `photo` 为 false 时画的是启动时的测试图 */
export type EngineStatus =
  | { state: 'starting' }
  | { state: 'ready'; renderer: string; sourceWidth: number; sourceHeight: number; photo: boolean }
  | { state: 'failed'; message: string }

export interface FrameInfo {
  seq: number
  width: number
  height: number
  slot: number
  queueMs: number
  renderMs: number
}

/** 一个滑块事件。t 是事件处理开始的时间（performance.now） */
export interface InputRecord {
  seq: number
  t: number
  release: boolean
}

/** 一帧从收到到上屏的时间点 */
export interface FrameRecord extends FrameInfo {
  tReceived: number
  tDrawn: number
  /** 画完后的第一个 rAF：这一帧即将合成上屏 */
  tRaf1: number
}

interface WebViewBridge {
  addEventListener(type: 'message', f: (e: MessageEvent<unknown>) => void): void
  addEventListener(type: 'sharedbufferreceived', f: (e: { getBuffer(): ArrayBuffer; additionalData: { slot: number } }) => void): void
}

const bridge = (window as unknown as { chrome?: { webview?: WebViewBridge } }).chrome?.webview

const isFrameInfo = (v: unknown): v is FrameInfo =>
  !!v && typeof v === 'object' && ['seq', 'width', 'height', 'slot'].every((k) => typeof (v as Record<string, unknown>)[k] === 'number')

export class Preview {
  onStatus: (s: EngineStatus) => void = () => {}
  onFrame: (f: FrameRecord) => void = () => {}
  /** 测量时打开，记录每个事件和每一帧 */
  recording: { inputs: InputRecord[]; frames: FrameRecord[] } | null = null

  private seq = 0
  private lastShown = 0
  private slots: ArrayBuffer[] = []
  private readonly ctx: CanvasRenderingContext2D

  constructor(
    readonly kind: PreviewKind,
    readonly canvas: HTMLCanvasElement,
  ) {
    const ctx = canvas.getContext('2d', { alpha: false })
    if (!ctx) throw new Error('canvas 2d unavailable')
    this.ctx = ctx
  }

  async start() {
    if (this.kind === 'shared-buffer') {
      if (!bridge) throw new Error('WebView2 bridge unavailable')
      bridge.addEventListener('sharedbufferreceived', (e) => {
        this.slots[e.additionalData.slot] = e.getBuffer()
      })
      bridge.addEventListener('message', ({ data }) => {
        if (!isFrameInfo(data)) return
        const buffer = this.slots[data.slot]
        if (buffer) void this.show(data, new Uint8ClampedArray(buffer, 0, data.width * data.height * 4))
      })
    }
    const frames = new Channel<ArrayBuffer>()
    frames.onmessage = (body) => void this.show(...unpack(body))
    const status = new Channel<EngineStatus>()
    status.onmessage = (s) => this.onStatus(s)
    await invoke('preview_attach', { frames, status })
  }

  /** 滑块事件发生时调用：分一个序号，测量时记下事件时间 */
  mark(release: boolean) {
    const seq = ++this.seq
    this.recording?.inputs.push({ seq, t: performance.now(), release })
    return seq
  }

  /** 请求出一帧（修改有了回复之后）。由渲染线程丢掉过时的请求 */
  request(seq: number, release: boolean) {
    void invoke('preview_request', { request: { seq, longEdge: release ? SHARP_EDGE : DRAG_EDGE } })
  }

  /** 不经修改直接出一帧（新状态、换照片之后） */
  submit(release: boolean) {
    this.request(this.mark(release), release)
  }

  private async show(info: FrameInfo, pixels: Uint8ClampedArray<ArrayBuffer>) {
    const tReceived = performance.now()
    // 两帧同时在路上时可能后发先到，旧图不能盖住新图
    if (info.seq >= this.lastShown) {
      this.lastShown = info.seq
      if (this.canvas.width !== info.width || this.canvas.height !== info.height) {
        this.canvas.width = info.width
        this.canvas.height = info.height
      }
      // 共享内存会被下一帧覆盖，必须在确认之前画完；putImageData 是同步拷贝
      this.ctx.putImageData(new ImageData(pixels, info.width, info.height), 0, 0)
    }
    const tDrawn = performance.now()
    void invoke('preview_ack', { slot: info.slot })
    if (info.seq < this.lastShown) return
    requestAnimationFrame(() => {
      const record = { ...info, tReceived, tDrawn, tRaf1: performance.now() }
      this.recording?.frames.push(record)
      this.onFrame(record)
    })
  }
}

function unpack(body: ArrayBuffer): [FrameInfo, Uint8ClampedArray<ArrayBuffer>] {
  const v = new DataView(body)
  const u = (i: number) => v.getUint32(i, true)
  const info = { seq: u(0), width: u(4), height: u(8), slot: u(12), queueMs: v.getFloat32(16, true), renderMs: v.getFloat32(20, true) }
  return [info, new Uint8ClampedArray(body, HEADER_LEN, info.width * info.height * 4)]
}
