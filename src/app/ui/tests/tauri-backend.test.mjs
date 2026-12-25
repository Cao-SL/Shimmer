// 真实后端的适配层（src/backend/tauri/）：外壳的数据和错误换成界面的形状。
// 外壳用一个假的 __TAURI_INTERNALS__ 代替；回来的数据照外壳命令的形状手写（字段名由外壳自己的测试核对）。
import assert from 'node:assert/strict'
import test from 'node:test'
import { TauriBackend } from '../src/backend/tauri/index.ts'
import { parseFrame } from '../src/backend/tauri/convert.ts'
import { mapError } from '../src/backend/tauri/errors.ts'
import { ALL_ERROR_CODES, BackendError } from '../src/contract/errors.ts'
import { AppModel } from '../src/model/app.ts'

/** 装一个假外壳：handlers 是命令名 → 处理函数，返回收到的调用和往通道发事件的办法 */
function shell(handlers) {
  const callbacks = new Map()
  const calls = []
  let id = 0
  globalThis.window = {
    __TAURI_INTERNALS__: {
      transformCallback: (f) => (callbacks.set(++id, f), id),
      unregisterCallback: (i) => callbacks.delete(i),
      invoke: async (cmd, args) => {
        calls.push([cmd, args])
        if (handlers[cmd]) return handlers[cmd](args)
        return null
      },
    },
  }
  const next = new Map()
  const send = (channel, message) => {
    const index = next.get(channel.id) ?? 0
    next.set(channel.id, index + 1)
    callbacks.get(channel.id)({ index, message })
  }
  const channelOf = (cmd) => calls.find(([c]) => c === cmd)[1].events
  return { calls, send, channelOf }
}
const texts = () => ({ pickFolder: '选文件夹', pickPhotos: '选照片', photoFilter: '照片', pickProjectsLocation: '选位置', pickExportFolder: '选导出位置' })
const settle = () => new Promise((r) => setTimeout(r, 0))

const photo = (id, extra = {}) => ({
  id,
  fileName: `${id}.ARW`,
  kind: 'raw',
  format: 'ARW',
  captureTime: null,
  width: null,
  height: null,
  sizeBytes: 5,
  rating: 0,
  flag: 'none',
  status: 'ok',
  variants: [{ id: 'v', name: '修法 1', edited: false }],
  activeVariant: 'v',
  edited: false,
  ...extra,
})
const summary = (extra = {}) => ({ id: 'p', name: '周末', sources: [], photoCount: 2, photoIds: ['a', 'b'], tookOverLock: false, ...extra })
const card = { id: 'p', name: '周末', kind: 'folder', locationLabel: 'D › 周末', storage: 'local', online: true, photoCount: 2, lastOpened: null, cover: 'a' }

test('错误换成界面认识的代码，不带路径和原文', () => {
  const io = (kind) => mapError({ code: 'io', message: 'x', io: { kind, op: 'read', path: 'D:\\私人\\a.ARW', retryable: true } })
  assert.deepEqual(io('permissionDenied'), { code: 'permission' })
  assert.deepEqual(io('notFound'), { code: 'not-found' })
  assert.deepEqual(io('diskFull'), { code: 'disk-full' })
  assert.deepEqual(io('以后的新分类'), { code: 'other' })
  assert.deepEqual(mapError({ code: 'photoUnopenable', message: 'x', reason: 'timeout' }), { code: 'photoUnopenable', args: { reason: 'timeout' } })
  assert.deepEqual(mapError({ code: 'unknownProject', message: 'x' }), { code: 'not-found' })
  assert.deepEqual(mapError({ code: 'editsUnreadable' }), { code: 'corrupt' })
  for (const raw of [null, 'x', new Error('x'), { code: 7 }, { code: '没见过的' }]) assert.deepEqual(mapError(raw), { code: 'other' })
  for (const code of ['unknownToken', 'unknownPhoto', 'unknownVariant', 'unknownScan', 'lastVariant', 'invalidInput', 'unreadable', 'readOnly', 'cancelled', 'unsupportedVersion', 'invalidValue'])
    assert.ok(ALL_ERROR_CODES.includes(mapError({ code }).code) && mapError({ code }).code !== 'other', code)
})

