// 直方图的纵轴。纯函数，node --test 直接测。
//
// 真实照片里常有很窄的一堆：过曝的天空、纯色背景挤在相邻几格，每格的像素数是别处的几十倍。
// 拿最高的一格做满刻度，其余部分就贴着底线看不见。所以：
// - 满刻度取"大多数格子的高度"的几倍（第 90 百分位 × 4），不取最高一格；超出的画到顶为止；
// - 高度按平方根画，矮的部分抬起来一些；谁高谁低的顺序不变。
// 首尾两格（全黑、全白）常常最高，算刻度时不看它们，照样画出来。
import type { Histogram } from '../contract/shimmer-contract.ts'

const QUANTILE = 0.9
const HEADROOM = 4

/** 画到满高的像素数 */
export function histogramCeiling(h: Pick<Histogram, 'luminance' | 'red' | 'green' | 'blue'>): number {
  const inner = [h.luminance, h.red, h.green, h.blue].flatMap((bins) => bins.slice(1, -1)).filter((v) => v > 0)
  if (!inner.length) return 1
  inner.sort((a, b) => a - b)
  return Math.min(inner[inner.length - 1]!, inner[Math.floor((inner.length - 1) * QUANTILE)]! * HEADROOM)
}

/** 一格画多高，0～1 */
export const histogramHeight = (count: number, ceiling: number): number => Math.sqrt(Math.min(1, count / ceiling))
