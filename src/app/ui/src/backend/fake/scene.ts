// 假数据阶段的"照片"：逐像素算出来的风景图（天空渐变、太阳、两层山、地面，部分带一个人形），
// 以及对它做的近似调整（白平衡、影调、色彩）。只用来让滑块拖起来有反应，
// 和真实内核的算法无关；混合模式一律按"正常"近似。这里的数字是合成图的像素值，不是界面颜色。
// 2b 换成真实内核后只留给测试和 #/dev/states。
import type { EditDocument, Histogram, Mask, Operation, Rect } from '../../contract/shimmer-contract.ts'
import type { LayerLimit } from '../api.ts'

type Region = Rect

export interface SceneSpec {
  readonly seed: number
  /** 原图像素尺寸；缩放到 100% 时按它取细节 */
  readonly width: number
  readonly height: number
}

// ---------- 小工具 ----------

const clamp01 = (x: number) => (x < 0 ? 0 : x > 1 ? 1 : x)
const smooth = (e0: number, e1: number, x: number) => {
  const t = clamp01((x - e0) / (e1 - e0))
  return t * t * (3 - 2 * t)
}
const mix = (a: number, b: number, t: number) => a + (b - a) * t

/** 色相 h（度）、饱和度 s、亮度 l（0～1）换成 0～1 的红绿蓝 */
export function hueRgb(h: number, s: number, l: number): [number, number, number] {
  const k = (n: number) => (n + h / 30) % 12
  const a = s * Math.min(l, 1 - l)
  const f = (n: number) => l - a * Math.max(-1, Math.min(k(n) - 3, 9 - k(n), 1))
  return [f(0), f(8), f(4)]
}

/** 确定性的伪随机：同一个种子永远得到同一组数 */
export function rng(seed: number) {
  let s = seed >>> 0 || 1
  return () => {
    s ^= s << 13
    s ^= s >>> 17
    s ^= s << 5
    return (s >>> 0) / 4294967296
  }
}

const hash = (x: number, y: number) => {
  let h = (x * 374761393 + y * 668265263) | 0
  h = Math.imul(h ^ (h >>> 13), 1274126177)
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296
}

// ---------- 场景 ----------

interface Palette {
  skyTop: [number, number, number]
  skyMid: [number, number, number]
  skyLow: [number, number, number]
  sun: [number, number, number]
  far: [number, number, number]
  near: [number, number, number]
  ground: [number, number, number]
  skin: [number, number, number]
  hair: [number, number, number]
  cloth: [number, number, number]
}

interface Scene {
  p: Palette
  sunX: number
  sunY: number
  sunR: number
  ph: number[]
  person: boolean
  aspect: number
}

function makeScene(spec: SceneSpec): Scene {
  const r = rng(spec.seed * 2654435761)
  const hue = [212, 22, 248, 188, 35, 8][spec.seed % 6]! + r() * 16
  return {
    p: {
      skyTop: hueRgb(hue, 0.42, 0.24),
      skyMid: hueRgb(hue + 28, 0.5, 0.52),
      skyLow: hueRgb(hue + 48, 0.6, 0.72),
      sun: hueRgb(45, 1, 0.86),
      far: hueRgb(hue + 8, 0.2, 0.34),
      near: hueRgb(hue - 4, 0.22, 0.2),
      ground: hueRgb(hue, 0.18, 0.12),
      skin: hueRgb(24, 0.55, 0.7),
      hair: hueRgb(18, 0.16, 0.15),
      cloth: hueRgb(hue + 180, 0.14, 0.45),
    },
    sunX: 0.2 + r() * 0.6,
    sunY: 0.32 + r() * 0.22,
    sunR: 0.045 + r() * 0.03,
    ph: [r() * 6.28, r() * 6.28, r() * 6.28, r() * 6.28],
    person: spec.seed % 3 === 0,
    aspect: spec.width / spec.height,
  }
}

/**
 * 画出原图的一块区域，结果是 0～1 的红绿蓝，每像素 3 个数。
 * u、v 是原图坐标（0～1），edge 是一个输出像素在原图坐标里有多宽，用来让边缘平滑。
 */