test('一帧像素：头和长度对得上才认', () => {
  const buf = new ArrayBuffer(16 + 2 * 3 * 4)
  const head = new DataView(buf)
  head.setUint32(0, 2, true)
  head.setUint32(4, 3, true)
  head.setFloat32(8, 12.5, true)
  new Uint8Array(buf)[16] = 200
  const f = parseFrame(buf)
  assert.deepEqual([f.width, f.height, f.renderMs, f.pixels.length, f.pixels[0]], [2, 3, 12.5, 24, 200])
  assert.throws(() => parseFrame(buf.slice(0, 30)), BackendError)
  assert.throws(() => parseFrame(new ArrayBuffer(3)), BackendError)
  assert.throws(() => parseFrame([1, 2]), BackendError)
})

test('命令：修改带上照片和修法，外壳的错误变成结构化错误', async () => {
  const s = shell({
    edit_command: ({ request }) => JSON.stringify({ apiVersion: '1.0', ok: true, result: { kind: 'history', echo: JSON.parse(request).cmd } }),
    view_open: () => {
      throw { code: 'photoUnopenable', message: '坏了', reason: 'corrupt' }
    },
  })
  const b = new TauriBackend(texts)
  const doc = { photoId: 'a', variantId: 'v' }
  const reply = await b.core.execute({ cmd: 'getHistory' }, doc)
  assert.equal(reply.result.echo, 'getHistory')
  assert.deepEqual(s.calls.at(-1)[1].doc, doc)
  await assert.rejects(b.view.open('p', 'a'), (e) => e.error.code === 'photoUnopenable' && e.error.args.reason === 'corrupt')
})

test('打开和扫描：分批、视频等没有编号的文件、离线的已知照片补上', async () => {
  const s = shell({
    project_open_folder: () => summary({ readOnly: { reason: 'newerVersion', message: '' } }),
    project_cards: ({ ids }) => ids.map((id) => (id === 'p' ? card : null)),
    project_scan: () => 'scan1',
    project_describe: ({ ids }) => ids.map((id) => photo(id, { status: 'offline', activeVariant: '' })),
  })
  const b = new TauriBackend(texts)
  const opened = await b.project.openFolder('t1')
  assert.equal(opened.readOnly, 'newer-version')
  assert.deepEqual(opened.project, card)

  const events = []
  b.project.scan('p', (e) => events.push(e))
  const ch = s.channelOf('project_scan')
  s.send(ch, { type: 'batch', photos: [photo('a')], folders: [], others: [{ name: '片段.mp4', kind: 'video' }, { name: '说明.txt', kind: 'other' }] })
  s.send(ch, { type: 'failed', error: { kind: 'offline', op: 'list', path: 'X:\\', retryable: true } })
  s.send(ch, { type: 'done', listed: 1, ignored: 0, photos: 1, added: 0, offline: 1 })
  await settle()
  assert.deepEqual(events.map((e) => e.kind), ['batch', 'batch', 'failed'])
  assert.deepEqual(events[0].photos.map((p) => [p.fileName, p.kind, p.format]), [['a.ARW', 'photo', 'ARW'], ['片段.mp4', 'video', 'MP4'], ['说明.txt', 'other', 'TXT']])
  assert.deepEqual(events[1].photos.map((p) => [p.id, p.status, p.activeVariant]), [['b', 'offline', null]])
  assert.equal(events[2].error.code, 'offline')
})

test('子文件夹：跟着扫描事件送来，令牌原样交回去打开；上一层由外壳给', async () => {
  const s = shell({
    project_open_folder: ({ token }) => summary({ id: token === 't-sub' ? 'q' : 'p' }),
    project_cards: ({ ids }) => ids.map((id) => ({ ...card, id })),
    project_parent: ({ projectId }) => (projectId === 'q' ? 't-top' : null),
    project_scan: () => 'scan1',
  })
  const b = new TauriBackend(texts)
  assert.equal((await b.project.openFolder('t-top')).parent, null)
  const events = []
  b.project.scan('p', (e) => events.push(e))
  const ch = s.channelOf('project_scan')
  // 一批里可以只有文件夹
  s.send(ch, { type: 'batch', photos: [], folders: [{ name: '第 2 天', token: 't-sub' }], others: [] })
  s.send(ch, { type: 'done', listed: 1, ignored: 0, photos: 0, added: 0, offline: 0 })
  await settle()
  assert.deepEqual(events, [
    { kind: 'batch', photos: [], folders: [{ kind: 'folder', id: 'folder/第 2 天', name: '第 2 天', token: 't-sub' }] },
    { kind: 'done', total: 0 },
  ])
  const opened = await b.project.openFolder(events[0].folders[0].token)
  assert.deepEqual([opened.project.id, opened.parent], ['q', 't-top'])
})

