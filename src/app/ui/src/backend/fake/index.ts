// 假数据阶段的 Backend 实现：项目和照片来自 data.ts，编辑文档由 engine.ts 按契约管，画面由 scene.ts 逐像素算。
// 每个调用都可以注入一次错误（状态展示页和自动测试用），覆盖 V10"内核或文件层返回任何一种错误，界面都不消失"：
// 内核的调用注入契约错误码时，回复 ok 为 false；注入文件层的错误码时，当作送不到、抛异常。
import { BackendError, type ErrorCode, isIoError } from '../../contract/errors.ts'
import type {
  CacheInfo,
  EngineInfo,
  ListedEvent,
  LocationEvent,
  LocationState,
  OpenedProject,
  OpenProgress,
  PairsEvent,
  PhotoInfo,
  PhotoItem,
  PhotoFlag,
  PhotoStatus,
  PhotoStatusEvent,
  ProjectSummary,
  RelinkReport,
  SaveStateEvent,
  ScanEvent,
  Unsaved,
} from '../../contract/project.ts'
import type { ExportEstimate, ExportInfo, ExportItem, ExportPick, ExportReason, ExportSettings, ExportStatus, ExportTarget } from '../../contract/export.ts'
import { folderItem } from '../../contract/project.ts'
import type { RawWhiteBalance } from '../../edit.ts'
import type { CommandError, EditDocument, Rect, Reply, Stage } from '../../contract/shimmer-contract.ts'
import type { Backend, CoreCommand, DocRef, IoConfig, LayerLimit, PreviewFrame, PreviewRequest, ScanHandle } from '../api.ts'
import {
  FAKE_GONE_FOLDERS,
  FAKE_PROJECTS,
  FAKE_SUBFOLDERS,
  type FakePhoto,
  type FakeProject,
  LOOSE_PROJECT_ID,
  looseSummary,
  presetDocument,
} from './data.ts'
import { API_VERSION, documentEdited, emptyDocument, FakeDocEngine, type FakeViewer } from './engine.ts'
import { FAKE_REGISTRY } from './registry.ts'
import { applyPasses, histogram, planFromDocument, renderBase, type SceneSpec } from './scene.ts'

/** 可以注入错误的调用点 */
export const FAULT_TARGETS = [
  'core.document',
  'core.modify',
  'core.history',
  'core.preview',
  'core.measure',
  'view.open',
  'project.pick',
  'project.open',
  'project.describe',
  'project.scan',
  'project.mark',
  'project.variant',
  'project.thumbnail',
  'export.info',
  'export.pick',
  'export.start',
  'app.settings',
  'app.cache',
] as const
export type FaultTarget = (typeof FAULT_TARGETS)[number]

