// 假数据阶段的 Backend 实现：项目和照片来自 data.ts，编辑文档由 engine.ts 管，画面由 scene.ts 逐像素算。
// 每个调用都可以注入一次错误（状态展示页和自动测试用），覆盖 V10"内核或文件层返回任何一种错误，界面都不消失"。
import type { Command, DocRef, PreviewFrame, Region, ResultOf } from '../../contract/edit.ts'
import { BackendError, type ErrorCode } from '../../contract/errors.ts'
import type { CacheInfo, EngineInfo, OpenedProject, PhotoEntry, PhotoFlag, PhotoStatus, PhotoStatusEvent, ProjectSummary, ScanEvent } from '../../contract/project.ts'
import type { Backend, ScanHandle } from '../api.ts'
import { FAKE_PROJECTS, type FakePhoto, type FakeProject, LOOSE_PROJECT_ID, looseSummary, presetDocument } from './data.ts'
import { DocEngine, emptyDocument } from './engine.ts'
import { FAKE_REGISTRY } from './registry.ts'
import { applyPasses, histogram, planFromDocument, renderBase, type SceneSpec } from './scene.ts'

/** 可以注入错误的调用点 */
export const FAULT_TARGETS = [
  'core.document',
  'core.modify',
  'core.history',
  'core.preview',
  'core.measure',
  'project.pick',
  'project.open',
  'project.describe',
  'project.scan',
  'project.mark',
  'project.variant',
  'project.thumbnail',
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
const FULL: Region = { x: 0, y: 0, w: 1, h: 1 }

interface ProjectState {
  def: FakeProject | null
  summary: ProjectSummary
  photos: FakePhoto[] | null
  /** 照片编号 → 在 photos 里的位置；一万张时按编号找照片不能逐个比 */
  byId: Map<string, number>
}

export class FakeBackend implements Backend {
  readonly kind = 'fake' as const
  readonly engine = new DocEngine(FAKE_REGISTRY)
  private readonly faults = new Map<FaultTarget, ErrorCode[]>()
  private readonly projects = new Map<string, ProjectState>()
  private readonly photoIndex = new Map<string, { projectId: string }>()
  private readonly statusListeners = new Set<(e: PhotoStatusEvent) => void>()
  private readonly engineListeners = new Set<(e: EngineInfo) => void>()
  private readonly baseCache = new Map<string, Float32Array>()
  private engineState: EngineInfo = { renderer: 'gpu', reason: null }
  private cacheBytes = 312 * 1024 * 1024
  private location = '文档 › 浮光 › 项目'
  private readonly storage: KeyValue
  private readonly latency: number

  constructor(opts: FakeOptions = {}) {
    this.storage = opts.storage ?? memoryStorage()
    this.latency = opts.latency ?? 1
    for (const def of FAKE_PROJECTS) this.projects.set(def.summary.id, { def, summary: def.summary, photos: null, byId: new Map() })
    if (opts.fresh) this.storage.removeItem(STORAGE_KEY)
    else if (this.storage.getItem(STORAGE_KEY) === null) {
      // 假数据：第一次打开时"最近项目"里已经有几个项目，方便看首页
      const recent = FAKE_PROJECTS.map((p) => ({ id: p.summary.id, openedAt: p.summary.lastOpened }))
      this.storage.setItem(STORAGE_KEY, JSON.stringify({ version: 1, recent }))
    }
  }

  // ---------- 测试和状态展示页用 ----------

  /** 下 times 次调用 target 时返回 code 错误 */
  injectFault(target: FaultTarget, code: ErrorCode, times = 1) {
    this.faults.set(target, [...(this.faults.get(target) ?? []), ...Array<ErrorCode>(times).fill(code)])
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
    for (const l of this.statusListeners) l({ projectId, photoId, status })
  }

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
    execute: async <C extends Command>(command: C): Promise<ResultOf<C>> => {
      const c = command as Command
      switch (c.cmd) {
        case 'registry.list':
          return FAKE_REGISTRY as ResultOf<C>
        case 'document.get':
          await this.gate('core.document', 20)
          this.ensureDoc(c.doc)
          return this.engine.get(c.doc) as ResultOf<C>
        case 'history.get':
          await this.gate('core.history', 0)
          this.ensureDoc(c.doc)
          return this.engine.historyState(c.doc) as ResultOf<C>
        case 'undo':
        case 'redo':
          await this.gate('core.modify', 0)
          this.ensureDoc(c.doc)
          return (c.cmd === 'undo' ? this.engine.undo(c.doc) : this.engine.redo(c.doc)) as ResultOf<C>
        case 'view.preview': {
          await this.gate('core.preview', 0)
          return this.preview(c.doc, c.region, c.width, c.height, c.layers) as ResultOf<C>
        }
        case 'view.measure': {
          await this.gate('core.measure', 0)
          const frame = this.preview(c.doc, c.region, 192, 128, c.layers)
          return histogram(frame.pixels) as unknown as ResultOf<C>
        }
        default:
          await this.gate('core.modify', 0)
          this.ensureDoc(c.doc)
          return this.engine.modify(c) as ResultOf<C>
      }
    },
  }

  // ---------- project ----------

  readonly project = {
    pickFolder: async () => {
      await this.gate('project.pick', 80)
      return 'fake-folder:p-weekend'
    },
    pickPhotos: async () => {
      await this.gate('project.pick', 80)
      return ['fake-photo:1', 'fake-photo:2', 'fake-photo:3']
    },
    openFolder: async (path: string): Promise<OpenedProject> => {
      await this.gate('project.open', 150)
      const id = path.startsWith('fake-folder:') ? path.slice('fake-folder:'.length) : ''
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
      return { project: state.summary, readOnly: null, photoIds: ids }
    },
    openProject: async (projectId: string): Promise<OpenedProject> => {
      await this.gate('project.open', 120)
      return this.open(projectId)
    },
    describe: async (ids: readonly string[]) => {
      await this.gate('project.describe', 40)
      return ids.map((id) => this.projects.get(id)?.summary ?? null)
    },
    scan: (projectId: string, onEvent: (e: ScanEvent) => void): ScanHandle => this.scan(projectId, onEvent),
    setRating: async (projectId: string, photoId: string, rating: number) => {
      await this.gate('project.mark', 30)
      if (!Number.isInteger(rating) || rating < 0 || rating > 5) throw new BackendError({ code: 'invalid-command', field: 'rating' })
      return this.updatePhoto(projectId, photoId, { rating })
    },
    setFlag: async (projectId: string, photoId: string, flag: PhotoFlag) => {
      await this.gate('project.mark', 30)
      return this.updatePhoto(projectId, photoId, { flag })
    },
    createVariant: async (projectId: string, photoId: string) => {
      await this.gate('project.variant', 60)
      const p = this.photo(projectId, photoId)
      const id = `v${p.variants.length + 1}`
      this.engine.load({ photoId, variantId: id }, emptyDocument())
      return this.updatePhoto(projectId, photoId, { variants: [...p.variants, { id, name: '' }] })
    },
    thumbnail: async (projectId: string, photoId: string, variantId: string | null, edge: number): Promise<PreviewFrame> => {
      await this.gate('project.thumbnail', 10)
      const p = this.photo(projectId, photoId)
      if (p.kind !== 'photo') throw new BackendError({ code: 'invalid-command' })
      if (p.status === 'unreadable') throw new BackendError({ code: 'corrupt' })
      const ratio = (p.width ?? 3) / (p.height ?? 2)
      const w = Math.max(1, Math.round(ratio >= 1 ? edge : edge * ratio))
      const h = Math.max(1, Math.round(ratio >= 1 ? edge / ratio : edge))
      if (this.thumbStub) {
        const pixels = new Uint8ClampedArray(w * h * 4)
        pixels.fill(128)
        return { width: w, height: h, pixels, renderMs: 0 }
      }
      const ref = { photoId, variantId: variantId ?? p.variants[0]?.id ?? 'v1' }
      this.ensureDoc(ref)
      // 离线的照片用缓存里的缩略图（这里直接画），所以照样有图
      return this.render(p, ref, FULL, w, h, 'all', false)
    },
    onPhotoStatus: (listener: (e: PhotoStatusEvent) => void) => {
      this.statusListeners.add(listener)
      return () => void this.statusListeners.delete(listener)
    },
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
      return { bytes: this.cacheBytes }
    },
    clearCache: async (): Promise<CacheInfo> => {
      await this.gate('app.cache', 400)
      this.cacheBytes = 0
      this.baseCache.clear()
      return { bytes: 0 }
    },
    engineInfo: async () => this.engineState,
    onEngineInfo: (listener: (e: EngineInfo) => void) => {
      this.engineListeners.add(listener)
      return () => void this.engineListeners.delete(listener)
    },
  }

  // ---------- 内部 ----------

  private async gate(target: FaultTarget, ms: number) {
    if (ms && this.latency) await new Promise((r) => setTimeout(r, ms * this.latency * (0.6 + Math.random() * 0.8)))
    else await Promise.resolve()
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
    return { project: state.summary, readOnly: lock === 'locked' ? 'locked' : lock === 'newer-version' ? 'newer-version' : null }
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
        const batch = photos.slice(next, next + 500).map((p) => this.withEdited(p))
        next += batch.length
        if (batch.length) onEvent({ kind: 'batch', photos: batch })
        if (next >= photos.length) onEvent({ kind: 'done', total: photos.length })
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
    const edited = p.variants.some((v) => {
      const ref = { photoId: p.id, variantId: v.id }
      if (!this.engine.has(ref) && presetDocument(p.id)) return true
      return this.engine.has(ref) && this.engine.isEdited(ref)
    })
    return edited === p.edited ? p : { ...p, edited }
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
    if (!where) throw new BackendError({ code: 'unknown-document' })
    return this.photo(where.projectId, photoId)
  }

  private updatePhoto(projectId: string, photoId: string, patch: Partial<PhotoEntry>): PhotoEntry {
    const state = this.projects.get(projectId)!
    if (state.def?.open === 'locked') throw new BackendError({ code: 'busy' })
    const list = this.loadPhotos(state)
    const i = state.byId.get(photoId)
    if (i === undefined) throw new BackendError({ code: 'not-found' })
    list[i] = { ...list[i]!, ...patch }
    return this.withEdited(list[i]!)
  }

  private ensureDoc(ref: DocRef) {
    if (this.engine.has(ref)) return
    const p = this.findPhoto(ref.photoId)
    if (!p.variants.some((v) => v.id === ref.variantId)) throw new BackendError({ code: 'unknown-document' })
    this.engine.load(ref, (ref.variantId === p.variants[0]?.id && presetDocument(ref.photoId)) || emptyDocument())
  }

  private preview(ref: DocRef, region: Region, width: number, height: number, layers: 'all' | 'none' | number): PreviewFrame {
    const p = this.findPhoto(ref.photoId)
    if (p.kind !== 'photo') throw new BackendError({ code: 'invalid-command' })
    if (p.status === 'offline') throw new BackendError({ code: 'not-found' })
    if (p.status === 'unreadable') throw new BackendError({ code: 'corrupt' })
    this.ensureDoc(ref)
    return this.render(p, ref, region, width, height, layers, true)
  }

  private render(p: FakePhoto, ref: DocRef, region: Region, w: number, h: number, layers: 'all' | 'none' | number, cache: boolean): PreviewFrame {
    const t0 = performance.now()
    const w1 = Math.max(1, Math.min(4096, Math.round(w)))
    const h1 = Math.max(1, Math.min(4096, Math.round(h)))
    const spec: SceneSpec = { seed: p.seed, width: p.width ?? 6000, height: p.height ?? 4000 }
    const key = `${p.seed}|${region.x},${region.y},${region.w},${region.h}|${w1}x${h1}`
    let base = cache ? this.baseCache.get(key) : undefined
    if (!base) {
      base = renderBase(spec, region, w1, h1)
      if (cache) {
        this.baseCache.set(key, base)
        // 只留最近几块，内存不随缩放平移增长
        while (this.baseCache.size > 6) this.baseCache.delete(this.baseCache.keys().next().value!)
      }
    }
    const doc = this.engine.get(ref).document
    const pixels = new Uint8ClampedArray(w1 * h1 * 4)
    applyPasses(base, w1, h1, region, spec.width / spec.height, planFromDocument(doc, layers), pixels)
    return { width: w1, height: h1, pixels, renderMs: performance.now() - t0 }
  }
}

function memoryStorage(): KeyValue {
  const m = new Map<string, string>()
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => void m.set(k, v), removeItem: (k) => void m.delete(k) }
}
