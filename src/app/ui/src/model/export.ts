// 导出：设置的默认值和解析、导出窗口的状态、正在进行的几批的进展。
// 不引用 React 和文字资源，方便 node --test 测。
import { type ShimmerError, toShimmerError } from '../contract/errors.ts'
import {
  COLOR_SPACES,
  EXPORT_FORMATS,
  type ExportEstimate,
  type ExportInfo,
  type ExportPick,
  type ExportSettings,
  type ExportStatus,
  type ExportTarget,
  METADATA_MODES,
  SHARPEN_LEVELS,
  SHARPEN_MEDIA,
  SIZE_MODES,
  type SizeMode,
} from '../contract/export.ts'
import type { AppModel } from './app.ts'
import { Store } from './store.ts'

export const EXPORT_SETTINGS_VERSION = 1

/** 第一次导出时的设置（需求计划第 8 节） */
export const DEFAULT_EXPORT: ExportSettings = {
  version: EXPORT_SETTINGS_VERSION,
  format: 'jpeg',
  quality: 90,
  bitDepth: 8,
  tiffCompress: true,
  webpLossless: false,
  colorSpace: 'srgb',
  size: { mode: 'original', value: 2048, enlarge: false },
  sharpen: { level: 'low', medium: 'screen' },
  metadata: 'shooting',
  nameTemplate: '{name}',
}

/** 各种尺寸写法能填的范围；百分比超过 100 是放大 */
export const SIZE_LIMITS: Record<SizeMode, { readonly min: number; readonly max: number; readonly fallback: number }> = {
  original: { min: 1, max: 65535, fallback: 2048 },
  longEdge: { min: 1, max: 65535, fallback: 2048 },
  shortEdge: { min: 1, max: 65535, fallback: 1080 },
  percent: { min: 1, max: 400, fallback: 50 },
}

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v)
const within = (v: unknown, min: number, max: number) => Number.isInteger(v) && (v as number) >= min && (v as number) <= max
const has = (list: readonly string[], v: unknown) => typeof v === 'string' && list.includes(v)

/**
 * 存着的"上一次的导出设置"：
 * - 'newer'：来自更新的版本，这次用默认值，也绝不写回；
 * - null：值不合法；
 * - 否则是能用的设置，不认识的字段还在里面。
 */
export function parseExportSettings(raw: unknown): ExportSettings | 'newer' | null {
  if (!isObj(raw) || !Number.isInteger(raw.version) || (raw.version as number) < 1) return null
  if ((raw.version as number) > EXPORT_SETTINGS_VERSION) return 'newer'
  const v = { ...DEFAULT_EXPORT, ...raw } as ExportSettings
  if (!isObj(v.size) || !isObj(v.sharpen)) return null
  const full: ExportSettings = { ...v, size: { ...DEFAULT_EXPORT.size, ...v.size }, sharpen: { ...DEFAULT_EXPORT.sharpen, ...v.sharpen } }
  const limit = SIZE_LIMITS[full.size.mode]
  const ok =
    has(EXPORT_FORMATS, full.format) &&
    within(full.quality, 1, 100) &&
    (full.bitDepth === 8 || full.bitDepth === 16) &&
    typeof full.tiffCompress === 'boolean' &&
    typeof full.webpLossless === 'boolean' &&
    has(COLOR_SPACES, full.colorSpace) &&
    has(SIZE_MODES, full.size.mode) &&
    within(full.size.value, limit.min, limit.max) &&
    typeof full.size.enlarge === 'boolean' &&
    has(SHARPEN_LEVELS, full.sharpen.level) &&
    has(SHARPEN_MEDIA, full.sharpen.medium) &&
    has(METADATA_MODES, full.metadata) &&
    typeof full.nameTemplate === 'string'
  return ok ? full : null
}

/** 本地日期，文件名里没有拍摄日期可用时用它 */
export function localDate(now = new Date()): string {
  const two = (n: number) => String(n).padStart(2, '0')
  return `${now.getFullYear()}${two(now.getMonth() + 1)}${two(now.getDate())}`
}

/** 换尺寸的写法：像素和百分比的数字不通用，换过去时用那一种的常用值 */
export function withSizeMode(s: ExportSettings, mode: SizeMode): ExportSettings {
  const pixels = (m: SizeMode) => m === 'longEdge' || m === 'shortEdge'
  const keep = pixels(mode) && pixels(s.size.mode)
  return { ...s, size: { ...s.size, mode, value: keep ? s.size.value : SIZE_LIMITS[mode].fallback } }
}

export interface ExportDialogState {
  readonly projectId: string
  readonly photos: readonly ExportPick[]
  readonly settings: ExportSettings
  /** 存着的设置来自更新的版本：这次改了也不会记住 */
  readonly settingsNewer: boolean
  /** null 表示还在问外壳 */
  readonly info: ExportInfo | null
  readonly estimate: ExportEstimate | null
  readonly starting: boolean
  readonly error: ShimmerError | null
}

export interface ExportState {
  readonly dialog: ExportDialogState | null
  readonly jobs: readonly ExportStatus[]
}

const ESTIMATE_DELAY_MS = 150

export const isOver = (s: ExportStatus) => s.phase === 'finished' || s.phase === 'cancelled'

export class ExportModel {
  readonly store = new Store<ExportState>({ dialog: null, jobs: [] })
  private readonly app: AppModel
  /** 每次打开、关闭窗口加一：迟到的回复按它丢掉 */
  private opened = 0
  /** 每次估算加一 */
  private seq = 0
  private timer: ReturnType<typeof setTimeout> | null = null
  private readonly unsubscribe: () => void
  /** 收起过的，迟到的进展不再让它冒出来 */
  private readonly dismissed = new Set<number>()

