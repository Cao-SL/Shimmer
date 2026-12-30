// 界面状态（src/model/）和快捷键表的测试，以及 V10：每一种错误注入到每一个数据接口后，都有提示，界面还能接着用。
// 这里只测不依赖 React 的部分；页面上的显示由 tools/dev/ui-browser.mjs 截图和走查。
import assert from 'node:assert/strict'
import test from 'node:test'
import { FakeBackend, FAULT_TARGETS } from '../src/backend/fake/index.ts'
import { ALL_ERROR_CODES, BackendError } from '../src/contract/errors.ts'
import { AppModel } from '../src/model/app.ts'
import { EditorModel } from '../src/model/editor.ts'
import { ExportModel } from '../src/model/export.ts'
import { clickFlag, filterSort, gridLayout, moveIndex, sortFolders, visibleRows } from '../src/model/grid.ts'
import { clampParam, formatParam, isEdited, parseParam, panelSpecs } from '../src/model/params.ts'
import { DEFAULT_SETTINGS, RECENT_LIMIT, parseSettings, serializeSettings, touchRecent } from '../src/model/settings.ts'
import { ThumbLoader } from '../src/model/thumbs.ts'
import { SHORTCUTS, matchShortcut, shortcutText } from '../src/shortcuts.ts'
import { FAKE_REGISTRY } from '../src/backend/fake/registry.ts'

// 契约的错误码、文件层的错误分类，再加一个这个版本不认识的错误码（来自更新的内核，按"失败"处理）
const ALL_CODES = [...ALL_ERROR_CODES, 'someFutureError']
const tick = () => new Promise((r) => setTimeout(r, 0))
async function waitFor(pred, what = '条件') {
  for (let i = 0; i < 400; i++) {
    if (pred()) return
    await tick()
  }
  assert.fail(`等不到：${what}`)
}

async function setup(opts = {}) {
  const backend = new FakeBackend({ latency: 0, ...opts })
  const app = new AppModel(backend)
  await app.init()
  return { backend, app }
}

async function openWeekend(app) {
  await app.openProject('p-weekend')
  await waitFor(() => app.state.project?.scan === 'done', '扫描完成')
}

// ---------- 设置 ----------

test('设置：没有文件时用默认值，可以写', () => {
  const l = parseSettings(null)
  assert.deepEqual(l.settings, DEFAULT_SETTINGS)
  assert.equal(l.readOnly, false)
  assert.equal(l.problem, null)
})

test('设置：新版本写的文件只读、不覆盖，并说明版本', () => {
  const l = parseSettings({ version: 9, language: 'en' })
  assert.equal(l.readOnly, true)
  assert.deepEqual(l.problem, { kind: 'newer', version: 9 })
})

test('设置：内容坏了只读', () => {
  for (const raw of ['x', [], { version: 'a' }, { version: 0 }]) assert.equal(parseSettings(raw).readOnly, true)
})

test('设置：不认识的字段和不合法的原值写回时保留，合法的照常读', () => {
  const raw = { version: 1, language: 'en', appearance: 'purple', future: { a: 1 } }
  const l = parseSettings(raw)
  assert.equal(l.settings.language, 'en')
  assert.equal(l.settings.appearance, DEFAULT_SETTINGS.appearance)
  assert.deepEqual(l.problem, { kind: 'invalid-fields', fields: ['appearance'] })
  const out = serializeSettings(l, { ...l.settings, language: 'zh-CN' })
  assert.equal(out.appearance, 'purple')
  assert.deepEqual(out.future, { a: 1 })
  assert.equal(out.language, 'zh-CN')
})

test('最近项目放最前、去重、有上限', () => {
  let r = []
  for (let i = 0; i < RECENT_LIMIT + 3; i++) r = touchRecent(r, `p${i}`, `t${i}`)
  r = touchRecent(r, 'p5', 'again')
  assert.equal(r.length, RECENT_LIMIT)
  assert.deepEqual(r[0], { id: 'p5', openedAt: 'again' })
  assert.equal(r.filter((x) => x.id === 'p5').length, 1)
})

// ---------- 网格 ----------

const entry = (id, o = {}) => ({ id, fileName: `${id}.jpg`, kind: 'photo', rating: 0, flag: 'none', captureTime: null, ...o })
const prefs = (o = {}) => ({ ...DEFAULT_SETTINGS.grid, ...o })

test('网格：按星级和旗标筛选，视频等只在不筛选时显示', () => {
  const list = [entry('a', { rating: 3, flag: 'pick' }), entry('b', { rating: 1, flag: 'reject' }), entry('c', { kind: 'video' })]
  assert.deepEqual(filterSort(list, prefs({ minRating: 2 })).map((p) => p.id), ['a'])
  assert.deepEqual(filterSort(list, prefs({ flag: 'reject' })).map((p) => p.id), ['b'])
  assert.deepEqual(filterSort(list, prefs({ flag: 'not-reject', showOther: true })).map((p) => p.id), ['a', 'c'])
  assert.deepEqual(filterSort(list, prefs({ showOther: false })).map((p) => p.id), ['a', 'b'])
})

test('网格：文件名按数字顺序排，拍摄时间缺的排最后', () => {
  const list = [entry('x', { fileName: 'IMG_10.jpg', captureTime: '2026-01-02' }), entry('y', { fileName: 'IMG_9.jpg' }), entry('z', { fileName: 'IMG_2.jpg', captureTime: '2026-01-01' })]
  assert.deepEqual(filterSort(list, prefs({ sort: 'name' })).map((p) => p.id), ['z', 'y', 'x'])
  assert.deepEqual(filterSort(list, prefs({ sort: 'time' })).map((p) => p.id), ['z', 'x', 'y'])
})

