// 画布缩放（model/zoom.ts）、直方图纵轴（model/histogram.ts）、筛选后换照片（model/grid.ts）的计算
import assert from 'node:assert/strict'
import test from 'node:test'
import { filterSort, neighborPhoto } from '../src/model/grid.ts'
import { histogramCeiling, histogramHeight } from '../src/model/histogram.ts'
import { DEFAULT_SETTINGS } from '../src/model/settings.ts'
import { ZOOM_STEPS, computeGeometry, fitScale, nextStep, zoomAt } from '../src/model/zoom.ts'

// ---------- 缩放 ----------

const frame = (o = {}) => ({ srcW: 6000, srcH: 4000, hostW: 900, hostH: 640, dpr: 1, ...o })

test('放大缩小：从现在的比例找下一档，不在档位上也一样；到头了没有下一档', () => {
  assert.equal(nextStep(0.143, 1), 0.25)
  assert.equal(nextStep(0.143, -1), 0.125)
  assert.equal(nextStep(0.5, 1), 2 / 3)
  assert.equal(nextStep(0.5, -1), 1 / 3)
  assert.equal(nextStep(4, 1), null)
  assert.equal(nextStep(0.05, -1), null)
  // 小图适合窗口时已经比 25% 大：放大不能变小
  const small = fitScale(frame({ srcW: 900, srcH: 600 }), 20)
  assert.ok(small > 0.9 && nextStep(small, 1) > small && nextStep(small, -1) < small)
  // 比最大一档还大（很小的图铺满大窗口）
  assert.equal(nextStep(6, 1), null)
  assert.equal(nextStep(6, -1), 4)
})

/** 画布上一点下面是原图的哪一点 */
const under = (v, x, y, f) => {
  const g = computeGeometry(v, f)
  return [g.region.x + ((x - g.offX) / g.cssW) * g.region.width, g.region.y + ((y - g.offY) / g.cssH) * g.region.height]
}

test('以一点为中心缩放：那一点下面的原图不动', () => {
  for (const f of [frame(), frame({ dpr: 1.5 }), frame({ srcW: 4000, srcH: 6000 })]) {
    let v = { scale: 0.5, cx: 0.4, cy: 0.6 }
    for (const [x, y] of [[450, 320], [100, 80], [860, 600]])
      for (const scale of [1, 2, 4, 1, 2 / 3]) {
        const before = under(v, x, y, f)
        const next = { scale, ...zoomAt(v, scale, x, y, f) }
        const after = under(next, x, y, f)
        const g = computeGeometry(next, f)
        // 碰到原图边缘时视野不能超出去，只检查没有碰到的方向
        const free = [g.region.x > 1e-9 && g.region.x + g.region.width < 1 - 1e-9, g.region.y > 1e-9 && g.region.y + g.region.height < 1 - 1e-9]
        for (const i of [0, 1]) if (free[i]) assert.ok(Math.abs(after[i] - before[i]) < 2 / 1000, JSON.stringify({ f, x, y, scale, before, after }))
        v = next
      }
  }
})

test('以一点为中心缩放：视野不超出原图；整张都看得见时居中', () => {
  const f = frame()
  const fit = { scale: fitScale(f, 20), cx: 0.5, cy: 0.5 }
  assert.deepEqual(zoomAt(fit, 0.05, 10, 10, f), { cx: 0.5, cy: 0.5 })
  for (const [x, y] of [[0, 0], [899, 639]]) {
    const g = computeGeometry({ scale: 1, ...zoomAt(fit, 1, x, y, f) }, f)
    assert.ok(g.region.x >= -1e-9 && g.region.y >= -1e-9 && g.region.x + g.region.width <= 1 + 1e-9 && g.region.y + g.region.height <= 1 + 1e-9)
  }
  // 画布还没量到大小时不出错
  assert.deepEqual(zoomAt({ scale: 1, cx: 0.5, cy: 0.5 }, 2, 0, 0, frame({ hostW: 0, hostH: 0 })), { cx: 0.5, cy: 0.5 })
  assert.deepEqual([...ZOOM_STEPS].sort((a, b) => a - b), [...ZOOM_STEPS])
})

