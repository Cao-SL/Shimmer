// 导出（IO-20261216-03）：设置的读写、导出窗口、进展、网格多选。界面用假后端跑通。
import assert from 'node:assert/strict'
import test from 'node:test'
import { FakeBackend } from '../src/backend/fake/index.ts'
import { AppModel } from '../src/model/app.ts'
import { DEFAULT_EXPORT, ExportModel, exampleName, localDate, parseExportSettings, withSizeMode } from '../src/model/export.ts'
import { EditorModel } from '../src/model/editor.ts'
import { parseSettings, serializeSettings } from '../src/model/settings.ts'
import { matchShortcut } from '../src/shortcuts.ts'

const sleep = (ms = 0) => new Promise((r) => setTimeout(r, ms))
async function waitFor(pred, what) {
  for (let i = 0; i < 400; i++) {
    if (pred()) return
    await sleep(1)
  }
  assert.fail(`等不到：${what}`)
}

async function setup() {
  const backend = new FakeBackend({ latency: 0 })
  const app = new AppModel(backend)
  await app.init()
  const ex = new ExportModel(app)
  await app.openProject('p-weekend')
  await waitFor(() => app.state.project?.scan === 'done', '扫描完成')
  const photos = app.state.project.photos.filter((p) => p.kind === 'photo')
  return { backend, app, ex, photos, picks: (n) => photos.slice(0, n).map((p) => ({ photoId: p.id, variantId: p.activeVariant })) }
}

// ---------- 设置 ----------

test('导出设置：缺的取默认，不认识的字段留着，不合法的整份用默认', () => {
  const v = parseExportSettings({ version: 1, format: 'tiff', bitDepth: 16, future: { a: 1 }, size: { mode: 'percent', value: 50 } })
  assert.equal(v.format, 'tiff')
  assert.equal(v.quality, 90)
  assert.deepEqual(v.size, { mode: 'percent', value: 50, enlarge: false })
  assert.deepEqual(v.future, { a: 1 })
  const bad = [
    null,
    [],
    {},
    { version: 0 },
    { version: 1, format: 'heic' },
    { version: 1, quality: 0 },
    { version: 1, quality: 90.5 },
    { version: 1, bitDepth: 12 },
    { version: 1, colorSpace: 'cmyk' },
    { version: 1, size: null },
    { version: 1, size: { mode: 'percent', value: 401 } },
    { version: 1, size: { mode: 'longEdge', value: 0 } },
    { version: 1, sharpen: { level: 'max' } },
    { version: 1, metadata: 'gps' },
    { version: 1, nameTemplate: 3 },
  ]
  for (const raw of bad) assert.equal(parseExportSettings(raw), null, JSON.stringify(raw))
  assert.equal(parseExportSettings({ version: 2 }), 'newer')
})

test('导出设置来自更新的版本：用默认值，用户改过也绝不写回；设置里别的内容照常保存', async () => {
  const newer = { version: 7, format: 'heic', secret: [1] }
  const loaded = parseSettings({ version: 1, language: 'en', export: newer })
  assert.deepEqual(loaded.settings.export, DEFAULT_EXPORT)
  assert.equal(loaded.readOnly, false)
  assert.equal(loaded.problem, null)
  assert.deepEqual(serializeSettings(loaded, { ...loaded.settings, export: { ...DEFAULT_EXPORT, quality: 10 } }).export, newer)

  const saved = []
  const backend = new FakeBackend({ latency: 0 })
  backend.app.loadSettings = async () => ({ version: 1, export: newer })
  backend.app.saveSettings = async (v) => void saved.push(structuredClone(v))
  const app = new AppModel(backend)
  await app.init()
  const ex = new ExportModel(app)
  await app.openProject('p-weekend')
  await waitFor(() => app.state.project?.scan === 'done', '扫描完成')
  await ex.open('p-weekend', [{ photoId: 'w1', variantId: 'v1' }])
  assert.equal(ex.state.dialog.settingsNewer, true)
  ex.update({ quality: 33 })
  assert.ok(await ex.start())
  app.updateSettings({ language: 'zh-CN' })
  await app.saveNow()
  assert.ok(saved.length)
  for (const s of saved) assert.deepEqual(s.export, newer)
  assert.equal(saved.at(-1).language, 'zh-CN')
  ex.dispose()
  app.dispose()
})

test('不合法的导出设置：原值留着，直到用户导出一次', () => {
  const raw = { version: 1, export: { version: 1, format: 'heic' } }
  const loaded = parseSettings(raw)
  assert.deepEqual(loaded.problem, { kind: 'invalid-fields', fields: ['export'] })
  assert.deepEqual(serializeSettings(loaded, loaded.settings).export, raw.export)
})

