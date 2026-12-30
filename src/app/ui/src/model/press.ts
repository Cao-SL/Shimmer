// 双击里的几次按下算同一个手势，合成一步撤销：第一下已经把值改到了鼠标的位置，双击再复位，
// 分开记的话要撤销两三次才回得去。

/** 两次按下隔多久、离多远以内算接着上一次（系统的双击间隔最长 0.9 秒） */
const NEAR_MS = 1000
const NEAR_PX = 8

export class PressChain {
  private last: { readonly id: string; readonly x: number; readonly y: number; readonly at: number } | null = null
  private readonly newId: () => string

  constructor(newId: () => string) {
    this.newId = newId
  }

  /** 按下：返回这一次用的合并键 */
  press(x: number, y: number, at: number): string {
    const l = this.last
    const id = l && at - l.at <= NEAR_MS && Math.hypot(x - l.x, y - l.y) <= NEAR_PX ? l.id : this.newId()
    this.last = { id, x, y, at }
    return id
  }

  /** 按着挪动：挪远了是拖动，下一次按下不再接着它 */
  move(x: number, y: number) {
    if (this.last && Math.hypot(x - this.last.x, y - this.last.y) > NEAR_PX) this.last = null
  }

  /** 双击时用的合并键：和刚才那几次按下相同 */
  current(): string | null {
    return this.last?.id ?? null
  }
}