/** 本机存储：浏览器里用 localStorage，测试里用 Map */
export interface KeyValue {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

export interface FakeOptions {
  storage?: KeyValue
  /** 模拟的延迟倍数；测试里设 0 */
  latency?: number
  /** 第一次运行：没有最近项目 */
  fresh?: boolean
}

const STORAGE_KEY = 'shimmer.fake.settings'
const FULL: Rect = { x: 0, y: 0, width: 1, height: 1 }
const FOLDER_PREFIX = 'fake-folder:'
const docKey = (ref: DocRef) => `${ref.photoId}/${ref.variantId}`

/** 每条命令归到哪个注入点 */
function faultTarget(cmd: CoreCommand['cmd']): FaultTarget {
  switch (cmd) {
    case 'listOperations':
    case 'getDocument':
      return 'core.document'
    case 'getHistory':
      return 'core.history'
    case 'measure':
      return 'core.measure'
    case 'renderPreview':
      return 'core.preview'
    default:
      return 'core.modify'
  }
}

/** RGBA 字节转 Base64（renderPreview 的回复格式） */
function toBase64(bytes: Uint8ClampedArray): string {
  let s = ''
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return btoa(s)
}

/** 契约的"看哪一步" → 实时预览的图层范围 */
const layersOf = (s: Stage): LayerLimit => (s.kind === 'full' ? 'all' : s.kind === 'original' ? 'none' : { layerId: s.layerId })

interface ProjectState {
  def: FakeProject | null
  summary: ProjectSummary
  photos: FakePhoto[] | null
  /** 照片编号 → 在 photos 里的位置；一万张时按编号找照片不能逐个比 */
  byId: Map<string, number>
}

const fakeFolder = (n: number, label: string): ExportTarget => ({ token: `fake-export:${n}`, label })

export class FakeBackend implements Backend {
  readonly kind = 'fake' as const
  /** 每份编辑文档一个引擎（真程序里是外壳为当前照片持有的 Engine） */
  private readonly docs = new Map<string, FakeDocEngine>()
  private readonly faults = new Map<FaultTarget, string[]>()
  private readonly projects = new Map<string, ProjectState>()
  private readonly photoIndex = new Map<string, { projectId: string }>()
  private readonly statusListeners = new Set<(e: PhotoStatusEvent) => void>()
  private readonly pairListeners = new Set<(e: PairsEvent) => void>()
  private readonly locationListeners = new Set<(e: LocationEvent) => void>()
  private readonly listedListeners = new Set<(e: ListedEvent) => void>()
  private readonly saveListeners = new Set<(e: SaveStateEvent) => void>()
  private readonly engineListeners = new Set<(e: EngineInfo) => void>()
  private readonly closeListeners = new Set<() => Promise<void>>()
  private readonly refusedListeners = new Set<(unsaved: readonly Unsaved[]) => void>()
  /** 测试用：关这些项目时写不进去（项目编号 → 没写成的内容），直到删掉或选了放弃 */
  readonly unsaved = new Map<string, Unsaved>()
  /** 测试用：窗口真的关了 */
  windowClosed = false
  /** 测试用：照片编号 → 打开时报告的 RAW 白平衡、解码提示。默认都没有 */
  readonly rawWhiteBalance = new Map<string, RawWhiteBalance>()
  readonly openWarnings = new Map<string, readonly string[]>()
  private readonly exportListeners = new Set<(s: ExportStatus) => void>()
  private readonly exportCancelled = new Set<number>()
  private readonly exportItems = new Map<number, readonly ExportItem[]>()
  private exportQueue: Promise<void> = Promise.resolve()
  private exportId = 0
  private exportTarget: ExportTarget = fakeFolder(1, '图片 › 浮光导出')
  /** 测试和状态展示用：现在能导出的格式（真程序里由外壳给），磁盘剩多少 */
  exportFreeBytes: number | null = 220 * 1024 ** 3
  private originalsBytes = 0
  /** 界面告诉外壳的设置（测试看它） */
  ioConfig: IoConfig | null = null
  /** 已经有本机副本的照片 */
  private readonly copied = new Set<string>()
  private readonly openCancelled = new Set<string>()
  /** 测试用：复制到一半停在这里，直到取消或清掉 */
  holdCopy = false
  private readonly baseCache = new Map<string, Float32Array>()
  private engineState: EngineInfo = { renderer: 'gpu', reason: null }
  private cacheBytes = 312 * 1024 * 1024
  private location = '文档 › 浮光 › 项目'
  private readonly storage: KeyValue
  private readonly latency: number

  constructor(opts: FakeOptions = {}) {
    this.storage = opts.storage ?? memoryStorage()
    this.latency = opts.latency ?? 1
    for (const def of [...FAKE_PROJECTS, ...FAKE_SUBFOLDERS]) this.projects.set(def.summary.id, { def, summary: def.summary, photos: null, byId: new Map() })
    if (opts.fresh) this.storage.removeItem(STORAGE_KEY)
    else if (this.storage.getItem(STORAGE_KEY) === null) {
      // 假数据：第一次打开时"最近项目"里已经有几个项目，方便看首页
      const recent = FAKE_PROJECTS.map((p) => ({ id: p.summary.id, openedAt: p.summary.lastOpened }))
      this.storage.setItem(STORAGE_KEY, JSON.stringify({ version: 1, recent }))
    }
  }

  // ---------- 测试和状态展示页用 ----------

  /** 下 times 次调用 target 时返回 code 错误 */
  injectFault(target: FaultTarget, code: ErrorCode | (string & {}), times = 1) {
    this.faults.set(target, [...(this.faults.get(target) ?? []), ...Array<string>(times).fill(code)])
  }

  clearFaults() {
    this.faults.clear()
  }

  /** 模拟浏览时照片被删除、恢复或换了内容 */
  setPhotoStatus(projectId: string, photoId: string, status: PhotoStatus) {
    const p = this.projects.get(projectId)
    const list = p?.photos
    const i = p?.byId.get(photoId) ?? -1
    if (!list || i < 0) return
    list[i] = { ...list[i]!, status }
    for (const l of this.statusListeners) l({ projectId, photoIds: [photoId], status })
  }

  /** 模拟照片所在的位置断开、不见了、恢复：上面的照片一起变 */
  setLocation(projectId: string, state: LocationState) {
    const p = this.projects.get(projectId)
    if (!p) return
    if (state === 'online') this.locations.delete(projectId)
    else this.locations.set(projectId, state)
    p.summary = { ...p.summary, online: state === 'online' }
    const status: PhotoStatus = state === 'online' ? 'ok' : 'offline'
    const reason = state === 'online' ? null : state === 'offline' ? 'offline' : 'not-found'
    const photos = this.loadPhotos(p)
    const photoIds = photos.filter((x) => x.kind === 'photo').map((x) => x.id)
    p.photos = photos.map((x) => (x.kind === 'photo' ? { ...x, status, statusReason: reason } : x))
    for (const l of this.locationListeners) l({ projectId, state })
    for (const l of this.statusListeners) l({ projectId, photoIds, status, reason })
  }