test('尺寸换写法：像素之间数字通用，和百分比不通用', () => {
  const long = withSizeMode({ ...DEFAULT_EXPORT, size: { mode: 'longEdge', value: 3000, enlarge: true } }, 'shortEdge')
  assert.deepEqual(long.size, { mode: 'shortEdge', value: 3000, enlarge: true })
  assert.equal(withSizeMode(long, 'percent').size.value, 50)
  assert.equal(withSizeMode(withSizeMode(long, 'percent'), 'longEdge').size.value, 2048)
})

test('文件名的例子：三种记号都换掉，不允许的字符换成下划线', () => {
  const photo = { fileName: 'IMG_0001.CR3', captureTime: '2026-05-04T10:00:00' }
  const name = (nameTemplate, format = 'png') => exampleName({ ...DEFAULT_EXPORT, nameTemplate, format }, photo)
  assert.equal(name('{name}'), 'IMG_0001.png')
  assert.equal(name('{date}-{seq}-{name}{other}', 'tiff'), '20260504-001-IMG_0001{other}.tif')
  assert.equal(name('a/b:c'), 'a_b_c.png')
  assert.equal(name(' '), '_.png')
  assert.match(localDate(new Date(2026, 0, 5)), /^20260105$/)
})

// ---------- 导出窗口 ----------

test('打开窗口：默认是 JPEG 质量 90；改设置后估算跟着变，过期的估算不采用', async () => {
  const { app, ex, picks } = await setup()
  await ex.open('p-weekend', picks(1))
  assert.deepEqual([ex.state.dialog.settings.format, ex.state.dialog.settings.quality], ['jpeg', 90])
  await waitFor(() => ex.state.dialog.estimate, '估算')
  const before = ex.state.dialog.estimate
  ex.update({ size: { mode: 'percent', value: 50, enlarge: false } })
  ex.update({ size: { mode: 'percent', value: 25, enlarge: false } })
  await waitFor(() => ex.state.dialog.estimate !== before, '新的估算')
  assert.equal(ex.state.dialog.estimate.size[0], Math.round(before.size[0] / 4))
  // 默认位置还没问回来就改设置，两样都算数
  ex.close()
  const opening = ex.open('p-weekend', picks(1))
  ex.update({ colorSpace: 'displayP3' })
  await opening
  assert.equal(ex.state.dialog.settings.colorSpace, 'displayP3')
  assert.ok(ex.state.dialog.info)
  // 关掉以后迟到的结果不会让窗口冒出来
  ex.update({ quality: 50 })
  ex.close()
  await sleep(200)
  assert.equal(ex.state.dialog, null)
  // 没有要导出的，不打开
  await ex.open('p-weekend', [])
  assert.equal(ex.state.dialog, null)
  ex.dispose()
  app.dispose()
})

test('导出前先等编辑页没发完的修改发完；设置记住，下次从它开始', async () => {
  const { app, ex, backend, picks } = await setup()
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w1', 'v1')
  const order = []
  const execute = backend.core.execute
  backend.core.execute = async (command, ref) => {
    const r = await execute(command, ref)
    order.push(command.type)
    return r
  }
  const start = backend.export.start
  backend.export.start = (...a) => (order.push('start'), start(...a))
  await ex.open('p-weekend', picks(1))
  ed.setParams('base', 'adjust.tone', { exposure: 1 })
  ex.update({ format: 'tiff', bitDepth: 16, metadata: 'none' })
  assert.ok(await ex.start())
  assert.ok(order.includes('adjust.tone'), order.join())
  assert.equal(order.at(-1), 'start')
  assert.equal(ex.state.dialog, null)
  assert.equal(app.state.settings.export.bitDepth, 16)
  await waitFor(() => ex.state.jobs[0]?.phase === 'finished', '导出完成')
  await ex.open('p-weekend', picks(1))
  assert.equal(ex.state.dialog.settings.metadata, 'none')
  ex.dispose()
  app.dispose()
})

// ---------- 进展 ----------

