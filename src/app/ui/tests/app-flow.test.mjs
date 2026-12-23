// 界面模型里和"先后"有关的行为：慢的和快的打开交错、回首页、重复扫描、连续打星、迟到的结果。
// 都用手动控制的承诺决定先后，不靠真实时间长短。
import assert from 'node:assert/strict'
import test from 'node:test'
import { FakeBackend } from '../src/backend/fake/index.ts'
import { BackendError } from '../src/contract/errors.ts'
import { AppModel } from '../src/model/app.ts'
import { EditorModel } from '../src/model/editor.ts'
import { ThumbLoader, loadThumb } from '../src/model/thumbs.ts'
import { DEFAULT_SETTINGS, parseSettings, serializeSettings, touchRecent } from '../src/model/settings.ts'

const tick = () => new Promise((r) => setTimeout(r, 0))
async function settle() {
  for (let i = 0; i < 20; i++) await tick()
}
async function waitFor(pred, what = '条件') {
  for (let i = 0; i < 400; i++) {
    if (pred()) return
    await tick()
  }
  assert.fail(`等不到：${what}`)
}
function deferred() {
  let resolve, reject
  const promise = new Promise((a, b) => ((resolve = a), (reject = b)))
  return { promise, resolve, reject }
}

async function setup() {
  const backend = new FakeBackend({ latency: 0 })
  const app = new AppModel(backend)
  await app.init()
  const closed = []
  backend.project.close = async (id) => void closed.push(id)
  /** 让某个项目的打开停在半路，直到 resolve / reject；记下每次打开 */
  const calls = []
  const held = new Map()
  const { openProject } = backend.project
  backend.project.openProject = async (id) => {
    calls.push(id)
    await held.get(id)?.promise
    return openProject(id)
  }
  const hold = (id) => {
    const d = deferred()
    held.set(id, d)
    return d
  }
  return { app, backend, closed, calls, hold }
}
const scanned = (app, id) => waitFor(() => app.state.project?.summary.id === id && app.state.project.scan === 'done', `打开 ${id}`)
const shownProject = (app) => [app.state.route.name, app.state.route.projectId, app.state.project?.summary.id, app.state.opening]

// ---------- 打开：以最后一次为准 ----------

test('先点慢的再点快的：慢的后完成也不把人拉回去，多打开的那个关掉', async () => {
  const { app, closed, hold } = await setup()
  const before = app.state.settings.recent
  const slow = hold('p-trip')
  const a = app.openProject('p-trip')
  const b = app.openProject('p-weekend')
  await b
  await scanned(app, 'p-weekend')
  assert.equal(app.state.opening, false, '最后要的那个已经打开，不再转圈')
  slow.resolve()
  await a
  await settle()
  assert.deepEqual(shownProject(app), ['grid', 'p-weekend', 'p-weekend', false])
  assert.deepEqual(closed, ['p-trip'], '过期的那个放掉项目锁，正看着的不关')
  assert.equal(app.state.settings.recent[0].id, 'p-weekend')
  assert.deepEqual(
    app.state.settings.recent.find((r) => r.id === 'p-trip'),
    before.find((r) => r.id === 'p-trip'),
    '没打开成的不算打开过',
  )
  app.dispose()
})

test('先点慢的再点快的：慢的后来失败，不提示也不带人离开', async () => {
  const { app, hold } = await setup()
  const slow = hold('p-trip')
  const a = app.openProject('p-trip')
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  slow.reject(new BackendError({ code: 'offline' }))
  await a
  await settle()
  assert.deepEqual(shownProject(app), ['grid', 'p-weekend', 'p-weekend', false])
  assert.equal(app.state.notices.length, 0)
  app.dispose()
})

test('双击最近项目卡片：只向后端打开一次，结果照常', async () => {
  const { app, calls, closed, hold } = await setup()
  const d = hold('p-weekend')
  const both = Promise.all([app.openProject('p-weekend'), app.openProject('p-weekend')])
  await settle()
  d.resolve()
  await both
  await scanned(app, 'p-weekend')
  await settle()
  assert.deepEqual(calls, ['p-weekend'])
  assert.deepEqual(closed, [], '自己不能把自己关掉')
  assert.deepEqual(shownProject(app), ['grid', 'p-weekend', 'p-weekend', false])
  assert.equal(app.state.settings.recent[0].id, 'p-weekend')
  assert.equal(app.state.project.readOnly, null)
  app.dispose()
})