  /** 模拟位置恢复后，后端重新读文件夹列到的 */
  list(e: ListedEvent) {
    for (const l of this.listedListeners) l(e)
  }

  /** 模拟后端自己重新核对时配对变了：other 为 null 是拆开 */
  setPair(projectId: string, photoId: string, other: string | null) {
    const p = this.photo(projectId, photoId)
    const was = p.companionId
    this.updatePhoto(projectId, photoId, { companionId: other })
    const change = { photoId, companionId: other, rating: p.rating, flag: p.flag }
    const pairs = [change]
    const id = other ?? was
    if (id) {
      this.updatePhoto(projectId, id, { companionId: other && photoId, rating: p.rating, flag: p.flag })
      pairs.push({ ...change, photoId: id, companionId: other && photoId })
    }
    for (const l of this.pairListeners) l({ projectId, pairs })
  }

  private readonly locations = new Map<string, LocationState>()
  private relinkCancelled = false
  /** 核对好了、等着确认的 */
  relinkReady: RelinkReport | null = null
  /** 测试用：重新关联的结果（没给的都算配上了）；停在中途直到取消 */
  relinkResult: Partial<RelinkReport> = {}
  holdRelink = false

  /**
   * 只给性能检查用：缩略图不再在页面线程里画风景（真程序里这一步在内核的线程里做），
   * 每次仍然给一份新的像素，模拟从内核传回来的数据量。这样量到的是界面本身的开销。
   */
  thumbStub = false

  setEngineInfo(info: EngineInfo) {
    this.engineState = info
    for (const l of this.engineListeners) l(info)
  }

  // ---------- core：通用操作接口 ----------

  readonly core = {
    execute: async (command: CoreCommand, doc: DocRef | null): Promise<Reply> => {
      const injected = await this.gateCore(faultTarget(command.cmd), command.cmd === 'getDocument' ? 20 : 0)
      if (injected) return { apiVersion: API_VERSION, ok: false, error: injected }
      if (command.cmd === 'listOperations') return { apiVersion: API_VERSION, ok: true, result: { kind: 'operations', registry: FAKE_REGISTRY } }
      if (!doc) throw new BackendError({ code: 'other' })
      // 外壳把命令当 JSON 文本收下；这里也走一遍序列化，保证界面发的命令能变成 JSON
      return this.ensureDoc(doc).handle(JSON.parse(JSON.stringify(command)) as CoreCommand)
    },
  }

  /** 模拟自动保存失败（error）和恢复（null） */
  setSaveState(e: SaveStateEvent) {
    for (const l of this.saveListeners) l(e)
  }

  // ---------- view：打开照片、实时预览 ----------

  /** 打开着的照片在内存里：之后断开了照样能出图（和真的外壳一样） */
  private openedPhoto: string | null = null

  readonly view = {
    open: async (projectId: string, photoId: string, onProgress?: (p: OpenProgress) => void): Promise<PhotoInfo> => {
      await this.gate('view.open', 0)
      const p = this.photo(projectId, photoId)
      if (p.kind !== 'photo') throw new BackendError({ code: 'other' })
      if (p.status === 'offline') throw new BackendError({ code: 'photoUnopenable', args: { reason: p.statusReason === 'offline' ? 'offline' : 'missing' } })
      if (this.projects.get(projectId)?.summary.storage !== 'local') await this.copyOriginal(p, onProgress)
      if (p.status === 'unreadable') throw new BackendError({ code: 'photoUnopenable', args: { reason: 'corrupt' } })
      this.openedPhoto = photoId
      return {
        width: p.width ?? 6000,
        height: p.height ?? 4000,
        raw: this.rawWhiteBalance.get(photoId) ?? null,
        warnings: this.openWarnings.get(photoId) ?? [],
      }
    },
    cancelOpen: async (photoId: string) => {
      this.openCancelled.add(photoId)
    },
    preview: async (ref: DocRef, req: PreviewRequest): Promise<PreviewFrame> => {
      await this.gate('core.preview', 0)
      const p = this.findPhoto(ref.photoId)
      if (p.kind !== 'photo') throw new BackendError({ code: 'other' })
      if (p.status === 'offline' && this.openedPhoto !== ref.photoId) throw new BackendError({ code: 'not-found' })
      if (p.status === 'unreadable') throw new BackendError({ code: 'corrupt' })
      return this.render(p, this.ensureDoc(ref).document, req.region, req.width, req.height, req.layers, true)
    },
  }

