// 预览：提交参数、收图、画到画布，并记录每一步的时间（全部用 performance.now）
import { Channel, convertFileSrc, invoke } from '@tauri-apps/api/core'

export const DRAG_EDGE = 1280
export const SHARP_EDGE = 2560
const HEADER_LEN = 64

export type Transport = 'shared' | 'channel' | 'protocol'
export type DrawMethod = 'putImageData' | 'webgl' | 'imageBitmap'
export interface Params {
  exposure: number
  contrast: number
  saturation: number
}

export interface InputEvent_ {
  seq: number
  /** 滑块 input 事件处理函数开始执行 */
  t: number
  /** 引发它的鼠标事件进入浏览器的时间；网页忙时会比 t 早 */
  tMouse: number
  trusted: boolean
  release: boolean
}

export interface FrameRecord {
  seq: number
  longEdge: number
  queueMs: number
  renderMs: number
  /** 提交请求 */
  tRequest: number
  /** 网页拿到可读的像素 */
  tReceived: number
  tDrawn: number
  /** 画完后的第一个 rAF 回调：这一帧即将合成上屏。画面更新以它为准 */
  tRaf1: number
  /** 再下一个 rAF 回调：上一帧肯定已经提交，作为保守值 */
  tRaf2: number
}

interface FrameInfo {
  seq: number
  width: number
  height: number
  longEdge: number
  queueMs: number
  renderMs: number
  slot: number
}

interface WebViewBridge {
  addEventListener(type: 'message', f: (e: MessageEvent<FrameInfo>) => void): void
  addEventListener(
    type: 'sharedbufferreceived',
    f: (e: { getBuffer(): ArrayBuffer; additionalData: { slot: number } }) => void,
  ): void
}

const bridge = (window as unknown as { chrome?: { webview?: WebViewBridge } }).chrome?.webview
export const sharedSupported = !!bridge

export class Preview {
  transport: Transport = bridge ? 'shared' : 'channel'
  events: InputEvent_[] = []
  frames: FrameRecord[] = []
  onFrame: ((f: FrameRecord) => void) | null = null

  private seq = 0
  private lastShown = 0
  private requested = new Map<number, number>()
  private slots: ArrayBuffer[] = []
  private painter!: Painter
  private host: HTMLElement

  constructor(host: HTMLElement) {
    this.host = host
    this.setDraw('putImageData')
  }

  async start() {
    bridge?.addEventListener('sharedbufferreceived', (e) => {
      this.slots[e.additionalData.slot] = e.getBuffer()
    })
    bridge?.addEventListener('message', ({ data }) => {
      if (data.slot >= 0) void this.show(data, new Uint8ClampedArray(this.slots[data.slot], 0, data.width * data.height * 4))
    })
    const channel = new Channel<ArrayBuffer>()
    channel.onmessage = (body) => void this.showPacked(body)
    await invoke('attach', { channel })
  }

  setDraw(method: DrawMethod) {
    const canvas = document.createElement('canvas')
    this.painter = { putImageData, webgl, imageBitmap }[method](canvas)
    this.host.replaceChildren(canvas)
  }

  reset() {
    this.events = []
    this.frames = []
  }

  /** 滑块事件 → 请求。每个事件都发给渲染线程，由它丢弃过时的。 */
  submit(params: Params, e: { trusted: boolean; release: boolean; tMouse?: number }) {
    const t = performance.now()
    const seq = ++this.seq
    this.events.push({ seq, t, tMouse: t, ...e })
    this.requested.set(seq, t)
    const request = { seq, params, longEdge: e.release ? SHARP_EDGE : DRAG_EDGE }
    if (this.transport === 'protocol') void this.fetchFrame(request)
    else void invoke('submit', { request, shared: this.transport === 'shared' })
  }

  private async fetchFrame(request: object) {
    const response = await fetch(convertFileSrc('render', 'frame'), { method: 'POST', body: JSON.stringify(request) })
    if (response.status === 200) await this.showPacked(await response.arrayBuffer())
  }