test('网格：子文件夹按名字的数字顺序排', () => {
  const list = ['第 10 天', '第 2 天', '第 1 天'].map((name) => ({ kind: 'folder', id: name, name, token: name }))
  assert.deepEqual(sortFolders(list).map((f) => f.name), ['第 1 天', '第 2 天', '第 10 天'])
  assert.equal(list[0].name, '第 10 天', '不改原来的列表')
})

test('网格：一万张时只画看得见的几行', () => {
  const g = gridLayout(1000, 180, 16, 28, 10000)
  assert.equal(g.columns, 5)
  assert.equal(g.rows, 2000)
  const v = visibleRows(50000, 800, g.rowHeight, g.rows)
  // 看得见的最多 ceil(800 / 行高) + 1 行（上下各露一部分），再加上下各 2 行预备
  assert.ok(v.last - v.first + 1 <= Math.ceil(800 / g.rowHeight) + 1 + 4)
  assert.deepEqual(visibleRows(0, 800, 100, 0), { first: 0, last: -1 })
})

test('网格：方向键移动不越界', () => {
  assert.equal(moveIndex(-1, 'ArrowRight', 5, 12, 3), 0)
  assert.equal(moveIndex(3, 'ArrowDown', 5, 12, 3), 8)
  assert.equal(moveIndex(8, 'ArrowDown', 5, 12, 3), 11)
  assert.equal(moveIndex(2, 'ArrowUp', 5, 12, 3), 0)
  assert.equal(moveIndex(4, 'End', 5, 12, 3), 11)
  assert.equal(moveIndex(0, 'ArrowLeft', 5, 0, 3), -1)
})

// ---------- 参数 ----------

const exposure = { name: 'exposure', type: 'number', unit: 'ev', hard: [-10, 10], soft: [-5, 5], default: 0, step: 0.01, label: { 'zh-CN': '曝光', en: 'Exposure' } }

test('参数：显示带正负号，输入框接受各种减号和逗号', () => {
  assert.equal(formatParam(0.35, exposure), '+0.35')
  assert.equal(formatParam(-0.6, exposure), '−0.60')
  assert.equal(formatParam(0, exposure), '0.00')
  assert.equal(parseParam('−0,5', exposure), -0.5)
  assert.equal(parseParam(' +1.234 ', exposure), 1.23)
  assert.equal(parseParam('abc', exposure), null)
  assert.equal(clampParam(12, exposure), 10)
})

test('调整面板只放有算法、能用在调整图层、参数都有控件的操作，按登记顺序', () => {
  const specs = panelSpecs(FAKE_REGISTRY.operations)
  assert.deepEqual(
    specs.map((s) => s.type),
    [
      'adjust.whiteBalance',
      'adjust.calibration',
      'adjust.tone',
      'adjust.curve',
      'adjust.color',
      'adjust.hsl',
      'adjust.blackWhite',
      'adjust.colorGrading',
      'adjust.grain',
    ],
    '细节没有算法、修复不能放进调整图层',
  )
  // 有面板表示不了的参数（选项、资产）的操作不出现
  const choice = { ...specs[0], params: [{ ...specs[0].params[0], value: { type: 'bool', default: false } }] }
  assert.deepEqual(panelSpecs([choice]), [])
  for (const s of specs) assert.ok(s.implemented && s.layerKinds.includes('adjustment'))
  assert.deepEqual(specs.map((s) => s.order), [...specs.map((s) => s.order)].sort((a, b) => a - b))
})

// ---------- 快捷键 ----------

const key = (k, o = {}) => ({ key: k, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...o })

test('快捷键：撤销重做分得清，Mac 用 ⌘', () => {
  assert.equal(matchShortcut(key('z', { ctrlKey: true }), 'editor', false, false), 'undo')
  assert.equal(matchShortcut(key('Z', { ctrlKey: true, shiftKey: true }), 'editor', false, false), 'redo')
  assert.equal(matchShortcut(key('z', { metaKey: true }), 'editor', true, false), 'undo')
  assert.equal(matchShortcut(key('z', { ctrlKey: true }), 'editor', true, false), null)
  // Ctrl+Y 重做只在 Windows 上有；macOS 只用 ⇧⌘Z（CORE-20261216-01 2.2 第 2 条）
  assert.equal(matchShortcut(key('y', { ctrlKey: true }), 'editor', false, false), 'redoAlt')
  assert.equal(matchShortcut(key('y', { metaKey: true }), 'editor', true, false), null)
  assert.equal(matchShortcut(key('Z', { metaKey: true, shiftKey: true }), 'editor', true, false), 'redo')
  assert.equal(shortcutText(SHORTCUTS.find((s) => s.id === 'redo'), false), 'Ctrl+Shift+Z')
  assert.equal(shortcutText(SHORTCUTS.find((s) => s.id === 'redo'), true), '⌘⇧Z')
})

test('快捷键：输入框里打字不触发单键快捷键，页面范围生效', () => {
  assert.equal(matchShortcut(key('4'), 'grid', false, true), null)
  assert.equal(matchShortcut(key('4'), 'grid', false, false), 'rate4')
  assert.equal(matchShortcut(key('\\'), 'grid', false, false), null)
  assert.equal(matchShortcut(key('Escape'), 'grid', false, false), 'upFolder')
  assert.equal(matchShortcut(key('Escape'), 'editor', false, false), 'back')
  assert.equal(matchShortcut(key('o', { ctrlKey: true }), 'other', false, true), 'open')
})

test('快捷键表里没有重复的按键组合', () => {
  const seen = new Map()
  for (const s of SHORTCUTS) {
    for (const scope of s.scope) {
      const k = `${scope}|${s.mod ? 'm' : ''}${s.shift ? 's' : ''}|${s.key.toLowerCase()}`
      assert.ok(!seen.has(k), `${s.id} 和 ${seen.get(k)} 重复`)
      seen.set(k, s.id)
    }
  }
})

// ---------- 缩略图队列 ----------