  constructor(app: AppModel) {
    this.app = app
    this.unsubscribe = app.backend.export.onStatus((s) => this.take(s))
  }

  dispose() {
    this.unsubscribe()
    if (this.timer) clearTimeout(this.timer)
  }

  get state() {
    return this.store.get()
  }

  private get api() {
    return this.app.backend.export
  }

  // ---------- 导出窗口 ----------

  async open(projectId: string, photos: readonly ExportPick[]) {
    if (!photos.length || this.state.dialog) return
    const { export: settings } = this.app.state.settings
    this.store.set({
      dialog: { projectId, photos, settings, settingsNewer: this.app.exportSettingsNewer, info: null, estimate: null, starting: false, error: null },
    })
    const opened = ++this.opened
    try {
      const info = await this.api.info()
      const now = this.state.dialog as ExportDialogState | null
      if (opened !== this.opened || !now) return
      // 记着的格式现在不能用：换成第一个能用的，窗口里会说明
      const s = now.settings
      const usable = info.formats.includes(s.format) || !info.formats.length ? s : { ...s, format: info.formats[0]! }
      this.patch({ info, settings: usable })
      this.estimateSoon(0)
    } catch (e) {
      if (opened === this.opened) this.patch({ error: toShimmerError(e) })
    }
  }

  close() {
    this.opened++
    this.seq++
    this.store.set({ dialog: null })
  }

  update(patch: Partial<ExportSettings>) {
    const d = this.state.dialog
    if (!d) return
    this.patch({ settings: { ...d.settings, ...patch }, error: null })
    this.estimateSoon(ESTIMATE_DELAY_MS)
  }

  async pickFolder() {
    const from = this.state.dialog?.info?.target
    if (!from) return
    const opened = this.opened
    let target: ExportTarget | null
    try {
      target = await this.api.pickFolder(from.token)
    } catch (e) {
      this.patch({ error: toShimmerError(e) })
      return
    }
    const info = this.state.dialog?.info
    if (!target || !info || opened !== this.opened) return
    this.patch({ info: { ...info, target }, error: null })
    this.estimateSoon(0)
  }

  /** 开始导出：先等编辑页没发完的修改发完，导出的才是现在看到的样子 */
  async start(): Promise<boolean> {
    const d = this.state.dialog
    if (!d?.info || d.starting) return false
    this.patch({ starting: true, error: null })
    try {
      await this.app.beforeClose()
      const status = await this.api.start(d.projectId, d.photos, d.settings, d.info.target.token, localDate())
      this.app.rememberExport(d.settings)
      this.close()
      // 以前顺利做完的收起来，只留有事要看的
      for (const j of this.state.jobs) if (j.phase === 'finished' && !j.failures.length) this.dismiss(j.id)
      this.take(status, true)
      return true
    } catch (e) {
      this.patch({ starting: false, error: toShimmerError(e) })
      return false
    }
  }

  private patch(p: Partial<ExportDialogState>) {
    const d = this.state.dialog
    if (d) this.store.set({ dialog: { ...d, ...p } })
  }

  private estimateSoon(ms: number) {
    if (this.timer) clearTimeout(this.timer)
    const seq = ++this.seq
    this.timer = setTimeout(() => {
      this.timer = null
      const d = this.state.dialog
      if (!d?.info || seq !== this.seq) return
      const ids = d.photos.map((p) => p.photoId)
      this.api.estimate(d.projectId, ids, d.settings, d.info.target.token).then(
        (estimate) => {
          if (seq === this.seq) this.patch({ estimate })
        },
        // 估不出来不影响导出，只是不显示大小
        () => {
          if (seq === this.seq) this.patch({ estimate: null })
        },
      )
    }, ms)
  }

  // ---------- 进展 ----------

  /** `first`：开始导出时的回复。进展可能比它先到，那时以进展为准 */
  private take(s: ExportStatus, first = false) {
    if (this.dismissed.has(s.id)) return
    const jobs = this.state.jobs
    const i = jobs.findIndex((j) => j.id === s.id)
    if (i < 0) this.store.set({ jobs: [...jobs, s].sort((a, b) => a.id - b.id) })
    else if (!first && !isOver(jobs[i]!)) this.store.set({ jobs: jobs.map((j) => (j.id === s.id ? s : j)) })
  }

  cancel(id: number) {
    this.api.cancel(id).catch((e: unknown) => void this.app.notify('error', 'notice.exportFailed', { error: toShimmerError(e) }))
  }

  dismiss(id: number) {
    this.dismissed.add(id)
    this.store.set((s) => ({ jobs: s.jobs.filter((j) => j.id !== id) }))
    void this.api.dismiss(id).catch(() => {})
  }

  async reveal(id: number) {
    try {
      await this.api.reveal(id)
    } catch (e) {
      this.app.notify('error', 'notice.revealFailed', { error: toShimmerError(e) })
    }
  }
}

const EXTENSION: Record<ExportSettings['format'], string> = { jpeg: 'jpg', png: 'png', tiff: 'tif', webp: 'webp' }

/** 文件名的样子，给导出窗口当例子看；真正的名字由外壳定（同名时还会加序号） */
export function exampleName(s: ExportSettings, photo: { readonly fileName: string; readonly captureTime: string | null }): string {
  const stem = photo.fileName.replace(/\.[^.]*$/, '')
  const date = photo.captureTime?.slice(0, 10).replaceAll('-', '') || localDate()
  const parts: Record<string, string> = { name: stem, seq: '001', date }
  const out = s.nameTemplate.replace(/\{(name|seq|date)\}/g, (_, k: string) => parts[k]!)
  return `${out.replace(/[<>:"/\\|?*]/g, '_').trim().replace(/[. ]+$/, '') || '_'}.${EXTENSION[s.format]}`
}