  private showPacked(body: ArrayBuffer) {
    const v = new DataView(body)
    const [seq, width, height, longEdge] = [0, 4, 8, 12].map((i) => v.getUint32(i, true))
    const info = { seq, width, height, longEdge, queueMs: v.getFloat32(16, true), renderMs: v.getFloat32(20, true), slot: -1 }
    return this.show(info, new Uint8ClampedArray(body, HEADER_LEN, width * height * 4))
  }

  private async show(info: FrameInfo, pixels: Uint8ClampedArray<ArrayBuffer>) {
    const tReceived = performance.now()
    // 两帧同时在路上时可能后发先到，旧图不能盖住新图
    if (info.seq < this.lastShown) return void invoke('ack', { slot: info.slot })
    this.lastShown = info.seq
    const done = this.painter(pixels, info.width, info.height)
    if (done) await done
    const tDrawn = performance.now()
    void invoke('ack', { slot: info.slot })
    const record: FrameRecord = {
      seq: info.seq,
      longEdge: info.longEdge,
      queueMs: info.queueMs,
      renderMs: info.renderMs,
      tRequest: this.requested.get(info.seq) ?? NaN,
      tReceived,
      tDrawn,
      tRaf1: NaN,
      tRaf2: NaN,
    }
    for (const seq of this.requested.keys()) if (seq <= info.seq) this.requested.delete(seq)
    requestAnimationFrame(() => {
      record.tRaf1 = performance.now()
      requestAnimationFrame(() => {
        record.tRaf2 = performance.now()
        this.frames.push(record)
        this.onFrame?.(record)
      })
    })
  }
}

type Painter = (pixels: Uint8ClampedArray<ArrayBuffer>, width: number, height: number) => Promise<void> | void

function resize(canvas: HTMLCanvasElement, width: number, height: number) {
  if (canvas.width === width && canvas.height === height) return false
  canvas.width = width
  canvas.height = height
  return true
}

function putImageData(canvas: HTMLCanvasElement): Painter {
  const ctx = canvas.getContext('2d', { alpha: false })!
  return (pixels, width, height) => {
    resize(canvas, width, height)
    ctx.putImageData(new ImageData(pixels, width, height), 0, 0)
  }
}

function imageBitmap(canvas: HTMLCanvasElement): Painter {
  const ctx = canvas.getContext('bitmaprenderer', { alpha: false })!
  return async (pixels, width, height) => {
    const bitmap = await createImageBitmap(new ImageData(pixels, width, height))
    resize(canvas, width, height)
    ctx.transferFromImageBitmap(bitmap)
  }
}

function webgl(canvas: HTMLCanvasElement): Painter {
  const gl = canvas.getContext('webgl2', { alpha: false, antialias: false, depth: false })
  if (!gl) throw new Error('WebGL 不可用')
  const program = gl.createProgram()
  const sources: [number, string][] = [
    [
      gl.VERTEX_SHADER,
      `#version 300 es
      out vec2 uv;
      void main() {
        vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
        uv = vec2(p.x, 1.0 - p.y);
        gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
      }`,
    ],
    [
      gl.FRAGMENT_SHADER,
      `#version 300 es
      precision mediump float;
      in vec2 uv;
      uniform sampler2D image;
      out vec4 color;
      void main() { color = texture(image, uv); }`,
    ],
  ]
  for (const [type, source] of sources) {
    const shader = gl.createShader(type)!
    gl.shaderSource(shader, source)
    gl.compileShader(shader)
    gl.attachShader(program, shader)
  }
  gl.linkProgram(program)
  gl.useProgram(program)
  let texture: WebGLTexture | null = null
  return (pixels, width, height) => {
    if (resize(canvas, width, height) || !texture) {
      gl.deleteTexture(texture)
      texture = gl.createTexture()
      gl.bindTexture(gl.TEXTURE_2D, texture)
      gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, width, height)
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST)
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST)
      gl.viewport(0, 0, width, height)
    }
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, pixels)
    gl.drawArrays(gl.TRIANGLES, 0, 3)
  }
}

/** 网页是不是在用真实显卡：读 WebGL 报告的显卡名 */
export function webglRenderer(): string {
  const gl = document.createElement('canvas').getContext('webgl')
  const ext = gl?.getExtension('WEBGL_debug_renderer_info')
  return ext ? String(gl!.getParameter(ext.UNMASKED_RENDERER_WEBGL)) : '不可用'
}