test('缩略图：同时请求数有上限，缓存有上限，失败的下次重新取', async () => {
  let active = 0
  let peak = 0
  let calls = 0
  let fail = true
  const api = {
    thumbnail: async (p, id) => {
      calls++
      active++
      peak = Math.max(peak, active)
      await tick()
      active--
      if (id === 'bad' && fail) throw new Error('x')
      return { width: 1, height: 1, pixels: new Uint8ClampedArray(4), renderMs: 0 }
    },
  }
  const loader = new ThumbLoader(api, 2, 5)
  const req = (id) => ({ projectId: 'p', photoId: id, variantId: null, edge: 64, version: 0 })
  await Promise.all(Array.from({ length: 10 }, (_, i) => loader.load(req(`a${i}`)).promise))
  assert.ok(peak <= 2)
  assert.equal(loader.size, 5)
  await assert.rejects(loader.load(req('bad')).promise)
  fail = false
  await loader.load(req('bad')).promise
  const before = calls
  await loader.load(req('bad')).promise
  assert.equal(calls, before, '缓存里有的不再请求')
})

test('缩略图：滚出去取消的请求不再发', async () => {
  const seen = []
  let release
  const gate = new Promise((r) => (release = r))
  const api = {
    thumbnail: async (p, id) => {
      seen.push(id)
      await gate
      return { width: 1, height: 1, pixels: new Uint8ClampedArray(4), renderMs: 0 }
    },
  }
  const loader = new ThumbLoader(api, 1, 10)
  const req = (id) => ({ projectId: 'p', photoId: id, variantId: null, edge: 64, version: 0 })
  const first = loader.load(req('first'))
  const gone = loader.load(req('gone'))
  gone.cancel()
  const last = loader.load(req('last'))
  release()
  await first.promise
  await last.promise
  assert.deepEqual(seen, ['first', 'last'])
})

// ---------- 应用和编辑页的正常流程 ----------

test('打开项目、打星、标旗，最近项目更新', async () => {
  const { app } = await setup()
  await openWeekend(app)
  assert.equal(app.state.route.name, 'grid')
  assert.equal(app.state.project.photos.length, 17)
  await app.setRating('w1', 4)
  await app.setFlag('w1', 'pick')
  assert.equal(app.photo('w1').rating, 4)
  assert.equal(app.photo('w1').flag, 'pick')
  assert.equal(app.state.settings.recent[0].id, 'p-weekend')
  app.dispose()
})

test('编辑页：一次拖动合成一步撤销，撤销重做后状态和后端一致', async () => {
  const { app } = await setup()
  await openWeekend(app)
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w3', 'v1')
  assert.equal(ed.state.status, 'ready')
  const ref = { photoId: 'w3', variantId: 'v1' }
  const steps = async () => (await app.backend.core.execute({ cmd: 'getHistory' }, ref)).result.history.entries.length
  const depth0 = await steps()
  assert.equal(ed.state.doc.history.canUndo, false)
  for (const v of [0.1, 0.2, 0.3, 0.4]) ed.setParams('base', 'adjust.tone', { exposure: v }, 'drag-1')
  await ed.idle()
  assert.equal(await steps(), depth0 + 1)
  assert.equal(ed.state.doc.history.canUndo, true)
  const tone = () => ed.state.doc.document.layers[0].content.operations.find((o) => o.type === 'adjust.tone')
  assert.equal(tone().params.exposure, 0.4)
  ed.undo()
  await ed.idle()
  assert.equal(tone()?.params.exposure ?? 0, 0)
  ed.redo()
  await ed.idle()
  assert.equal(tone().params.exposure, 0.4)
  assert.equal(app.photo('w3').edited, true)
  app.dispose()
})

test('编辑页：只读文档不发修改，给提示', async () => {
  const { app } = await setup()
  await openWeekend(app)
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w4', 'v1')
  assert.equal(ed.state.doc.access.mode, 'readOnly')
  const rev = ed.state.doc.revision
  ed.setParams('base', 'adjust.tone', { exposure: 1 })
  await ed.idle()
  assert.equal(ed.state.doc.revision, rev)
  assert.ok(app.state.notices.some((n) => n.key === 'notice.documentReadOnly'))
  app.dispose()
})

const WB = { asShotKelvin: 5200, asShotTint: 3, kelvin: [2000, 50000], tint: [-150, 150] }
const whiteBalance = (ed) => ed.state.doc.document.develop?.color?.whiteBalance

test('RAW：色温色调写进冲洗设置，拖动合成一步，两个滑块接着改不互相盖掉，能一起复位', async () => {
  const { app, backend } = await setup()
  await openWeekend(app)
  backend.rawWhiteBalance.set('w3', WB)
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w3', 'v1')
  for (const kelvin of [5400, 5800, 6500]) ed.setRawWhiteBalance({ kelvin }, 'd1')
  ed.setRawWhiteBalance({ tint: 12 }, 'd2')
  await ed.idle()
  assert.deepEqual([whiteBalance(ed).mode, whiteBalance(ed).temperature, whiteBalance(ed).tint], ['custom', 6500, 12])
  assert.equal(app.photo('w3').edited, true)
  assert.ok(isEdited(ed.state.doc.document))
  ed.undo()
  await ed.idle()
  assert.equal(whiteBalance(ed).tint, 3)
  ed.undo()
  await ed.idle()
  assert.equal(whiteBalance(ed)?.mode ?? 'asShot', 'asShot')
  assert.equal(ed.state.doc.history.canUndo, false)
  ed.setRawWhiteBalance({ kelvin: 4000 })
  ed.setParams('base', 'adjust.tone', { exposure: 1 })
  await ed.idle()
  ed.resetAll()
  await ed.idle()
  assert.equal(isEdited(ed.state.doc.document), false)
  assert.equal(app.photo('w3').edited, false)
  app.dispose()
})

