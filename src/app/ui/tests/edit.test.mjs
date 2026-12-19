// node --test 运行。空壳页面里曝光滑块与通用操作接口之间的纯函数（CORE-20261216-01）。
// 登记表和文档取自契约目录里由代码生成的示例，不手写契约的形状。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { exposureOf, exposureSpec, historyShortcut, localized } from '../src/edit.ts'

const contract = (rel) =>
  JSON.parse(readFileSync(new URL(`../../../../docs/03-规范/契约/示例/${rel}`, import.meta.url), 'utf8'))

const key = (k, mods = {}) => ({ key: k, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...mods })

test('曝光滑块的名称、范围、默认值取自登记表', () => {
  const spec = exposureSpec(contract('operation-registry.v1.0.json'))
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
