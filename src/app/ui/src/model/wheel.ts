// 色轮上的位置和（色相、浓度）的换算：右边是红（0 度），逆时针增大，离中心越远越浓。与 token 里的 --wheel-conic 对应。

export interface Tint {
  /** 0～360 */
  readonly hue: number
  /** 0～100 */
  readonly saturation: number
}

/** (dx, dy) 是离中心的距离除以半径，dy 向下为正。中心处保留原来的色相 */
export function tintAt(dx: number, dy: number, keepHue: number): Tint {
  const r = Math.min(1, Math.hypot(dx, dy))
  const saturation = Math.round(r * 100)
  if (saturation === 0) return { hue: keepHue, saturation }
  return { hue: Math.round(((Math.atan2(-dy, dx) * 180) / Math.PI + 360) % 360) % 360, saturation }
}

/** 反过来：离中心的距离（除以半径） */
export function tintPosition(t: Tint): { readonly x: number; readonly y: number } {
  const a = (t.hue * Math.PI) / 180
  const r = Math.min(100, Math.max(0, t.saturation)) / 100
  return { x: Math.cos(a) * r, y: -Math.sin(a) * r }
}

/** 方向键：左右改色相（绕一圈），上下改浓度 */
export function tintKey(t: Tint, key: string, big: boolean): Tint | null {
  const step = big ? 10 : 1
  const turn = (d: number) => ({ ...t, hue: (((t.hue + d) % 360) + 360) % 360 })
  const fade = (d: number) => ({ ...t, saturation: Math.min(100, Math.max(0, t.saturation + d)) })
  if (key === 'ArrowLeft') return turn(-step)
  if (key === 'ArrowRight') return turn(step)
  if (key === 'ArrowUp') return fade(step)
  if (key === 'ArrowDown') return fade(-step)
  return null
}
