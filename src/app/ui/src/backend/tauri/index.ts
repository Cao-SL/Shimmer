// Backend 的真实实现：每个方法调用一条外壳命令（src/app/src-tauri 的 edit.rs、project_cmd.rs、view_cmd.rs、export_cmd.rs）。
// 这里只做两件事：把外壳的形状换成界面的形状（convert.ts），把错误换成结构化错误（errors.ts）。
import { Channel, invoke } from '@tauri-apps/api/core'
import type {
  CacheInfo,
  EngineInfo,
  ListedEvent,
  LocationEvent,
  LocationState,
  OpenedProject,
  OpenProgress,
  PairChange,
  PairsEvent,
  PhotoInfo,
  PhotoItem,
  PhotoStatus,
  PhotoStatusEvent,
  ProjectSummary,
  RelinkReport,
  SaveStateEvent,
  ScanEvent,
  Unsaved,
} from '../../contract/project.ts'
import type { ExportEstimate, ExportInfo, ExportPick, ExportSettings, ExportStatus, ExportTarget } from '../../contract/export.ts'
import type { ShimmerError } from '../../contract/errors.ts'
import type { Backend, DocRef, IoConfig, PreviewRequest, ScanHandle } from '../api.ts'
import { listed, parseFrame, photoItem, type RawCard, type RawListed, type RawPhoto, type RawScanEvent, type RawSummary, readOnlyOf } from './convert.ts'
import { TauriCore } from './core.ts'
import { ioCode, mapError, type RawUnsaved, toBackendError, unsavedOf } from './errors.ts'

/** 系统对话框里的文字，按界面语言给 */
export interface DialogTexts {
  readonly pickFolder: string
  readonly pickPhotos: string
  readonly photoFilter: string
  readonly pickProjectsLocation: string
  readonly pickExportFolder: string
}

/** 外壳的项目事件（shimmer_io::ProjectEvent） */
type RawProjectEvent =
  | { readonly type: 'photoStatus'; readonly projectId: string; readonly photoId: string; readonly status: PhotoStatus; readonly reason: string | null }
  | { readonly type: 'photoStatuses'; readonly projectId: string; readonly photoIds: readonly string[]; readonly status: PhotoStatus; readonly reason: string | null }
  | { readonly type: 'pairs'; readonly projectId: string; readonly pairs: readonly PairChange[] }
  | { readonly type: 'location'; readonly projectId: string; readonly state: LocationState }
  | ({ readonly type: 'listed'; readonly projectId: string } & RawListed)
  | { readonly type: 'saveFailed'; readonly projectId: string; readonly error: unknown }
  | { readonly type: 'saveRecovered'; readonly projectId: string }

/** 外壳关窗口时发来的（close.rs 的 CloseEvent） */
type RawCloseEvent = { readonly type: 'ask' } | { readonly type: 'refused'; readonly unsaved: readonly RawUnsaved[] }

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args)
  } catch (e) {
    throw toBackendError(e)
  }
}

export class TauriBackend implements Backend {
  readonly kind = 'tauri' as const
  readonly core = new TauriCore()
  private readonly texts: () => DialogTexts
  private readonly statusListeners = new Set<(e: PhotoStatusEvent) => void>()
  private readonly pairListeners = new Set<(e: PairsEvent) => void>()
  private readonly locationListeners = new Set<(e: LocationEvent) => void>()
  private readonly listedListeners = new Set<(e: ListedEvent) => void>()
  private readonly saveListeners = new Set<(e: SaveStateEvent) => void>()
  private readonly engineListeners = new Set<(e: EngineInfo) => void>()
  private readonly closeListeners = new Set<() => Promise<void>>()
  private readonly exportListeners = new Set<(s: ExportStatus) => void>()
  private readonly refusedListeners = new Set<(unsaved: readonly Unsaved[]) => void>()
  /** 项目里登记过的照片编号：文件夹连不上时扫描不会列出它们，要另外取 */
  private readonly photoIds = new Map<string, readonly string[]>()

  private listening = false

