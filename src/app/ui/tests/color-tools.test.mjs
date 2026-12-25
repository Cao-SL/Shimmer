// 第二批调色工具的界面模型（CORE-20261225-02）：曲线的插值和点的增删挪、色轮的换算、分组的默认收起、
// 记录里的摘要、复位，以及一次拖动一步撤销。
import assert from 'node:assert/strict'
import test from 'node:test'
import { AppModel } from '../src/model/app.ts'
import { EditorModel } from '../src/model/editor.ts'
import { addInWidestGap, addPoint, curveFunction, curvePath, MIN_GAP, movePoint, removePoint, samePoints } from '../src/model/curve.ts'
import { changedParams, defaultParams, isGroupOpen, opCurve, toggleGroup } from '../src/model/params.ts'
import { PressChain } from '../src/model/press.ts'
import { tintAt, tintKey, tintPosition } from '../src/model/wheel.ts'
import { FakeBackend } from '../src/backend/fake/index.ts'
import { FAKE_REGISTRY } from '../src/backend/fake/registry.ts'

const spec = (type) => FAKE_REGISTRY.operations.find((o) => o.type === type)
const FIXED = [[0.05,0.018654545455],[0.1,0.043963636364],[0.25,0.15],[0.4,0.353444055944],[0.5,0.539048451548],[0.6,0.720157342657],[0.8,0.929122344322],[0.95,0.993280586081]]
const FIXED_BEND = [[0,0.8],[0.2,0.5515625],[0.35,0.2931640625],[0.5,0.2],[0.7,0.2875],[0.85,0.4966796875],[1,0.6]]
const LINE = [[0, 0], [1, 1]]

// 和内核的测试 `曲线插值的固定数值` 是同一组数：界面上画的线就是照片上用的那条
test('曲线插值和内核一致', () => {
  const f = curveFunction([[0, 0], [0.25, 0.15], [0.75, 0.9], [1, 1]])
  for (const [x, y] of FIXED) assert.ok(Math.abs(f(x) - y) < 1e-9, `${x}: ${f(x)} ${y}`)
  const g = curveFunction([[0.1, 0.8], [0.5, 0.2], [0.9, 0.6]])
  for (const [x, y] of FIXED_BEND) assert.ok(Math.abs(g(x) - y) < 1e-9, `${x}: ${g(x)} ${y}`)
  assert.equal(curveFunction(LINE)(0.37), 0.37)
})

test('曲线加点：按横坐标插进去，太近、到上限时不加', () => {
  assert.deepEqual(addPoint(LINE, 0.5, 0.7, 16), { points: [[0, 0], [0.5, 0.7], [1, 1]], index: 1 })
  assert.equal(addPoint(LINE, MIN_GAP / 2, 0.7, 16), null)
  assert.equal(addPoint(LINE, 0.5, 0.7, 2), null)
  assert.deepEqual(addPoint(LINE, 0.5, 3, 16).points[1], [0.5, 1], '纵坐标截在 0～1')
  // 键盘加点落在曲线上
  assert.deepEqual(addInWidestGap([[0, 0], [0.2, 0.2], [1, 1]], 16), { points: [[0, 0], [0.2, 0.2], [0.6, 0.6], [1, 1]], index: 2 })
  let points = LINE
  for (let i = 0; i < 30; i++) points = addInWidestGap(points, 16)?.points ?? points
  assert.equal(points.length, 16)
  assert.ok(points.every((p, i) => i === 0 || p[0] > points[i - 1][0]))
})

test('曲线挪点不越过邻居，首尾两个点删不掉', () => {
  const p = [[0, 0], [0.5, 0.5], [1, 1]]
  assert.deepEqual(movePoint(p, 1, 2, -1)[1], [1 - MIN_GAP, 0])
  assert.deepEqual(movePoint(p, 1, -2, 0.25)[1], [MIN_GAP, 0.25])
  assert.deepEqual(movePoint(p, 0, 0.2, 0.1)[0], [0.2, 0.1])
  assert.deepEqual(removePoint(p, 1), LINE)
  for (const i of [-1, 0, 2, 3]) assert.equal(removePoint(p, i), null, `第 ${i} 个`)
  assert.equal(removePoint(LINE, 0), null)
  assert.equal(removePoint(LINE, 1), null)
  assert.ok(samePoints(p, structuredClone(p)) && !samePoints(p, LINE))
  assert.match(curvePath(LINE), /^M0\.00 100\.00L.*L100\.00 0\.00$/)
})