test('真实外壳的数据层：进出子文件夹不进最近项目，打开文件夹、打开照片、从最近点开照常记', async () => {
  const s = shell({
    settings_load: () => null,
    project_pick_folder: () => 't-top',
    project_pick_photos: () => ['t-photo'],
    project_open_folder: ({ token }) => summary({ id: token === 't-sub' ? 'q' : 'p' }),
    project_open_known: ({ projectId }) => summary({ id: projectId }),
    project_open_photos: () => summary({ id: 'loose' }),
    project_photo_ids: () => ['a'],
    project_cards: ({ ids }) => ids.map((id) => ({ ...card, id })),
    project_parent: ({ projectId }) => (projectId === 'q' ? 't-top' : null),
    project_scan: () => 'scan1',
  })
  const app = new AppModel(new TauriBackend(texts))
  await app.init()
  const now = () => [app.state.project.summary.id, app.state.settings.recent.map((r) => r.id)]
  await app.openFolder()
  assert.deepEqual(now(), ['p', ['p']])
  await app.openPhotos()
  assert.deepEqual(now(), ['loose', ['loose', 'p']])
  await app.openProject('p')
  assert.deepEqual(now(), ['p', ['p', 'loose']])
  const before = app.state.settings.recent
  await app.openSubfolder({ kind: 'folder', id: 'folder/第 2 天', name: '第 2 天', token: 't-sub' })
  assert.equal(app.state.project.summary.id, 'q')
  assert.equal(app.state.settings.recent, before)
  await app.openParent()
  assert.equal(app.state.project.summary.id, 'p')
  assert.equal(app.state.settings.recent, before)
  assert.deepEqual(s.calls.filter(([c]) => c === 'project_open_folder').map(([, a]) => a.token), ['t-top', 't-sub', 't-top'])
  await app.saveNow()
  assert.deepEqual(s.calls.findLast(([c]) => c === 'settings_save')[1].value.recent, before)
  app.dispose()
})

test('真实外壳的数据层：从最近项目里移除只存设置，不调用别的命令；再打开就回来', async () => {
  let saved = { version: 1, recent: ['p', 'q', 'r'].map((id) => ({ id, openedAt: '2026-12-20T00:00:00.000Z' })) }
  const s = shell({
    settings_load: () => saved,
    settings_save: ({ value }) => void (saved = value),
    project_cards: ({ ids }) => ids.map((id) => ({ ...card, id })),
    project_pick_folder: () => 't-q',
    project_open_folder: () => summary({ id: 'q' }),
    project_photo_ids: () => ['a'],
    project_parent: () => null,
    project_scan: () => 'scan1',
  })
  const app = new AppModel(new TauriBackend(texts))
  await app.init()
  assert.ok(app.state.recent.items.every((r) => r.summary))
  const before = s.calls.length
  app.forgetRecent('q')
  await app.saveNow()
  assert.deepEqual(s.calls.slice(before).map(([c]) => c), ['settings_save'])
  assert.deepEqual(saved.recent.map((r) => r.id), ['p', 'r'])
  assert.deepEqual(app.state.recent.items.map((r) => r.id), ['p', 'r'])
  await app.openFolder()
  assert.deepEqual(app.state.settings.recent.map((r) => r.id), ['q', 'p', 'r'])
  await app.saveNow()
  assert.deepEqual(saved.recent.map((r) => r.id), ['q', 'p', 'r'])
  app.dispose()
})

test('扫描：全在线时直接结束；取消后不再送事件', async () => {
  const s = shell({ project_scan: () => 'scan1' })
  const b = new TauriBackend(texts)
  const events = []
  const h = b.project.scan('p', (e) => events.push(e))
  const ch = s.channelOf('project_scan')
  s.send(ch, { type: 'done', listed: 0, ignored: 0, photos: 0, added: 0, offline: 0 })
  await settle()
  assert.deepEqual(events, [{ kind: 'done', total: 0 }])
  h.cancel()
  s.send(ch, { type: 'batch', photos: [photo('a')], folders: [], others: [] })
  await settle()
  assert.equal(events.length, 1)
  assert.deepEqual(s.calls.at(-1), ['project_scan_control', { scanId: 'scan1', action: 'cancel' }])
})