  constructor(texts: () => DialogTexts) {
    this.texts = texts
  }

  /** 第一次有人监听时才向外壳订阅：外壳只留最后一个订阅者，开发时 React 会多建一个不用的实例 */
  private listen<T>(set: Set<T>, l: T): () => void {
    if (!this.listening) this.subscribe()
    this.listening = true
    set.add(l)
    return () => void set.delete(l)
  }

  private subscribe() {
    const project = new Channel<RawProjectEvent>()
    project.onmessage = (e) => {
      if (e.type === 'photoStatus' || e.type === 'photoStatuses') {
        const photoIds = e.type === 'photoStatus' ? [e.photoId] : e.photoIds
        for (const l of this.statusListeners) l({ projectId: e.projectId, photoIds, status: e.status, reason: ioCode(e.reason) })
      } else if (e.type === 'pairs') for (const l of this.pairListeners) l({ projectId: e.projectId, pairs: e.pairs })
      else if (e.type === 'listed') for (const l of this.listedListeners) l({ projectId: e.projectId, ...listed(e) })
      else if (e.type === 'location') for (const l of this.locationListeners) l({ projectId: e.projectId, state: e.state })
      else if (e.type === 'saveFailed') this.saveState(e.projectId, saveError(e.error))
      else if (e.type === 'saveRecovered') this.saveState(e.projectId, null)
    }
    void invoke('project_subscribe', { events: project }).catch(() => {})
    const engine = new Channel<EngineInfo>()
    engine.onmessage = (e) => {
      for (const l of this.engineListeners) l(e)
    }
    void invoke('engine_subscribe', { events: engine }).catch(() => {})
    const exports = new Channel<ExportStatus>()
    const onExport = (s: ExportStatus) => {
      for (const l of this.exportListeners) l(s)
    }
    exports.onmessage = onExport
    // 网页重新载入过：队列里已经有的接着显示
    void invoke<ExportStatus[] | null>('export_subscribe', { events: exports })
      .then((now) => now?.forEach(onExport))
      .catch(() => {})
    const close = new Channel<RawCloseEvent>()
    close.onmessage = (e) => {
      if (e.type === 'refused') {
        for (const l of this.refusedListeners) l(e.unsaved.map(unsavedOf))
        return
      }
      // 没有人监听（比如界面出错了）也要回一声，不让外壳白等；canPrompt 告诉外壳写不进去时这边能不能出提示
      void Promise.allSettled([...this.closeListeners].map((l) => l()))
        .then(() => invoke('close_ready', { canPrompt: this.refusedListeners.size > 0 }))
        .catch(() => {})
    }
    void invoke('close_subscribe', { events: close }).catch(() => {})
  }

  private saveState(projectId: string, error: ShimmerError | null) {
    for (const l of this.saveListeners) l({ projectId, error })
  }

  readonly view = {
    open: (projectId: string, photoId: string, onProgress?: (p: OpenProgress) => void) => {
      const progress = new Channel<OpenProgress>()
      progress.onmessage = (p) => onProgress?.(p)
      return call<PhotoInfo>('view_open', { projectId, photoId, progress })
    },
    cancelOpen: (photoId: string) => call<void>('view_open_cancel', { photoId }),
    preview: async (doc: DocRef, request: PreviewRequest) => parseFrame(await call('view_preview', { doc, request })),
  }

