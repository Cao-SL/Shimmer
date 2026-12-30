// 本机设置（UI-02 2.4）：语言、外观、最近项目、网格的排序和筛选、检查器的展开状态。
// 带版本号，按铁律 9 处理：
// - 版本比程序新：本次只在内存里用默认值，不写回（不覆盖新版本的设置），界面给出提示；
// - 文件坏了（不是 JSON、不是对象、没有版本号）：同上，提示后由用户决定是否恢复默认；
// - 认识的版本里有不认识的字段：原样保留，写回时带上（grid 和 recent 的每一条里面也一样，解析出来的对象就带着它们）；
// - 导出设置（export）有自己的版本号，比程序新时只用默认值，绝不写回（IO-20261216-03）；
// - 认识的字段值不合法：内存里用默认值，写回时保留原值，直到用户改了这一项。

import type { ExportSettings } from '../contract/export.ts'
import { DEFAULT_EXPORT, parseExportSettings } from './export.ts'

export const SETTINGS_VERSION = 1

export type LanguagePref = 'system' | 'zh-CN' | 'en'
export type Appearance = 'system' | 'light' | 'dark'
export type SortKey = 'name' | 'time'
export type FlagFilter = 'all' | 'pick' | 'not-reject' | 'reject'

export interface GridPrefs {
  readonly sort: SortKey
  /** 只显示星级不低于它的照片，0 表示不筛 */
  readonly minRating: number
  readonly flag: FlagFilter
  /** 是否显示视频和不支持的文件（只显示文件名） */
  readonly showOther: boolean
  /** 缩略图的宽度，像素 */
  readonly thumbSize: number
}

export interface RecentEntry {
  readonly id: string
  readonly openedAt: string
}

export interface Settings {
  readonly version: typeof SETTINGS_VERSION
  readonly language: LanguagePref
  readonly appearance: Appearance
  readonly recent: readonly RecentEntry[]
  readonly grid: GridPrefs
  /** 收起、展开和默认不同的调整分组，写法见 params.ts 的 isGroupOpen */
  readonly collapsedGroups: readonly string[]
  /** 窄窗口时检查器是否展开 */
  readonly inspectorOpen: boolean
  /** 上一次的导出设置 */
  readonly export: ExportSettings
  /** 网络位置、移动盘上的原图在本机最多留多少 GB 的副本；0 是不留（IO-20261216-01） */
  readonly originalsGb: number
  /** 每隔几秒看一次照片所在的位置还在不在；0 是不自动看 */
  readonly watchSeconds: number
}

/** 每隔几秒看一次照片所在的位置还在不在；0 是不自动看，只能手动刷新 */
export const WATCH_SECONDS_CHOICES: readonly number[] = [30, 60, 300, 0]
const WATCH_SECONDS_MAX = 86_400
/** 原图副本的上限可以选这些（GB）；0 是不留副本 */
export const ORIGINALS_GB_CHOICES: readonly number[] = [0, 5, 10, 20, 50, 100, 200]
const ORIGINALS_GB_MAX = 100_000

export const THUMB_SIZES = { min: 120, max: 320, step: 20 } as const
export const RECENT_LIMIT = 12

export const DEFAULT_SETTINGS: Settings = {
  version: SETTINGS_VERSION,
  language: 'system',
  appearance: 'system',
  recent: [],
  grid: { sort: 'name', minRating: 0, flag: 'all', showOther: true, thumbSize: 180 },
  collapsedGroups: [],
  inspectorOpen: true,
  export: DEFAULT_EXPORT,
  originalsGb: 20,
  watchSeconds: 30,
}

export type SettingsProblem = null | { readonly kind: 'newer'; readonly version: number } | { readonly kind: 'corrupt' } | { readonly kind: 'invalid-fields'; readonly fields: readonly string[] }

export interface LoadedSettings {
  readonly settings: Settings
  /** 为 true 时不写回 */
  readonly readOnly: boolean
  readonly problem: SettingsProblem
  /** 原始内容：写回时保留不认识的字段和不合法的原值 */
  readonly raw: Readonly<Record<string, unknown>>
  /** 值不合法、写回时保留原值的字段 */
  readonly keepRaw: readonly string[]
  /** 来自更新版本的字段：一直保留原值，用户改了也不写 */
  readonly locked: readonly string[]
}

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v)
const oneOf = <T extends string>(v: unknown, list: readonly T[]): v is T => typeof v === 'string' && (list as readonly string[]).includes(v)