test('选照片：文件框的文字按界面语言给，没选是 null，打开后按编号给回来', async () => {
  let picked = []
  const s = shell({
    project_pick_photos: () => picked,
    project_open_photos: () => summary(),
    project_cards: () => [{ ...card, kind: 'loose' }],
    project_photo_ids: () => ['b', null],
  })
  const b = new TauriBackend(texts)
  assert.equal(await b.project.pickPhotos(), null)
  assert.deepEqual(s.calls.at(-1)[1], { title: '选照片', filter: '照片' })
  picked = ['t1', 't2']
  assert.deepEqual(await b.project.pickPhotos(), picked)
  assert.deepEqual((await b.project.openPhotos(picked)).photoIds, ['b'])
})

test('项目事件分给各自的监听：照片状态、保存失败和恢复', () => {
  const s = shell({})
  const b = new TauriBackend(texts)
  const got = []
  b.project.onPhotoStatus((e) => got.push(e))
  const off = b.project.onSaveState((e) => got.push(e))
  const ch = s.channelOf('project_subscribe')
  s.send(ch, { type: 'photoStatus', projectId: 'p', photoId: 'a', status: 'unreadable', reason: 'corrupt' })
  s.send(ch, { type: 'saveFailed', projectId: 'p', error: { kind: 'diskFull', op: 'write', path: 'D:\\x', retryable: true } })
  s.send(ch, { type: 'saveRecovered', projectId: 'p' })
  off()
  s.send(ch, { type: 'saveRecovered', projectId: 'p' })
  assert.deepEqual(got, [
    { projectId: 'p', photoIds: ['a'], status: 'unreadable', reason: 'corrupt' },
    { projectId: 'p', error: { code: 'disk-full' } },
    { projectId: 'p', error: null },
  ])
})

test('项目事件：整个位置断开一次说完、位置的状态、配对', () => {
  const s = shell({})
  const b = new TauriBackend(texts)
  const got = []
  b.project.onPhotoStatus((e) => got.push(e))
  b.project.onLocation((e) => got.push(e))
  b.project.onPairs((e) => got.push(e))
  b.project.onListed((e) => got.push([e.projectId, e.photos.map((p) => [p.id, p.kind]), e.folders.map((f) => f.token)]))
  const ch = s.channelOf('project_subscribe')
  s.send(ch, { type: 'photoStatuses', projectId: 'p', photoIds: ['a', 'b'], status: 'offline', reason: 'permissionDenied' })
  s.send(ch, { type: 'location', projectId: 'p', state: 'missing' })
  const pairs = [{ photoId: 'a', companionId: 'b', rating: 2, flag: 'pick' }]
  s.send(ch, { type: 'pairs', projectId: 'p', pairs })
  s.send(ch, { type: 'listed', projectId: 'p', photos: [photo('n')], folders: [{ name: '第二天', token: 't9' }], others: [{ name: 'a.mp4', kind: 'video' }] })
  assert.deepEqual(got, [
    { projectId: 'p', photoIds: ['a', 'b'], status: 'offline', reason: 'permission' },
    { projectId: 'p', state: 'missing' },
    { projectId: 'p', pairs },
    ['p', [['n', 'photo'], ['other/a.mp4', 'video']], ['t9']],
  ])
})

