// node --test 运行。空壳页面里曝光滑块与通用操作接口之间的纯函数（CORE-20261216-01）。
// 登记表和文档取自契约目录里由代码生成的示例，不手写契约的形状。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import {
  commandFor,
  defaultOf,
  exposureOf,
  exposureSpec,
  formatValue,
  fromPosition,
  historyShortcut,
  kelvinToPosition,
  localized,
  positionToKelvin,
  sliderGroups,
  sliderKey,
  sliderRange,
  toPosition,
  valuesOf,
  withRawWhiteBalance,
} from '../src/edit.ts'

const contract = (rel) =>
  JSON.parse(readFileSync(new URL(`../../../../docs/03-规范/契约/示例/${rel}`, import.meta.url), 'utf8'))

// CORE-20261216-02：内核已有算法的操作取自内核源码里的 IMPLEMENTED（应用运行时由 shimmer_core::viewer::registry() 标出），
// 示例登记表是契约内置的那份，implemented 都是 false
const IMPLEMENTED = (() => {
  const src = readFileSync(new URL('../../../crates/shimmer-core/src/doc.rs', import.meta.url), 'utf8')
  const m = src.match(/pub const IMPLEMENTED: \[&str; \d+\] = \[([^\]]*)\]/)
  assert.ok(m, '内核的 IMPLEMENTED 没找到')
  return [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1])
})()

const kernelRegistry = () => {
  const r = contract('operation-registry.v1.1.json')
  for (const op of r.operations) op.implemented = IMPLEMENTED.includes(op.type)
  return r
}

const RAW = { asShotKelvin: 5200, asShotTint: 3.5, kelvin: [2000, 50000], tint: [-150, 150] }
const slider = (groups, op, param) => groups.flatMap((g) => g.sliders).find((s) => s.op === op && s.param === param)

const key = (k, mods = {}) => ({ key: k, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...mods })

test('曝光滑块的名称、范围、默认值取自登记表', () => {
  const spec = exposureSpec(contract('operation-registry.v1.1.json'))
  assert.ok(spec)
  assert.equal(localized(spec.label, 'zh-CN'), '曝光')
  assert.equal(localized(spec.label, 'en'), 'Exposure')
  assert.equal(spec.value.default, 0)
  assert.ok(spec.value.min <= spec.value.softMin && spec.value.softMin < spec.value.softMax)
  assert.ok(spec.value.softMax <= spec.value.max && spec.value.step > 0)
})

test('登记表里没有曝光时返回 undefined', () => {
  assert.equal(exposureSpec({ operations: [] }), undefined)
})

test('从文档取曝光：设置过的取文档里的值，没有设置或关闭时取默认值', () => {
  const doc = contract('edit-document/portrait.json')
  assert.equal(exposureOf(doc, 0), 0.35)
  const minimal = contract('edit-document/minimal.json')
  assert.equal(exposureOf(minimal, 0), 0)
  const off = structuredClone(doc)
  off.layers[0].content.operations.find((o) => o.type === 'adjust.tone').enabled = false
  assert.equal(exposureOf(off, 0), 0)
})

// CORE-20261225-02 起内核多了六种工具；最早的三种仍是这十个滑块
const FIRST = ['adjust.whiteBalance', 'adjust.tone', 'adjust.color']

test('按登记表生成滑块：内核已有算法的操作里的数字参数，按处理顺序', () => {
  const groups = sliderGroups(kernelRegistry())
  assert.deepEqual(
    groups.map((g) => g.op),
    // 曲线没有数字参数，不出滑块
    IMPLEMENTED.filter((t) => t !== 'adjust.curve'),
  )
  const first = groups.filter((g) => FIRST.includes(g.op))
  const names = first.flatMap((g) => g.sliders.map((s) => localized(s.label, 'zh-CN')))
  assert.deepEqual(names.slice().sort(), ['对比度', '曝光', '自然饱和度', '色温', '色调', '阴影', '饱和度', '高光', '黑色色阶', '白色色阶'].sort())
  assert.equal(names.length, 10)
  for (const s of groups.flatMap((g) => g.sliders)) {
    assert.equal(s.value.type, 'number', sliderKey(s))
    assert.ok(s.value.softMin < s.value.softMax && s.value.step > 0, sliderKey(s))
  }
  // 同一种调整里的滑块按登记表里参数的顺序
  const tone = groups.find((g) => g.op === 'adjust.tone').sliders.map((s) => s.param)
  const registered = kernelRegistry().operations.find((o) => o.type === 'adjust.tone').params.map((p) => p.name)
  assert.deepEqual(tone, registered)
})

