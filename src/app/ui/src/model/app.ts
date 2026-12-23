// 界面的应用模型：页面、本机设置、最近项目、当前项目和照片列表、提示条。
// 只通过 Backend 接口取数据和改数据（V7）；不引用 React 和文字资源，方便 node --test 测"出错后界面还能用"（V10）。
import { type EngineInfo, type FolderItem, folderId, type OpenedProject, type PhotoFlag, type PhotoItem, type ProjectSummary } from '../contract/project.ts'
import { type ShimmerError, toShimmerError } from '../contract/errors.ts'
import type { Backend, ScanHandle } from '../backend/api.ts'
import type { MessageKey } from '../i18n.ts'
import {
  DEFAULT_SETTINGS,
  type GridPrefs,
  type LoadedSettings,
  type Settings,
  type SettingsProblem,
  parseSettings,
  serializeSettings,
  touchRecent,
} from './settings.ts'
import { Store } from './store.ts'

export type Route =
  | { readonly name: 'home' }
  | { readonly name: 'grid'; readonly projectId: string }
  | { readonly name: 'editor'; readonly projectId: string; readonly photoId: string }
  | { readonly name: 'settings' }
  | { readonly name: 'dev-states' }
  | { readonly name: 'dev-preview' }

export type NoticeTone = 'error' | 'warning' | 'info' | 'success'

export interface Notice {
  readonly id: number
  readonly tone: NoticeTone
  readonly key: MessageKey
  readonly vars?: Readonly<Record<string, string | number>>
  /** 有错误时在文字后面接上这个错误的说明 */
  readonly error?: ShimmerError
  readonly action?: { readonly key: MessageKey; readonly run: () => void }
  /** 不自动消失 */
  readonly sticky?: boolean
}

export interface RecentItem {
  readonly id: string
  /** 项目已经不在时为 null */
  readonly summary: ProjectSummary | null
}

export interface ProjectView {
  readonly summary: ProjectSummary
  readonly readOnly: null | 'locked' | 'newer-version'
  readonly photos: readonly PhotoItem[]
  readonly scan: 'scanning' | 'done' | 'failed'
  readonly scanError: ShimmerError | null
  /** 这一层的子文件夹；每个都是另一个项目，和照片分开放，张数、筛选、胶片条都不算它们 */
  readonly folders: readonly FolderItem[]
  /** 上一层文件夹的令牌；null 时界面没有"回到上一层" */
  readonly parent: string | null
  /** 网格里当前选中的照片或子文件夹 */
  readonly selected: string | null
}

export interface AppState {
  readonly ready: boolean
  readonly route: Route
  readonly settings: Settings
  readonly settingsReadOnly: boolean
  readonly settingsProblem: SettingsProblem
  readonly recent: { readonly status: 'loading' | 'ready' | 'failed'; readonly items: readonly RecentItem[] }
  readonly project: ProjectView | null
  /** 正在打开项目或照片 */
  readonly opening: boolean
  readonly notices: readonly Notice[]
  readonly engine: EngineInfo
  readonly cache: { readonly bytes: number | null; readonly clearing: boolean }
  readonly projectsLocation: string | null
  /** 照片改过以后加一，缩略图按它重新取 */
  readonly thumbVersions: Readonly<Record<string, number>>
}

const SAVE_DELAY_MS = 300

export class AppModel {
  readonly store: Store<AppState>
  private loaded: Pick<LoadedSettings, 'raw' | 'keepRaw'> = { raw: {}, keepRaw: [] }
  private scanHandle: ScanHandle | null = null
  private saveTimer: ReturnType<typeof setTimeout> | null = null
  private noticeId = 0
  /** 正在关的项目 → 关完的时候。马上又要打开它时先等一等，不然会因为锁还没放而变成只读 */
  private readonly closing = new Map<string, Promise<void>>()
  private gridFocus = false
  private readonly unsubscribe: (() => void)[] = []

  readonly backend: Backend
  /** 关闭项目之前要等的事（编辑页把还没发完的修改发完），由 EditorModel 设 */
  beforeClose: () => Promise<void> = async () => {}

  constructor(backend: Backend) {
    this.backend = backend
    this.store = new Store<AppState>({
      ready: false,
      route: { name: 'home' },
      settings: DEFAULT_SETTINGS,
      settingsReadOnly: false,
      settingsProblem: null,
      recent: { status: 'loading', items: [] },
      project: null,
      opening: false,
      notices: [],
      engine: { renderer: 'gpu', reason: null },
      cache: { bytes: null, clearing: false },
      projectsLocation: null,
      thumbVersions: {},
    })
  }

