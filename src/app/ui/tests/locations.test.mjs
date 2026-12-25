// 照片在网络位置、移动盘上时的界面行为（IO-20261216-01）：打开时的进展和取消、本机副本的上限和清空。
import assert from 'node:assert/strict'
import test from 'node:test'
import { FakeBackend } from '../src/backend/fake/index.ts'
import { folderItem } from '../src/contract/project.ts'
import { AppModel } from '../src/model/app.ts'
import { EditorModel } from '../src/model/editor.ts'
import { mergePairs } from '../src/model/grid.ts'
import { DEFAULT_SETTINGS, parseSettings, serializeSettings } from '../src/model/settings.ts'

const tick = () => new Promise((r) => setTimeout(r, 0))
async function waitFor(pred, what = '条件') {
  for (let i = 0; i < 1000; i++) {
    if (pred()) return
    await tick()
  }
  assert.fail(`等不到：${what}`)
}
async function setup(projectId, settings) {
  const backend = new FakeBackend({ latency: 0 })
  if (settings) await backend.app.saveSettings(settings)
  const app = new AppModel(backend)
  await app.init()
  const editor = new EditorModel(app)
  if (projectId) {
    await app.openProject(projectId)
    await waitFor(() => app.state.project?.scan === 'done', '扫描完')
  }
  return { backend, app, editor }
}

test('网络位置上的照片：先连接、再复制到本机、再解码；第二次打开不再复制', async () => {
  const { app, editor } = await setup('p-family')
  assert.equal(app.state.project.summary.storage, 'network')
  const seen = []
  const stop = editor.store.subscribe(() => {
    const p = editor.state.progress
    if (p && seen.at(-1) !== p) seen.push(p)
  })
  await editor.open('p-family', 'b1', 'v1')
  assert.equal(editor.state.status, 'ready')
  assert.deepEqual([...new Set(seen.map((p) => p.phase))], ['connecting', 'copying', 'decoding'])
  const copying = seen.filter((p) => p.phase === 'copying')
  assert.ok(copying.every((p, i) => p.total > 0 && p.done <= p.total && (i === 0 || p.done >= copying[i - 1].done)))
  assert.equal(copying.at(-1).done, copying.at(-1).total)

  editor.close()
  seen.length = 0
  await editor.open('p-family', 'b1', 'v1')
  stop()
  assert.equal(editor.state.status, 'ready')
  assert.deepEqual(seen, [], '副本还在，不再复制')
})

test('复制到一半不等了：说已取消，能重试；走开时也停下', async () => {
  const { backend, editor } = await setup('p-family')
  backend.holdCopy = true
  const opening = editor.open('p-family', 'b2', 'v1')
  await waitFor(() => editor.state.progress?.phase === 'copying', '开始复制')
  editor.cancelOpen()
  await opening
  assert.equal(editor.state.status, 'failed')
  assert.equal(editor.state.error.code, 'cancelled')

  backend.holdCopy = false
  editor.retry()
  await waitFor(() => editor.state.status === 'ready', '重试后打开')

  const cancelled = []
  backend.view.cancelOpen = async (id) => void cancelled.push(id)
  backend.holdCopy = true
  void editor.open('p-family', 'b3', 'v1')
  await waitFor(() => editor.state.progress?.phase === 'copying')
  editor.close()
  assert.deepEqual(cancelled, ['b3'], '离开编辑页时不再复制下去')
  backend.holdCopy = false
})

test('本机副本：上限存进设置并告诉外壳，能删掉副本；坏设置不改外壳的上限', async () => {
  const { backend, app, editor } = await setup('p-family')
  const GB = 1024 ** 3
  assert.equal(backend.ioConfig.originalsMaxBytes, 20 * GB, '默认 20 GB')
  await editor.open('p-family', 'b1', 'v1')
  await app.refreshSettingsPage()
  assert.ok(app.state.cache.info.originals.bytes > 0)
  await app.setOriginalsLimit(50)
  assert.equal(backend.ioConfig.originalsMaxBytes, 50 * GB)
  assert.equal(app.state.cache.info.originals.maxBytes, 50 * GB)
  await app.saveNow()
  assert.equal((await backend.app.loadSettings()).originalsGb, 50)
  const { bytes } = app.state.cache.info
  await app.clearCache('originals')
  assert.deepEqual([app.state.cache.info.originals.bytes, app.state.cache.info.bytes], [0, bytes], '只删副本')

  assert.equal((await setup(null, { version: 1, originalsGb: 5 })).backend.ioConfig.originalsMaxBytes, 5 * GB)
  assert.equal((await setup(null, { version: 99 })).backend.ioConfig, null, '读不懂的设置：外壳用它自己的默认值，不会按错的上限删副本')
  for (const bad of [-1, 1.5, '20', null]) {
    const loaded = parseSettings({ version: 1, originalsGb: bad })
    assert.equal(loaded.settings.originalsGb, DEFAULT_SETTINGS.originalsGb)
    assert.equal(serializeSettings(loaded, loaded.settings).originalsGb, bad, '原值留着')
  }
})