test('一批里有几张失败：其余照常导出，原因逐张列出；编辑和浏览不受影响', async () => {
  const { app, ex, backend, photos, picks } = await setup()
  for (const [i, s] of [[1, 'offline'], [3, 'unreadable']]) backend.setPhotoStatus('p-weekend', photos[i].id, s)
  await ex.open('p-weekend', picks(5))
  assert.ok(await ex.start())
  await app.setRating(photos[0].id, 4)
  assert.equal(app.photo(photos[0].id).rating, 4)
  await waitFor(() => ex.state.jobs[0]?.phase === 'finished', '导出完成')
  const [job] = ex.state.jobs
  assert.equal(job.succeeded + job.failures.length, 5)
  const by = Object.fromEntries(job.failures.map((f) => [f.photoId, f.reason]))
  assert.equal(by[photos[1].id], 'originalMissing')
  assert.equal(by[photos[3].id], 'cannotOpen')
  // 有失败的不会被下一批收起，顺利的会
  await ex.open('p-weekend', picks(1))
  await ex.start()
  await waitFor(() => ex.state.jobs[1]?.phase === 'finished', '第二批')
  assert.equal(ex.state.jobs.length, 2)
  await ex.open('p-weekend', picks(1))
  await ex.start()
  assert.deepEqual(ex.state.jobs.map((j) => j.id), [job.id, job.id + 2])
  ex.dismiss(job.id)
  assert.deepEqual(ex.state.jobs.map((j) => j.id), [job.id + 2])
  backend.setExportStatus(job)
  assert.equal(ex.state.jobs.length, 1, '收起过的不再冒出来')
  // 都导出来了，但有几张的修改没有应用：也是有事要看，不自动收起
  await waitFor(() => ex.state.jobs[0].phase === 'finished', '第三批')
  backend.setExportStatus({ ...job, id: job.id + 100, failures: [], incomplete: 2 })
  await ex.open('p-weekend', picks(1))
  await ex.start()
  assert.deepEqual(ex.state.jobs.map((j) => j.id), [job.id + 3, job.id + 100])
  ex.dispose()
  app.dispose()
})

test('中途取消：停下来，结果说清已经导出了几张；打不开文件夹有提示', async () => {
  const { app, ex, backend, picks } = await setup()
  await ex.open('p-weekend', picks(6))
  await ex.start()
  const { id } = ex.state.jobs[0]
  await waitFor(() => ex.state.jobs[0].succeeded >= 1, '第一张')
  ex.cancel(id)
  await waitFor(() => ex.state.jobs[0].phase === 'cancelled', '取消')
  assert.ok(ex.state.jobs[0].succeeded < 6)
  // 结束以后迟到的进展不算数
  backend.setExportStatus({ ...ex.state.jobs[0], phase: 'running' })
  assert.equal(ex.state.jobs[0].phase, 'cancelled')
  backend.export.reveal = () => Promise.reject(new Error('x'))
  await ex.reveal(id)
  assert.ok(app.state.notices.some((n) => n.key === 'notice.revealFailed'))
  ex.dispose()
  app.dispose()
})

// ---------- 网格多选 ----------

test('多选：Ctrl 加减、Shift 选一段、全选、单击取消；筛掉的不导出', async () => {
  const { app, ex, photos } = await setup()
  const order = photos.map((p) => p.id)
  const [a, b, c, d] = order
  const multi = () => app.state.project.multi
  const ids = (shown = photos) => app.exportPicks(shown).map((p) => p.photoId)
  app.select(a)
  assert.deepEqual([multi(), ids()], [[], [a]])
  app.toggleSelected(c)
  assert.deepEqual([[...multi()], ids(), app.state.project.selected], [[a, c], [a, c], c])
  app.toggleSelected(a)
  assert.deepEqual(ids(), [c])
  app.selectTo(d, order)
  assert.deepEqual(ids(), [a, b, c, d], '起点是最后一次点的那张')
  app.selectTo(b, order)
  assert.deepEqual(ids(), [a, b])
  app.selectAll(order)
  assert.equal(ids().length, order.length)
  assert.deepEqual(ids(photos.slice(2, 4)), [c, d])
  app.select(d)
  assert.deepEqual([multi(), ids()], [[], [d]])
  // 每张带着当前的修法
  assert.equal(app.exportPicks(photos)[0].variantId, photos[3].activeVariant)
  const video = app.state.project.photos.find((p) => p.kind !== 'photo')
  app.select(video.id)
  assert.deepEqual(app.exportPicks(app.state.project.photos), [])
  ex.dispose()
  app.dispose()
})

test('导出和全选的快捷键', () => {
  const key = (k, extra) => ({ key: k, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...extra })
  assert.equal(matchShortcut(key('e', { ctrlKey: true }), 'grid', false, false), 'export')
  assert.equal(matchShortcut(key('e', { metaKey: true }), 'editor', true, false), 'export')
  assert.equal(matchShortcut(key('a', { ctrlKey: true }), 'grid', false, false), 'selectAll')
  assert.equal(matchShortcut(key('a', { ctrlKey: true }), 'editor', false, false), null)
})
