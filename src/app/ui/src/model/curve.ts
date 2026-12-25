// 曲线编辑器的计算：和内核（shimmer-core 的 tools.rs，MonotoneCurve）同一个插值，画出来的线就是照片上用的那条；
// 以及加点、挪点、删点的规则。两边用同一组数核对（tests/curve.test.mjs 和内核的测试 `曲线插值的固定数值`）。

export type CurvePoint = [number, number]
export type CurvePoints = readonly (readonly [number, number])[]

/** 相邻两点横坐标至少差这么多：契约要求严格递增 */
export const MIN_GAP = 0.004
/** 坐标保留到万分位 */
const round = (v: number) => Math.round(v * 10000) / 10000
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v))

/** 保单调的三次插值。端点之外是平的 */
export function curveFunction(points: CurvePoints): (x: number) => number {
  const n = points.length
  if (n < 2) return (x) => x
  const x = points.map((p) => p[0])
  const y = points.map((p) => p[1])
  const h: number[] = []
  const d: number[] = []
  for (let i = 0; i < n - 1; i++) {
    h.push(x[i + 1]! - x[i]!)
    d.push((y[i + 1]! - y[i]!) / h[i]!)
  }
  const m = new Array<number>(n).fill(d[0]!)
  if (n > 2) {
    for (let i = 1; i < n - 1; i++) {
      const a = 2 * h[i]! + h[i - 1]!
      const b = h[i]! + 2 * h[i - 1]!
      m[i] = d[i - 1]! * d[i]! <= 0 ? 0 : (a + b) / (a / d[i - 1]! + b / d[i]!)
    }
    m[0] = endSlope(h[0]!, h[1]!, d[0]!, d[1]!)
    m[n - 1] = endSlope(h[n - 2]!, h[n - 3]!, d[n - 2]!, d[n - 3]!)
  }
  return (v) => {
    if (v <= x[0]!) return y[0]!
    if (v >= x[n - 1]!) return y[n - 1]!
    let i = 0
    while (v >= x[i + 1]!) i++
    const w = h[i]!
    const t = (v - x[i]!) / w
    const t2 = t * t
    const t3 = t2 * t
    const r = (2 * t3 - 3 * t2 + 1) * y[i]! + (t3 - 2 * t2 + t) * w * m[i]! + (3 * t2 - 2 * t3) * y[i + 1]! + (t3 - t2) * w * m[i + 1]!
    return clamp(r, 0, 1)
  }
}

function endSlope(h0: number, h1: number, d0: number, d1: number): number {
  const m = ((2 * h0 + h1) * d0 - h0 * d1) / (h0 + h1)
  if (m * d0 <= 0) return 0
  if (d0 * d1 <= 0 && Math.abs(m) > 3 * Math.abs(d0)) return 3 * d0
  return m
}

/** 在 (x, y) 加一个点，返回新的点列和它的编号；点数到上限、离已有的点太近时返回 null */
export function addPoint(points: CurvePoints, x: number, y: number, max: number): { points: CurvePoint[]; index: number } | null {
  if (points.length >= max) return null
  const at = round(clamp(x, 0, 1))
  if (points.some((p) => Math.abs(p[0] - at) < MIN_GAP)) return null
  const index = points.filter((p) => p[0] < at).length
  const next = points.map((p): CurvePoint => [p[0], p[1]])
  next.splice(index, 0, [at, round(clamp(y, 0, 1))])
  return { points: next, index }
}

/** 键盘加点：放在最宽的一段中间，落在曲线上，形状基本不变 */
export function addInWidestGap(points: CurvePoints, max: number): { points: CurvePoint[]; index: number } | null {
  let best = 0
  for (let i = 1; i < points.length - 1; i++) if (points[i + 1]![0] - points[i]![0] > points[best + 1]![0] - points[best]![0]) best = i
  if (points.length < 2) return null
  const x = (points[best]![0] + points[best + 1]![0]) / 2
  return addPoint(points, x, curveFunction(points)(x), max)
}

/** 挪一个点：横向不越过左右两个点 */
export function movePoint(points: CurvePoints, index: number, x: number, y: number): CurvePoint[] {
  const lo = index > 0 ? points[index - 1]![0] + MIN_GAP : 0
  const hi = index < points.length - 1 ? points[index + 1]![0] - MIN_GAP : 1
  // 左右两点本来就挨得很近时横坐标不动
  const nx = lo <= hi ? round(clamp(x, lo, hi)) : points[index]![0]
  return points.map((p, i): CurvePoint => (i === index ? [nx, round(clamp(y, 0, 1))] : [p[0], p[1]]))
}

/** 能不能删：首尾两个点不能删。端点之外的曲线是平的，删掉端点，那一段的画面会突然变成一片 */
export const canRemove = (points: CurvePoints, index: number) => index > 0 && index < points.length - 1

/** 删一个点；首尾两个点不删 */
export function removePoint(points: CurvePoints, index: number): CurvePoint[] | null {
  if (!canRemove(points, index)) return null
  return points.filter((_, i) => i !== index).map((p): CurvePoint => [p[0], p[1]])
}

export const samePoints = (a: CurvePoints, b: CurvePoints) => a.length === b.length && a.every((p, i) => p[0] === b[i]![0] && p[1] === b[i]![1])

/** 画在 100×100、左下角是原点的方格里的路径 */
export function curvePath(points: CurvePoints, steps = 100): string {
  const f = curveFunction(points)
  // 除了等距取样，控制点本身也取，挤在一起的点画得准
  const xs = [...Array.from({ length: steps + 1 }, (_, i) => i / steps), ...points.map((p) => p[0])].sort((a, b) => a - b)
  return xs.map((x, i) => `${i ? 'L' : 'M'}${(x * 100).toFixed(2)} ${((1 - f(x)) * 100).toFixed(2)}`).join('')
}