  readonly project = {
    pickFolder: () => call<string | null>('project_pick_folder', { title: this.texts().pickFolder }),
    pickPhotos: async () => {
      const t = this.texts()
      const tokens = await call<string[]>('project_pick_photos', { title: t.pickPhotos, filter: t.photoFilter })
      return tokens.length ? tokens : null
    },
    openFolder: async (token: string) => this.opened(await call<RawSummary>('project_open_folder', { token })),
    openPhotos: async (tokens: readonly string[]) => {
      const opened = await this.opened(await call<RawSummary>('project_open_photos', { tokens }))
      const ids = await call<(string | null)[]>('project_photo_ids', { projectId: opened.project.id, tokens })
      return { ...opened, photoIds: ids.filter((id) => id !== null) }
    },
    openProject: async (projectId: string) => this.opened(await call<RawSummary>('project_open_known', { projectId })),
    close: async (projectId: string, discard = false): Promise<Unsaved | null> => {
      try {
        await invoke('project_close', { projectId, discard })
      } catch (e) {
        const raw = e as { code?: unknown; unsaved?: RawUnsaved } | null
        if (raw?.code === 'notSaved' && raw.unsaved) return unsavedOf(raw.unsaved)
        throw toBackendError(e)
      }
      this.photoIds.delete(projectId)
      return null
    },
    describe: (ids: readonly string[]) => call<(ProjectSummary | null)[]>('project_cards', { ids }),
    scan: (projectId: string, onEvent: (e: ScanEvent) => void) => this.scan(projectId, onEvent),
    // 下面四条命令本身不返回照片，改完再取一次
    setRating: async (projectId: string, photoId: string, rating: number) => {
      await call('project_set_rating', { projectId, photoId, rating })
      return this.photo(projectId, photoId)
    },
    setFlag: async (projectId: string, photoId: string, flag: string) => {
      await call('project_set_flag', { projectId, photoId, flag })
      return this.photo(projectId, photoId)
    },
    createVariant: async (projectId: string, photoId: string) => {
      await call('project_create_variant', { projectId, photoId })
      return this.photo(projectId, photoId)
    },
    setActiveVariant: async (projectId: string, photoId: string, variantId: string) => {
      await call('project_set_active_variant', { projectId, photoId, variantId })
      return this.photo(projectId, photoId)
    },
    thumbnail: async (projectId: string, photoId: string, variantId: string | null, edge: number) =>
      parseFrame(await call('view_thumbnail', { projectId, photoId, variantId, longEdge: edge })),
    checkRelink: (projectId: string, token: string, onProgress: (done: number, total: number) => void) => {
      const progress = new Channel<{ readonly done: number; readonly total: number }>()
      progress.onmessage = (p) => onProgress(p.done, p.total)
      return call<RelinkReport>('project_relink_folder', { projectId, token, progress })
    },
    applyRelink: (projectId: string) => call<RelinkReport>('project_relink_apply', { projectId }),
    cancelRelink: () => call<void>('project_relink_cancel'),
    onPairs: (l: (e: PairsEvent) => void) => this.listen(this.pairListeners, l),
    onListed: (l: (e: ListedEvent) => void) => this.listen(this.listedListeners, l),
    onLocation: (l: (e: LocationEvent) => void) => this.listen(this.locationListeners, l),
    onPhotoStatus: (l: (e: PhotoStatusEvent) => void) => this.listen(this.statusListeners, l),
    onSaveState: (l: (e: SaveStateEvent) => void) => this.listen(this.saveListeners, l),
  }

  readonly export = {
    info: () => call<ExportInfo>('export_info'),
    pickFolder: (from: string) => call<ExportTarget | null>('export_pick_folder', { title: this.texts().pickExportFolder, from }),
    estimate: (projectId: string, photoIds: readonly string[], settings: ExportSettings, target: string) =>
      call<ExportEstimate>('export_estimate', { projectId, photoIds, settings, target }),
    start: (projectId: string, photos: readonly ExportPick[], settings: ExportSettings, target: string, today: string) =>
      call<ExportStatus>('export_start', { projectId, photos, settings, target, today }),
    cancel: (id: number) => call<void>('export_cancel', { id }),
    dismiss: (id: number) => call<void>('export_dismiss', { id }),
    reveal: (id: number) => call<void>('export_reveal', { id }),
    onStatus: (l: (s: ExportStatus) => void) => this.listen(this.exportListeners, l),
  }

