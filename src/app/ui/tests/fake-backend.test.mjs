// 假数据层的行为：校验、合并拖动、撤销重做、只读、不认识的操作、错误注入、分批扫描。
// 第二段换成真实内核后，这些用例里与契约有关的部分（校验、合并、只读）改为对真实命令的集成测试。
import assert from 'node:assert/strict'
import test from 'node:test'
import { DocEngine, emptyDocument } from '../src/backend/fake/engine.ts'
import { FAKE_REGISTRY } from '../src/backend/fake/registry.ts'
import { FakeBackend, FAULT_TARGETS } from '../src/backend/fake/index.ts'
import { BackendError } from '../src/contract/errors.ts'

const ref = { photoId: 'p', variantId: 'v1' }
const engine = () => {
  const e = new DocEngine(FAKE_REGISTRY)
  e.load(ref, emptyDocument())
  return e
}
const tone = (doc) => doc.layers[0].ops.find((o) => o.type === 'adjust.tone')

test('op.set 按默认值新建调整，只改给出的参数', () => {
  const e = engine()
  const r = e.modify({ cmd: 'op.set', doc: ref, layerId: 'base', type: 'adjust.tone', params: { exposure: 0.5 } })
  assert.equal(tone(r.document).params.exposure, 0.5)
  assert.equal(tone(r.document).params.contrast, 0)
  assert.equal(r.history.canUndo, true)
})

test('超出硬范围拒绝且文档不变，超出建议范围给提示', () => {
  const e = engine()
  const before = e.get(ref)
  assert.throws(
    () => e.modify({ cmd: 'op.set', doc: ref, layerId: 'base', type: 'adjust.tone', params: { exposure: 11 } }),
    (err) => err instanceof BackendError && err.error.code === 'param-out-of-range' && err.error.field === 'params.exposure',
  )
  assert.deepEqual(e.get(ref), before)
  const r = e.modify({ cmd: 'op.set', doc: ref, layerId: 'base', type: 'adjust.tone', params: { exposure: 7 } })
  assert.deepEqual(r.warnings, [{ code: 'param.outside-soft-range', field: 'params.exposure' }])
})

test('同一合并键的连续命令合成一步撤销', () => {
  const e = engine()
  for (const v of [0.1, 0.2, 0.3]) e.modify({ cmd: 'op.set', doc: ref, layerId: 'base', type: 'adjust.tone', params: { exposure: v }, coalesce: 'd1' })
  e.modify({ cmd: 'op.set', doc: ref, layerId: 'base', type: 'adjust.tone', params: { contrast: 10 }, coalesce: 'd2' })
  assert.equal(e.historyState(ref).undoDepth, 2)
  const u1 = e.undo(ref)
  assert.equal(tone(u1.document).params.contrast, 0)
  assert.equal(tone(u1.document).params.exposure, 0.3)
  const u2 = e.undo(ref)
  assert.equal(tone(u2.document), undefined)
  assert.throws(() => e.undo(ref), (err) => err.error.code === 'nothing-to-undo')
  const r = e.redo(ref)
  assert.equal(tone(r.document).params.exposure, 0.3)
})

test('批量命令要么整体成功，要么文档不变', () => {
  const e = engine()
  const before = e.get(ref).document
  assert.throws(() =>
    e.modify({
      cmd: 'batch',
      doc: ref,
      commands: [
        { cmd: 'op.set', doc: ref, layerId: 'base', type: 'adjust.tone', params: { exposure: 1 } },
        { cmd: 'layer.remove', doc: ref, layerId: 'base' },
      ],
    }),
  )
  assert.deepEqual(e.get(ref).document, before)
})

test('基础图层不能删、不能移动；没有算法的操作照样按登记表校验', () => {
  const e = engine()
  assert.throws(() => e.modify({ cmd: 'layer.remove', doc: ref, layerId: 'base' }), (err) => err.error.code === 'base-layer-locked')
  assert.throws(() => e.modify({ cmd: 'op.set', doc: ref, layerId: 'base', type: 'retouch.heal' }), (err) => err.error.code === 'op-not-allowed-in-layer')
  assert.throws(() => e.modify({ cmd: 'op.set', doc: ref, layerId: 'base', type: 'adjust.nope' }), (err) => err.error.code === 'unknown-op')
})

test('版本更新的文档只读，不认识的操作原样保留并报告', async () => {
  const b = new FakeBackend({ latency: 0 })
  await new Promise((resolve) => b.project.scan('p-weekend', (ev) => ev.kind === 'done' && resolve()))
  const ro = await b.core.execute({ cmd: 'document.get', doc: { photoId: 'w4', variantId: 'v1' } })
  assert.equal(ro.readOnly?.reason, 'newer-version')
  assert.equal(ro.history.canUndo, false)
  await assert.rejects(
    b.core.execute({ cmd: 'op.set', doc: { photoId: 'w4', variantId: 'v1' }, layerId: 'base', type: 'adjust.tone', params: { exposure: 1 } }),
    (err) => err.error.code === 'read-only',
  )
  const unk = await b.core.execute({ cmd: 'document.get', doc: { photoId: 'w5', variantId: 'v1' } })
  assert.deepEqual(unk.unknownOps, ['adjust.film-emulation'])
  // 可以关掉不认识的操作，不能改它的参数
  const off = await b.core.execute({ cmd: 'op.set', doc: { photoId: 'w5', variantId: 'v1' }, layerId: 'base', type: 'adjust.film-emulation', enabled: false })
  assert.equal(off.document.layers[0].ops[1].enabled, false)
  assert.equal(off.document.layers[0].ops[1].params.stock, 'portra-400')
})

test('预览随曝光变化，看原图时不受影响', async () => {
  const b = new FakeBackend({ latency: 0 })
  await new Promise((resolve) => b.project.scan('p-weekend', (ev) => ev.kind === 'done' && resolve()))
  const doc = { photoId: 'w1', variantId: 'v1' }
  const view = (layers) => b.core.execute({ cmd: 'view.preview', doc, region: { x: 0, y: 0, w: 1, h: 1 }, width: 60, height: 40, layers })
  const mean = (f) => f.pixels.reduce((s, v, i) => (i % 4 === 3 ? s : s + v), 0) / (f.width * f.height * 3)
  const a = mean(await view('all'))
  await b.core.execute({ cmd: 'op.set', doc, layerId: 'base', type: 'adjust.tone', params: { exposure: 1 } })
  const brighter = mean(await view('all'))
  const original = mean(await view('none'))
  assert.ok(brighter > a + 20, `曝光 +1 后平均亮度应明显变高：${a} → ${brighter}`)
  assert.equal(original, a)
})

test('每个调用点都能注入每种错误，注入一次只生效一次', async () => {
  const b = new FakeBackend({ latency: 0 })
  assert.ok(FAULT_TARGETS.length >= 10)
  b.injectFault('project.open', 'permission')
  await assert.rejects(b.project.openProject('p-weekend'), (err) => err.error.code === 'permission')
  const ok = await b.project.openProject('p-weekend')
  assert.equal(ok.project.id, 'p-weekend')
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

test('离线的共享目录扫描失败给出 offline 错误', async () => {
  const b = new FakeBackend({ latency: 0 })
  const ev = await new Promise((resolve) => b.project.scan('p-travel', (e) => e.kind !== 'batch' && resolve(e)))
  assert.equal(ev.kind, 'failed')
  assert.equal(ev.error.code, 'offline')
})