export function renderBase(spec: SceneSpec, region: Region, w: number, h: number): Float32Array {
  const s = makeScene(spec)
  const { p } = s
  const out = new Float32Array(w * h * 3)
  const du = region.width / w
  const dv = region.height / h
  const aa = Math.max(du, dv * (1 / s.aspect)) * 1.5
  // 细纹理：一点点底噪让直方图连续（真照片都有噪点），放大到 100% 时更明显
  const px = 1 / spec.width
  const grain = 0.012 + Math.min(1, px / du) * 0.03
  let i = 0
  for (let y = 0; y < h; y++) {
    const v = region.y + (y + 0.5) * dv
    for (let x = 0; x < w; x++) {
      const u = region.x + (x + 0.5) * du
      // 天空
      const t = clamp01(v / 0.7)
      let r: number, g: number, b: number
      if (t < 0.6) {
        const k = t / 0.6
        r = mix(p.skyTop[0], p.skyMid[0], k)
        g = mix(p.skyTop[1], p.skyMid[1], k)
        b = mix(p.skyTop[2], p.skyMid[2], k)
      } else {
        const k = (t - 0.6) / 0.4
        r = mix(p.skyMid[0], p.skyLow[0], k)
        g = mix(p.skyMid[1], p.skyLow[1], k)
        b = mix(p.skyMid[2], p.skyLow[2], k)
      }
      // 太阳和光晕
      const dx = (u - s.sunX) * s.aspect
      const dy = v - s.sunY
      const d = Math.sqrt(dx * dx + dy * dy)
      const glow = Math.exp(-d * 9) * 0.35
      const disc = 1 - smooth(s.sunR - aa, s.sunR + aa, d)
      r = mix(r + glow * p.sun[0], p.sun[0], disc)
      g = mix(g + glow * p.sun[1], p.sun[1], disc)
      b = mix(b + glow * p.sun[2] * 0.6, p.sun[2], disc)
      // 远山、近山、地面
      const far = 0.6 + 0.05 * Math.sin(u * 7 + s.ph[0]!) + 0.02 * Math.sin(u * 23 + s.ph[1]!)
      const kf = smooth(far - aa, far + aa, v)
      r = mix(r, p.far[0], kf)
      g = mix(g, p.far[1], kf)
      b = mix(b, p.far[2], kf)
      const near = 0.73 + 0.04 * Math.sin(u * 5 + s.ph[2]!) + 0.015 * Math.sin(u * 31 + s.ph[3]!)
      const kn = smooth(near - aa, near + aa, v)
      r = mix(r, p.near[0], kn)
      g = mix(g, p.near[1], kn)
      b = mix(b, p.near[2], kn)
      const kg = smooth(0.9 - aa, 0.9 + aa, v)
      r = mix(r, p.ground[0], kg)
      g = mix(g, p.ground[1], kg)
      b = mix(b, p.ground[2], kg)
      if (s.person) {
        // 肩膀（半个椭圆）和头
        const sx = (u - 0.5) * s.aspect / 0.21
        const sy = (v - 1.02) / 0.42
        const kc = 1 - smooth(1 - aa * 5, 1 + aa * 5, sx * sx + sy * sy)
        r = mix(r, p.cloth[0], kc)
        g = mix(g, p.cloth[1], kc)
        b = mix(b, p.cloth[2], kc)
        const hx = (u - 0.5) * s.aspect / 0.065
        const hy = (v - 0.43) / 0.12
        const hd = hx * hx + hy * hy
        const kh = 1 - smooth(1 - aa * 14, 1 + aa * 14, hd)
        const hairK = smooth(-0.35, -0.05, -hy) * kh
        r = mix(mix(r, p.skin[0], kh), p.hair[0], hairK)
        g = mix(mix(g, p.skin[1], kh), p.hair[1], hairK)
        b = mix(mix(b, p.skin[2], kh), p.hair[2], hairK)
      }
      {
        const n = (hash(Math.floor(u * spec.width), Math.floor(v * spec.height)) - 0.5) * grain
        r += n
        g += n
        b += n
      }
      out[i++] = r
      out[i++] = g
      out[i++] = b
    }
  }
  return out
}