  // ---------- project ----------

  readonly project = {
    pickFolder: async () => {
      await this.gate('project.pick', 80)
      return `${FOLDER_PREFIX}p-weekend`
    },
    pickPhotos: async () => {
      await this.gate('project.pick', 80)
      return ['fake-photo:1', 'fake-photo:2', 'fake-photo:3']
    },
    openFolder: async (path: string): Promise<OpenedProject> => {
      await this.gate('project.open', 150)
      const id = path.startsWith(FOLDER_PREFIX) ? path.slice(FOLDER_PREFIX.length) : ''
      return this.open(id)
    },
    openPhotos: async (paths: readonly string[]) => {
      await this.gate('project.open', 150)
      let state = this.projects.get(LOOSE_PROJECT_ID)
      if (!state) {
        state = { def: null, summary: looseSummary(0), photos: [], byId: new Map() }
        this.projects.set(LOOSE_PROJECT_ID, state)
      }
      const photos = state.photos!
      const ids: string[] = []
      for (const path of paths) {
        const n = Number(path.split(':')[1] ?? 0)
        const id = `l${n}`
        if (!state.byId.has(id)) {
          state.byId.set(id, photos.length)
          photos.push({ ...FAKE_PROJECTS[0]!.photos()[n % 10]!, id, seed: 200 + n, fileName: `DSC0${4410 + n}.JPG`, format: 'JPG', rating: 0, flag: 'none' })
        }
        this.photoIndex.set(id, { projectId: LOOSE_PROJECT_ID })
        ids.push(id)
      }
      state.summary = { ...looseSummary(photos.length), lastOpened: new Date().toISOString() }
      return { project: state.summary, readOnly: null, parent: null, photoIds: ids }
    },
    openProject: async (projectId: string): Promise<OpenedProject> => {
      await this.gate('project.open', 120)
      return this.open(projectId)
    },
    close: async (projectId: string, discard = false): Promise<Unsaved | null> => {
      await this.wait(40)
      if (discard) this.unsaved.delete(projectId)
      return this.unsaved.get(projectId) ?? null
    },
    describe: async (ids: readonly string[]) => {
      await this.gate('project.describe', 40)
      return ids.map((id) => this.projects.get(id)?.summary ?? null)
    },
    scan: (projectId: string, onEvent: (e: ScanEvent) => void): ScanHandle => this.scan(projectId, onEvent),
    setRating: async (projectId: string, photoId: string, rating: number) => {
      await this.gate('project.mark', 30)
      if (!Number.isInteger(rating) || rating < 0 || rating > 5) throw new BackendError({ code: 'other', field: 'rating' })
      return this.updateBoth(projectId, photoId, { rating })
    },
    setFlag: async (projectId: string, photoId: string, flag: PhotoFlag) => {
      await this.gate('project.mark', 30)
      return this.updateBoth(projectId, photoId, { flag })
    },
    createVariant: async (projectId: string, photoId: string) => {
      await this.gate('project.variant', 60)
      const p = this.photo(projectId, photoId)
      const id = `v${p.variants.length + 1}`
      this.docs.set(docKey({ photoId, variantId: id }), this.newEngine(p, emptyDocument()))
      return this.updatePhoto(projectId, photoId, { variants: [...p.variants, { id, name: '', edited: false }], activeVariant: id })
    },
    setActiveVariant: async (projectId: string, photoId: string, variantId: string) => {
      await this.gate('project.variant', 10)
      if (!this.photo(projectId, photoId).variants.some((v) => v.id === variantId)) throw new BackendError({ code: 'not-found' })
      return this.updatePhoto(projectId, photoId, { activeVariant: variantId })
    },
    thumbnail: async (projectId: string, photoId: string, variantId: string | null, edge: number): Promise<PreviewFrame> => {
      await this.gate('project.thumbnail', 10)
      const p = this.photo(projectId, photoId)
      if (p.kind !== 'photo') throw new BackendError({ code: 'other' })
      if (p.status === 'unreadable') throw new BackendError({ code: 'corrupt' })
      const ratio = (p.width ?? 3) / (p.height ?? 2)
      const w = Math.max(1, Math.round(ratio >= 1 ? edge : edge * ratio))
      const h = Math.max(1, Math.round(ratio >= 1 ? edge / ratio : edge))
      if (this.thumbStub) {
        const pixels = new Uint8ClampedArray(w * h * 4)
        pixels.fill(128)
        return { width: w, height: h, pixels, renderMs: 0 }
      }
      const ref = { photoId, variantId: variantId ?? p.activeVariant ?? 'v1' }
      // 离线的照片用缓存里的缩略图（这里直接画），所以照样有图。
      // 只读文档、不建引擎：浏览一万张照片不能留下一万个引擎（UI-20261216-02 r12：堆内存随滚动轮数上涨的原因）
      return this.render(p, this.peekDocument(ref), FULL, w, h, 'all', false)
    },
    checkRelink: async (projectId: string, _token: string, onProgress: (done: number, total: number) => void): Promise<RelinkReport> => {
      await this.gate('project.open', 60)
      this.relinkCancelled = false
      const total = this.loadPhotos(this.projects.get(projectId)!).filter((p) => p.kind === 'photo').length
      for (let i = 0; i <= 4; i++) {
        onProgress(Math.round((total * i) / 4), total)
        await this.wait(120)
        while (this.holdRelink && i === 1 && !this.relinkCancelled) await new Promise((r) => setTimeout(r, 5))
        if (this.relinkCancelled) throw new BackendError({ code: 'cancelled' })
      }
      const report = { total, matched: total, changed: [], missing: [], unreadable: [], ...this.relinkResult, applied: false }
      this.relinkReady = report.matched > 0 ? report : null
      return report
    },
    applyRelink: async (projectId: string): Promise<RelinkReport> => {
      const ready = this.relinkReady
      if (!ready) throw new BackendError({ code: 'other' })
      this.relinkReady = null
      this.setLocation(projectId, 'online')
      return { ...ready, applied: true }
    },
    cancelRelink: async () => {
      this.relinkCancelled = true
      this.relinkReady = null
    },
    onPairs: (listener: (e: PairsEvent) => void) => {
      this.pairListeners.add(listener)
      return () => void this.pairListeners.delete(listener)
    },
    onListed: (listener: (e: ListedEvent) => void) => {
      this.listedListeners.add(listener)
      return () => void this.listedListeners.delete(listener)
    },
    onLocation: (listener: (e: LocationEvent) => void) => {
      this.locationListeners.add(listener)
      return () => void this.locationListeners.delete(listener)
    },
    onPhotoStatus: (listener: (e: PhotoStatusEvent) => void) => {
      this.statusListeners.add(listener)
      return () => void this.statusListeners.delete(listener)
    },
    onSaveState: (listener: (e: SaveStateEvent) => void) => {
      this.saveListeners.add(listener)
      return () => void this.saveListeners.delete(listener)
    },
  }