test('位置断开和恢复：一条提示、照片一起标记；恢复后自己收起来，缩略图重新取', async () => {
  const { backend, app } = await setup('p-family')
  assert.equal(app.state.project.location, 'online')
  const t = performance.now()
  backend.setLocation('p-family', 'offline')
  backend.setLocation('p-family', 'online')
  assert.ok(app.state.project.photos.every((p) => p.status === 'ok' && !p.statusReason))
  assert.equal(app.state.thumbVersions['b1'], 1)
  backend.setLocation('p-family', 'offline')
  assert.equal(app.state.project.location, 'offline')
  assert.ok(app.state.project.photos.every((p) => p.status === 'offline' && p.statusReason === 'offline'))
  app.rescan()
  await waitFor(() => app.state.project.scan === 'failed', '重新扫描失败')
  assert.equal(app.state.project.photos.length, 10_000, '照片还列着')
  assert.ok(!app.state.notices.some((n) => n.key === 'notice.scanFailed'), '有横幅了，不再弹一条同样的')
  backend.setLocation('p-family', 'online')
  await waitFor(() => app.state.project.scan === 'done', '自动重新扫描')
  assert.equal(app.state.project.location, 'online')
  assert.ok(app.state.project.photos.every((p) => p.status === 'ok'))
  assert.ok(performance.now() - t < 5000, '一万张的状态不能一张一张地改')
  // 别的项目的事件不管
  backend.setLocation('p-weekend', 'missing')
  assert.equal(app.state.project.location, 'online')
})

test('断开期间新增的照片：恢复后自己出现，已经列着的不重复', async () => {
  const { backend, app } = await setup('p-pairs')
  const before = app.state.project
  backend.setLocation('p-pairs', 'offline')
  backend.setLocation('p-pairs', 'online')
  assert.equal(app.state.project.scan, 'done', '没有清空重读')
  const added = { ...before.photos[0], id: 'new', fileName: 'DSC_0200.NEF', companionId: null }
  const folder = folderItem('第二天', 't9')
  backend.list({ projectId: 'p-pairs', photos: [before.photos[0], added], folders: [folder] })
  backend.list({ projectId: 'p-pairs', photos: [added], folders: [folder] })
  backend.list({ projectId: 'p-weekend', photos: [{ ...added, id: 'x' }], folders: [] })
  const { photos, folders } = app.state.project
  assert.deepEqual(photos.map((p) => p.id), [...before.photos.map((p) => p.id), 'new'])
  assert.deepEqual(folders.map((f) => f.id), [...before.folders.map((f) => f.id), folder.id])
})

test('整批重新关联：先看核对结果，确认了才改；配不上、取消、出错时都没有改', async () => {
  const { backend, app } = await setup('p-weekend')
  backend.setLocation('p-weekend', 'missing')
  const seen = []
  const stop = app.store.subscribe(() => {
    const r = app.state.relink
    if (r?.phase === 'running') seen.push(r.done)
  })
  backend.relinkResult = { matched: 12, changed: ['IMG_0001.CR3'], missing: ['IMG_0002.CR3'] }
  await app.relinkFolder()
  stop()
  const { phase, report } = app.state.relink
  assert.deepEqual([phase, report.matched, report.changed.length, report.applied], ['confirm', 12, 1, false])
  assert.equal(app.state.project.location, 'missing', '还没有改')
  app.dismissRelink()
  assert.equal(app.state.relink, null)
  await tick()
  assert.equal(backend.relinkReady, null, '不确认就丢掉')
  await app.confirmRelink()
  assert.equal(app.state.project.location, 'missing')

  await app.relinkFolder()
  await app.confirmRelink()
  assert.deepEqual([app.state.relink.phase, app.state.relink.report.applied], ['done', true])
  assert.ok(seen.length > 2 && seen.every((n, i) => i === 0 || n >= seen[i - 1]))
  await waitFor(() => app.state.project.scan === 'done' && app.state.project.photos.length > 0)
  assert.equal(app.state.project.location, 'online')
  app.dismissRelink()
  assert.equal(app.state.relink, null)

  backend.setLocation('p-weekend', 'missing')
  backend.relinkResult = { matched: 0 }
  await app.relinkFolder()
  assert.equal(app.state.relink.phase, 'done', '没有可确认的')
  assert.equal(app.state.relink.report.applied, false)
  assert.equal(app.state.project.location, 'missing')
  app.dismissRelink()

  backend.holdRelink = true
  const running = app.relinkFolder()
  await waitFor(() => app.state.relink?.done > 0, '开始核对')
  app.cancelRelink()
  await running
  assert.equal(app.state.relink, null)
  assert.ok(!app.state.notices.some((n) => n.key === 'notice.relinkFailed'), '自己取消的不算出错')
  backend.holdRelink = false
  // 点取消的时候后端正好核对完：不再问
  backend.relinkResult = {}
  const check = backend.project.checkRelink
  backend.project.checkRelink = async (...args) => {
    const r = await check(...args)
    app.cancelRelink()
    return r
  }
  await app.relinkFolder()
  assert.deepEqual([app.state.relink, backend.relinkReady], [null, null])
  backend.project.checkRelink = check
  backend.injectFault('project.open', 'offline')
  await app.relinkFolder()
  assert.ok(app.state.notices.some((n) => n.key === 'notice.relinkFailed' && n.error.code === 'offline'))
})