test('没有算法的操作不出滑块；登记表加了新的数字参数会自动出现', () => {
  const r = kernelRegistry()
  assert.ok(r.operations.some((o) => !o.implemented), '示例登记表里还有没实现的操作')
  const all = sliderGroups(r).flatMap((g) => g.sliders)
  assert.ok(all.every((s) => IMPLEMENTED.includes(s.op)))
  assert.deepEqual(sliderGroups({ ...r, operations: r.operations.map((o) => ({ ...o, implemented: false })) }), [])
  const tone = r.operations.find((o) => o.type === 'adjust.tone')
  tone.params.push({ ...tone.params[0], name: 'clarity', label: { zh: '清晰度', en: 'Clarity' } })
  assert.ok(sliderGroups(r).flatMap((g) => g.sliders).some((s) => s.param === 'clarity'))
})

test('已成像的图：滑块值取自基础调整图层，修改写成 setOperation', () => {
  const groups = sliderGroups(kernelRegistry())
  const doc = contract('edit-document/portrait.json')
  const values = valuesOf(doc, groups, null)
  assert.equal(values['adjust.tone.exposure'], 0.35)
  assert.equal(Object.keys(values).filter((k) => FIRST.some((t) => k.startsWith(`${t}.`))).length, 10)
  assert.equal(Object.keys(values).length, groups.flatMap((g) => g.sliders).length)
  const minimal = valuesOf(contract('edit-document/minimal.json'), groups, null)
  for (const s of groups.flatMap((g) => g.sliders)) assert.equal(minimal[sliderKey(s)], s.value.default)
  const contrast = slider(groups, 'adjust.tone', 'contrast')
  assert.deepEqual(commandFor(contrast, { ...minimal, 'adjust.tone.contrast': 20 }, 'k1', null, undefined), {
    cmd: 'setOperation',
    layerId: 'base',
    type: 'adjust.tone',
    params: { contrast: 20 },
    coalesce: 'k1',
  })
  // 已成像的图的色温是相对值，同样写进调整图层
  const temp = slider(groups, 'adjust.whiteBalance', 'temperature')
  assert.deepEqual(sliderRange(temp, null), { min: temp.value.softMin, max: temp.value.softMax, step: temp.value.step })
  assert.equal(commandFor(temp, { 'adjust.whiteBalance.temperature': -30 }, 'k2', null, undefined).cmd, 'setOperation')
})

test('RAW：色温、色调是绝对值，写进冲洗设置，其余设置原样保留', () => {
  const groups = sliderGroups(kernelRegistry())
  const doc = contract('edit-document/minimal.json')
  const values = valuesOf(doc, groups, RAW)
  assert.equal(values['adjust.whiteBalance.temperature'], 5200)
  assert.equal(values['adjust.whiteBalance.tint'], 3.5)
  const temp = slider(groups, 'adjust.whiteBalance', 'temperature')
  const develop = { color: { profile: 'auto', whiteBalance: { mode: 'asShot' } }, lens: { enabled: true } }
  const cmd = commandFor(temp, { ...values, 'adjust.whiteBalance.temperature': 6504 }, 'k', RAW, develop)
  assert.equal(cmd.cmd, 'setDevelop')
  assert.deepEqual(cmd.develop, {
    color: { profile: 'auto', whiteBalance: { mode: 'custom', temperature: 6500, tint: 3.5 } },
    lens: { enabled: true },
  })
  assert.equal(cmd.coalesce, 'k')
  // 拖回拍摄值：写回"拍摄时的设置"
  const back = withRawWhiteBalance(cmd.develop, 5203, 3.5, RAW)
  assert.deepEqual(back.color.whiteBalance, { mode: 'asShot' })
  // 文档里是自定义白平衡时按文档取值
  const custom = structuredClone(doc)
  custom.develop = cmd.develop
  assert.equal(valuesOf(custom, groups, RAW)['adjust.whiteBalance.temperature'], 6500)
  // 夹在范围内
  assert.equal(withRawWhiteBalance(undefined, 90000, -400, RAW).color.whiteBalance.temperature, 50000)
  assert.equal(withRawWhiteBalance(undefined, 90000, -400, RAW).color.whiteBalance.tint, -150)
  // 其他调整仍写进调整图层
  const exposure = slider(groups, 'adjust.tone', 'exposure')
  assert.equal(commandFor(exposure, { 'adjust.tone.exposure': 1 }, 'k', RAW, develop).cmd, 'setOperation')
})