test('绝对色温：读数带 K，输入框接受带不带 K', () => {
  const spec = { hard: [2000, 50000], soft: [2000, 50000], default: 5200, step: 10, kelvin: true }
  assert.equal(formatParam(6500, spec), '6500 K')
  assert.equal(parseParam('6500 K', spec), 6500)
  assert.equal(parseParam('6500k', spec), 6500)
  assert.equal(parseParam('6500', spec), 6500)
})

test('改完立刻换照片：还没发的修改不丢，网格上的标记照样更新', async () => {
  const { app } = await setup()
  await openWeekend(app)
  const ed = new EditorModel(app)
  await ed.open('p-weekend', 'w3', 'v1')
  assert.equal(app.photo('w3').edited, false)
  ed.setParams('base', 'adjust.tone', { exposure: 1 }, 'a')
  ed.setParams('base', 'adjust.color', { vibrance: 20 }, 'b')
  const opening = ed.open('p-weekend', 'w1', 'v1')
  await opening
  await ed.idle()
  assert.equal(ed.state.ref.photoId, 'w1')
  assert.equal(app.photo('w3').edited, true)
  const doc = (await app.backend.core.execute({ cmd: 'getDocument' }, { photoId: 'w3', variantId: 'v1' })).result.document
  assert.deepEqual(doc.layers[0].content.operations.map((o) => o.type).sort(), ['adjust.color', 'adjust.tone'])
  app.dispose()
})

test('快速来回切换照片：只认最后一次，前面被取消的不影响', async () => {
  const { app, backend } = await setup()
  await openWeekend(app)
  // 照后端的规矩：同时只开一张，后来的把前面的取消掉
  let current = null
  const real = backend.view.open
  backend.view.open = async (projectId, photoId) => {
    const me = (current = {})
    await new Promise((r) => setTimeout(r, 5))
    if (current !== me) throw new BackendError({ code: 'cancelled' })
    return real(projectId, photoId)
  }
  const ed = new EditorModel(app)
  await Promise.all([ed.open('p-weekend', 'w1', 'v1'), ed.open('p-weekend', 'w2', 'v1'), ed.open('p-weekend', 'w1', 'v1')])
  assert.equal(ed.state.status, 'ready')
  assert.equal(ed.state.ref.photoId, 'w1')
  assert.equal(ed.state.error, null)
  app.dispose()
})

test('换项目、回首页时关掉前一个项目，先等修改发完', async () => {
  const { app, backend } = await setup()
  await openWeekend(app)
  const ed = new EditorModel(app)
  const closed = []
  backend.project.close = async (id) => void closed.push([id, ed.state.ref?.photoId ?? null, app.photo('w3')?.edited ?? null])
  await ed.open('p-weekend', 'w3', 'v1')
  ed.setParams('base', 'adjust.tone', { exposure: 1 })
  await app.openProject('p-weekend')
  await tick()
  assert.deepEqual(closed, [], '重新打开同一个项目不关')
  app.closeProject()
  await waitFor(() => closed.length === 1, '关闭项目')
  assert.equal(closed[0][0], 'p-weekend')
  const doc = (await backend.core.execute({ cmd: 'getHistory' }, { photoId: 'w3', variantId: 'v1' })).result.history
  assert.ok(doc.canUndo)
  app.dispose()
})

// ---------- 子文件夹（变更单 1） ----------

const scanned = (app, id) => waitFor(() => app.state.project?.summary.id === id && app.state.project.scan === 'done', `打开 ${id}`)
const folderNamed = (app, start) => app.state.project.folders.find((f) => f.name.startsWith(start))

test('子文件夹：列出这一层、逐层点进去、逐层回来并选中刚离开的那个', async () => {
  const { app } = await setup()
  await app.openProject('p-trip')
  await scanned(app, 'p-trip')
  assert.equal(app.state.project.photos.length, 5, '子文件夹不算照片')
  // 汉字和别的字谁排在前面随系统语言而变（中文系统"第"在"已"前，英文系统相反），这里只认定与系统语言无关的两点
  const names = sortFolders(app.state.project.folders).map((f) => f.name.slice(0, 6).trim())
  assert.deepEqual([...names].sort(), ['第 2 天', '第 10 天', '已经移走的文'].sort(), '三个子文件夹都列出来')
  assert.ok(names.indexOf('第 2 天') < names.indexOf('第 10 天'), '名字里的数字按大小排：第 2 天在第 10 天前面')
  assert.equal(app.state.project.parent, null, '最上面一层没有"回到上一层"')
  assert.equal(app.takeGridFocus(), false, '从别处打开的不抢焦点')
  await app.openParent()
  assert.equal(app.state.project.summary.id, 'p-trip', '没有上一层时什么也不做')

  await app.openSubfolder(folderNamed(app, '第 2 天'))
  await scanned(app, 'p-trip-2')
  assert.deepEqual(app.state.route, { name: 'grid', projectId: 'p-trip-2' })
  assert.deepEqual([app.state.project.photos.length, app.state.project.folders.map((f) => f.name)], [8, ['精选']])
  assert.equal(app.takeGridFocus(), true)
  assert.equal(app.takeGridFocus(), false, '只给一次')

  await app.openSubfolder(folderNamed(app, '精选'))
  await scanned(app, 'p-trip-2-best')
  assert.deepEqual([app.state.project.photos.length, app.state.project.folders.length], [3, 0])

  await app.openParent()
  await scanned(app, 'p-trip-2')
  assert.equal(app.state.project.selected, folderNamed(app, '精选').id)
  await app.openParent()
  await scanned(app, 'p-trip')
  assert.equal(app.state.project.selected, folderNamed(app, '第 2 天').id)
  assert.deepEqual(app.state.notices, [])
  app.dispose()
})

test('没有子文件夹的文件夹：没有条目，也没有上一层', async () => {
  const { app } = await setup()
  await openWeekend(app)
  assert.deepEqual([app.state.project.folders, app.state.project.parent], [[], null])
  app.dispose()
})