test('重新关联、打开照片的进展、设置：参数照外壳的命令传', async () => {
  const report = { total: 3, matched: 2, changed: ['a.ARW'], missing: [], unreadable: [], applied: false }
  const s = shell({ project_relink_folder: () => report, project_relink_apply: () => ({ ...report, applied: true }), view_open: () => ({ width: 1, height: 1, raw: null, warnings: [] }) })
  const b = new TauriBackend(texts)
  const seen = []
  assert.deepEqual(await b.project.checkRelink('p', 't', (done, total) => seen.push([done, total])), report)
  const [, args] = s.calls.find(([c]) => c === 'project_relink_folder')
  assert.deepEqual([args.projectId, args.token], ['p', 't'])
  s.send(args.progress, { done: 1, total: 3 })
  assert.deepEqual(seen, [[1, 3]])
  await b.view.open('p', 'a', (p) => seen.push(p))
  s.send(s.calls.find(([c]) => c === 'view_open')[1].progress, { phase: 'copying', done: 1, total: 2 })
  assert.deepEqual(seen.at(-1), { phase: 'copying', done: 1, total: 2 })
  await b.view.cancelOpen('a')
  assert.equal((await b.project.applyRelink('p')).applied, true)
  await b.project.cancelRelink()
  await b.app.configureIo({ originalsMaxBytes: 5, watchSeconds: 0 })
  assert.deepEqual(s.calls.slice(-4), [
    ['view_open_cancel', { photoId: 'a' }],
    ['project_relink_apply', { projectId: 'p' }],
    ['project_relink_cancel', {}],
    ['io_configure', { config: { originalsMaxBytes: 5, watchSeconds: 0 } }],
  ])
})

test('打星、标旗、换修法的命令不返回照片：改完再取一次', async () => {
  const now = photo('a')
  const s = shell({
    project_set_rating: ({ rating }) => ((now.rating = rating), null),
    project_set_flag: ({ flag }) => ((now.flag = flag), null),
    project_set_active_variant: ({ variantId }) => ((now.activeVariant = variantId), null),
    project_describe: ({ ids }) => (ids[0] === 'a' ? [{ ...now }] : []),
  })
  const b = new TauriBackend(texts)
  assert.equal((await b.project.setRating('p', 'a', 4)).rating, 4)
  const flagged = await b.project.setFlag('p', 'a', 'pick')
  assert.deepEqual([flagged.rating, flagged.flag, flagged.kind], [4, 'pick', 'photo'])
  assert.equal((await b.project.setActiveVariant('p', 'a', 'w')).activeVariant, 'w')
  assert.deepEqual(s.calls.map(([c]) => c).filter((c) => c !== 'project_describe'), ['project_set_rating', 'project_set_flag', 'project_set_active_variant'])
  await assert.rejects(b.project.setRating('p', '没有', 1), BackendError)
})

test('关窗口：等界面写完再回话；写失败、没有人监听也回话', async () => {
  const s = shell({})
  const b = new TauriBackend(texts)
  const ready = () => s.calls.filter(([c]) => c === 'close_ready').length
  let finish
  const off = b.app.onClose(() => new Promise((r) => (finish = r)))
  const ch = s.channelOf('close_subscribe')
  s.send(ch, { type: 'ask' })
  await settle()
  assert.equal(ready(), 0, '还没写完就回话了')
  finish()
  await settle()
  assert.equal(ready(), 1)
  off()
  const offFailing = b.app.onClose(() => Promise.reject(new Error('写不了')))
  s.send(ch, { type: 'ask' })
  await settle()
  assert.equal(ready(), 2)
  offFailing()
  s.send(ch, { type: 'ask' })
  await settle()
  assert.equal(ready(), 3)
})

test('写不进去：关项目返回没存成的内容，不当成出错；关窗口被拦下时告诉界面，都不带路径', async () => {
  const raw = { projectId: 'p', unsavedProject: true, unsavedPhotos: ['a', 'b'], error: { kind: 'diskFull', op: 'write', path: 'D:\\私人', retryable: true } }
  const unsaved = { projectId: 'p', marks: true, photoIds: ['a', 'b'], error: { code: 'disk-full' } }
  let refuse = true
  const s = shell({
    project_close: ({ discard }) => {
      if (refuse && !discard) throw { code: 'notSaved', message: 'x', unsaved: raw }
      return null
    },
  })
  const b = new TauriBackend(texts)
  assert.deepEqual(await b.project.close('p'), unsaved)
  assert.equal(await b.project.close('p', true), null)
  assert.deepEqual(s.calls.filter(([c]) => c === 'project_close').map(([, a]) => a.discard), [false, true])
  refuse = false
  assert.equal(await b.project.close('p'), null)

  // 界面能出提示时才告诉外壳可以一直拦
  b.app.onClose(() => Promise.resolve())
  const ch = s.channelOf('close_subscribe')
  const canPrompt = () => s.calls.filter(([c]) => c === 'close_ready').at(-1)[1].canPrompt
  s.send(ch, { type: 'ask' })
  await settle()
  assert.equal(canPrompt(), false)
  const got = []
  const off = b.app.onCloseRefused((u) => got.push(u))
  s.send(ch, { type: 'ask' })
  await settle()
  assert.equal(canPrompt(), true)
  s.send(ch, { type: 'refused', unsaved: [raw] })
  off()
  assert.deepEqual(got, [[unsaved]])
  await b.app.closeWindow(true)
  assert.deepEqual(s.calls.at(-1), ['close_window', { discard: true }])
})