test('多久看一次位置：存进设置并告诉外壳', async () => {
  const { backend, app } = await setup(null)
  assert.equal(backend.ioConfig.watchSeconds, 30, '默认 30 秒')
  app.setWatch(0)
  assert.equal(backend.ioConfig.watchSeconds, 0)
  await app.saveNow()
  assert.equal((await backend.app.loadSettings()).watchSeconds, 0)
  assert.equal(parseSettings({ version: 1, watchSeconds: -3 }).settings.watchSeconds, 30)
})

const cells = (app, current) => mergePairs(app.state.project.photos, app.state.project.jpeg, current).photos.map((p) => p.fileName)

test('同时拍的 RAW 和 JPEG：占一格、默认 RAW、能换着看，选中的跟着换', async () => {
  const { app } = await setup('p-pairs')
  const names = (...ext) => [...ext.map((e, i) => `DSC_010${i}.${e}`), 'DSC_0104.JPG']
  assert.deepEqual(cells(app), names('NEF', 'NEF', 'NEF', 'NEF'))
  app.select('d2')
  app.toggleSelected('d3')
  app.showHalf('d2j')
  assert.deepEqual(cells(app), names('NEF', 'JPG', 'NEF', 'NEF'))
  assert.deepEqual([app.state.project.selected, [...app.state.project.multi]], ['d3', ['d2j', 'd3']])
  const { photos } = mergePairs(app.state.project.photos, app.state.project.jpeg)
  assert.deepEqual(app.exportPicks(photos).map((x) => x.photoId), ['d2j', 'd3'], '导出看着的那一张')
  app.showHalf('d2')
  assert.deepEqual(cells(app), names('NEF', 'NEF', 'NEF', 'NEF'))
  assert.deepEqual(cells(app, 'd1j'), names('JPG', 'NEF', 'NEF', 'NEF'), '正开着的那张总在')
  // 回首页再进来，换过的还记得
  app.showHalf('d2j')
  app.select('d2j')
  app.navigate({ name: 'home' })
  await app.openProject('p-pairs')
  await waitFor(() => app.state.project?.scan === 'done')
  assert.equal(app.state.project.selected, 'd2j')
  assert.equal(cells(app)[1], 'DSC_0101.JPG')
})

test('一对的星级和旗标共用：两张一起改，写不成一起改回去，连着打以最后一次为准', async () => {
  const { backend, app } = await setup('p-pairs')
  const both = (f) => ['d1', 'd1j'].map((id) => app.photo(id)[f])
  const first = app.setRating('d1j', 3)
  assert.deepEqual(both('rating'), [3, 3], '界面马上变')
  const second = app.setRating('d1', 5)
  await Promise.all([first, second, app.setFlag('d1j', 'pick')])
  assert.deepEqual([both('rating'), both('flag')], [[5, 5], ['pick', 'pick']])
  backend.injectFault('project.mark', 'disk-full')
  await app.setRating('d1j', 1)
  assert.deepEqual(both('rating'), [5, 5])
  await app.setRating('d5', 2)
  assert.equal(app.photo('d5').rating, 2)
})

test('配对在扫描的事件里变：并成一格、拆开；选中的 JPEG 被并进去时选中那一格', async () => {
  const { backend, app } = await setup('p-pairs')
  backend.setPair('p-pairs', 'd4', null)
  assert.equal(cells(app).length, 6, '拆开后各占一格')
  app.select('d4j')
  backend.setPair('p-pairs', 'd4', 'd4j')
  assert.equal(cells(app).length, 5)
  assert.equal(app.state.project.selected, 'd4')
})