  // ---------- export ----------

  readonly export = {
    info: async (): Promise<ExportInfo> => {
      await this.gate('export.info', 20)
      return { target: this.exportTarget }
    },
    pickFolder: async (_from: string): Promise<ExportTarget | null> => {
      await this.gate('export.pick', 80)
      return fakeFolder(2, 'D › 交付 › 精选')
    },
    estimate: async (projectId: string, ids: readonly string[], s: ExportSettings, _target: string): Promise<ExportEstimate> => {
      await this.gate('export.info', 10)
      let bytes = 0
      let size: [number, number] = [0, 0]
      for (const id of ids) {
        const p = this.photo(projectId, id)
        const [w, h] = [p.width ?? 6000, p.height ?? 4000]
        const per = s.size.mode === 'percent' ? s.size.value / 100 : s.size.mode === 'original' ? 1 : s.size.value / (s.size.mode === 'longEdge' ? Math.max(w, h) : Math.min(w, h))
        const k = s.size.enlarge ? per : Math.min(1, per)
        size = [Math.max(1, Math.round(w * k)), Math.max(1, Math.round(h * k))]
        const lossy = s.format === 'jpeg' || (s.format === 'webp' && !s.webpLossless)
        bytes += size[0] * size[1] * (lossy ? 0.33 : s.bitDepth === 16 ? 6 : 3)
      }
      return { bytes: Math.round(bytes), exact: s.format === 'tiff' && !s.tiffCompress, freeBytes: this.exportFreeBytes, size: ids.length === 1 ? size : null, tooLarge: 0 }
    },
    start: async (projectId: string, photos: readonly ExportPick[], _s: ExportSettings, token: string, _today: string): Promise<ExportStatus> => {
      await this.gate('export.start', 30)
      if (token === 'fake-export:2') this.exportTarget = { token, label: 'D › 交付 › 精选' }
      const items = photos.map((p) => ({ projectId, photoId: p.photoId, fileName: this.photo(projectId, p.photoId).fileName }))
      const status: ExportStatus = { id: ++this.exportId, phase: 'waiting', total: items.length, succeeded: 0, failures: [], current: null, progress: 0, unrecorded: 0, incomplete: 0 }
      this.exportItems.set(status.id, items)
      // 一批接一批，和真程序一样
      this.exportQueue = this.exportQueue.then(() => this.runExport(status))
      return status
    },
    cancel: async (id: number) => void this.exportCancelled.add(id),
    dismiss: async (_id: number) => {},
    reveal: async (_id: number) => {},
    onStatus: (listener: (s: ExportStatus) => void) => {
      this.exportListeners.add(listener)
      return () => void this.exportListeners.delete(listener)
    },
  }