test('子文件夹：重新扫描不会列两遍；选中文件夹时打星标旗不起作用', async () => {
  const { app } = await setup()
  await app.openProject('p-trip')
  await scanned(app, 'p-trip')
  app.rescan()
  assert.equal(app.state.project.folders.length, 0)
  await scanned(app, 'p-trip')
  assert.equal(app.state.project.folders.length, 3)
  const f = folderNamed(app, '第 2 天')
  app.select(f.id)
  await app.setRating(f.id, 5)
  assert.deepEqual(app.state.notices, [])
  app.dispose()
})

test('子文件夹打不开：留在原来的文件夹，有提示，能重试', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-trip')
  await scanned(app, 'p-trip')
  await app.openSubfolder(folderNamed(app, '已经移走'))
  const notice = () => app.state.notices.find((n) => n.key === 'notice.openFailed')
  assert.equal(notice().error.code, 'not-found')
  assert.deepEqual([app.state.route.name, app.state.project.summary.id, app.state.project.photos.length, app.state.opening], ['grid', 'p-trip', 5, false])

  backend.injectFault('project.open', 'offline')
  await app.openSubfolder(folderNamed(app, '第 2 天'))
  assert.equal(app.state.project.summary.id, 'p-trip')
  app.state.notices.find((n) => n.error?.code === 'offline').action.run()
  await scanned(app, 'p-trip-2')

  backend.injectFault('project.open', 'offline')
  await app.openParent()
  assert.deepEqual([app.state.route.projectId, app.state.project.summary.id], ['p-trip-2', 'p-trip-2'], '回不去时也留在原处')
  app.dispose()
})

test('进子文件夹后马上回来：等前一个关完再打开；正在打开时再点不重复打开', async () => {
  const { app, backend } = await setup()
  const log = []
  let finish
  const { openFolder } = backend.project
  backend.project.openFolder = (token) => (log.push(`开 ${token}`), openFolder(token))
  backend.project.close = async (id) => {
    log.push(`关 ${id}`)
    await new Promise((r) => (finish = r))
    log.push(`关完 ${id}`)
  }
  await app.openProject('p-trip')
  await scanned(app, 'p-trip')
  const f = folderNamed(app, '第 2 天')
  await Promise.all([app.openSubfolder(f), app.openSubfolder(f)])
  await waitFor(() => finish, '开始关上一层')
  const back = app.openParent()
  await tick()
  assert.deepEqual(log, [`开 ${f.token}`, '关 p-trip'])
  finish()
  await back
  assert.deepEqual(log.slice(2, 4), ['关完 p-trip', '开 fake-folder:p-trip'])
  assert.equal(app.state.project.summary.id, 'p-trip')
  app.dispose()
})

// ---------- 最近项目只记用户自己打开的（变更单 2） ----------

test('最近项目：进出子文件夹不加、不改先后，存下来的也一样；三种"自己打开"照常记', async () => {
  const { app, backend } = await setup()
  const recent = () => app.state.settings.recent
  const ids = () => recent().map((r) => r.id)
  // 打开文件夹、打开照片、从"最近"里点开：都放到最前
  await app.openProject('p-trip')
  assert.equal(ids()[0], 'p-trip')
  await app.openFolder()
  assert.deepEqual(ids().slice(0, 2), ['p-weekend', 'p-trip'])
  await app.openPhotos()
  const loose = app.state.project.summary
  assert.equal(loose.kind, 'loose')
  assert.deepEqual(ids().slice(0, 3), [loose.id, 'p-weekend', 'p-trip'])

  // 从"最近"进一个文件夹再把别的顶到前面，然后逛：先后、时间、条数都不变
  await app.openProject('p-trip')
  await scanned(app, 'p-trip')
  const before = recent()
  assert.deepEqual(before.slice(0, 3).map((r) => r.id), ['p-trip', loose.id, 'p-weekend'])
  await app.openSubfolder(folderNamed(app, '第 2 天'))
  await scanned(app, 'p-trip-2')
  await app.openSubfolder(folderNamed(app, '精选'))
  await scanned(app, 'p-trip-2-best')
  assert.deepEqual(recent(), before, '点进两层')
  await app.openParent()
  await scanned(app, 'p-trip-2')
  await app.openParent()
  await scanned(app, 'p-trip')
  assert.deepEqual(recent(), before, '再逐层回来')

  // 前进后退、换页顺带打开的也不算
  app.navigate({ name: 'grid', projectId: 'p-trip-2' })
  await scanned(app, 'p-trip-2')
  assert.deepEqual(recent(), before, '后退到子文件夹')
  app.navigate({ name: 'home' })
  await waitFor(() => app.state.recent.status === 'ready', '首页的最近项目')
  assert.deepEqual(app.state.recent.items.map((r) => r.id), before.map((r) => r.id))
  await app.saveNow()
  assert.deepEqual((await backend.app.loadSettings()).recent, before, '关掉重开后还是这些')
  app.dispose()
})

test('最近项目：在别的项目后面的文件夹里逛，不会把它提到前面', async () => {
  const { app } = await setup()
  await app.openProject('p-trip')
  await scanned(app, 'p-trip')
  await app.openSubfolder(folderNamed(app, '第 2 天'))
  await scanned(app, 'p-trip-2')
  await app.openFolder()
  await scanned(app, 'p-weekend')
  const before = app.state.settings.recent
  assert.deepEqual(before.slice(0, 2).map((r) => r.id), ['p-weekend', 'p-trip'])
  // 后退回子文件夹，再回到上一层
  app.navigate({ name: 'grid', projectId: 'p-trip-2' })
  await scanned(app, 'p-trip-2')
  await app.openParent()
  await scanned(app, 'p-trip')
  assert.deepEqual(app.state.settings.recent, before)
  app.dispose()
})

