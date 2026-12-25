// 界面的应用模型：页面、本机设置、最近项目、当前项目和照片列表、提示条。
// 只通过 Backend 接口取数据和改数据（V7）；不引用 React 和文字资源，方便 node --test 测"出错后界面还能用"（V10）。
import { type CacheInfo, type EngineInfo, type FolderItem, folderId, type LocationState, type OpenedProject, type PairChange, type PhotoFlag, type PhotoItem, type PhotoStatusEvent, type ProjectSummary, type RelinkReport, type SaveStateEvent, type Unsaved } from '../contract/project.ts'
import { type ShimmerError, toShimmerError } from '../contract/errors.ts'
import type { ExportPick, ExportSettings } from '../contract/export.ts'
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
import { isJpeg } from './grid.ts'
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
  /** 照片所在的位置断开了、不见了时有一条提示 */
  readonly location: LocationState
  /** 这一层的子文件夹；每个都是另一个项目，和照片分开放，张数、筛选、胶片条都不算它们 */
  readonly folders: readonly FolderItem[]
  /** 上一层文件夹的令牌；null 时界面没有"回到上一层" */
  readonly parent: string | null
  /** 同时拍出的 RAW 和 JPEG 只显示一张，默认 RAW；这里是用户换成看 JPEG 的那些（JPEG 的编号） */
  readonly jpeg: ReadonlySet<string>
  /** 网格里当前选中的照片或子文件夹 */
  readonly selected: string | null
  /** 网格里多选的照片；只选了一张（selected）时是空的 */
  readonly multi: readonly string[]
  /** 回了首页：后端已经关掉它（放掉项目锁），这里只留着给侧栏显示；再进去时重新打开 */
  readonly closed: boolean
}

/** 关项目或关窗口时有内容写不进硬盘：问用户再试还是放弃 */
export interface UnsavedPrompt {
  /** 在关什么：项目（回首页、换项目）还是窗口 */
  readonly scope: 'project' | 'window'
  readonly items: readonly (Unsaved & { readonly project: ProjectSummary | null })[]
  readonly busy: boolean
  /** 点过"再试一次"，还是不行 */
  readonly again: boolean
}

/** 整批重新关联：正在核对（total 为 0 时还在列文件）；核对好了、等用户确认（applying：确认了，正在改）；给用户看结果 */
export type RelinkView =
  | { readonly phase: 'running'; readonly done: number; readonly total: number }
  | { readonly phase: 'confirm'; readonly projectId: string; readonly report: RelinkReport; readonly applying: boolean }
  | { readonly phase: 'done'; readonly report: RelinkReport }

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
  readonly unsaved: UnsavedPrompt | null
  readonly relink: RelinkView | null
  readonly engine: EngineInfo
  /** info 为 null：还没问到 */
  readonly cache: { readonly info: CacheInfo | null; readonly clearing: null | 'cache' | 'originals' }
  readonly projectsLocation: string | null
  /** 照片改过以后加一，缩略图按它重新取 */
  readonly thumbVersions: Readonly<Record<string, number>>
}

const SAVE_DELAY_MS = 300
/** 关窗口时写盘超过这么久，才说一声正在存 */
const SLOW_CLOSE_MS = 1000

const SAVE_FAILED = 'notice.saveFailed.'
/** 自动保存失败：哪一类、接下来会怎样。没列出来的（多半是程序自己的问题）不会一直自动再试 */
const SAVE_FAILED_KEYS: Readonly<Record<string, MessageKey>> = {
  offline: 'notice.saveFailed.offline',
  timeout: 'notice.saveFailed.timeout',
  permission: 'notice.saveFailed.permission',
  'not-found': 'notice.saveFailed.notFound',
  busy: 'notice.saveFailed.busy',
  'disk-full': 'notice.saveFailed.diskFull',
}

type MarkField = 'rating' | 'flag' | 'activeVariant'

/** 一张照片的一个字段还没写完：排着几次，最后一次写成功的值是什么（都失败时改回它） */
interface Unwritten {
  confirmed: PhotoItem[MarkField]
  waiting: number
}