  /** 模拟一批导出：离线的、打不开的照片失败，其余成功 */
  private async runExport(first: ExportStatus) {
    let s: ExportStatus = { ...first, phase: 'running' }
    const send = (patch: Partial<ExportStatus>) => {
      s = { ...s, ...patch }
      for (const l of this.exportListeners) l(s)
    }
    const items = this.exportItems.get(first.id) ?? []
    for (const [i, item] of items.entries()) {
      send({ current: item, progress: i / items.length })
      for (const step of [0.3, 0.7]) {
        await new Promise((r) => setTimeout(r, 160 * this.latency))
        if (this.exportCancelled.has(s.id)) return send({ phase: 'cancelled', current: null })
        send({ progress: (i + step) / items.length })
      }
      const { status } = this.photo(item.projectId, item.photoId)
      const reason: ExportReason | null = status === 'offline' ? 'originalMissing' : status === 'unreadable' ? 'cannotOpen' : null
      send(reason ? { failures: [...s.failures, { ...item, reason }] } : { succeeded: s.succeeded + 1 })
    }
    send({ phase: 'finished', current: null, progress: 1 })
  }

  /** 状态展示用：直接给一个进展 */
  setExportStatus(s: ExportStatus) {
    for (const l of this.exportListeners) l(s)
  }

  // ---------- app ----------

  readonly app = {
    loadSettings: async (): Promise<unknown> => {
      await this.gate('app.settings', 0)
      const text = this.storage.getItem(STORAGE_KEY)
      if (text === null) return null
      try {
        return JSON.parse(text) as unknown
      } catch {
        throw new BackendError({ code: 'corrupt' })
      }
    },
    saveSettings: async (value: unknown) => {
      await this.gate('app.settings', 0)
      this.storage.setItem(STORAGE_KEY, JSON.stringify(value))
    },
    projectsLocation: async () => this.location,
    pickProjectsLocation: async () => {
      await this.gate('project.pick', 80)
      this.location = 'D › 照片工程'
      return this.location
    },
    cacheInfo: async (): Promise<CacheInfo> => {
      await this.gate('app.cache', 30)
      return this.cache()
    },
    clearCache: async (): Promise<CacheInfo> => {
      await this.gate('app.cache', 400)
      this.cacheBytes = 0
      this.baseCache.clear()
      return this.cache()
    },
    clearOriginals: async (): Promise<CacheInfo> => {
      await this.gate('app.cache', 400)
      this.originalsBytes = 0
      this.copied.clear()
      return this.cache()
    },
    configureIo: async (config: IoConfig) => void (this.ioConfig = config),
    engineInfo: async () => this.engineState,
    onEngineInfo: (listener: (e: EngineInfo) => void) => {
      this.engineListeners.add(listener)
      return () => void this.engineListeners.delete(listener)
    },
    startupPhotos: async (): Promise<readonly string[]> => [],
    onClose: (listener: () => Promise<void>) => {
      this.closeListeners.add(listener)
      return () => void this.closeListeners.delete(listener)
    },
    onCloseRefused: (listener: (unsaved: readonly Unsaved[]) => void) => {
      this.refusedListeners.add(listener)
      return () => void this.refusedListeners.delete(listener)
    },
    /** 照外壳的次序：先请界面写完，再写项目，写不进去就告诉界面、不关 */
    closeWindow: async (discard: boolean) => {
      await Promise.all([...this.closeListeners].map((l) => l()))
      await this.wait(40)
      if (discard) this.unsaved.clear()
      if (!this.unsaved.size) this.windowClosed = true
      else for (const l of this.refusedListeners) l([...this.unsaved.values()])
    },
  }

  // ---------- 内部 ----------

  /** 内核调用的注入：契约错误码变成回复里的错误，文件层的错误码当作送不到、抛异常 */
  private async gateCore(target: FaultTarget, ms: number): Promise<CommandError | null> {
    try {
      await this.gate(target, ms)
      return null
    } catch (e) {
      const code = (e as BackendError).error.code
      if (isIoError(code)) throw e
      return { code: code as CommandError['code'], message: `注入的错误 ${code}` }
    }
  }

  private cache(): CacheInfo {
    return { bytes: this.cacheBytes, originals: { bytes: this.originalsBytes, maxBytes: this.ioConfig?.originalsMaxBytes ?? 20 * 1024 ** 3 } }
  }