test('双击打不开的项目：只提示一次', async () => {
  const { app, hold } = await setup()
  const d = hold('p-weekend')
  const seen = []
  app.store.subscribe(() => app.state.notices.forEach((n) => seen.includes(n.id) || seen.push(n.id)))
  const both = Promise.all([app.openProject('p-weekend'), app.openProject('p-weekend')])
  await settle()
  d.reject(new BackendError({ code: 'offline' }))
  await both
  assert.equal(seen.length, 1)
  assert.equal(app.state.opening, false)
  app.dispose()
})

test('甲、乙、再点甲：甲只打开一次，最后停在甲，乙关掉', async () => {
  const { app, calls, closed, hold } = await setup()
  const a = hold('p-trip')
  const b = hold('p-weekend')
  const all = [app.openProject('p-trip'), app.openProject('p-weekend'), app.openProject('p-trip')]
  await settle()
  a.resolve()
  await waitFor(() => app.state.project?.summary.id === 'p-trip', '打开甲')
  b.resolve()
  await Promise.all(all)
  await settle()
  assert.deepEqual(calls, ['p-trip', 'p-weekend'])
  assert.deepEqual(closed, ['p-weekend'])
  assert.deepEqual(shownProject(app), ['grid', 'p-trip', 'p-trip', false])
  app.dispose()
})

test('打开到一半回了首页：不再把人拉走，打开的那个关掉', async () => {
  const { app, closed, hold } = await setup()
  const slow = hold('p-trip')
  const a = app.openProject('p-trip')
  await tick()
  app.navigate({ name: 'home' })
  assert.equal(app.state.opening, false, '首页的按钮马上能用')
  slow.resolve()
  await a
  await settle()
  assert.equal(app.state.route.name, 'home')
  assert.equal(app.state.project, null)
  assert.deepEqual(closed, ['p-trip'])
  app.dispose()
})

test('选文件夹、选照片打开前，先等正在关的项目关完', async () => {
  const { app, backend, closed } = await setup()
  const log = []
  const close = deferred()
  backend.project.close = async (id) => {
    log.push(`关 ${id}`)
    await close.promise
    log.push(`关完 ${id}`)
    closed.push(id)
  }
  for (const name of ['openFolder', 'openPhotos']) {
    const real = backend.project[name]
    backend.project[name] = (x) => (log.push(name), real(x))
  }
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  app.closeProject()
  await settle()
  const folder = app.openFolder()
  await settle()
  assert.deepEqual(log, ['关 p-weekend'])
  close.resolve()
  await folder
  assert.deepEqual(log, ['关 p-weekend', '关完 p-weekend', 'openFolder'])

  const again = deferred()
  backend.project.close = async (id) => {
    log.push(`又关 ${id}`)
    await again.promise
    log.push(`又关完 ${id}`)
  }
  app.closeProject()
  await settle()
  const photos = app.openPicked(['fake-photo:1'])
  await settle()
  assert.equal(log.at(-1), '又关 p-weekend')
  again.resolve()
  await photos
  assert.deepEqual(log.slice(-2), ['又关完 p-weekend', 'openPhotos'])
  app.dispose()
})

// ---------- 回首页关项目 ----------

test('点首页：先把没发完的修改发完，再关掉项目；侧栏还认得它，点回去重新打开', async () => {
  const { app, backend, closed, calls } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w3', 'v1')
  let sent = false
  const { execute } = backend.core
  backend.core.execute = async (c, d) => {
    const r = await execute(c, d)
    if (c.cmd === 'setOperation') sent = true
    return r
  }
  backend.project.close = async (id) => void closed.push([id, sent])
  ed.setParams('base', 'adjust.tone', { exposure: 1 })
  app.select('w3')
  app.navigate({ name: 'home' })
  await waitFor(() => closed.length === 1, '关闭项目')
  assert.deepEqual(closed, [['p-weekend', true]])
  assert.equal(app.state.route.name, 'home')
  assert.equal(app.state.project.summary.id, 'p-weekend', '侧栏的当前项目还在')
  assert.equal(app.state.project.photos.length > 0, true)
  // 再点一次首页不重复关
  app.navigate({ name: 'home' })
  await settle()
  assert.equal(closed.length, 1)

  const opens = calls.length
  app.navigate({ name: 'grid', projectId: 'p-weekend' })
  await waitFor(() => calls.length === opens + 1, '重新打开')
  await scanned(app, 'p-weekend')
  await settle()
  assert.equal(app.state.project.selected, 'w3', '回来时选中的还是那一张')
  assert.equal(app.photo('w3').edited, true)
  assert.equal(closed.length, 1, '回来以后开着')
  await app.setRating('w3', 4)
  assert.equal(app.photo('w3').rating, 4)
  app.dispose()
})