test('打开项目时文件读不出来：换成文件层的错误，不当成空项目', async () => {
  const io = () => {
    throw { code: 'io', message: 'x', io: { kind: 'timeout', op: 'listDir', path: 'D:\\私人', retryable: true } }
  }
  const s = shell({ project_open_known: io, project_open_folder: io, project_cards: () => [], engine_info: () => ({ backend: 'cpu' }) })
  const app = new AppModel(new TauriBackend(texts))
  await app.init()
  await app.openProject('p')
  assert.equal(app.state.project, null)
  assert.equal(app.state.route.name, 'home')
  const n = app.state.notices.find((x) => x.key === 'notice.openFailed')
  assert.equal(n.error.code, 'timeout')
  assert.ok(s.calls.some(([c]) => c === 'project_open_known'))
  app.dispose()
})

test('改完设置马上关窗口：设置在回话之前已经写了', async () => {
  const saved = []
  const s = shell({ settings_save: ({ value }) => void saved.push(value), engine_info: () => ({ backend: 'cpu' }), project_cards: () => [] })
  const app = new AppModel(new TauriBackend(texts))
  await app.init()
  app.backend.app.onClose(() => app.flush())
  app.updateSettings({ language: 'en' })
  s.send(s.channelOf('close_subscribe'), { type: 'ask' })
  for (let i = 0; i < 20 && !s.calls.some(([c]) => c === 'close_ready'); i++) await settle()
  const order = s.calls.map(([c]) => c)
  assert.ok(order.includes('close_ready'))
  assert.ok(order.indexOf('settings_save') >= 0 && order.indexOf('settings_save') < order.indexOf('close_ready'))
  assert.equal(saved.at(-1).language, 'en')
  app.dispose()
})

test('导出：参数照外壳的命令传，重新载入时队列里已有的接着显示，进展送到界面', async () => {
  const status = (extra) => ({ id: 1, phase: 'running', total: 2, succeeded: 0, failures: [], current: null, progress: 0, unrecorded: 0, incomplete: 0, ...extra })
  const s = shell({
    export_subscribe: () => [status()],
    export_pick_folder: () => null,
    export_info: () => {
      throw { code: 'io', message: 'x', io: { kind: 'offline', op: 'read', path: 'D:\\私人', retryable: true } }
    },
    export_start: () => status({ id: 2, phase: 'waiting' }),
  })
  const b = new TauriBackend(texts)
  const seen = []
  b.export.onStatus((x) => seen.push([x.id, x.succeeded]))
  await settle()
  s.send(s.channelOf('export_subscribe'), status({ succeeded: 1 }))
  assert.deepEqual(seen, [[1, 0], [1, 1]])

  assert.equal(await b.export.pickFolder('t'), null)
  await b.export.start('p', [{ photoId: 'a', variantId: 'v' }], { version: 1 }, 't', '20261216')
  await b.export.estimate('p', ['a'], { version: 1 }, 't')
  for (const f of ['cancel', 'dismiss', 'reveal']) await b.export[f](2)
  assert.deepEqual(s.calls.filter(([c]) => c.startsWith('export_') && c !== 'export_subscribe'), [
    ['export_pick_folder', { title: '选导出位置', from: 't' }],
    ['export_start', { projectId: 'p', photos: [{ photoId: 'a', variantId: 'v' }], settings: { version: 1 }, target: 't', today: '20261216' }],
    ['export_estimate', { projectId: 'p', photoIds: ['a'], settings: { version: 1 }, target: 't' }],
    ['export_cancel', { id: 2 }],
    ['export_dismiss', { id: 2 }],
    ['export_reveal', { id: 2 }],
  ])
  // 错误只带代码，不带路径
  await assert.rejects(b.export.info(), (e) => e instanceof BackendError && e.error.code === 'offline' && !JSON.stringify(e.error).includes('私人'))
})