  /** 模拟把网络位置上的原图复制到本机 */
  private async copyOriginal(p: FakePhoto, onProgress?: (p: OpenProgress) => void) {
    if (this.copied.has(p.id)) return
    this.openCancelled.delete(p.id)
    onProgress?.({ phase: 'connecting' })
    await this.wait(60)
    for (let i = 0; i <= 4; i++) {
      onProgress?.({ phase: 'copying', done: Math.round((p.sizeBytes * i) / 4), total: p.sizeBytes })
      await this.wait(60)
      while (this.holdCopy && i === 1 && !this.openCancelled.has(p.id)) await new Promise((r) => setTimeout(r, 5))
      if (this.openCancelled.delete(p.id)) throw new BackendError({ code: 'cancelled' })
    }
    onProgress?.({ phase: 'decoding' })
    this.copied.add(p.id)
    this.originalsBytes += p.sizeBytes
  }

  private async wait(ms: number) {
    if (ms && this.latency) await new Promise((r) => setTimeout(r, ms * this.latency * (0.6 + Math.random() * 0.8)))
    else await Promise.resolve()
  }

  private async gate(target: FaultTarget, ms: number) {
    await this.wait(ms)
    const queue = this.faults.get(target)
    const code = queue?.shift()
    if (queue && !queue.length) this.faults.delete(target)
    if (code) throw new BackendError({ code })
  }

  private open(projectId: string): OpenedProject {
    const state = this.projects.get(projectId)
    if (!state) throw new BackendError({ code: 'not-found' })
    state.summary = { ...state.summary, lastOpened: new Date().toISOString() }
    const lock = state.def?.open
    // 真程序只在上一层以前打开过时才给；假数据里的子文件夹只能从上一层点进来，等于总是打开过
    const parent = [...this.projects.values()].find((p) => p.def?.folders?.includes(projectId))
    return {
      project: state.summary,
      readOnly: lock === 'locked' ? 'locked' : lock === 'newer-version' ? 'newer-version' : null,
      parent: parent ? FOLDER_PREFIX + parent.summary.id : null,
      location: this.locations.get(projectId) ?? (state.def?.scan === 'offline' ? 'offline' : 'online'),
    }
  }

  private loadPhotos(state: ProjectState): FakePhoto[] {
    if (!state.photos) {
      state.photos = state.def ? state.def.photos() : []
      state.photos.forEach((p, i) => {
        this.photoIndex.set(p.id, { projectId: state.summary.id })
        state.byId.set(p.id, i)
      })
    }
    return state.photos
  }

  private scan(projectId: string, onEvent: (e: ScanEvent) => void): ScanHandle {
    let cancelled = false
    let paused = false
    let next = 0
    const state = this.projects.get(projectId)
    const tick = async () => {
      if (cancelled || paused) return
      try {
        if (next === 0) {
          await this.gate('project.scan', 120)
          if (!state) throw new BackendError({ code: 'not-found' })
          if (state.def?.scan === 'offline') {
            await this.gate('project.scan', 300)
            throw new BackendError({ code: 'offline' })
          }
        }
        if (cancelled) return
        const photos = this.loadPhotos(state!)
        const folders = next > 0 ? [] : (state!.def?.folders ?? []).map((id) => folderItem(this.projects.get(id)?.summary.name ?? FAKE_GONE_FOLDERS[id] ?? id, FOLDER_PREFIX + id))
        const batch = photos.slice(next, next + 500).map((p) => this.withEdited(p))
        next += batch.length
        if (batch.length || folders.length) onEvent({ kind: 'batch', photos: batch, folders })
        const down = this.locations.get(projectId)
        if (next >= photos.length) onEvent(down ? { kind: 'failed', error: { code: down === 'offline' ? 'offline' : 'not-found' } } : { kind: 'done', total: photos.length })
        else setTimeout(() => void tick(), 16 * this.latency)
      } catch (e) {
        if (!cancelled) onEvent({ kind: 'failed', error: e instanceof BackendError ? e.error : { code: 'other' } })
      }
    }
    setTimeout(() => void tick(), 0)
    return {
      cancel: () => void (cancelled = true),
      pause: () => void (paused = true),
      resume: () => {
        if (!paused) return
        paused = false
        void tick()
      },
    }
  }

  private withEdited(p: FakePhoto): FakePhoto {
    const variants = p.variants.map((v, i) => {
      const engine = this.docs.get(docKey({ photoId: p.id, variantId: v.id }))
      const edited = engine ? documentEdited(engine.document) : i === 0 && presetDocument(p.id) !== null
      return edited === v.edited ? v : { ...v, edited }
    })
    const edited = variants.some((v) => v.edited)
    return edited === p.edited && variants.every((v, i) => v === p.variants[i]) ? p : { ...p, variants, edited }
  }