test('去设置页不关项目', async () => {
  const { app, closed, calls } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  app.navigate({ name: 'settings' })
  await settle()
  app.navigate({ name: 'grid', projectId: 'p-weekend' })
  await settle()
  assert.deepEqual([closed, calls], [[], ['p-weekend']])
  app.dispose()
})

test('打开失败回到首页时，原来开着的项目也关掉', async () => {
  const { app, backend, closed } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  backend.injectFault('project.open', 'offline')
  await app.openProject('p-trip')
  await settle()
  assert.equal(app.state.route.name, 'home')
  assert.deepEqual(closed, ['p-weekend'])
  app.dispose()
})

// ---------- 扫描 ----------

function manualScan(backend) {
  const scans = []
  backend.project.scan = (projectId, onEvent) => {
    const s = { projectId, onEvent, cancelled: false }
    scans.push(s)
    return { cancel: () => void (s.cancelled = true), pause() {}, resume() {} }
  }
  return scans
}
const photo = (id) => ({ id, fileName: `${id}.JPG`, format: 'JPG', kind: 'photo', status: 'ok', rating: 0, flag: 'none', edited: false, captureTime: null, width: 3, height: 2, variants: [{ id: 'v1', name: '', edited: false }], activeVariant: 'v1' })
const batch = (...ids) => ({ kind: 'batch', photos: ids.map(photo), folders: [] })

test('重新扫描先停掉上一次；上一次迟到的结果不混进来', async () => {
  const { app, backend } = await setup()
  const scans = manualScan(backend)
  await app.openProject('p-weekend')
  scans[0].onEvent(batch('a', 'b'))
  app.rescan()
  assert.equal(scans[0].cancelled, true)
  scans[0].onEvent(batch('c'))
  scans[1].onEvent(batch('a', 'b', 'c'))
  scans[0].onEvent({ kind: 'failed', error: { code: 'cancelled' } })
  assert.deepEqual(app.state.project.photos.map((p) => p.id), ['a', 'b', 'c'])
  assert.equal(app.state.project.scan, 'scanning')
  scans[1].onEvent({ kind: 'done', total: 3 })
  assert.equal(app.state.project.scan, 'done')
  app.dispose()
})

test('上一个项目留下的"重试"提示，在别的项目里点不影响这个项目', async () => {
  const { app, backend } = await setup()
  const scans = manualScan(backend)
  await app.openProject('p-trip')
  scans[0].onEvent({ kind: 'failed', error: { code: 'offline' } })
  const retry = app.state.notices.find((n) => n.key === 'notice.scanFailed').action
  await app.openProject('p-weekend')
  scans[1].onEvent(batch('a'))
  retry.run()
  scans.at(-1).onEvent(batch('b'))
  assert.equal(scans.length, 2, '没有多扫一次')
  assert.deepEqual(app.state.project.photos.map((p) => p.id), ['a', 'b'])
  app.dispose()
})

// ---------- 打星、标旗、换修法 ----------

test('快速连着打两次星：按先后发给后端，最后留下的是后一次', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  const first = deferred()
  const order = []
  const { setRating } = backend.project
  backend.project.setRating = async (pid, id, n) => {
    if (n === 3) await first.promise
    order.push(n)
    return setRating(pid, id, n)
  }
  const both = [app.setRating('w1', 3), app.setRating('w1', 5)]
  await settle()
  assert.equal(app.photo('w1').rating, 5, '界面马上显示最后一次')
  first.resolve()
  await Promise.all(both)
  assert.deepEqual(order, [3, 5])
  assert.equal(app.photo('w1').rating, 5)
  app.dispose()
})