  get state() {
    return this.store.get()
  }

  // ---------- 启动 ----------

  async init() {
    let loaded: LoadedSettings
    try {
      loaded = parseSettings(await this.backend.app.loadSettings())
    } catch (e) {
      // 读不出来：本次用默认设置，不写回，免得覆盖
      loaded = parseSettings(null)
      loaded = { ...loaded, readOnly: true, problem: { kind: 'corrupt' } }
      this.notify('error', 'notice.settingsLoadFailed', { error: toShimmerError(e), sticky: true })
    }
    this.loaded = loaded
    this.store.set({ settings: loaded.settings, settingsReadOnly: loaded.readOnly, settingsProblem: loaded.problem, ready: true })
    if (loaded.problem?.kind === 'newer') this.notify('warning', 'notice.settingsNewer', { vars: { version: loaded.problem.version }, sticky: true })
    else if (loaded.problem?.kind === 'corrupt') this.notify('warning', 'notice.settingsCorrupt', { sticky: true })
    else if (loaded.problem?.kind === 'invalid-fields') this.notify('warning', 'notice.settingsInvalid')

    this.unsubscribe.push(
      this.backend.project.onPhotoStatus((e) => {
        const p = this.state.project
        if (!p || p.summary.id !== e.projectId) return
        this.patchPhoto(e.photoId, { status: e.status })
      }),
      this.backend.app.onEngineInfo((engine) => this.store.set({ engine })),
      // 保存失败要一直提醒，恢复了就收起来
      this.backend.project.onSaveState((e) => {
        if (e.error) this.notify('error', 'notice.saveFailed', { error: e.error, sticky: true })
        else if (this.state.notices.some((n) => n.key === 'notice.saveFailed')) {
          this.store.set((s) => ({ notices: s.notices.filter((n) => n.key !== 'notice.saveFailed') }))
          this.notify('success', 'notice.saveRecovered')
        }
      }),
    )
    void this.backend.app.engineInfo().then(
      (engine) => this.store.set({ engine }),
      () => {},
    )
    await this.refreshRecent()
  }

  dispose() {
    this.scanHandle?.cancel()
    for (const u of this.unsubscribe) u()
    if (this.saveTimer) clearTimeout(this.saveTimer)
  }

  // ---------- 页面 ----------

  navigate(route: Route) {
    this.store.set({ route })
    if ((route.name === 'grid' || route.name === 'editor') && this.state.project?.summary.id !== route.projectId) void this.openProject(route.projectId, route, false)
    if (route.name === 'home') void this.refreshRecent()
    if (route.name === 'settings') void this.refreshSettingsPage()
  }

  // ---------- 提示条 ----------

  notify(tone: NoticeTone, key: MessageKey, extra: Omit<Notice, 'id' | 'tone' | 'key'> = {}): number {
    const id = ++this.noticeId
    // 同样的提示不叠加：留最新的一条
    const same = (n: Notice) => n.key === key && n.error?.code === extra.error?.code
    this.store.set((s) => ({ notices: [...s.notices.filter((n) => !same(n)), { id, tone, key, ...extra }].slice(-4) }))
    return id
  }

  dismiss(id: number) {
    this.store.set((s) => ({ notices: s.notices.filter((n) => n.id !== id) }))
  }

  // ---------- 设置 ----------

  updateSettings(patch: Partial<Omit<Settings, 'version'>>) {
    // 用户改过的字段不再保留原来不合法的值
    this.loaded = { ...this.loaded, keepRaw: this.loaded.keepRaw.filter((k) => !(k in patch)) }
    this.store.set((s) => ({ settings: { ...s.settings, ...patch } }))
    this.scheduleSave()
  }

  updateGrid(patch: Partial<GridPrefs>) {
    this.updateSettings({ grid: { ...this.state.settings.grid, ...patch } })
  }

  /** 设置文件坏了或来自新版本时，用户明确要求恢复默认后才写 */
  resetSettings() {
    this.loaded = { raw: {}, keepRaw: [] }
    this.store.set({ settings: DEFAULT_SETTINGS, settingsReadOnly: false, settingsProblem: null })
    this.store.set((s) => ({ notices: s.notices.filter((n) => !n.key.startsWith('notice.settings')) }))
    this.scheduleSave()
  }

  private scheduleSave() {
    if (this.state.settingsReadOnly) return
    if (this.saveTimer) clearTimeout(this.saveTimer)
    this.saveTimer = setTimeout(() => void this.saveNow(), SAVE_DELAY_MS)
  }