  readonly app = {
    loadSettings: () => call<unknown>('settings_load'),
    saveSettings: (value: unknown) => call<void>('settings_save', { value }),
    projectsLocation: () => call<string>('projects_location'),
    pickProjectsLocation: async () => {
      const token = await call<string | null>('project_pick_folder', { title: this.texts().pickProjectsLocation })
      return token === null ? null : call<string>('projects_location_set', { token })
    },
    cacheInfo: () => call<CacheInfo>('cache_info'),
    clearCache: () => call<CacheInfo>('cache_clear'),
    clearOriginals: () => call<CacheInfo>('originals_clear'),
    configureIo: (config: IoConfig) => call<void>('io_configure', { config }),
    engineInfo: () => call<EngineInfo>('engine_info'),
    onEngineInfo: (l: (e: EngineInfo) => void) => this.listen(this.engineListeners, l),
    startupPhotos: () => call<string[]>('startup_photos'),
    onClose: (l: () => Promise<void>) => this.listen(this.closeListeners, l),
    onCloseRefused: (l: (unsaved: readonly Unsaved[]) => void) => this.listen(this.refusedListeners, l),
    closeWindow: (discard: boolean) => call<void>('close_window', { discard }),
  }

  private async opened(s: RawSummary): Promise<OpenedProject> {
    this.photoIds.set(s.id, s.photoIds)
    const [cards, parent] = await Promise.all([
      call<(RawCard | null)[]>('project_cards', { ids: [s.id] }),
      call<string | null>('project_parent', { projectId: s.id }),
    ])
    const card = cards[0]
    if (!card) throw toBackendError({ code: 'unknownProject' })
    return { project: card, readOnly: readOnlyOf(s), parent, location: s.location ?? 'online' }
  }

  private async photo(projectId: string, photoId: string): Promise<PhotoItem> {
    const [p] = await call<RawPhoto[]>('project_describe', { projectId, ids: [photoId] })
    if (!p) throw toBackendError({ code: 'unknownPhoto' })
    return photoItem(p)
  }

  private scan(projectId: string, onEvent: (e: ScanEvent) => void): ScanHandle {
    let live = true
    let failed: ShimmerError | null = null
    const seen = new Set<string>()
    const finish = async (total: number, offline: number) => {
      // 文件夹连不上、照片被移走时扫描列不到它们，但编辑记录和缩略图还在，照样显示
      const missing = offline > 0 ? (this.photoIds.get(projectId) ?? []).filter((id) => !seen.has(id)) : []
      if (missing.length) {
        const photos = await call<RawPhoto[]>('project_describe', { projectId, ids: missing })
        if (live && photos.length) onEvent({ kind: 'batch', photos: photos.map(photoItem), folders: [] })
      }
      if (live) onEvent(failed ? { kind: 'failed', error: failed } : { kind: 'done', total })
    }
    const fail = (e: unknown) => {
      if (live) onEvent({ kind: 'failed', error: toBackendError(e).error })
    }
    const events = new Channel<RawScanEvent>()
    events.onmessage = (e) => {
      if (!live) return
      if (e.type === 'batch') {
        for (const p of e.photos) seen.add(p.id)
        const { photos, folders } = listed(e)
        const pairs = e.pairs ?? []
        if (photos.length || folders.length || pairs.length) onEvent({ kind: 'batch', photos, folders, ...(pairs.length ? { pairs } : {}) })
      } else if (e.type === 'failed') failed = mapError({ code: 'io', io: e.error })
      else if (e.type === 'done') void finish(e.photos, e.offline).catch(fail)
    }
    const id = call<string>('project_scan', { projectId, events })
    id.catch(fail)
    // 扫描已经结束时外壳会说"没有这次扫描"，不用管
    const control = (action: string) => void id.then((scanId) => call('project_scan_control', { scanId, action })).catch(() => {})
    return {
      cancel: () => {
        live = false
        control('cancel')
      },
      pause: () => control('pause'),
      resume: () => control('resume'),
    }
  }
}

/** 保存失败事件里的错误：可能是文件层的 {kind}，也可能带 code */
function saveError(e: unknown): ShimmerError {
  return e && typeof e === 'object' && !('code' in e) ? mapError({ code: 'io', io: e }) : mapError(e)
}