// ---------- 近似调整 ----------

/** 一个调整图层折算成的参数（只取认识的调整），以及它的蒙版和不透明度 */
export interface AdjustPass {
  readonly temperature: number
  readonly tint: number
  readonly exposure: number
  readonly contrast: number
  readonly highlights: number
  readonly shadows: number
  readonly whites: number
  readonly blacks: number
  readonly vibrance: number
  readonly saturation: number
  readonly opacity: number
  readonly mask: Mask | null
}

const NEUTRAL: AdjustPass = {
  temperature: 0,
  tint: 0,
  exposure: 0,
  contrast: 0,
  highlights: 0,
  shadows: 0,
  whites: 0,
  blacks: 0,
  vibrance: 0,
  saturation: 0,
  opacity: 1,
  mask: null,
}

/** 假数据"有算法"的操作（版本 1） */
const KNOWN_OPS = ['adjust.whiteBalance', 'adjust.tone', 'adjust.color']

/**
 * 从文档里取出要做的调整：按图层从下到上，处理到 limit 为止；
 * 跳过关掉的图层和操作、不认识的操作和比版本 1 新的操作（契约：不认识的内容渲染时跳过）
 */
export function planFromDocument(doc: EditDocument, limit: LayerLimit): AdjustPass[] {
  if (limit === 'none') return []
  const passes: AdjustPass[] = []
  for (const layer of doc.layers) {
    const c = layer.content as { kind: string; operations?: Operation[] }
    if (layer.enabled !== false && c.kind === 'adjustment') {
      const pass: Record<string, unknown> = { ...NEUTRAL, opacity: layer.opacity ?? 1, mask: layer.mask ?? null }
      for (const op of c.operations ?? []) {
        if (op.enabled === false || !KNOWN_OPS.includes(op.type) || (op.opVersion ?? 1) > 1) continue
        for (const [k, v] of Object.entries(op.params ?? {})) if (typeof v === 'number' && k in NEUTRAL && k !== 'opacity') pass[k] = v
      }
      passes.push(pass as unknown as AdjustPass)
    }
    if (typeof limit === 'object' && layer.id === limit.layerId) break
  }
  return passes
}

/**
 * 蒙版在 (u, v) 处的权重，0～1。假数据只认线性渐变（起点完全作用、终点不作用）和径向渐变
 * （半径按原图长边归一化，羽化当作边缘过渡的宽度），其他形状当作不作用
 */
function maskWeight(mask: Mask | null | undefined, u: number, v: number, aspect: number): number {
  if (!mask) return 1
  const long = Math.max(aspect, 1)
  const toLong = (du: number, dv: number) => [(du * aspect) / long, dv / long] as const
  let w = 0
  for (const part of mask.parts) {
    const shape = part.shape
    let k = 0
    if (shape.kind === 'radialGradient') {
      const [dx, dy] = toLong(u - shape.center[0], v - shape.center[1])
      const a = ((shape.angle ?? 0) * Math.PI) / 180
      const rx = (dx * Math.cos(a) + dy * Math.sin(a)) / shape.radiusX
      const ry = (-dx * Math.sin(a) + dy * Math.cos(a)) / shape.radiusY
      const f = Math.min(0.99, (part.feather ?? 0) * 4)
      k = 1 - smooth(1 - f, 1, Math.sqrt(rx * rx + ry * ry))
    } else if (shape.kind === 'linearGradient') {
      const gx = shape.end[0] - shape.start[0]
      const gy = shape.end[1] - shape.start[1]
      const len2 = gx * gx + gy * gy
      const t = len2 > 0 ? ((u - shape.start[0]) * gx + (v - shape.start[1]) * gy) / len2 : 0
      k = 1 - smooth(0, 1, t)
    }
    if (part.invert) k = 1 - k
    w = part.mode === 'subtract' ? Math.min(w, 1 - k) : Math.max(w, k)
  }
  return w
}