/** 解析设置文件的内容；raw 为 null 表示还没有设置文件 */
export function parseSettings(raw: unknown): LoadedSettings {
  const fresh = (problem: SettingsProblem, readOnly: boolean): LoadedSettings => ({ settings: DEFAULT_SETTINGS, readOnly, problem, raw: {}, keepRaw: [], locked: [] })
  if (raw === null || raw === undefined) return fresh(null, false)
  if (!isObj(raw) || typeof raw.version !== 'number' || !Number.isInteger(raw.version) || raw.version < 1) return fresh({ kind: 'corrupt' }, true)
  if (raw.version > SETTINGS_VERSION) return fresh({ kind: 'newer', version: raw.version }, true)

  const bad: string[] = []
  const pick = <T>(name: string, ok: boolean, value: T, fallback: T): T => {
    if (!(name in raw)) return fallback
    if (ok) return value
    bad.push(name)
    return fallback
  }
  const d = DEFAULT_SETTINGS
  const language = pick('language', oneOf(raw.language, ['system', 'zh-CN', 'en'] as const), raw.language as LanguagePref, d.language)
  const appearance = pick('appearance', oneOf(raw.appearance, ['system', 'light', 'dark'] as const), raw.appearance as Appearance, d.appearance)
  const recentOk =
    Array.isArray(raw.recent) && raw.recent.every((r) => isObj(r) && typeof r.id === 'string' && typeof r.openedAt === 'string')
  const recent = pick('recent', recentOk, (raw.recent as RecentEntry[] | undefined), d.recent)!
  const g = raw.grid
  const gridOk =
    isObj(g) &&
    oneOf(g.sort, ['name', 'time'] as const) &&
    Number.isInteger(g.minRating) &&
    (g.minRating as number) >= 0 &&
    (g.minRating as number) <= 5 &&
    oneOf(g.flag, ['all', 'pick', 'not-reject', 'reject'] as const) &&
    typeof g.showOther === 'boolean' &&
    typeof g.thumbSize === 'number' &&
    g.thumbSize >= THUMB_SIZES.min &&
    g.thumbSize <= THUMB_SIZES.max
  const grid = pick('grid', gridOk, g as unknown as GridPrefs, d.grid)
  const collapsedGroups = pick(
    'collapsedGroups',
    Array.isArray(raw.collapsedGroups) && raw.collapsedGroups.every((x) => typeof x === 'string'),
    raw.collapsedGroups as string[],
    d.collapsedGroups,
  )
  const inspectorOpen = pick('inspectorOpen', typeof raw.inspectorOpen === 'boolean', raw.inspectorOpen as boolean, d.inspectorOpen)
  const gb = raw.originalsGb
  const originalsGb = pick('originalsGb', Number.isInteger(gb) && (gb as number) >= 0 && (gb as number) <= ORIGINALS_GB_MAX, gb as number, d.originalsGb)
  const every = raw.watchSeconds
  const watchSeconds = pick('watchSeconds', Number.isInteger(every) && (every as number) >= 0 && (every as number) <= WATCH_SECONDS_MAX, every as number, d.watchSeconds)
  const saved = 'export' in raw ? parseExportSettings(raw.export) : d.export
  if (saved === null) bad.push('export')
  return {
    settings: {
      version: SETTINGS_VERSION,
      language,
      appearance,
      recent,
      grid,
      collapsedGroups,
      inspectorOpen,
      export: saved === 'newer' || saved === null ? d.export : saved,
      originalsGb,
      watchSeconds,
    },
    readOnly: false,
    problem: bad.length ? { kind: 'invalid-fields', fields: bad } : null,
    raw,
    keepRaw: bad,
    locked: saved === 'newer' ? ['export'] : [],
  }
}

/** 写回的内容：原始内容里不认识的字段、仍保留原值的字段，加上当前设置 */
export function serializeSettings(loaded: Pick<LoadedSettings, 'raw' | 'keepRaw' | 'locked'>, settings: Settings): Record<string, unknown> {
  const out: Record<string, unknown> = { ...loaded.raw, ...settings }
  for (const k of [...loaded.keepRaw, ...loaded.locked]) out[k] = loaded.raw[k]
  return out
}

/** 记下打开过的项目：放到最前，去重，最多保留 RECENT_LIMIT 个。原来那一条里不认识的字段留着 */
export function touchRecent(recent: readonly RecentEntry[], id: string, at: string): RecentEntry[] {
  return [{ ...recent.find((r) => r.id === id), id, openedAt: at }, ...recent.filter((r) => r.id !== id)].slice(0, RECENT_LIMIT)
}