test('最近项目：打不开时的"重试"照原来的来路算', async () => {
  const { app, backend } = await setup()
  await app.openProject('p-trip')
  await scanned(app, 'p-trip')
  const before = app.state.settings.recent
  const retry = () => app.state.notices.find((n) => n.key === 'notice.openFailed').action.run()
  // 点进子文件夹失败后重试；换页顺带打开失败后重试：都不记
  backend.injectFault('project.open', 'offline')
  await app.openSubfolder(folderNamed(app, '第 2 天'))
  retry()
  await scanned(app, 'p-trip-2')
  backend.injectFault('project.open', 'offline')
  app.navigate({ name: 'grid', projectId: 'p-trip-10' })
  await waitFor(() => app.state.route.name === 'home', '打不开时回首页')
  retry()
  await scanned(app, 'p-trip-10')
  assert.deepEqual(app.state.settings.recent, before)
  // 从"最近"点开失败后重试：记
  backend.injectFault('project.open', 'offline')
  await app.openProject('p-weekend')
  assert.deepEqual(app.state.settings.recent, before, '没打开就不记')
  retry()
  await scanned(app, 'p-weekend')
  assert.equal(app.state.settings.recent[0].id, 'p-weekend')
  app.dispose()
})

// ---------- 从最近项目里移除（变更单 3） ----------

test('移除正常的项目：列表和存下来的设置里都没有它，别的先后不变；再打开同一个文件夹就回来，修改还在', async () => {
  const { app, backend } = await setup()
  await openWeekend(app)
  const doc = { photoId: 'w1', variantId: app.state.project.photos.find((p) => p.id === 'w1').activeVariant }
  const exposure = async () => (await backend.core.execute({ cmd: 'getDocument' }, doc)).result.document
  await app.setRating('w1', 5)
  const edited = await backend.core.execute({ cmd: 'setOperation', layerId: 'base', type: 'adjust.tone', params: { exposure: 1.25 } }, doc)
  assert.equal(edited.ok, true)
  const document = await exposure()
  app.navigate({ name: 'home' })
  await waitFor(() => app.state.recent.status === 'ready' && app.state.recent.items[0]?.id === 'p-weekend', '首页的最近项目')
  assert.ok(app.state.recent.items[0].summary, '是正常的项目，不是找不到的')
  const others = app.state.settings.recent.slice(1)
  assert.ok(others.length > 1)

  app.forgetRecent('p-weekend')
  assert.deepEqual(app.state.settings.recent, others)
  assert.deepEqual(app.state.recent.items.map((r) => r.id), others.map((r) => r.id))
  assert.equal(app.state.project.summary.id, 'p-weekend', '正开着的照常开着')
  assert.equal(app.state.notices.length, 0)
  await app.saveNow()
  app.dispose()

  // 关掉重开：仍然没有；自己再选同一个文件夹：回到最前，星级和修改都在
  const again = new AppModel(backend)
  await again.init()
  assert.deepEqual(again.state.settings.recent, others)
  assert.deepEqual(again.state.recent.items.map((r) => r.id), others.map((r) => r.id))
  await again.openFolder()
  await waitFor(() => again.state.project?.scan === 'done', '扫描完成')
  assert.equal(again.state.project.summary.id, 'p-weekend')
  assert.deepEqual(again.state.settings.recent.map((r) => r.id), ['p-weekend', ...others.map((r) => r.id)])
  assert.equal(again.state.project.photos.find((p) => p.id === 'w1').rating, 5)
  assert.deepEqual(await exposure(), document)
  again.dispose()
})

test('移除时最近项目正在刷新：刷新的结果不会让它又冒出来', async () => {
  const { app } = await setup()
  const ids = app.state.settings.recent.map((r) => r.id)
  const refreshing = app.refreshRecent()
  app.forgetRecent(ids[1])
  await refreshing
  assert.equal(app.state.recent.status, 'ready')
  assert.deepEqual(app.state.recent.items.map((r) => r.id), ids.filter((_, i) => i !== 1))
  app.dispose()
})

test('点格子里的旗标：没标过的标为留用，留用和排除都去掉；写进后端', async () => {
  assert.deepEqual(['none', 'pick', 'reject'].map(clickFlag), ['pick', 'none', 'none'])
  const { app } = await setup()
  await openWeekend(app)
  await app.setFlag('w1', 'none')
  for (const want of ['pick', 'none']) {
    await app.setFlag('w1', clickFlag(app.photo('w1').flag))
    assert.equal(app.photo('w1').flag, want)
  }
  app.dispose()
})

test('自动保存失败一直提醒，恢复后收起', async () => {
  const { app, backend } = await setup()
  backend.setSaveState({ projectId: 'p-weekend', error: { code: 'disk-full' } })
  const failed = () => app.state.notices.filter((n) => n.key.startsWith('notice.saveFailed'))
  assert.deepEqual(failed().map((n) => [n.key, n.sticky]), [['notice.saveFailed.diskFull', true]])
  // 后端每两秒再试一次：原因没变，同一条提示留着不动；变了才换
  const { id } = failed()[0]
  backend.setSaveState({ projectId: 'p-weekend', error: { code: 'disk-full' } })
  assert.deepEqual(failed().map((n) => n.id), [id])
  backend.setSaveState({ projectId: 'p-weekend', error: { code: 'offline' } })
  assert.deepEqual(failed().map((n) => n.key), ['notice.saveFailed.offline'])
  backend.setSaveState({ projectId: 'p-weekend', error: null })
  assert.deepEqual(failed(), [])
  assert.ok(app.state.notices.some((n) => n.key === 'notice.saveRecovered'))
  app.dispose()
})

test('自动保存失败的提示按原因分：不会一直自动再试的那几类不说"会自动再试"', async () => {
  const { app, backend } = await setup()
  const keyOf = (code) => {
    backend.setSaveState({ projectId: 'p-weekend', error: { code } })
    return app.state.notices.find((n) => n.key.startsWith('notice.saveFailed')).key.split('.').at(-1)
  }
  assert.deepEqual(['offline', 'timeout', 'permission', 'not-found', 'busy', 'disk-full'].map(keyOf), ['offline', 'timeout', 'permission', 'notFound', 'busy', 'diskFull'])
  for (const code of ['other', 'corrupt', 'cancelled', 'someFutureError']) assert.equal(keyOf(code), 'other', code)
  app.dispose()
})