  async saveNow() {
    if (this.saveTimer) clearTimeout(this.saveTimer)
    this.saveTimer = null
    if (this.state.settingsReadOnly) return
    try {
      await this.backend.app.saveSettings(serializeSettings(this.loaded, this.state.settings))
    } catch (e) {
      this.notify('error', 'notice.settingsSaveFailed', { error: toShimmerError(e) })
    }
  }

  // ---------- 最近项目 ----------

  /**
   * 记进最近项目：只有用户自己打开的才记（选的文件夹、照片，从"最近"里点开的）。
   * 进出子文件夹、按地址或前进后退回到某一页都不记，也不改变已有的先后（变更单 2）。
   */
  private rememberRecent(id: string) {
    this.updateSettings({ recent: touchRecent(this.state.settings.recent, id, new Date().toISOString()) })
  }

  async refreshRecent() {
    const ids = this.state.settings.recent.map((r) => r.id)
    this.store.set((s) => ({ recent: { ...s.recent, status: 'loading' } }))
    try {
      const list = ids.length ? await this.backend.project.describe(ids) : []
      // 等结果的时候可能刚移除了几个，不能让它们又冒出来
      const kept = new Set(this.state.settings.recent.map((r) => r.id))
      const items = ids.map((id, i) => ({ id, summary: list[i] ?? null })).filter((r) => kept.has(r.id))
      this.store.set({ recent: { status: 'ready', items } })
    } catch (e) {
      this.store.set((s) => ({ recent: { status: 'failed', items: s.recent.items } }))
      this.notify('error', 'notice.recentFailed', { error: toShimmerError(e), action: { key: 'action.retry', run: () => void this.refreshRecent() } })
    }
  }

  /** 从最近项目里移除：只改设置里的列表，不删项目、不动本机记录、不碰照片。以后自己再打开它就回来（变更单 3） */
  forgetRecent(id: string) {
    this.updateSettings({ recent: this.state.settings.recent.filter((r) => r.id !== id) })
    this.store.set((s) => ({ recent: { ...s.recent, items: s.recent.items.filter((r) => r.id !== id) } }))
  }

  // ---------- 打开 ----------

  async openFolder() {
    let path: string | null
    try {
      path = await this.backend.project.pickFolder()
    } catch (e) {
      this.notify('error', 'notice.pickFailed', { error: toShimmerError(e) })
      return
    }
    if (path === null) return
    await this.guardOpen(async () => {
      const opened = await this.backend.project.openFolder(path)
      this.startProject(opened)
      this.rememberRecent(opened.project.id)
      this.store.set({ route: { name: 'grid', projectId: opened.project.id } })
    })
  }

  async openPhotos() {
    let paths: readonly string[] | null
    try {
      paths = await this.backend.project.pickPhotos()
    } catch (e) {
      this.notify('error', 'notice.pickFailed', { error: toShimmerError(e) })
      return
    }
    if (paths?.length) await this.openPicked(paths)
  }

  /** 打开已经选好的照片（令牌） */
  async openPicked(paths: readonly string[]) {
    await this.guardOpen(async () => {
      const opened = await this.backend.project.openPhotos(paths)
      this.startProject(opened)
      this.rememberRecent(opened.project.id)
      const first = opened.photoIds[0]
      this.store.set({ route: first ? { name: 'editor', projectId: opened.project.id, photoId: first } : { name: 'grid', projectId: opened.project.id } })
    })
  }

  /** 按编号打开。`byUser`：用户从"最近"里点开的，记进最近项目；换页时顺带打开的（`navigate`）不记 */
  async openProject(projectId: string, route: Route = { name: 'grid', projectId }, byUser = true) {
    await this.guardOpen(
      async () => {
        await this.closing.get(projectId)
        const opened = await this.backend.project.openProject(projectId)
        this.startProject(opened)
        if (byUser) this.rememberRecent(opened.project.id)
        this.store.set({ route })
      },
      projectId,
      byUser,
    )
  }

  /** 点进子文件夹：它是另一个项目 */
  async openSubfolder(folder: FolderItem) {
    await this.walk(folder.token, null)
  }

  /** 回到上一层，选中刚离开的那个文件夹 */
  async openParent() {
    const p = this.state.project
    if (p?.parent) await this.walk(p.parent, folderId(p.summary.name))
  }