test('排着队的星级和旗标互不覆盖；前一次的回复不把后一次的显示改回去', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  const shown = []
  app.store.subscribe(() => shown.push(`${app.photo('w1').rating}${app.photo('w1').flag}`))
  const { setRating } = backend.project
  backend.project.setRating = async (...a) => (await tick(), setRating(...a))
  await Promise.all([app.setRating('w1', 1), app.setFlag('w1', 'reject'), app.setRating('w1', 2)])
  assert.deepEqual([app.photo('w1').rating, app.photo('w1').flag], [2, 'reject'])
  const last = shown.lastIndexOf('1reject')
  assert.ok(last < shown.indexOf('2reject'), `显示过的先后：${shown.join(' ')}`)
  app.dispose()
})

test('连着打两次星都失败：回到原来的星级，不停在前一次没存下的值上', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  await app.setRating('w1', 1)
  backend.injectFault('project.mark', 'disk-full', 2)
  await Promise.all([app.setRating('w1', 3), app.setRating('w1', 5)])
  assert.equal(app.photo('w1').rating, 1)
  // 前一次失败、后一次成功
  backend.injectFault('project.mark', 'disk-full', 1)
  await Promise.all([app.setRating('w1', 3), app.setRating('w1', 4)])
  assert.equal(app.photo('w1').rating, 4)
  app.dispose()
})

test('打完星马上离开项目：排着队的先写完再关', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  const log = []
  const { setRating } = backend.project
  backend.project.setRating = async (pid, id, n) => {
    await tick()
    log.push(n)
    return setRating(pid, id, n)
  }
  backend.project.close = async () => void log.push('关')
  void app.setRating('w1', 3)
  void app.setRating('w1', 4)
  app.closeProject()
  await waitFor(() => log.includes('关'), '关闭项目')
  assert.deepEqual(log, [3, 4, '关'])
  app.dispose()
})

test('换修法没存下来：界面换回原来的修法', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  await app.createVariant('w3')
  const now = app.photo('w3').activeVariant
  backend.injectFault('project.variant', 'disk-full')
  await app.setActiveVariant('w3', 'v1')
  assert.ok(app.state.notices.some((n) => n.key === 'notice.variantSwitchFailed'))
  assert.equal(app.photo('w3').activeVariant, now)
  app.dispose()
})

// ---------- 关闭时写不进去 ----------

const cannotSave = (projectId, extra = {}) => ({ projectId, marks: false, photoIds: ['w1', 'w3'], error: { code: 'disk-full' }, ...extra })
/** 用假后端自己的 close（能造出写不进去），记下每次关闭 */
async function setupUnsaved() {
  const backend = new FakeBackend({ latency: 0 })
  const closes = []
  const { close } = backend.project
  backend.project.close = (id, discard) => (closes.push([id, !!discard]), close(id, discard))
  const app = new AppModel(backend)
  await app.init()
  backend.app.onClose(() => app.windowClosing())
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  backend.unsaved.set('p-weekend', cannotSave('p-weekend'))
  return { app, backend, closes }
}
const asking = (app) => waitFor(() => app.state.unsaved && !app.state.unsaved.busy, '问用户')
const keys = (app) => app.state.notices.map((n) => n.key)

test('回首页时写不进去：问用户；再试还不行接着问，存好了就收起', async () => {
  const { app, backend, closes } = await setupUnsaved()
  backend.setSaveState({ projectId: 'p-weekend', error: { code: 'disk-full' } })
  app.closeProject()
  await asking(app)
  assert.equal(app.state.route.name, 'home')
  const { scope, items, again } = app.state.unsaved
  assert.deepEqual([scope, again, items.map((i) => [i.projectId, i.photoIds.length, i.error.code, !!i.project?.name])], ['project', false, [['p-weekend', 2, 'disk-full', true]]])
  // 对话框里已经说了，不再另外提示
  assert.deepEqual(keys(app), [])
  backend.setSaveState({ projectId: 'p-weekend', error: { code: 'disk-full' } })
  assert.deepEqual(keys(app), [])

  await app.retryUnsaved()
  assert.equal(app.state.unsaved.again, true)
  backend.unsaved.clear()
  await app.retryUnsaved()
  assert.equal(app.state.unsaved, null)
  assert.deepEqual(keys(app), ['notice.saveRecovered'])
  assert.deepEqual(closes, Array(3).fill(['p-weekend', false]))
  app.dispose()
})