test('新建修法后它成为当前修法；换修法记在后端', async () => {
  const { app, backend } = await setup()
  await openWeekend(app)
  const entry = await app.createVariant('w3')
  assert.equal(entry.variants.length, 2)
  assert.equal(app.photo('w3').activeVariant, entry.variants[1].id)
  await app.setActiveVariant('w3', 'v1')
  assert.equal(app.photo('w3').activeVariant, 'v1')
  backend.injectFault('project.variant', 'disk-full')
  await app.setActiveVariant('w3', entry.variants[1].id)
  assert.ok(app.state.notices.some((n) => n.key === 'notice.variantSwitchFailed'))
  app.dispose()
})

// ---------- V10：每种错误注入每个接口 ----------

// 每个接口：怎样触发、触发后界面上应该看到什么、清掉错误后再做一次能成功
const FLOWS = {
  'core.document': {
    async run({ app, ed }) {
      await ed.open('p-weekend', 'w1', 'v1')
    },
    seen: ({ ed }, code) => ed.state.status === 'failed' && ed.state.error.code === code,
    async recover({ ed }) {
      ed.retry()
      await waitFor(() => ed.state.status === 'ready', '重新打开文档')
    },
  },
  'core.history': {
    async run({ ed }) {
      await ed.open('p-weekend', 'w1', 'v1')
    },
    seen: ({ ed }, code) => ed.state.status === 'failed' && ed.state.error.code === code,
    async recover({ ed }) {
      ed.retry()
      await waitFor(() => ed.state.status === 'ready', '重新打开文档')
    },
  },
  'core.modify': {
    async before({ ed }) {
      await ed.open('p-weekend', 'w1', 'v1')
    },
    async run({ ed }) {
      ed.setParams('base', 'adjust.tone', { exposure: 1 })
      await ed.idle()
    },
    seen: ({ app, ed }, code) => app.state.notices.some((n) => n.key === 'notice.editFailed' && n.error.code === code) && ed.state.status === 'ready',
    async recover({ ed }) {
      ed.setParams('base', 'adjust.tone', { exposure: 1 })
      await ed.idle()
      assert.equal(ed.state.doc.document.layers[0].content.operations.find((o) => o.type === 'adjust.tone').params.exposure, 1)
    },
  },
  'core.preview': {
    async before({ ed }) {
      await ed.open('p-weekend', 'w1', 'v1')
    },
    async run(ctx) {
      ctx.err = await ed(ctx).preview({ x: 0, y: 0, width: 1, height: 1 }, 30, 20, 'all').catch((e) => e)
    },
    seen: (ctx, code) => ctx.err?.error?.code === code,
    async recover(ctx) {
      const f = await ed(ctx).preview({ x: 0, y: 0, width: 1, height: 1 }, 30, 20, 'all')
      assert.equal(f.width, 30)
    },
  },
  'core.measure': {
    async before({ ed }) {
      await ed.open('p-weekend', 'w1', 'v1')
    },
    async run(ctx) {
      ctx.err = await ed(ctx).histogram().catch((e) => e)
    },
    seen: (ctx, code) => ctx.err?.error?.code === code,
    async recover(ctx) {
      const h = await ed(ctx).histogram()
      assert.equal(h.luminance.length, 256)
    },
  },
  'view.open': {
    async run({ ed }) {
      await ed.open('p-weekend', 'w1', 'v1')
    },
    // 照片打不开时修改记录照样看得到，但不能改
    seen: ({ ed }, code) => ed.state.status === 'failed' && ed.state.error.code === code && !!ed.state.doc,
    async recover({ ed }) {
      const { revision } = ed.state.doc
      ed.setParams('base', 'adjust.tone', { exposure: 1 })
      await ed.idle()
      ed.retry()
      await waitFor(() => ed.state.status === 'ready', '重新打开照片')
      assert.equal(ed.state.doc.revision, revision)
    },
  },
  'project.pick': {
    async run({ app }) {
      await app.openFolder()
    },
    seen: ({ app }, code) => app.state.notices.some((n) => n.key === 'notice.pickFailed' && n.error.code === code) && !app.state.opening,
    async recover({ app }) {
      await app.openFolder()
      await waitFor(() => app.state.project?.scan === 'done', '打开文件夹')
    },
  },
  'project.open': {
    async run({ app }) {
      await app.openProject('p-weekend')
    },
    seen: ({ app }, code) => {
      const n = app.state.notices.find((x) => x.key === 'notice.openFailed' && x.error.code === code)
      return !!n && !!n.action && app.state.route.name === 'home' && !app.state.opening
    },
    async recover({ app }) {
      app.state.notices.find((x) => x.key === 'notice.openFailed').action.run()
      await waitFor(() => app.state.project?.scan === 'done', '重试打开')
    },
  },
  'project.describe': {
    async run({ app }) {
      await app.refreshRecent()
    },
    seen: ({ app }, code) => app.state.recent.status === 'failed' && app.state.notices.some((n) => n.key === 'notice.recentFailed' && n.error.code === code),
    async recover({ app }) {
      await app.refreshRecent()
      assert.equal(app.state.recent.status, 'ready')
    },
  },
  'project.scan': {
    async run({ app }) {
      await app.openProject('p-weekend')
      await waitFor(() => app.state.project?.scan !== 'scanning', '扫描结束')
    },
    // 用户取消的不弹提示，但网格要停在"没扫完"的状态，能重新扫
    seen: ({ app }, code) =>
      app.state.project.scan === 'failed' && app.state.project.scanError.code === code && (code === 'cancelled' || app.state.notices.some((n) => n.key === 'notice.scanFailed')),
    async recover({ app }) {
      app.rescan()
      await waitFor(() => app.state.project.scan === 'done', '重新扫描')
      assert.equal(app.state.project.photos.length, 17)
    },
  },
  'project.mark': {
    async before({ app }) {
      await openWeekend(app)
    },
    async run({ app }) {
      await app.setRating('w1', 5)
    },
    seen: ({ app }, code) => app.photo('w1').rating !== 5 && app.state.notices.some((n) => n.key === 'notice.markFailed' && n.error.code === code),
    async recover({ app }) {
      await app.setRating('w1', 5)
      assert.equal(app.photo('w1').rating, 5)
    },
  },
  'project.variant': {
    async before({ app }) {
      await openWeekend(app)
    },
    async run(ctx) {
      ctx.result = await ctx.app.createVariant('w1')
    },
    seen: (ctx, code) => ctx.result === null && ctx.app.state.notices.some((n) => n.key === 'notice.variantFailed' && n.error.code === code),
    async recover({ app }) {
      const e = await app.createVariant('w1')
      assert.ok(e.variants.length >= 2)
    },
  },
  'project.thumbnail': {
    async before({ app }) {
      await openWeekend(app)
    },
    async run(ctx) {
      ctx.loader = new ThumbLoader(ctx.backend.project)
      ctx.err = await ctx.loader.load({ projectId: 'p-weekend', photoId: 'w1', variantId: null, edge: 64, version: 0 }).promise.catch((e) => e)
    },
    seen: (ctx, code) => ctx.err?.error?.code === code,
    async recover(ctx) {
      const f = await ctx.loader.load({ projectId: 'p-weekend', photoId: 'w1', variantId: null, edge: 64, version: 0 }).promise
      assert.ok(f.width > 0)
    },
  },
  'export.info': {
    async before(ctx) {
      await openWeekend(ctx.app)
      ctx.ex = new ExportModel(ctx.app)
    },
    async run({ ex }) {
      await ex.open('p-weekend', [{ photoId: 'w1', variantId: 'v1' }])
    },
    // 错误写在导出窗口里，窗口不消失；关掉重开再试
    seen: ({ ex }, code) => ex.state.dialog?.error?.code === code,
    async recover({ ex }) {
      ex.close()
      await ex.open('p-weekend', [{ photoId: 'w1', variantId: 'v1' }])
      assert.ok(ex.state.dialog.info && !ex.state.dialog.error)
      ex.dispose()
    },
  },
  'export.pick': {
    async before(ctx) {
      await FLOWS['export.start'].before(ctx)
    },
    async run({ ex }) {
      await ex.pickFolder()
    },
    seen: ({ ex }, code) => ex.state.dialog?.error?.code === code,
    async recover({ ex }) {
      await ex.pickFolder()
      assert.equal(ex.state.dialog.info.target.token, 'fake-export:2')
      assert.equal(ex.state.dialog.error, null)
      ex.dispose()
    },
  },
  'export.start': {
    async before(ctx) {
      await openWeekend(ctx.app)
      ctx.ex = new ExportModel(ctx.app)
      await ctx.ex.open('p-weekend', [{ photoId: 'w1', variantId: 'v1' }])
    },
    async run({ ex }) {
      await ex.start()
    },
    seen: ({ ex }, code) => ex.state.dialog?.error?.code === code && !ex.state.dialog.starting && !ex.state.jobs.length,
    async recover({ ex }) {
      assert.ok(await ex.start())
      await waitFor(() => ex.state.jobs[0]?.phase === 'finished', '导出完成')
      assert.equal(ex.state.jobs[0].succeeded, 1)
      ex.dispose()
    },
  },
  'app.settings': {
    // 读设置出错：用默认设置、只读、提示；用户恢复默认后可以写
    fresh: true,
    async run(ctx) {
      ctx.app = new AppModel(ctx.backend)
      await ctx.app.init()
    },
    seen: ({ app }, code) => app.state.ready && app.state.settingsReadOnly && app.state.notices.some((n) => n.key === 'notice.settingsLoadFailed' && n.error.code === code),
    async recover({ app }) {
      app.resetSettings()
      app.updateSettings({ language: 'en' })
      await app.saveNow()
      assert.ok(!app.state.notices.some((n) => n.key === 'notice.settingsSaveFailed'))
    },
  },
  'app.cache': {
    async run({ app }) {
      await app.clearCache()
    },
    seen: ({ app }, code) => !app.state.cache.clearing && app.state.notices.some((n) => n.key === 'notice.cacheFailed' && n.error.code === code),
    async recover({ app }) {
      await app.clearCache()
      assert.equal(app.state.cache.info.bytes, 0)
    },
  },
}
const ed = (ctx) => ctx.ed

test('V10：每一种错误注入每一个接口，都有提示，清掉后能接着用', async () => {
  const unused = FAULT_TARGETS.filter((t) => !FLOWS[t])
  assert.deepEqual(unused, [])
  let cases = 0
  for (const target of Object.keys(FLOWS)) {
    const flow = FLOWS[target]
    for (const code of ALL_CODES) {
      const backend = new FakeBackend({ latency: 0 })
      const ctx = { backend, app: null, ed: null }
      if (!flow.fresh) {
        ctx.app = new AppModel(backend)
        await ctx.app.init()
        ctx.ed = new EditorModel(ctx.app)
        if (target.startsWith('core.') || target.startsWith('view.')) await openWeekend(ctx.app)
      }
      if (flow.before) await flow.before(ctx)
      backend.injectFault(target, code)
      await flow.run(ctx)
      await tick()
      assert.ok(flow.seen(ctx, code), `${target} × ${code}：没有看到提示或界面状态不对`)
      backend.clearFaults()
      await flow.recover(ctx)
      ctx.app.dispose()
      cases++
    }
  }
  assert.equal(cases, FAULT_TARGETS.length * ALL_CODES.length)
})