test('色轮：位置和色相、浓度互换，方向键', () => {
  assert.deepEqual(tintAt(1, 0, 0), { hue: 0, saturation: 100 })
  assert.deepEqual(tintAt(0, -0.5, 0), { hue: 90, saturation: 50 }, '上边是 90 度')
  assert.deepEqual(tintAt(0, 0, 210), { hue: 210, saturation: 0 }, '正中心保留原来的色相')
  assert.deepEqual(tintAt(5, 5, 0), { hue: 315, saturation: 100 })
  for (const hue of [0, 37, 120, 240, 359]) {
    const p = tintPosition({ hue, saturation: 60 })
    assert.deepEqual(tintAt(p.x, p.y, 0), { hue, saturation: 60 })
  }
  assert.deepEqual(tintKey({ hue: 0, saturation: 5 }, 'ArrowLeft', false), { hue: 359, saturation: 5 })
  assert.deepEqual(tintKey({ hue: 0, saturation: 5 }, 'ArrowDown', true), { hue: 0, saturation: 0 })
  assert.equal(tintKey({ hue: 0, saturation: 5 }, 'Tab', false), null)
})

test('新加的六组默认收起，原来三组默认展开；开关各记各的', () => {
  const all = FAKE_REGISTRY.operations.filter((o) => o.implemented).map((o) => o.type)
  assert.deepEqual(all.filter((t) => isGroupOpen([], t)), ['adjust.whiteBalance', 'adjust.tone', 'adjust.color'])
  for (const t of all) {
    const once = toggleGroup([], t)
    assert.equal(isGroupOpen(once, t), !isGroupOpen([], t))
    assert.deepEqual(toggleGroup(once, t), [])
  }
  // 以前的设置照旧有效
  assert.equal(isGroupOpen(['adjust.tone'], 'adjust.tone'), false)
})

test('改动摘要和复位认得曲线', () => {
  const s = spec('adjust.curve')
  const op = { id: 'op1', type: 'adjust.curve', params: { rgb: [[0, 0], [0.5, 0.7], [1, 1]], red: [[0, 0], [1, 1]] } }
  const changed = changedParams(op, s)
  assert.deepEqual(changed.map((c) => [c.param.name, c.points.length]), [['rgb', 3]])
  assert.deepEqual(defaultParams(s), { rgb: LINE, red: LINE, green: LINE, blue: LINE })
  assert.deepEqual(opCurve(undefined, s.params[0]), LINE)
  assert.deepEqual(changedParams({ ...op, params: defaultParams(s) }, s), [])
  assert.equal(defaultParams(spec('adjust.colorGrading')).blending, 50)
})

const open = async () => {
  const backend = new FakeBackend({ latency: 0 })
  const app = new AppModel(backend)
  await app.init()
  await app.openProject('p-weekend')
  for (let i = 0; i < 400 && app.state.project?.scan !== 'done'; i++) await new Promise((r) => setTimeout(r, 0))
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w3', 'v1')
  assert.equal(ed.state.status, 'ready')
  return { app, ed }
}
const ops = (ed) => ed.state.doc.document.layers[0].content.operations
const opOf = (ed, type) => ops(ed).find((o) => o.type === type)