export class AppModel {
  readonly store: Store<AppState>
  private loaded: Pick<LoadedSettings, 'raw' | 'keepRaw' | 'locked'> = { raw: {}, keepRaw: [], locked: [] }
  private scanHandle: ScanHandle | null = null
  /** 第几次扫描；重新扫描后，上一次迟到的结果作废 */
  private scanSeq = 0
  /** 核对时用户点了取消 */
  private relinkStopped = false
  private saveTimer: ReturnType<typeof setTimeout> | null = null
  /** 正在写的设置 */
  private saving: Promise<void> = Promise.resolve()
  private noticeId = 0
  /** 正在关的项目 → 关完的时候。马上又要打开它时先等一等，不然会因为锁还没放而变成只读 */
  private readonly closing = new Map<string, Promise<void>>()
  /** 第几次要求打开（或离开）；打开花的时间有长有短，只认最后一次，前面几次的结果作废 */
  private openSeq = 0
  /** 已经发给后端、还没回来的打开。同一个目标再点一次就等这一次，不重复打开 */
  private readonly requests = new Map<string, Promise<OpenedProject>>()
  /** 没走完的打开；都走完才知道过期的那个项目到底还要不要 */
  private readonly openings = new Set<Promise<void>>()
  private recentSeq = 0
  /** 打开过的项目（提示里要写名字） */
  private readonly summaries = new Map<string, ProjectSummary>()
  /** 用户选了"先不关"的项目：后端还开着、还在自动再试，写成了就替用户关掉 */
  private readonly kept = new Set<string>()
  private slowClose: ReturnType<typeof setTimeout> | null = null
  /** 星级、旗标、当前修法：一张照片一条队，按先后写 */
  private readonly writes = new Map<string, Promise<void>>()
  private readonly unwritten = new Map<string, Unwritten>()
  private gridFocus = false
  /** Shift 选一段时的起点 */
  private anchor: string | null = null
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
      unsaved: null,
      relink: null,
      engine: { renderer: 'gpu', reason: null },
      cache: { info: null, clearing: null },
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

    // 设置读不懂时不告诉外壳：外壳用它自己的默认值，不会按错的上限删副本
    if (!loaded.readOnly) this.configureIo()

    this.unsubscribe.push(
      this.backend.project.onPhotoStatus((e) => this.onPhotoStatus(e)),
      this.backend.project.onPairs((e) => {
        if (this.state.project?.summary.id === e.projectId) this.applyPairs(e.pairs)
      }),
      this.backend.project.onListed((e) => {
        const p = this.state.project
        if (p && !p.closed && p.summary.id === e.projectId) this.addItems(p, e)
      }),
      this.backend.project.onLocation(({ projectId, state }) => {
        const p = this.state.project
        if (p?.summary.id !== projectId) return
        this.store.set({ project: { ...p, location: state } })
        if (state !== 'online') return
        // 回来了：说它断开的都收起来；照片由后端自己重新核对
        this.store.set((s) => ({ notices: s.notices.filter((n) => n.key !== 'notice.scanFailed') }))
        if (p.scan === 'failed') this.rescan()
      }),
      this.backend.app.onEngineInfo((engine) => this.store.set({ engine })),
      // 保存失败要一直提醒，恢复了就收起来
      this.backend.project.onSaveState((e) => this.onSaveState(e)),
      this.backend.app.onCloseRefused((unsaved) => this.askUnsaved('window', unsaved)),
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
    if (this.slowClose) clearTimeout(this.slowClose)
    // 界面出错时整个界面会撤下来，刚改的设置照样要写
    if (this.saveTimer) void this.saveNow()
  }

  /** 加进新列到的照片和文件夹；已经列着的不重复加（位置恢复后，自己的扫描和后端的可能同时在列） */
  private addItems(p: ProjectView, e: { readonly photos: readonly PhotoItem[]; readonly folders: readonly FolderItem[] }) {
    const add = <T extends { readonly id: string }>(now: readonly T[], more: readonly T[]): readonly T[] => {
      if (!more.length) return now
      const have = new Set(now.map((x) => x.id))
      const fresh = more.filter((x) => !have.has(x.id))
      return fresh.length ? [...now, ...fresh] : now
    }
    const photos = add(p.photos, e.photos)
    const folders = add(p.folders, e.folders)
    if (photos !== p.photos || folders !== p.folders) this.store.set({ project: { ...p, photos, folders } })
  }

  /** 照片配上了、拆开了 */
  private applyPairs(pairs: readonly PairChange[]) {
    const p = this.state.project
    if (!p) return
    const by = new Map(pairs.map((c) => [c.photoId, c]))
    const photos = p.photos.map((x) => {
      const c = by.get(x.id)
      return c ? { ...x, companionId: c.companionId, rating: c.rating, flag: c.flag } : x
    })
    // 选中的是刚被并进 RAW 那一格的 JPEG：选中那一格
    const at = p.selected ? by.get(p.selected) : undefined
    const other = at?.companionId ? photos.find((x) => x.id === at.companionId) : undefined
    const hidden = other && !isJpeg(other) && !p.jpeg.has(at!.photoId)
    this.store.set({ project: { ...p, photos, selected: hidden ? other.id : p.selected } })
  }