function adjustPixel(c: number[], a: AdjustPass) {
  let [r, g, b] = c as [number, number, number]
  // 白平衡
  r *= 1 + (a.temperature / 100) * 0.22
  b *= 1 - (a.temperature / 100) * 0.22
  g *= 1 - (a.tint / 100) * 0.16
  // 曝光
  const e = 2 ** a.exposure
  r *= e
  g *= e
  b *= e
  // 高光、阴影、白色、黑色
  const l = 0.2126 * r + 0.7152 * g + 0.0722 * b
  const hl = (a.highlights / 100) * 0.25 * smooth(0.45, 1, l)
  const sh = (a.shadows / 100) * 0.25 * (1 - smooth(0, 0.5, l))
  const wh = (a.whites / 100) * 0.15 * l * l
  const bl = (a.blacks / 100) * 0.12 * (1 - l) * (1 - l)
  const add = hl + sh + wh + bl
  r += add
  g += add
  b += add
  // 对比度
  const k = 1 + a.contrast / 100
  r = (r - 0.45) * k + 0.45
  g = (g - 0.45) * k + 0.45
  b = (b - 0.45) * k + 0.45
  // 饱和度、自然饱和度
  const gray = 0.2126 * r + 0.7152 * g + 0.0722 * b
  const mx = Math.max(r, g, b)
  const mn = Math.min(r, g, b)
  const sat = mx > 0 ? (mx - mn) / mx : 0
  const s = (1 + a.saturation / 100) * (1 + (a.vibrance / 100) * (1 - sat))
  r = gray + (r - gray) * s
  g = gray + (g - gray) * s
  b = gray + (b - gray) * s
  c[0] = r
  c[1] = g
  c[2] = b
}

/** 对 renderBase 的结果做调整，写进 RGBA。gamma 按 sRGB 近似（这里的像素值本来就当作已编码的值） */
export function applyPasses(base: Float32Array, w: number, h: number, region: Region, aspect: number, passes: readonly AdjustPass[], out: Uint8ClampedArray) {
  const c = [0, 0, 0]
  const prev = [0, 0, 0]
  let j = 0
  for (let y = 0; y < h; y++) {
    const v = region.y + ((y + 0.5) * region.height) / h
    for (let x = 0; x < w; x++) {
      const u = region.x + ((x + 0.5) * region.width) / w
      const i = (y * w + x) * 3
      c[0] = base[i]!
      c[1] = base[i + 1]!
      c[2] = base[i + 2]!
      for (const p of passes) {
        const weight = p.opacity * maskWeight(p.mask, u, v, aspect)
        if (weight <= 0) continue
        prev[0] = c[0]
        prev[1] = c[1]
        prev[2] = c[2]
        adjustPixel(c, p)
        if (weight < 1) for (let k = 0; k < 3; k++) c[k] = prev[k]! + (c[k]! - prev[k]!) * weight
      }
      out[j++] = c[0] * 255
      out[j++] = c[1] * 255
      out[j++] = c[2] * 255
      out[j++] = 255
    }
  }
}

/** 由 RGBA 算直方图（契约 measure 的形状），默认 256 格 */
export function histogram(pixels: Uint8ClampedArray, bins = 256): Histogram {
  const red = new Array<number>(bins).fill(0)
  const green = new Array<number>(bins).fill(0)
  const blue = new Array<number>(bins).fill(0)
  const luminance = new Array<number>(bins).fill(0)
  const k = bins / 256
  for (let i = 0; i < pixels.length; i += 4) {
    const R = pixels[i]!
    const G = pixels[i + 1]!
    const B = pixels[i + 2]!
    red[Math.floor(R * k)]!++
    green[Math.floor(G * k)]!++
    blue[Math.floor(B * k)]!++
    luminance[Math.min(bins - 1, Math.floor((0.2126 * R + 0.7152 * G + 0.0722 * B) * k))]!++
  }
  return { bins, red, green, blue, luminance }
}