test('换项目时写不进去：新项目照常打开，放弃才真的关掉旧的', async () => {
  const { app, backend, closes } = await setupUnsaved()
  await app.openProject('p-trip')
  await asking(app)
  assert.equal(app.state.project.summary.id, 'p-trip')
  assert.equal(app.state.unsaved.items[0].projectId, 'p-weekend')
  await app.retryUnsaved(true)
  assert.equal(app.state.unsaved, null)
  assert.deepEqual(closes, [['p-weekend', false], ['p-weekend', true]])
  assert.equal(backend.unsaved.size, 0)
  assert.deepEqual(keys(app).filter((k) => k !== 'notice.openFailed'), [])
  app.dispose()
})

test('选"先不关"：后端存好以后替用户关掉；又打开了就不关', async () => {
  const { app, backend, closes } = await setupUnsaved()
  app.closeProject()
  await asking(app)
  app.keepUnsaved()
  assert.equal(app.state.unsaved, null)
  assert.equal(closes.length, 1)
  backend.unsaved.clear()
  backend.setSaveState({ projectId: 'p-weekend', error: null })
  await waitFor(() => closes.length === 2, '再关一次')
  assert.deepEqual(closes[1], ['p-weekend', false])

  backend.unsaved.set('p-weekend', cannotSave('p-weekend'))
  await app.openProject('p-weekend')
  app.closeProject()
  await asking(app)
  app.keepUnsaved()
  await app.openProject('p-weekend')
  const n = closes.length
  backend.unsaved.clear()
  backend.setSaveState({ projectId: 'p-weekend', error: null })
  await settle()
  assert.equal(closes.length, n, '正看着的项目不能关')
  app.dispose()
})

test('正问着的时候后端自己存好了：提示收起，项目关掉', async () => {
  const { app, backend, closes } = await setupUnsaved()
  app.closeProject()
  await asking(app)
  backend.unsaved.clear()
  backend.setSaveState({ projectId: 'p-weekend', error: null })
  assert.equal(app.state.unsaved, null)
  await waitFor(() => closes.length === 2, '关掉项目')
  assert.deepEqual(keys(app), ['notice.saveRecovered'])
  app.dispose()
})

test('关窗口时写不进去：窗口不关并说明；再试还不行接着问；放弃才关', async () => {
  const { app, backend } = await setupUnsaved()
  await backend.app.closeWindow(false)
  await asking(app)
  assert.equal(backend.windowClosed, false)
  assert.deepEqual([app.state.unsaved.scope, app.state.unsaved.again], ['window', false])
  assert.equal(app.state.project.summary.id, 'p-weekend', '项目还开着')
  await app.retryUnsaved()
  assert.deepEqual([app.state.unsaved.scope, app.state.unsaved.again, app.state.unsaved.busy], ['window', true, false])
  app.keepUnsaved()
  // 过一会儿再点关闭，重新问，不会悄悄放弃
  await backend.app.closeWindow(false)
  await asking(app)
  assert.equal(backend.windowClosed, false)
  assert.equal(app.state.unsaved.again, false)
  await app.retryUnsaved(true)
  assert.equal(backend.windowClosed, true)
  app.dispose()
})

// ---------- 缩略图 ----------

test('照片恢复或换了内容后重新取缩略图', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  const version = () => app.state.thumbVersions.w1 ?? 0
  backend.setPhotoStatus('p-weekend', 'w1', 'offline')
  const gone = version()
  backend.setPhotoStatus('p-weekend', 'w1', 'ok')
  assert.equal(version(), gone + 1, '恢复后重取')
  backend.setPhotoStatus('p-weekend', 'w1', 'ok')
  assert.equal(version(), gone + 1, '没有变化不重取')
  backend.setPhotoStatus('p-weekend', 'w1', 'replaced')
  assert.equal(version(), gone + 2, '换了内容也重取')
  app.dispose()
})

test('缩略图：暂时取不到的隔一会儿再试；解不开的不试；滚走后不再试', async () => {
  let calls = 0
  let answer = []
  const loader = new ThumbLoader({
    thumbnail: async () => {
      calls++
      const code = answer.shift()
      if (code) throw new BackendError({ code })
      return { width: 1, height: 1, pixels: new Uint8ClampedArray(4), renderMs: 0 }
    },
  })
  const req = (photoId) => ({ projectId: 'p', photoId, variantId: null, edge: 64, version: 0 })
  answer = ['offline', 'timeout']
  assert.equal((await loadThumb(loader, req('a'), [0, 0]).promise).width, 1)
  assert.equal(calls, 3)
  answer = ['offline', 'offline', 'offline']
  await assert.rejects(loadThumb(loader, req('b'), [0, 0]).promise)
  assert.equal(calls, 6, '次数有上限')
  answer = ['photoUnopenable']
  await assert.rejects(loadThumb(loader, req('c'), [0, 0]).promise)
  assert.equal(calls, 7)
  answer = ['offline']
  const job = loadThumb(loader, req('d'), [5])
  job.promise.catch(() => {})
  await waitFor(() => calls === 8, '第一次请求')
  job.cancel()
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(calls, 8)
})