  /** 在上下层文件夹之间走。打不开时留在原来的文件夹，不回首页；不进最近项目 */
  private async walk(token: string, selected: string | null) {
    if (this.state.opening) return
    this.store.set({ opening: true })
    try {
      // 不知道要去的是哪个项目，所以正在关的都等（平时最多一个）
      await Promise.all(this.closing.values())
      const opened = await this.backend.project.openFolder(token)
      this.startProject(opened, selected, true)
      this.store.set({ route: { name: 'grid', projectId: opened.project.id } })
    } catch (e) {
      this.notify('error', 'notice.openFailed', { error: toShimmerError(e), action: { key: 'action.retry', run: () => void this.walk(token, selected) } })
    } finally {
      this.store.set({ opening: false })
    }
  }

  /** 刚在上下层之间走过：网格接着拿焦点，键盘可以一直走下去。问一次就清掉 */
  takeGridFocus(): boolean {
    const want = this.gridFocus
    this.gridFocus = false
    return want
  }

  private async guardOpen(run: () => Promise<void>, projectId?: string, byUser = true) {
    this.store.set({ opening: true })
    try {
      await run()
    } catch (e) {
      const error = toShimmerError(e)
      const retry = projectId ? { key: 'action.retry' as const, run: () => void this.openProject(projectId, undefined, byUser) } : undefined
      this.notify('error', 'notice.openFailed', { error, ...(retry ? { action: retry } : {}) })
      // 打不开时回到首页，不停在空白页
      if (this.state.route.name !== 'home' && this.state.project?.summary.id !== projectId) this.store.set({ route: { name: 'home' } })
    } finally {
      this.store.set({ opening: false })
    }
  }

  private startProject({ project: summary, readOnly, parent }: OpenedProject, selected: string | null = null, gridFocus = false) {
    this.gridFocus = gridFocus
    this.scanHandle?.cancel()
    const previous = this.state.project?.summary.id
    if (previous && previous !== summary.id) void this.release(previous)
    this.store.set({ project: { summary, readOnly, photos: [], folders: [], parent, scan: 'scanning', scanError: null, selected } })
    if (readOnly === 'locked') this.notify('warning', 'notice.projectLocked')
    if (readOnly === 'newer-version') this.notify('warning', 'notice.projectNewer')
    this.scan(summary.id)
  }

  rescan() {
    const p = this.state.project
    if (!p) return
    this.store.set({ project: { ...p, photos: [], folders: [], scan: 'scanning', scanError: null } })
    this.scan(p.summary.id)
  }

  private scan(projectId: string) {
    this.scanHandle = this.backend.project.scan(projectId, (e) => {
      const p = this.state.project
      if (!p || p.summary.id !== projectId) return
      if (e.kind === 'batch') this.store.set({ project: { ...p, photos: [...p.photos, ...e.photos], folders: e.folders.length ? [...p.folders, ...e.folders] : p.folders } })
      else if (e.kind === 'done') this.store.set({ project: { ...p, scan: 'done' } })
      else {
        this.store.set({ project: { ...p, scan: 'failed', scanError: e.error } })
        if (e.error.code !== 'cancelled') this.notify('error', 'notice.scanFailed', { error: e.error, action: { key: 'action.retry', run: () => this.rescan() } })
      }
    })
  }

  /** 后端放掉一个不再用的项目：先等没发完的修改发完；这期间又打开了它就不关 */
  private async release(projectId: string) {
    const done = this.closeNow(projectId).catch(() => {})
    this.closing.set(projectId, done)
    await done
    if (this.closing.get(projectId) === done) this.closing.delete(projectId)
  }

  private async closeNow(projectId: string) {
    await this.beforeClose()
    if (this.state.project?.summary.id === projectId) return
    try {
      await this.backend.project.close(projectId)
    } catch {
      // 没打开或已经关了，不影响界面
    }
  }

  closeProject() {
    this.scanHandle?.cancel()
    const id = this.state.project?.summary.id
    this.store.set({ project: null, route: { name: 'home' } })
    if (id) void this.release(id)
    void this.refreshRecent()
  }

  // ---------- 照片 ----------

  /** 选中网格里的一张照片或一个子文件夹 */
  select(id: string | null) {
    const p = this.state.project
    if (p && p.selected !== id) this.store.set({ project: { ...p, selected: id } })
  }

  photo(photoId: string): PhotoItem | undefined {
    return this.state.project?.photos.find((x) => x.id === photoId)
  }