  /** 配成一对的两张里看这一张（网格、胶片条、导出都用它）；选中的跟着换 */
  showHalf(photoId: string) {
    const p = this.state.project
    const photo = this.photo(photoId)
    const other = photo?.companionId
    if (!p || !photo || !other) return
    const jpeg = new Set(p.jpeg)
    jpeg.delete(other)
    // 是 RAW 的话放进去也没关系：默认就显示它
    jpeg.add(photoId)
    const swap = (id: string) => (id === other ? photoId : id)
    if (this.anchor) this.anchor = swap(this.anchor)
    this.store.set({ project: { ...p, jpeg, selected: p.selected && swap(p.selected), multi: p.multi.map(swap) } })
  }

  /** 照片断开、不见了、回来了、换了内容。一次可能有上万张，只走一遍列表 */
  private onPhotoStatus({ projectId, photoIds, status, reason = null }: PhotoStatusEvent) {
    const p = this.state.project
    if (!p || p.summary.id !== projectId) return
    const ids = new Set(photoIds)
    const stale: string[] = []
    const photos = p.photos.map((x) => {
      if (!ids.has(x.id)) return x
      // 照片回来了、换了内容：以前没取到的、取到旧内容的缩略图重新取
      if (x.status !== status && (status === 'ok' || status === 'replaced')) stale.push(x.id)
      return { ...x, status, statusReason: reason }
    })
    this.store.set({ project: { ...p, photos } })
    if (stale.length) this.store.set((s) => ({ thumbVersions: { ...s.thumbVersions, ...Object.fromEntries(stale.map((id) => [id, (s.thumbVersions[id] ?? 0) + 1])) } }))
  }

  // ---------- 页面 ----------