// ---------- 直方图 ----------

const hist = (f) => {
  const bins = Array.from({ length: 256 }, (_, i) => Math.round(f(i)))
  return { bins: 256, luminance: bins, red: bins, green: bins, blue: bins }
}
const bump = (i, at, width, height) => height * Math.exp(-(((i - at) / width) ** 2))

test('直方图：高光堆在相邻几格时，其余部分仍然看得见，堆积处仍然最高', () => {
  // 过曝的天空：半数像素挤在右端相邻六格，其余平缓分布
  const h = hist((i) => (i >= 249 && i < 255 ? 80000 : bump(i, 110, 60, 3000)))
  const c = histogramCeiling(h)
  const at = (i) => histogramHeight(h.luminance[i], c)
  assert.ok(3000 / 80000 < 0.04, '按最高一格做刻度时，中间调最高只有不到 4%')
  assert.ok(at(110) > 0.3, `中间调最高处 ${at(110)}`)
  assert.ok(at(60) > 0.15, `中间调边上 ${at(60)}`)
  assert.equal(at(251), 1)
})

test('直方图：平缓的分布照样用满高度；高低先后不变；不超过满高', () => {
  const h = hist((i) => bump(i, 128, 50, 5000))
  const c = histogramCeiling(h)
  assert.equal(c, 5000)
  const heights = h.luminance.map((v) => histogramHeight(v, c))
  for (let i = 1; i <= 128; i++) assert.ok(heights[i] >= heights[i - 1])
  assert.ok(Math.max(...heights) <= 1)
})

test('直方图：全黑全白的两端不影响刻度；纯色和空的也不出错', () => {
  const mid = (i) => bump(i, 128, 50, 1000)
  assert.equal(histogramCeiling(hist((i) => (i === 0 || i === 255 ? 1e7 : mid(i)))), histogramCeiling(hist(mid)))
  const solid = hist((i) => (i === 90 ? 1e6 : 0))
  assert.equal(histogramHeight(solid.red[90], histogramCeiling(solid)), 1)
  assert.equal(histogramHeight(0, histogramCeiling(hist(() => 0))), 0)
})

// ---------- 筛选后换照片 ----------

const photo = (n, o = {}) => ({ id: `p${n}`, fileName: `p${n}.jpg`, kind: 'photo', rating: 3, flag: 'none', captureTime: null, ...o })

test('当前照片被筛掉后：上一张、下一张从它原来的位置往前后找', () => {
  const prefs = { ...DEFAULT_SETTINGS.grid, minRating: 3 }
  const photos = [photo(10), photo(1), photo(2, { rating: 0 }), photo(3, { rating: 1 }), photo(4, { rating: 0 }), photo(5)]
  const strip = filterSort(photos, prefs)
  assert.deepEqual(strip.map((p) => p.id), ['p1', 'p5', 'p10'])
  const go = (id, d) => neighborPhoto(photos, prefs, strip, id, d)?.id
  assert.equal(go('p3', 1), 'p5')
  assert.equal(go('p3', -1), 'p1')
  // 没被筛掉的照旧；到头了没有
  assert.equal(go('p5', 1), 'p10')
  assert.equal(go('p5', -1), 'p1')
  assert.equal(go('p10', 1), undefined)
  assert.equal(go('p1', -1), undefined)
  // 全被筛掉、不在列表里
  assert.equal(neighborPhoto(photos, prefs, [], 'p3', 1), undefined)
  assert.equal(go('没有', 1), undefined)
})

test('按拍摄时间排时也从原来的位置找', () => {
  const prefs = { ...DEFAULT_SETTINGS.grid, sort: 'time', flag: 'pick' }
  const at = (h) => `2026-10-01T0${h}:00:00`
  const photos = [photo(1, { captureTime: at(3), flag: 'pick' }), photo(2, { captureTime: at(2) }), photo(3, { captureTime: at(1), flag: 'pick' })]
  const strip = filterSort(photos, prefs)
  assert.equal(neighborPhoto(photos, prefs, strip, 'p2', 1).id, 'p1')
  assert.equal(neighborPhoto(photos, prefs, strip, 'p2', -1).id, 'p3')
})