test('拖一次曲线上的点、拖一次色轮，撤销各是一步；停用、复位、删除后记录相符', async () => {
  const { app, ed } = await open()
  // 按下加点，接着拖
  for (const y of [0.5, 0.6, 0.7]) ed.setParams('base', 'adjust.curve', { rgb: [[0, 0], [0.5, y], [1, 1]] }, 'g1')
  await ed.idle()
  for (const hue of [10, 40, 200]) ed.setParams('base', 'adjust.colorGrading', { shadowsHue: hue, shadowsSaturation: 50 }, 'g2')
  await ed.idle()
  assert.deepEqual(opOf(ed, 'adjust.curve').params.rgb[1], [0.5, 0.7])
  assert.deepEqual([opOf(ed, 'adjust.colorGrading').params.shadowsHue, opOf(ed, 'adjust.colorGrading').params.shadowsSaturation], [200, 50])
  ed.undo()
  await ed.idle()
  assert.equal(opOf(ed, 'adjust.colorGrading'), undefined, '色轮一步撤销')
  assert.deepEqual(opOf(ed, 'adjust.curve').params.rgb[1], [0.5, 0.7])
  ed.undo()
  await ed.idle()
  assert.equal(opOf(ed, 'adjust.curve'), undefined, '曲线一步撤销')

  const sample = {
    'adjust.calibration': { redHue: 30 },
    'adjust.curve': { red: [[0, 0.1], [1, 0.9]] },
    'adjust.hsl': { hueBlue: -40 },
    'adjust.blackWhite': { amount: 100 },
    'adjust.colorGrading': { highlightsHue: 40, highlightsSaturation: 60 },
    'adjust.grain': { amount: 30 },
  }
  for (const [type, params] of Object.entries(sample)) {
    ed.setParams('base', type, params)
    await ed.idle()
    const s = spec(type)
    assert.equal(changedParams(opOf(ed, type), s).length, Object.keys(params).length, type)
    ed.setOpEnabled('base', opOf(ed, type), false)
    await ed.idle()
    assert.equal(opOf(ed, type).enabled, false, type)
    ed.setOpEnabled('base', opOf(ed, type), true)
    ed.resetOp('base', opOf(ed, type))
    await ed.idle()
    assert.deepEqual(changedParams(opOf(ed, type), s), [], type)
    ed.removeOp('base', opOf(ed, type))
    await ed.idle()
    assert.equal(opOf(ed, type), undefined, type)
  }
  app.dispose()
})

test('双击色轮复位只有一步撤销；挪远了、隔久了的按下各算各的', async () => {
  const { app, ed } = await open()
  let n = 0
  const chain = new PressChain(() => `c${++n}`)
  const set = (hue, saturation, gesture) => ed.setParams('base', 'adjust.colorGrading', { shadowsHue: hue, shadowsSaturation: saturation }, gesture)
  const shown = () => {
    const p = opOf(ed, 'adjust.colorGrading')?.params
    return p && [p.shadowsHue, p.shadowsSaturation]
  }
  set(200, 50, 'before')
  await ed.idle()
  // 第一下跳到鼠标处，第二下手抖了一个像素又改一次，然后双击复位
  set(315, 57, chain.press(100, 100, 0))
  set(316, 57, chain.press(101, 100, 180))
  set(0, 0, chain.current())
  await ed.idle()
  assert.deepEqual(shown(), [0, 0])
  ed.undo()
  await ed.idle()
  assert.deepEqual(shown(), [200, 50], '撤销一次就回到双击之前')

  const a = chain.press(10, 10, 5000)
  assert.notEqual(chain.press(40, 10, 5100), a, '离得远')
  const b = chain.press(40, 10, 5200)
  assert.notEqual(chain.press(40, 10, 6300), b, '隔得久')
  const c = chain.press(40, 10, 6400)
  chain.move(44, 10)
  assert.equal(chain.current(), c)
  chain.move(60, 10)
  assert.notEqual(chain.press(40, 10, 6500), c, '中间拖动过')
  app.dispose()
})

test('假数据的画面对六种工具都有反应，默认值没有反应', async () => {
  const { app, ed } = await open()
  const shot = async () => (await ed.preview({ x: 0, y: 0, width: 1, height: 1 }, 48, 32, 'all')).pixels
  const before = await shot()
  for (const [type, params] of [
    ['adjust.calibration', { shadowTint: 100, blueSaturation: 100 }],
    ['adjust.curve', { rgb: [[0, 0.3], [1, 1]] }],
    ['adjust.hsl', Object.fromEntries(spec('adjust.hsl').params.filter((p) => p.name.startsWith('sat')).map((p) => [p.name, -100]))],
    ['adjust.blackWhite', { amount: 100 }],
    ['adjust.colorGrading', { globalHue: 200, globalSaturation: 100 }],
    ['adjust.grain', { amount: 100 }],
  ]) {
    ed.setParams('base', type, defaultParams(spec(type)))
    await ed.idle()
    assert.deepEqual(await shot(), before, `${type} 默认值`)
    ed.setParams('base', type, params)
    await ed.idle()
    assert.notDeepEqual(await shot(), before, type)
    ed.removeOp('base', opOf(ed, type))
    await ed.idle()
  }
  app.dispose()
})