test('RAW 色温滑块按对数刻度，复位到拍摄值', () => {
  const groups = sliderGroups(kernelRegistry())
  const temp = slider(groups, 'adjust.whiteBalance', 'temperature')
  const tint = slider(groups, 'adjust.whiteBalance', 'tint')
  assert.deepEqual(sliderRange(temp, RAW), { min: 0, max: 1000, step: 1 })
  assert.deepEqual(sliderRange(tint, RAW), { min: -150, max: 150, step: tint.value.step })
  assert.equal(kelvinToPosition(2000, RAW.kelvin), 0)
  assert.equal(kelvinToPosition(50000, RAW.kelvin), 1000)
  assert.equal(positionToKelvin(0, RAW.kelvin), 2000)
  assert.equal(positionToKelvin(1000, RAW.kelvin), 50000)
  // 低色温一端更细：一半位置约 10000 K
  assert.equal(positionToKelvin(500, RAW.kelvin), 10000)
  for (const k of [2500, 5200, 6500, 15000]) {
    assert.ok(Math.abs(fromPosition(temp, toPosition(temp, k, RAW), RAW) - k) / k < 0.01, `${k}`)
  }
  assert.equal(defaultOf(temp, RAW), 5200)
  assert.equal(defaultOf(tint, RAW), 3.5)
  assert.equal(defaultOf(temp, null), temp.value.default)
  assert.equal(formatValue(temp, 5200, RAW), '5200 K')
})

test('数值显示：小数位随步长，正数带加号，不显示 -0', () => {
  const groups = sliderGroups(kernelRegistry())
  const exposure = slider(groups, 'adjust.tone', 'exposure')
  const contrast = slider(groups, 'adjust.tone', 'contrast')
  assert.equal(formatValue(exposure, 0.5, null), '+0.50')
  assert.equal(formatValue(exposure, -1.234, null), '-1.23')
  assert.equal(formatValue(exposure, -0.001, null), '0.00')
  assert.equal(formatValue(contrast, 20, null), '+20')
  assert.equal(formatValue(contrast, 0, null), '0')
})

test('Windows 的撤销重做快捷键', () => {
  assert.equal(historyShortcut(key('z', { ctrlKey: true }), false), 'undo')
  assert.equal(historyShortcut(key('y', { ctrlKey: true }), false), 'redo')
  assert.equal(historyShortcut(key('Z', { ctrlKey: true, shiftKey: true }), false), 'redo')
  assert.equal(historyShortcut(key('z'), false), undefined)
  assert.equal(historyShortcut(key('z', { metaKey: true }), false), undefined)
  assert.equal(historyShortcut(key('z', { ctrlKey: true, altKey: true }), false), undefined)
})

test('macOS 的撤销重做快捷键', () => {
  assert.equal(historyShortcut(key('z', { metaKey: true }), true), 'undo')
  assert.equal(historyShortcut(key('z', { metaKey: true, shiftKey: true }), true), 'redo')
  assert.equal(historyShortcut(key('y', { metaKey: true }), true), undefined)
  assert.equal(historyShortcut(key('z', { ctrlKey: true }), true), undefined)
})
