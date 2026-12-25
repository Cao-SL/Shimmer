// 假数据层的行为：按契约的命令和回复（通用操作接口）校验、合并键、撤销重做、只读、不认识的内容、
// 错误注入、分批扫描。和契约示例对得上（同一串命令得到同样的回复和文档），保证 2b 换成真实内核时界面不用改。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { emptyDocument, FakeDocEngine } from '../src/backend/fake/engine.ts'
import { FAKE_IMPLEMENTED, FAKE_REGISTRY } from '../src/backend/fake/registry.ts'
import { FakeBackend, FAULT_TARGETS } from '../src/backend/fake/index.ts'

const example = (path) => JSON.parse(readFileSync(new URL(`../../../../docs/03-规范/契约/示例/${path}`, import.meta.url), 'utf8'))

const engine = (doc = emptyDocument()) => new FakeDocEngine(FAKE_REGISTRY, doc)
const okResult = (reply) => {
  assert.equal(reply.ok, true, JSON.stringify(reply.error))
  return reply.result
}
const failCode = (reply) => {
  assert.equal(reply.ok, false)
  return reply.error.code
}
const doc = (e) => okResult(e.handle({ cmd: 'getDocument' })).document
const tone = (d) => d.layers[0].content.operations.find((o) => o.type === 'adjust.tone')
const setExposure = (e, v, coalesce) =>
  e.handle({ cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', params: { exposure: v }, ...(coalesce ? { coalesce } : {}) })
const steps = (e) => okResult(e.handle({ cmd: 'getHistory' })).history.entries.length

// 错误说明是给开发者看的默认文字，内核和假数据层不必一字不差；其余字段要相同
const comparable = (reply) => {
  if (!reply.ok) return { ...reply, error: { ...reply.error, message: undefined } }
  const w = reply.result.warnings
  return w ? { ...reply, result: { ...reply.result, warnings: w.map((x) => ({ ...x, message: undefined })) } } : reply
}

test('登记表：从契约示例原样摘出，只改了"有没有算法"', () => {
  const real = example('operation-registry.v1.1.json')
  const { operations, ...rest } = FAKE_REGISTRY
  const { operations: realOps, ...realRest } = real
  assert.deepEqual(rest, realRest)
  for (const op of operations) {
    const r = realOps.find((x) => x.type === op.type)
    assert.ok(r, `${op.type} 在真实登记表里没有`)
    assert.deepEqual({ ...op, implemented: undefined }, { ...r, implemented: undefined }, op.type)
    assert.equal(op.implemented, FAKE_IMPLEMENTED.includes(op.type))
  }
})

test('新文档和契约示例 minimal.json 相同', () => {
  assert.deepEqual(emptyDocument(), example('edit-document/minimal.json'))
})

test('契约示例的一串命令：回复、历史和最后的文档都和内核一致', () => {
  const commands = example('operation-interface/basic-session.commands.json')
  const replies = example('operation-interface/basic-session.replies.json')
  const e = engine()
  commands.forEach((c, i) => {
    const got = comparable(JSON.parse(JSON.stringify(e.handle(c))))
    assert.deepEqual(got, comparable(replies[i]), `第 ${i + 1} 条 ${c.cmd}`)
  })
  assert.deepEqual(doc(e), example('operation-interface/basic-session.document.json'))
})

test('多余或拼错的字段被拒绝；coalesce 只能放在顶层的修改命令上', () => {
  const e = engine()
  assert.equal(failCode(e.handle({ cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', parms: {} })), 'invalidCommand')
  assert.equal(failCode(e.handle({ cmd: 'getDocument', coalesce: 'x' })), 'invalidCommand')
  assert.equal(failCode(e.handle({ cmd: 'nope' })), 'invalidCommand')
  const sub = { cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', params: { exposure: 1 }, coalesce: 'x' }
  assert.equal(failCode(e.handle({ cmd: 'batch', commands: [sub] })), 'invalidCommand')
  assert.equal(okResult(setExposure(e, 1, 'x')).changed, true)
})

test('超出硬范围拒绝且文档不变，超出建议范围给提示，设成一样的值不进历史', () => {
  const e = engine()
  const before = doc(e)
  const r = setExposure(e, 11)
  assert.equal(failCode(r), 'paramOutOfRange')
  assert.equal(r.error.field, 'params.exposure')
  assert.deepEqual(r.error.args, { min: -10, max: 10, value: 11 })
  assert.deepEqual(doc(e), before)
  const w = okResult(setExposure(e, 7))
  assert.equal(w.warnings[0].code, 'outsideSuggestedRange')
  assert.equal(w.warnings[0].field, 'params.exposure')
  const same = okResult(setExposure(e, 7))
  assert.equal(same.changed, false)
  assert.equal(steps(e), 1)
})

test('合并键：同键连续修改算一步，撤销一次回到拖动前', () => {
  const e = engine()
  setExposure(e, 0.5)
  for (const v of [1, 1.5, 2]) setExposure(e, v, 'drag-1')
  assert.equal(steps(e), 2)
  okResult(e.handle({ cmd: 'undo' }))
  assert.equal(tone(doc(e)).params.exposure, 0.5)
  okResult(e.handle({ cmd: 'redo' }))
  assert.equal(tone(doc(e)).params.exposure, 2)
})

test('合并键：中间有别的修改、撤销重做之后不再合并；读取和失败的命令不打断', () => {
  const e = engine()
  setExposure(e, 1, 'k')
  e.handle({ cmd: 'setLayer', layerId: 'base', enabled: true })
  setExposure(e, 1.5, 'k')
  assert.equal(steps(e), 2, '没有改变文档的别的修改也算中间有别的命令')

  const u = engine()
  setExposure(u, 1, 'k')
  u.handle({ cmd: 'undo' })
  u.handle({ cmd: 'redo' })
  setExposure(u, 1.5, 'k')
  assert.equal(steps(u), 2)

  const r = engine()
  setExposure(r, 1, 'k')
  r.handle({ cmd: 'getDocument' })
  r.handle({ cmd: 'getHistory' })
  assert.equal(failCode(setExposure(r, 99)), 'paramOutOfRange')
  setExposure(r, 1.5, 'k')
  assert.equal(steps(r), 1)
})

test('合并键：拖回起点时这一步从历史里拿掉', () => {
  const e = engine()
  setExposure(e, 0.5)
  setExposure(e, 1, 'k')
  const back = okResult(setExposure(e, 0.5, 'k'))
  assert.equal(back.changed, true)
  assert.equal(steps(e), 1)
  setExposure(e, 0.8, 'k')
  assert.equal(steps(e), 2)
})

test('批量命令要么整体成功，要么文档不变；基础图层的限制；没有算法的操作照样按登记表校验', () => {
  const e = engine()
  const before = doc(e)
  const r = e.handle({
    cmd: 'batch',
    commands: [
      { cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', params: { exposure: 1 } },
      { cmd: 'removeLayer', layerId: 'base' },
    ],
  })
  assert.equal(failCode(r), 'baseLayerLocked')
  assert.equal(r.error.field, 'commands[1].layerId')
  assert.deepEqual(doc(e), before)
  assert.equal(failCode(e.handle({ cmd: 'setLayer', layerId: 'base', opacity: 0.5 })), 'baseLayerLocked')
  assert.equal(failCode(e.handle({ cmd: 'setOperation', layerId: 'base', type: 'retouch.heal' })), 'operationNotAllowed')
  assert.equal(failCode(e.handle({ cmd: 'setOperation', layerId: 'base', type: 'adjust.nope' })), 'unknownOperationType')
  assert.equal(failCode(e.handle({ cmd: 'setOperation', layerId: 'nope', type: 'adjust.tone' })), 'unknownLayer')
  assert.equal(failCode(e.handle({ cmd: 'undo' })), 'nothingToUndo')
  assert.equal(okResult(e.handle({ cmd: 'setOperation', layerId: 'base', type: 'adjust.detail' })).changed, true)
})

test('来自更新版本的文档只读；不认识的内容原样保留、列在 unknown 里、只能删除', async () => {
  const b = new FakeBackend({ latency: 0 })
  await new Promise((resolve) => b.project.scan('p-weekend', (ev) => ev.kind === 'done' && resolve()))
  const w4 = { photoId: 'w4', variantId: 'v1' }
  const ro = okResult(await b.core.execute({ cmd: 'getDocument' }, w4))
  assert.deepEqual(ro.access.mode, 'readOnly')
  assert.equal(ro.access.reason, 'newerVersion')
  assert.equal(okResult(await b.core.execute({ cmd: 'getHistory' }, w4)).history.canUndo, false)
  assert.equal(failCode(await b.core.execute({ cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', params: { exposure: 1 } }, w4)), 'readOnly')

  const w5 = { photoId: 'w5', variantId: 'v1' }
  const d = okResult(await b.core.execute({ cmd: 'getDocument' }, w5))
  assert.deepEqual(
    d.unknown.map((u) => `${u.what}:${u.opId}:${u.name}`),
    ['operationVersion:op2:adjust.color', 'operationType:op3:adjust.filmEmulation'],
  )
  // 不认识的不能改（连开关也不行），可以删
  assert.equal(failCode(await b.core.execute({ cmd: 'setOperation', layerId: 'base', type: 'adjust.filmEmulation', opId: 'op3', enabled: false }, w5)), 'operationNotAllowed')
  assert.equal(failCode(await b.core.execute({ cmd: 'setOperation', layerId: 'base', type: 'adjust.color', opId: 'op2', params: { vibrance: 1 } }, w5)), 'operationNotAllowed')
  okResult(await b.core.execute({ cmd: 'removeOperation', layerId: 'base', opId: 'op3' }, w5))
  const after = okResult(await b.core.execute({ cmd: 'getDocument' }, w5))
  assert.deepEqual(after.unknown.map((u) => u.opId), ['op2'])
  assert.equal(after.document.layers[0].content.operations[1].params.grain, 4, '不认识的参数原样保留')
})

test('预览随曝光变化，看原图时不受影响；直方图走 measure', async () => {
  const b = new FakeBackend({ latency: 0 })
  await new Promise((resolve) => b.project.scan('p-weekend', (ev) => ev.kind === 'done' && resolve()))
  const ref = { photoId: 'w1', variantId: 'v1' }
  const view = (layers) => b.view.preview(ref, { region: { x: 0, y: 0, width: 1, height: 1 }, width: 60, height: 40, layers })
  const mean = (f) => f.pixels.reduce((s, v, i) => (i % 4 === 3 ? s : s + v), 0) / (f.width * f.height * 3)
  const a = mean(await view('all'))
  okResult(await b.core.execute({ cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', params: { exposure: 1 } }, ref))
  const brighter = mean(await view('all'))
  const original = mean(await view('none'))
  assert.ok(brighter > a + 20, `曝光 +1 后平均亮度应明显变高：${a} → ${brighter}`)
  assert.equal(original, a)
  const m = okResult(await b.core.execute({ cmd: 'measure', metrics: [{ metric: 'histogram', bins: 64 }] }, ref))
  const h = m.measurements.histogram
  assert.equal(h.bins, 64)
  assert.equal(h.luminance.length, 64)
  assert.equal(h.red.reduce((s, n) => s + n, 0), 192 * 128)
  const p = okResult(await b.core.execute({ cmd: 'renderPreview', region: { x: 0, y: 0, width: 1, height: 1 }, width: 30, height: 20 }, ref))
  assert.equal(p.image.pixelFormat, 'rgba8Srgb')
  assert.equal(Buffer.from(p.image.data, 'base64').length, 30 * 20 * 4)
})

test('每个调用点都能注入错误，注入一次只生效一次；内核调用的契约错误在回复里，文件层错误抛异常', async () => {
  const b = new FakeBackend({ latency: 0 })
  assert.ok(FAULT_TARGETS.length >= 10)
  b.injectFault('project.open', 'permission')
  await assert.rejects(b.project.openProject('p-weekend'), (err) => err.error.code === 'permission')
  const ok = await b.project.openProject('p-weekend')
  assert.equal(ok.project.id, 'p-weekend')
  b.injectFault('core.document', 'invalidDocument')
  assert.equal(failCode(await b.core.execute({ cmd: 'listOperations' }, null)), 'invalidDocument')
  b.injectFault('core.document', 'offline')
  await assert.rejects(b.core.execute({ cmd: 'listOperations' }, null), (err) => err.error.code === 'offline')
  okResult(await b.core.execute({ cmd: 'listOperations' }, null))
})

test('子文件夹的样例：两层，只在有的时候给；从里面能问到上一层', async () => {
  const b = new FakeBackend({ latency: 0 })
  const folders = async (id) => {
    const got = []
    await new Promise((resolve) => b.project.scan(id, (e) => (e.kind === 'batch' ? got.push(...e.folders) : resolve())))
    return got
  }
  const top = await folders('p-trip')
  assert.deepEqual(top.map((f) => f.kind), ['folder', 'folder', 'folder'])
  const only = await b.project.openFolder(top.find((f) => f.name.startsWith('第 10 天')).token)
  assert.equal(only.project.photoCount, 0)
  assert.equal((await folders(only.project.id)).length, 1, '没有照片、只有子文件夹时也送一批')
  const day = await b.project.openFolder(top.find((f) => f.name.startsWith('第 2 天')).token)
  const [best] = await folders(day.project.id)
  const inner = await b.project.openFolder(best.token)
  assert.equal((await b.project.openFolder(inner.parent)).project.id, day.project.id)
  assert.equal((await b.project.openFolder(day.parent)).project.id, 'p-trip')
  assert.deepEqual([(await b.project.openProject('p-trip')).parent, await folders('p-weekend'), await folders('p-empty')], [null, [], []])
})

test('扫描分批送达，一万张的项目第一批先到', async () => {
  const b = new FakeBackend({ latency: 0 })
  const batches = []
  const total = await new Promise((resolve) =>
    b.project.scan('p-family', (ev) => {
      if (ev.kind === 'batch') batches.push(ev.photos.length)
      if (ev.kind === 'done') resolve(ev.total)
    }),
  )
  assert.equal(total, 10_000)
  assert.equal(batches[0], 500)
  assert.equal(batches.reduce((a, n) => a + n, 0), 10_000)
})

test('浏览缩略图不建编辑引擎（V8：一万张滚动时内存不随浏览的照片数增长），缩略图仍反映编辑', async () => {
  const b = new FakeBackend({ latency: 0 })
  const ids = []
  await new Promise((resolve) =>
    b.project.scan('p-family', (ev) => {
      if (ev.kind === 'batch') ids.push(...ev.photos.filter((p) => p.kind === 'photo' && p.status !== 'unreadable').map((p) => p.id))
      if (ev.kind === 'done') resolve()
    }),
  )
  const sample = ids.slice(0, 300)
  const engines = b.engineCount
  for (const id of sample) await b.project.thumbnail('p-family', id, null, 64)
  assert.equal(b.engineCount, engines, '看了 300 张缩略图后引擎数不应增加')
  // 打开过的照片：缩略图用引擎里的文档，编辑后变亮；没打开过的：和第一次打开时得到的文档画出来一样
  const id = sample[0]
  const mean = (f) => f.pixels.reduce((s, v, i) => (i % 4 === 3 ? s : s + v), 0) / (f.width * f.height * 3)
  const before = await b.project.thumbnail('p-family', id, null, 64)
  const ref = { photoId: id, variantId: 'v1' }
  okResult(await b.core.execute({ cmd: 'getDocument' }, ref))
  assert.deepEqual((await b.project.thumbnail('p-family', id, null, 64)).pixels, before.pixels)
  okResult(await b.core.execute({ cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', params: { exposure: 1 } }, ref))
  assert.ok(mean(await b.project.thumbnail('p-family', id, null, 64)) > mean(before) + 20)
  assert.equal(b.engineCount, engines + 1)
})

test('离线的共享目录扫描失败给出 offline 错误', async () => {
  const b = new FakeBackend({ latency: 0 })
  const ev = await new Promise((resolve) => b.project.scan('p-travel', (e) => e.kind !== 'batch' && resolve(e)))
  assert.equal(ev.kind, 'failed')
  assert.equal(ev.error.code, 'offline')
})