  navigate(route: Route) {
    // 用户要去别处了：还没打开完的不再把人拉走
    this.supersede()
    this.store.set({ route })
    if ((route.name === 'grid' || route.name === 'editor') && !this.isOpen(route.projectId)) void this.openProject(route.projectId, route, false)
    if (route.name === 'home') {
      this.leaveProject()
      void this.refreshRecent()
    }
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

  private configureIo() {
    const { originalsGb, watchSeconds } = this.state.settings
    return this.backend.app.configureIo({ originalsMaxBytes: originalsGb * 1024 ** 3, watchSeconds }).catch(() => {})
  }

  setWatch(watchSeconds: number) {
    this.updateSettings({ watchSeconds })
    void this.configureIo()
  }

  /** 改原图副本的上限；改小了外壳马上删掉放不下的，已用空间跟着变 */
  async setOriginalsLimit(originalsGb: number) {
    this.updateSettings({ originalsGb })
    await this.configureIo()
    await this.refreshSettingsPage()
  }

  updateGrid(patch: Partial<GridPrefs>) {
    this.updateSettings({ grid: { ...this.state.settings.grid, ...patch } })
  }

  /** 设置文件坏了或来自新版本时，用户明确要求恢复默认后才写 */
  resetSettings() {
    this.loaded = { raw: {}, keepRaw: [], locked: [] }
    this.store.set({ settings: DEFAULT_SETTINGS, settingsReadOnly: false, settingsProblem: null })
    void this.configureIo()
    this.store.set((s) => ({ notices: s.notices.filter((n) => !n.key.startsWith('notice.settings')) }))
    this.scheduleSave()
    // 最近项目也回到空的，首页和侧栏跟着清掉
    void this.refreshRecent()
  }

  /** 存着的导出设置来自更新的版本：不写回，这次改的只在内存里 */
  get exportSettingsNewer(): boolean {
    return this.loaded.locked.includes('export')
  }

  /** 记住这一次的导出设置，下次从它开始 */
  rememberExport(settings: ExportSettings) {
    this.updateSettings({ export: settings })
  }

  private scheduleSave() {
    if (this.state.settingsReadOnly) return
    if (this.saveTimer) clearTimeout(this.saveTimer)
    this.saveTimer = setTimeout(() => void this.saveNow(), SAVE_DELAY_MS)
  }

  saveNow(): Promise<void> {
    if (this.saveTimer) clearTimeout(this.saveTimer)
    this.saveTimer = null
    // 一次写完再写下一次，后写的不会被先写的盖掉
    this.saving = this.saving.then(async () => {
      if (this.state.settingsReadOnly) return
      try {
        await this.backend.app.saveSettings(serializeSettings(this.loaded, this.state.settings))
      } catch (e) {
        this.notify('error', 'notice.settingsSaveFailed', { error: toShimmerError(e) })
      }
    })
    return this.saving
  }

  /** 关窗口之前：没发完的修改、排着队的星级旗标、还没到时候写的设置都写完 */
  async flush() {
    await this.beforeClose()
    await this.marksDone()
    await (this.saveTimer ? this.saveNow() : this.saving)
  }

  // ---------- 没能存进硬盘的内容 ----------

  /** 用户关窗口：写完界面这边的，外壳再写项目。外壳那边要很久时（盘没有回应）说一声，不然像是没点到 */
  async windowClosing() {
    await this.flush()
    if (this.slowClose) clearTimeout(this.slowClose)
    this.slowClose = setTimeout(() => {
      if (!this.state.unsaved) this.notify('info', 'notice.closing', { sticky: true })
    }, SLOW_CLOSE_MS)
  }

  private onSaveState({ projectId, error }: SaveStateEvent) {
    const asking = this.state.unsaved?.items.some((i) => i.projectId === projectId)
    if (error) {
      // 正问着用户的不再另外提示
      if (asking) return
      const key = SAVE_FAILED_KEYS[error.code] ?? 'notice.saveFailed.other'
      // 后端每隔两秒再试一次，每次失败都会来：原因没变就不动，免得读屏软件一遍遍地念
      if (this.state.notices.some((n) => n.key === key)) return
      this.dropSaveFailed()
      this.notify('error', key, { sticky: true })
      return
    }
    if (this.state.unsaved?.busy) return // 用户点了再试，结果由那边处理
    if (this.dropSaveFailed() || asking) this.notify('success', 'notice.saveRecovered')
    if (asking) {
      this.store.set(({ unsaved: u }) => {
        const items = u?.items.filter((i) => i.projectId !== projectId) ?? []
        return { unsaved: u && items.length ? { ...u, items } : null }
      })
    }
    if (this.kept.has(projectId) && !this.isOpen(projectId)) void this.letGo(projectId)
  }

  private dropSaveFailed(): boolean {
    const kept = this.state.notices.filter((n) => !n.key.startsWith(SAVE_FAILED))
    if (kept.length === this.state.notices.length) return false
    this.store.set({ notices: kept })
    return true
  }

  private askUnsaved(scope: UnsavedPrompt['scope'], unsaved: readonly Unsaved[], again = this.state.unsaved?.busy ?? false) {
    if (this.slowClose) clearTimeout(this.slowClose)
    this.dropSaveFailed()
    this.store.set((s) => ({ notices: s.notices.filter((n) => n.key !== 'notice.closing') }))
    const items = unsaved.map((u) => ({ ...u, project: this.summaries.get(u.projectId) ?? null }))
    // 正问着窗口时又有项目关不掉：还是问窗口，窗口关掉时全都算上
    const now = this.state.unsaved
    const others = now ? now.items.filter((i) => !items.some((n) => n.projectId === i.projectId)) : []
    this.store.set({ unsaved: { scope: now?.scope === 'window' ? 'window' : scope, items: scope === 'window' ? items : [...others, ...items], busy: false, again } })
  }

  /** 再写一次；`discard`：写不进去也关掉，这些内容就没了 */
  async retryUnsaved(discard = false) {
    const ask = this.state.unsaved
    if (!ask || ask.busy) return
    this.store.set({ unsaved: { ...ask, busy: true } })
    if (ask.scope === 'window') {
      // 关成了窗口就没了；没关成时 onCloseRefused 会再来
      await this.backend.app.closeWindow(discard).catch(() => this.store.set({ unsaved: { ...ask, again: true } }))
      return
    }
    const results = await Promise.all(ask.items.map((i) => this.release(i.projectId, discard)))
    const left = results.filter((u) => u !== null)
    this.store.set({ unsaved: null })
    if (left.length) return this.askUnsaved('project', left, true)
    this.dropSaveFailed()
    if (discard) for (const id of ask.items.flatMap((i) => i.photoIds)) this.bumpThumb(id)
    else this.notify('success', 'notice.saveRecovered')
  }

  /** 先不关：内容留在内存里，后端接着自动再试 */
  keepUnsaved() {
    if (!this.state.unsaved?.busy) this.store.set({ unsaved: null })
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
    const seq = ++this.recentSeq
    this.store.set((s) => ({ recent: { ...s.recent, status: 'loading' } }))
    try {
      const list = ids.length ? await this.backend.project.describe(ids) : []
      // 后来又刷新过：以后一次为准
      if (seq !== this.recentSeq) return
      // 等结果的时候可能刚移除了几个，不能让它们又冒出来
      const kept = new Set(this.state.settings.recent.map((r) => r.id))
      const items = ids.map((id, i) => ({ id, summary: list[i] ?? null })).filter((r) => kept.has(r.id))
      this.store.set({ recent: { status: 'ready', items } })
    } catch (e) {
      if (seq !== this.recentSeq) return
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
    await this.open(`path:${path}`, async () => (await this.allClosed(), this.backend.project.openFolder(path)), (opened) => {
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
    await this.open(`photos:${JSON.stringify(paths)}`, async () => (await this.allClosed(), this.backend.project.openPhotos(paths)), (opened) => {
      this.startProject(opened)
      this.rememberRecent(opened.project.id)
      const first = opened.photoIds[0]
      this.store.set({ route: first ? { name: 'editor', projectId: opened.project.id, photoId: first } : { name: 'grid', projectId: opened.project.id } })
    })
  }

  /** 按编号打开。`byUser`：用户从"最近"里点开的，记进最近项目；换页时顺带打开的（`navigate`）不记 */
  async openProject(projectId: string, route: Route = { name: 'grid', projectId }, byUser = true) {
    await this.open(
      `project:${projectId}`,
      async () => {
        await this.closing.get(projectId)
        return this.backend.project.openProject(projectId)
      },
      (opened) => {
        this.startProject(opened)
        if (byUser) this.rememberRecent(opened.project.id)
        this.store.set({ route })
      },
      { key: 'action.retry', run: () => void this.openProject(projectId, undefined, byUser) },
      projectId,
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
    await this.open(
      `path:${token}`,
      async () => (await this.allClosed(), this.backend.project.openFolder(token)),
      (opened) => {
        this.startProject(opened, selected, true)
        this.store.set({ route: { name: 'grid', projectId: opened.project.id } })
      },
      { key: 'action.retry', run: () => void this.walk(token, selected) },
      'stay',
    )
  }

  /** 刚在上下层之间走过：网格接着拿焦点，键盘可以一直走下去。问一次就清掉 */
  takeGridFocus(): boolean {
    const want = this.gridFocus
    this.gridFocus = false
    return want
  }

  /**
   * 所有"打开"都走这里。打开有快有慢，以最后一次为准：
   * - 又点了别的、去了别的页面：这一次的结果作废，失败也不提示；后端已经打开的项目不用了就关掉，放掉项目锁；
   * - 同一个目标还没打开完又点一次（双击）：等同一次，不向后端打开第二遍。
   * `stay`：打不开时留在原来的页面；给项目编号时，除非正看着它，否则回首页，不停在空白页。
   */
  private open<T extends OpenedProject>(target: string, request: () => Promise<T>, done: (opened: T) => void, retry?: Notice['action'], fallback?: 'stay' | (string & {})): Promise<void> {
    const seq = ++this.openSeq
    this.store.set({ opening: true })
    const run = (async () => {
      let opened: T
      try {
        opened = await this.request(target, request)
      } catch (e) {
        if (seq !== this.openSeq) return
        this.store.set({ opening: false })
        this.notify('error', 'notice.openFailed', { error: toShimmerError(e), ...(retry ? { action: retry } : {}) })
        if (fallback !== 'stay' && this.state.route.name !== 'home' && (fallback === undefined || !this.isOpen(fallback))) this.navigate({ name: 'home' })
        return
      }
      if (seq !== this.openSeq) {
        void this.discard(opened.project.id)
        return
      }
      this.store.set({ opening: false })
      done(opened)
    })()
    this.openings.add(run)
    return run.finally(() => this.openings.delete(run))
  }

  private request<T extends OpenedProject>(target: string, request: () => Promise<T>): Promise<T> {
    // 同一个目标的种类由前缀决定，返回的类型一定相同
    const flying = this.requests.get(target) as Promise<T> | undefined
    if (flying) return flying
    const p = request().finally(() => this.requests.delete(target))
    this.requests.set(target, p)
    return p
  }

  /** 前面没打开完的都不算数了 */
  private supersede() {
    this.openSeq++
    if (this.state.opening) this.store.set({ opening: false })
  }

  /** 过期的打开带回来的项目：等别的打开都走完，还是没人用就关掉 */
  private async discard(projectId: string) {
    while (this.openings.size) await Promise.allSettled(this.openings)
    if (!this.isOpen(projectId) && !this.closing.has(projectId)) await this.letGo(projectId)
  }

  /** 正在关的都关完。选的是文件夹时不知道是哪个项目，只能都等（平时最多一个） */
  private async allClosed() {
    await Promise.all(this.closing.values())
  }

  /** 后端开着、界面正用着的项目 */
  private isOpen(projectId: string): boolean {
    const p = this.state.project
    return !!p && !p.closed && p.summary.id === projectId
  }

  private startProject({ project: summary, readOnly, parent, location = 'online' }: OpenedProject, selected: string | null = null, gridFocus = false) {
    this.gridFocus = gridFocus
    this.scanHandle?.cancel()
    const previous = this.state.project
    if (previous && !previous.closed && previous.summary.id !== summary.id) void this.letGo(previous.summary.id)
    this.summaries.set(summary.id, summary)
    this.kept.delete(summary.id)
    // 回了首页又进来：接着选中原来那一张
    const back = previous?.closed && previous.summary.id === summary.id ? previous : null
    const keep = back?.selected ?? null
    this.store.set({ project: { summary, readOnly, photos: [], folders: [], parent, scan: 'scanning', scanError: null, location, jpeg: back?.jpeg ?? new Set(), selected: selected ?? keep, multi: [], closed: false } })
    if (readOnly === 'locked') this.notify('warning', 'notice.projectLocked')
    if (readOnly === 'newer-version') this.notify('warning', 'notice.projectNewer')
    this.scan(summary.id)
  }

  rescan() {
    const p = this.state.project
    if (!p || p.closed) return
    this.store.set({ project: { ...p, photos: [], folders: [], multi: [], scan: 'scanning', scanError: null } })
    this.scan(p.summary.id)
  }

  private scan(projectId: string) {
    this.scanHandle?.cancel()
    const seq = ++this.scanSeq
    this.scanHandle = this.backend.project.scan(projectId, (e) => {
      const p = this.state.project
      if (seq !== this.scanSeq || !p || p.closed || p.summary.id !== projectId) return
      if (e.kind === 'batch') {
        this.addItems(p, e)
        if (e.pairs?.length) this.applyPairs(e.pairs)
      }
      else if (e.kind === 'done') this.store.set({ project: { ...p, scan: 'done' } })
      else {
        this.store.set({ project: { ...p, scan: 'failed', scanError: e.error } })
        // 提示可能留到换了项目以后才点：只重扫它说的那一个
        const retry = () => {
          if (this.isOpen(projectId)) this.rescan()
        }
        // 照片还列着时，断开、不见了由页面上方的提示条说
        const banner = (p.photos.length > 0 || p.location !== 'online') && ['offline', 'timeout', 'not-found'].includes(e.error.code)
        if (e.error.code !== 'cancelled' && !banner) this.notify('error', 'notice.scanFailed', { error: e.error, action: { key: 'action.retry', run: retry } })
      }
    })
  }

  // ---------- 整批重新关联 ----------

  /** 照片文件夹改了名、挪了地方、盘符变了：选新位置，按内容自动配对。只核对，用户看过结果、确认了才改（confirmRelink） */
  async relinkFolder() {
    const p = this.state.project
    if (!p || p.closed || p.readOnly || this.state.relink?.phase === 'running') return
    const id = p.summary.id
    this.dismissRelink()
    let token: string | null
    try {
      token = await this.backend.project.pickFolder()
    } catch (e) {
      this.notify('error', 'notice.pickFailed', { error: toShimmerError(e) })
      return
    }
    if (token === null || !this.isOpen(id) || this.state.relink) return
    this.store.set({ relink: { phase: 'running', done: 0, total: 0 } })
    this.relinkStopped = false
    try {
      const report = await this.backend.project.checkRelink(id, token, (done, total) => {
        if (this.state.relink?.phase === 'running') this.store.set({ relink: { phase: 'running', done, total } })
      })
      // 点取消的时候正好核对完：照样算取消
      if (this.relinkStopped) this.dismissRelink()
      else this.store.set({ relink: report.matched > 0 ? { phase: 'confirm', projectId: id, report, applying: false } : { phase: 'done', report } })
    } catch (e) {
      this.relinkFailed(e)
    }
  }

  /** 用户看过核对的结果，确认了：照着改，再重新扫描 */
  async confirmRelink() {
    const r = this.state.relink
    if (r?.phase !== 'confirm' || r.applying) return
    const id = r.projectId
    this.store.set({ relink: { ...r, applying: true } })
    try {
      const report = await this.backend.project.applyRelink(id)
      this.store.set({ relink: { phase: 'done', report } })
      // 位置说明、名字、是不是共享目录都可能变了
      const [summary] = await this.backend.project.describe([id]).catch(() => [])
      const now = this.state.project
      if (summary && now?.summary.id === id) this.store.set({ project: { ...now, summary } })
      if (this.isOpen(id)) this.rescan()
      void this.refreshRecent()
    } catch (e) {
      this.relinkFailed(e)
    }
  }

  private relinkFailed(e: unknown) {
    const error = toShimmerError(e)
    this.store.set({ relink: null })
    if (error.code !== 'cancelled') this.notify('error', 'notice.relinkFailed', { error })
  }

  /** 不核对了。等后端停下来，对话框才收起 */
  cancelRelink() {
    this.relinkStopped = true
    void this.backend.project.cancelRelink().catch(() => {})
  }

  /** 收起对话框；等着确认的就是不改了 */
  dismissRelink() {
    const r = this.state.relink
    if (r?.phase === 'confirm') {
      if (r.applying) return
      void this.backend.project.cancelRelink().catch(() => {})
    }
    this.store.set({ relink: null })
  }

  /** 放掉一个不再用的项目；有内容写不进去时它留着没关，问用户怎么办 */
  private async letGo(projectId: string) {
    const left = await this.release(projectId)
    if (left) this.askUnsaved('project', [left])
  }

  /** 后端关掉项目：先等没发完的修改发完；这期间又打开了它就不关。返回没能写进去的内容 */
  private async release(projectId: string, discard = false): Promise<Unsaved | null> {
    // 没打开或已经关了的错误不影响界面
    const run = this.closeNow(projectId, discard).catch(() => null)
    const done = run.then(() => {})
    this.closing.set(projectId, done)
    const left = await run
    if (this.closing.get(projectId) === done) this.closing.delete(projectId)
    if (left) this.kept.add(projectId)
    else this.kept.delete(projectId)
    return left
  }

  private async closeNow(projectId: string, discard: boolean): Promise<Unsaved | null> {
    await this.beforeClose()
    await this.marksDone()
    return this.isOpen(projectId) ? null : ((await this.backend.project.close(projectId, discard)) ?? null)
  }

  /** 回首页：停掉扫描，后端关掉项目（写盘、放掉项目锁）。侧栏还显示它，点回去时重新打开 */
  private leaveProject() {
    const p = this.state.project
    if (!p || p.closed) return
    this.scanHandle?.cancel()
    this.store.set({ project: { ...p, closed: true } })
    void this.letGo(p.summary.id)
  }

  /** 关掉项目并回首页，侧栏也不再显示它 */
  closeProject() {
    this.navigate({ name: 'home' })
    this.store.set({ project: null })
  }

  // ---------- 照片 ----------

  /** 选中网格里的一张照片或一个子文件夹，原来的多选取消 */
  select(id: string | null) {
    const p = this.state.project
    this.anchor = id
    if (p && (p.selected !== id || p.multi.length)) this.store.set({ project: { ...p, selected: id, multi: [] } })
  }

  /** Ctrl（⌘）点一张：加进多选，已经在里面的去掉 */
  toggleSelected(id: string) {
    const p = this.state.project
    if (!p) return
    const now = p.multi.length ? p.multi : p.selected && this.photo(p.selected)?.kind === 'photo' ? [p.selected] : []
    const multi = now.includes(id) ? now.filter((x) => x !== id) : [...now, id]
    this.anchor = id
    this.store.set({ project: { ...p, selected: id, multi } })
  }

  /** Shift：从起点选到这一张。`order` 是网格里照片的先后，只含照片 */
  selectTo(id: string, order: readonly string[]) {
    const p = this.state.project
    if (!p) return
    const to = order.indexOf(id)
    const from = this.anchor === null ? to : order.indexOf(this.anchor)
    if (to < 0 || from < 0) {
      this.select(id)
      return
    }
    this.store.set({ project: { ...p, selected: id, multi: order.slice(Math.min(from, to), Math.max(from, to) + 1) } })
  }

  selectAll(order: readonly string[]) {
    const p = this.state.project
    if (!p || !order.length) return
    const selected = p.selected && order.includes(p.selected) ? p.selected : order[0]!
    this.anchor = selected
    this.store.set({ project: { ...p, selected, multi: order } })
  }

  /** 要导出的：多选的，没有多选就是当前这一张；`shown` 是网格现在显示的照片，筛掉的不算 */
  exportPicks(shown: readonly PhotoItem[]): ExportPick[] {
    const p = this.state.project
    if (!p) return []
    const want = new Set(p.multi.length ? p.multi : p.selected ? [p.selected] : [])
    return shown.filter((x) => x.kind === 'photo' && want.has(x.id)).map((x) => ({ photoId: x.id, variantId: x.activeVariant }))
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
    await this.mark(photoId, { rating }, (pid, id) => this.backend.project.setRating(pid, id, rating))
  }

  async setFlag(photoId: string, flag: PhotoFlag) {
    await this.mark(photoId, { flag }, (pid, id) => this.backend.project.setFlag(pid, id, flag))
  }

  private async mark<K extends 'rating' | 'flag'>(id: string, patch: Pick<PhotoItem, K>, call: (projectId: string, photoId: string) => Promise<PhotoItem>) {
    const p = this.state.project
    // 配成一对的两张共用星级和旗标：总写在同一张上，才排得出先后；另一张跟着显示
    const other = this.photo(id)?.companionId
    const [photoId, twin] = other && other < id && this.photo(other) ? [other, id] : [id, other]
    const before = this.photo(photoId)
    if (!p || p.closed || !before || before.kind !== 'photo') return
    if (p.readOnly) {
      this.notify('warning', 'notice.projectReadOnly')
      return
    }
    const field = Object.keys(patch)[0] as K
    const follow = () => {
      const now = this.photo(photoId)
      if (twin && now) this.patchPhoto(twin, { [field]: now[field] })
    }
    try {
      const written = this.write(photoId, field, patch[field], () => call(p.summary.id, photoId))
      follow()
      await written
    } catch (e) {
      this.notify('error', 'notice.markFailed', { error: toShimmerError(e) })
    } finally {
      follow()
    }
  }

  /**
   * 改一张照片的一个字段：界面先改，再按先后一条一条写。
   * 后面还排着同一个字段的写入时，这一次的回复不动界面上的它；全部写完后最后一次失败，改回最后写成功的值。
   */
  private async write<K extends MarkField>(photoId: string, field: K, value: PhotoItem[K], call: () => Promise<PhotoItem>): Promise<void> {
    const key = `${field}/${photoId}`
    const entry = this.unwritten.get(key) ?? { confirmed: this.photo(photoId)![field], waiting: 0 }
    entry.waiting++
    this.unwritten.set(key, entry)
    this.patchPhoto(photoId, { [field]: value })
    return this.inTurn(photoId, async () => {
      try {
        const saved = await call()
        entry.confirmed = saved[field]
        entry.waiting--
        this.takeSaved(photoId, saved)
      } catch (e) {
        entry.waiting--
        if (!entry.waiting) this.patchPhoto(photoId, { [field]: entry.confirmed })
        throw e
      } finally {
        if (!entry.waiting) this.unwritten.delete(key)
      }
    })
  }

  /** 换成后端返回的条目；还排着队没写的字段，回复里是旧的，保留界面上的 */
  private takeSaved(photoId: string, saved: PhotoItem) {
    const now = this.photo(photoId)
    const kept = (['rating', 'flag', 'activeVariant'] as const).filter((f) => this.unwritten.get(`${f}/${photoId}`)?.waiting)
    this.patchPhoto(photoId, { ...saved, ...(now ? Object.fromEntries(kept.map((f) => [f, now[f]])) : {}) })
  }

  /** 排到这张照片的写入队尾 */
  private inTurn<T>(photoId: string, task: () => Promise<T>): Promise<T> {
    const run = (this.writes.get(photoId) ?? Promise.resolve()).then(task)
    const settled = run.then(
      () => {},
      () => {},
    )
    this.writes.set(photoId, settled)
    void settled.then(() => {
      if (this.writes.get(photoId) === settled) this.writes.delete(photoId)
    })
    return run
  }

  /** 排着队的星级、旗标、修法都写完 */
  private async marksDone() {
    while (this.writes.size) await Promise.all(this.writes.values())
  }

  async createVariant(photoId: string): Promise<PhotoItem | null> {
    const p = this.state.project
    if (!p || p.closed) return null
    if (p.readOnly) {
      this.notify('warning', 'notice.projectReadOnly')
      return null
    }
    try {
      const entry = await this.inTurn(photoId, () => this.backend.project.createVariant(p.summary.id, photoId))
      this.takeSaved(photoId, entry)
      this.bumpThumb(photoId)
      return entry
    } catch (e) {
      this.notify('error', 'notice.variantFailed', { error: toShimmerError(e) })
      return null
    }
  }

  /** 换当前修法：编辑页先换过去，后端记下来，网格的缩略图跟着换；没记下来就换回去。项目只读时只是看看，不记 */
  async setActiveVariant(photoId: string, variantId: string) {
    const p = this.state.project
    const before = this.photo(photoId)
    if (!p || p.closed || !before || before.activeVariant === variantId) return
    if (p.readOnly) {
      this.patchPhoto(photoId, { activeVariant: variantId })
      return
    }
    try {
      await this.write(photoId, 'activeVariant', variantId, () => this.backend.project.setActiveVariant(p.summary.id, photoId, variantId))
      this.bumpThumb(photoId)
    } catch (e) {
      this.notify('error', 'notice.variantSwitchFailed', { error: toShimmerError(e) })
    }
  }

  // ---------- 设置页 ----------

  async refreshSettingsPage() {
    try {
      const [info, location] = await Promise.all([this.backend.app.cacheInfo(), this.backend.app.projectsLocation()])
      this.store.set({ cache: { info, clearing: null }, projectsLocation: location })
    } catch (e) {
      this.notify('error', 'notice.cacheFailed', { error: toShimmerError(e) })
    }
  }

  /** 清除缩略图和解码结果，或者原图的本机副本 */
  async clearCache(what: 'cache' | 'originals' = 'cache') {
    this.store.set((s) => ({ cache: { ...s.cache, clearing: what } }))
    try {
      const info = await (what === 'cache' ? this.backend.app.clearCache() : this.backend.app.clearOriginals())
      this.store.set({ cache: { info, clearing: null } })
      this.notify('success', 'notice.cacheCleared')
    } catch (e) {
      this.store.set((s) => ({ cache: { ...s.cache, clearing: null } }))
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