  /** 编辑页改了文档后更新"已修改"标记，或换成后端返回的新条目 */
  patchPhoto(photoId: string, patch: Partial<PhotoItem>) {
    const p = this.state.project
    if (!p) return
    const i = p.photos.findIndex((x) => x.id === photoId)
    if (i < 0) return
    const photos = p.photos.slice()
    photos[i] = { ...photos[i]!, ...patch }
    this.store.set({ project: { ...p, photos } })
  }

  /** 一种修法改过没有；网格上的"已修改"标记看有没有任何一种改过 */
  markVariantEdited(photoId: string, variantId: string, edited: boolean) {
    const p = this.photo(photoId)
    if (!p) return
    const variants = p.variants.map((v) => (v.id === variantId ? { ...v, edited } : v))
    this.patchPhoto(photoId, { variants, edited: variants.some((v) => v.edited) })
  }

  bumpThumb(photoId: string) {
    this.store.set((s) => ({ thumbVersions: { ...s.thumbVersions, [photoId]: (s.thumbVersions[photoId] ?? 0) + 1 } }))
  }

  async setRating(photoId: string, rating: number) {
    await this.mark(photoId, { rating }, (pid) => this.backend.project.setRating(pid, photoId, rating))
  }

  async setFlag(photoId: string, flag: PhotoFlag) {
    await this.mark(photoId, { flag }, (pid) => this.backend.project.setFlag(pid, photoId, flag))
  }

  private async mark(photoId: string, patch: Partial<PhotoItem>, call: (projectId: string) => Promise<PhotoItem>) {
    const p = this.state.project
    const before = this.photo(photoId)
    if (!p || !before || before.kind !== 'photo') return
    if (p.readOnly) {
      this.notify('warning', 'notice.projectReadOnly')
      return
    }
    // 先改界面，失败再改回来
    this.patchPhoto(photoId, patch)
    try {
      const entry = await call(p.summary.id)
      this.patchPhoto(photoId, entry)
    } catch (e) {
      this.patchPhoto(photoId, { rating: before.rating, flag: before.flag })
      this.notify('error', 'notice.markFailed', { error: toShimmerError(e) })
    }
  }

  async createVariant(photoId: string): Promise<PhotoItem | null> {
    const p = this.state.project
    if (!p) return null
    if (p.readOnly) {
      this.notify('warning', 'notice.projectReadOnly')
      return null
    }
    try {
      const entry = await this.backend.project.createVariant(p.summary.id, photoId)
      this.patchPhoto(photoId, entry)
      this.bumpThumb(photoId)
      return entry
    } catch (e) {
      this.notify('error', 'notice.variantFailed', { error: toShimmerError(e) })
      return null
    }
  }

  /** 换当前修法：编辑页先换过去，后端记下来，网格的缩略图跟着换。项目只读时只是看看，不记 */
  async setActiveVariant(photoId: string, variantId: string) {
    const p = this.state.project
    const before = this.photo(photoId)
    if (!p || !before || before.activeVariant === variantId) return
    this.patchPhoto(photoId, { activeVariant: variantId })
    if (p.readOnly) return
    try {
      const entry = await this.backend.project.setActiveVariant(p.summary.id, photoId, variantId)
      this.patchPhoto(photoId, { variants: entry.variants, activeVariant: entry.activeVariant })
      this.bumpThumb(photoId)
    } catch (e) {
      this.notify('error', 'notice.variantSwitchFailed', { error: toShimmerError(e) })
    }
  }

  // ---------- 设置页 ----------

  async refreshSettingsPage() {
    try {
      const [cache, location] = await Promise.all([this.backend.app.cacheInfo(), this.backend.app.projectsLocation()])
      this.store.set({ cache: { bytes: cache.bytes, clearing: false }, projectsLocation: location })
    } catch (e) {
      this.notify('error', 'notice.cacheFailed', { error: toShimmerError(e) })
    }
  }

  async clearCache() {
    this.store.set((s) => ({ cache: { ...s.cache, clearing: true } }))
    try {
      const cache = await this.backend.app.clearCache()
      this.store.set({ cache: { bytes: cache.bytes, clearing: false } })
      this.notify('success', 'notice.cacheCleared')
    } catch (e) {
      this.store.set((s) => ({ cache: { ...s.cache, clearing: false } }))
      this.notify('error', 'notice.cacheFailed', { error: toShimmerError(e) })
    }
  }

  async pickProjectsLocation() {
    try {
      const location = await this.backend.app.pickProjectsLocation()
      if (location !== null) this.store.set({ projectsLocation: location })
    } catch (e) {
      this.notify('error', 'notice.pickFailed', { error: toShimmerError(e) })
    }
  }
}
