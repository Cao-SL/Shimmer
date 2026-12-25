// 远程调试的界面（只在测试版）：文字、状态模型
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { LOCALES } from '../src/locale.ts'
import { RemoteModel } from '../src/remote/model.ts'
import { EVENTS, OUTCOMES } from '../src/remote/types.ts'

const load = (l) => JSON.parse(readFileSync(new URL(`../locales/remote.${l}.json`, import.meta.url), 'utf8'))
const vars = (s) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort()

test('两种语言的键和占位符相同，每种审计事件和结果都有文字', () => {
  const [a, b] = LOCALES.map(load)
  assert.deepEqual(Object.keys(a).sort(), Object.keys(b).sort())
  for (const k of Object.keys(a)) {
    assert.ok(a[k].trim() && b[k].trim(), k)
    assert.deepEqual(vars(a[k]), vars(b[k]), k)
  }
  for (const e of EVENTS) assert.ok(a[`event.${e}`], e)
  for (const o of OUTCOMES) assert.ok(a[`outcome.${o}`], o)
})

const view = (open) => ({ open: open ? { connected: [] } : null, clients: [], defaultPort: 1 })

test('没打开时不轮询，打开后每秒问一次，关掉就停', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  let asked = 0
  let open = false
  const api = { state: async () => (asked++, view(open)), open: async () => view((open = true)), close: async () => view((open = false)) }
  const m = new RemoteModel(api)
  const settle = async () => {
    for (let i = 0; i < 5; i++) await Promise.resolve()
  }
  await m.load()
  t.mock.timers.tick(10_000)
  await settle()
  assert.equal(asked, 1, '没打开时只问了启动时那一次')
  await m.run((a) => a.open())
  for (let i = 0; i < 3; i++) {
    t.mock.timers.tick(1000)
    await settle()
  }
  assert.equal(asked, 4)
  await m.run((a) => a.close())
  t.mock.timers.tick(10_000)
  await settle()
  assert.equal(asked, 4)
})

test('出错时留下原因，状态不变，还能再试', async () => {
  const m = new RemoteModel({ state: async () => view(false), open: async () => Promise.reject(new Error('端口被占用')) })
  await m.load()
  await m.run((a) => a.open())
  assert.equal(m.store.get().error, '端口被占用')
  assert.equal(m.store.get().view.open, null)
  assert.equal(m.store.get().busy, false)
})