// ---------- 设置和最近项目 ----------

test('设置：网格和最近项目里面不认识的字段也原样保留', async () => {
  const raw = {
    version: 1,
    grid: { ...DEFAULT_SETTINGS.grid, density: 'tight' },
    recent: [
      { id: 'p-trip', openedAt: '2026-12-01T00:00:00.000Z', pinned: true },
      { id: 'p-weekend', openedAt: '2026-12-02T00:00:00.000Z', color: 3 },
    ],
  }
  assert.deepEqual(serializeSettings(parseSettings(raw), parseSettings(raw).settings), { ...DEFAULT_SETTINGS, ...raw })
  assert.deepEqual(touchRecent(parseSettings(raw).settings.recent, 'p-weekend', 'now'), [{ id: 'p-weekend', openedAt: 'now', color: 3 }, raw.recent[0]])

  const backend = new FakeBackend({ latency: 0 })
  await backend.app.saveSettings(raw)
  const app = new AppModel(backend)
  await app.init()
  app.updateGrid({ minRating: 2 })
  await app.openProject('p-weekend')
  await app.saveNow()
  const saved = await backend.app.loadSettings()
  assert.deepEqual(saved.grid, { ...raw.grid, minRating: 2 })
  assert.deepEqual(saved.recent.map(({ openedAt: _, ...r }) => r), [{ id: 'p-weekend', color: 3 }, { id: 'p-trip', pinned: true }])
  app.dispose()
})

test('关窗口前：还没到时候写的设置、没发完的修改和星级都写完', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-weekend')
  await scanned(app, 'p-weekend')
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w3', 'v1')
  await app.flush()
  assert.equal((await backend.app.loadSettings()).recent[0].id, 'p-weekend')
  const done = []
  const { execute } = backend.core
  const { setRating } = backend.project
  backend.core.execute = async (c, d) => {
    const r = await execute(c, d)
    if (c.cmd === 'setOperation') done.push('改')
    return r
  }
  backend.project.setRating = async (...a) => {
    await tick()
    done.push('星')
    return setRating(...a)
  }
  ed.setParams('base', 'adjust.tone', { exposure: 1 })
  void app.setRating('w3', 2)
  app.updateSettings({ language: 'en' })
  await app.flush()
  assert.deepEqual(done.sort(), ['改', '星'].sort())
  assert.equal((await backend.app.loadSettings()).language, 'en')
  // 没有要写的：不白写一次
  let saves = 0
  backend.app.saveSettings = async () => void saves++
  await app.flush()
  assert.equal(saves, 0)
  app.dispose()
})

test('最近项目：先发的刷新后回来，不盖掉新的结果，它失败了也不提示', async () => {
  const { app, backend } = await setup()
  const answers = []
  backend.project.describe = (ids) => {
    const d = deferred()
    answers.push({ ids, ...d })
    return d.promise
  }
  const named = (a, name) => a.ids.map((id) => ({ id, name }))
  const old = app.refreshRecent()
  const fresh = app.refreshRecent()
  answers[1].resolve(named(answers[1], '新'))
  await fresh
  answers[0].resolve(named(answers[0], '旧'))
  await old
  assert.deepEqual(new Set(app.state.recent.items.map((r) => r.summary.name)), new Set(['新']))
  assert.equal(app.state.recent.status, 'ready')

  const failing = app.refreshRecent()
  const last = app.refreshRecent()
  answers[3].resolve(named(answers[3], '更新'))
  await last
  answers[2].reject(new BackendError({ code: 'offline' }))
  await failing
  assert.equal(app.state.recent.status, 'ready')
  assert.equal(app.state.notices.length, 0)
  app.dispose()
})

test('恢复默认设置后，首页和侧栏的最近项目跟着清空', async () => {
  const { app } = await setup()
  assert.ok(app.state.recent.items.length > 0)
  app.resetSettings()
  await settle()
  assert.deepEqual(app.state.recent, { status: 'ready', items: [] })
  app.dispose()
})