  private photo(projectId: string, photoId: string): FakePhoto {
    const state = this.projects.get(projectId)
    const list = state && this.loadPhotos(state)
    const i = state?.byId.get(photoId)
    const p = list && i !== undefined ? list[i] : undefined
    if (!p) throw new BackendError({ code: 'not-found' })
    return p
  }

  private findPhoto(photoId: string): FakePhoto {
    const where = this.photoIndex.get(photoId)
    if (!where) throw new BackendError({ code: 'not-found' })
    return this.photo(where.projectId, photoId)
  }

  private updatePhoto(projectId: string, photoId: string, patch: Partial<PhotoItem>): PhotoItem {
    const state = this.projects.get(projectId)!
    if (state.def?.open === 'locked') throw new BackendError({ code: 'busy' })
    const list = this.loadPhotos(state)
    const i = state.byId.get(photoId)
    if (i === undefined) throw new BackendError({ code: 'not-found' })
    list[i] = { ...list[i]!, ...patch }
    return this.withEdited(list[i]!)
  }

  /** 星级、旗标：配成一对的两张一起改 */
  private updateBoth(projectId: string, photoId: string, patch: Partial<PhotoItem>): PhotoItem {
    const { companionId } = this.photo(projectId, photoId)
    if (companionId) this.updatePhoto(projectId, companionId, patch)
    return this.updatePhoto(projectId, photoId, patch)
  }

  /** 取一份编辑文档的引擎；第一次用时按照片的预设内容建一个 */
  private ensureDoc(ref: DocRef): FakeDocEngine {
    const existing = this.docs.get(docKey(ref))
    if (existing) return existing
    const engine = this.newEngine(this.findPhoto(ref.photoId), this.initialDocument(ref))
    this.docs.set(docKey(ref), engine)
    return engine
  }

  /** 只看文档内容：有引擎用引擎的，没有就是第一次打开时会得到的内容，不建引擎（缩略图用） */
  private peekDocument(ref: DocRef): EditDocument {
    return this.docs.get(docKey(ref))?.document ?? this.initialDocument(ref)
  }

  private initialDocument(ref: DocRef): EditDocument {
    const p = this.findPhoto(ref.photoId)
    if (!p.variants.some((v) => v.id === ref.variantId)) throw new BackendError({ code: 'not-found' })
    return (ref.variantId === p.variants[0]?.id && presetDocument(ref.photoId)) || emptyDocument()
  }

  /** 已经建了几个引擎（测试用：浏览缩略图不应让它增长） */
  get engineCount() {
    return this.docs.size
  }

  /** 引擎的"看"类命令（renderPreview、measure）用这张照片的合成图 */
  private newEngine(p: FakePhoto, doc: EditDocument): FakeDocEngine {
    const viewer: FakeViewer = {
      preview: (d, region, width, height, stage) => {
        const f = this.render(p, d, region, width, height, layersOf(stage), false)
        return { width: f.width, height: f.height, pixelFormat: 'rgba8Srgb', data: toBase64(f.pixels) }
      },
      measure: (d, region, metrics, stage) => {
        const f = this.render(p, d, region, 192, 128, layersOf(stage), true)
        const m = metrics.find((x) => x.metric === 'histogram')
        return m && m.metric === 'histogram' ? { histogram: histogram(f.pixels, m.bins ?? 256) } : {}
      },
    }
    return new FakeDocEngine(FAKE_REGISTRY, doc, viewer)
  }

  private render(p: FakePhoto, doc: EditDocument, region: Rect, w: number, h: number, layers: LayerLimit, cache: boolean): PreviewFrame {
    const t0 = performance.now()
    const w1 = Math.max(1, Math.min(4096, Math.round(w)))
    const h1 = Math.max(1, Math.min(4096, Math.round(h)))
    const spec: SceneSpec = { seed: p.seed, width: p.width ?? 6000, height: p.height ?? 4000 }
    const key = `${p.seed}|${region.x},${region.y},${region.width},${region.height}|${w1}x${h1}`
    let base = cache ? this.baseCache.get(key) : undefined
    if (!base) {
      base = renderBase(spec, region, w1, h1)
      if (cache) {
        this.baseCache.set(key, base)
        // 只留最近几块，内存不随缩放平移增长
        while (this.baseCache.size > 6) this.baseCache.delete(this.baseCache.keys().next().value!)
      }
    }
    const pixels = new Uint8ClampedArray(w1 * h1 * 4)
    applyPasses(base, w1, h1, region, spec.width / spec.height, planFromDocument(doc, layers), pixels)
    return { width: w1, height: h1, pixels, renderMs: performance.now() - t0 }
  }
}

function memoryStorage(): KeyValue {
  const m = new Map<string, string>()
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => void m.set(k, v), removeItem: (k) => void m.delete(k) }
}
