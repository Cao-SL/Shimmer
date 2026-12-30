// 外壳给的数据 → 界面的形状。纯函数，node --test 直接测。
import type { LocationState, PairChange, PhotoItem, PhotoFlag, PhotoStatus, ProjectSummary } from '../../contract/project.ts'
import { folderItem } from '../../contract/project.ts'
import { BackendError } from '../../contract/errors.ts'
import { ioCode } from './errors.ts'
import type { PreviewFrame } from '../api.ts'

/** 外壳的 PhotoView（shimmer_io::PhotoView） */
export interface RawPhoto {
  readonly id: string
  readonly fileName: string
  readonly format: string
  readonly captureTime: string | null
  readonly width: number | null
  readonly height: number | null
  readonly sizeBytes: number
  readonly rating: number
  readonly flag: PhotoFlag
  readonly status: PhotoStatus
  readonly statusReason?: string | null
  readonly companionId?: string | null
  readonly variants: readonly { readonly id: string; readonly name: string; readonly edited: boolean }[]
  /** 编辑文件读不了时为空字符串 */
  readonly activeVariant: string
  readonly edited: boolean
}

/** 打开项目的结果（shimmer_io::ProjectSummary） */
export interface RawSummary {
  readonly id: string
  readonly photoIds: readonly string[]
  readonly location?: LocationState
  readonly readOnly?: { readonly reason: 'locked' | 'newerVersion' }
}

export type RawCard = ProjectSummary

/** 列到的一批 */
export interface RawListed {
  readonly photos: readonly RawPhoto[]
  /** 子文件夹；token 是外壳发的路径令牌 */
  readonly folders: readonly { readonly name: string; readonly token: string }[]
  readonly others: readonly { readonly name: string; readonly kind: string }[]
}

/** 扫描事件（shimmer_io::ProjectScanEvent） */
export type RawScanEvent =
  | ({ readonly type: 'batch'; readonly pairs?: readonly PairChange[] } & RawListed)
  | { readonly type: 'done'; readonly photos: number; readonly offline: number }
  | { readonly type: 'failed'; readonly error: { readonly kind: string } }
  | { readonly type: 'checked' }
  | { readonly type: 'cancelled' }

export function photoItem(p: RawPhoto): PhotoItem {
  return {
    id: p.id,
    fileName: p.fileName,
    kind: 'photo',
    format: p.format,
    captureTime: p.captureTime,
    width: p.width,
    height: p.height,
    sizeBytes: p.sizeBytes,
    rating: p.rating,
    flag: p.flag,
    status: p.status,
    statusReason: ioCode(p.statusReason),
    companionId: p.companionId ?? null,
    variants: p.variants.map((v) => ({ id: v.id, name: v.name, edited: v.edited })),
    activeVariant: p.activeVariant || null,
    edited: p.edited,
  }
}

/** 视频和不支持的文件不进项目，没有编号；用文件名造一个，只在这次列表里用 */
export function otherItem(o: { readonly name: string; readonly kind: string }): PhotoItem {
  const dot = o.name.lastIndexOf('.')
  return {
    id: `other/${o.name}`,
    fileName: o.name,
    kind: o.kind === 'video' ? 'video' : 'other',
    format: dot > 0 ? o.name.slice(dot + 1).toUpperCase() : '',
    captureTime: null,
    width: null,
    height: null,
    sizeBytes: 0,
    rating: 0,
    flag: 'none',
    status: 'ok',
    variants: [],
    activeVariant: null,
    edited: false,
  }
}

export const listed = (e: RawListed) => ({
  photos: [...e.photos.map(photoItem), ...e.others.map(otherItem)],
  folders: e.folders.map((f) => folderItem(f.name, f.token)),
})

export const readOnlyOf = (s: RawSummary): null | 'locked' | 'newer-version' =>
  !s.readOnly ? null : s.readOnly.reason === 'newerVersion' ? 'newer-version' : 'locked'

/** 一帧像素：16 字节的头（宽、高、渲染毫秒数、跳过的项数，小端）加 RGBA 8 位（外壳 view_cmd.rs） */
export function parseFrame(data: unknown): PreviewFrame {
  if (!(data instanceof ArrayBuffer) || data.byteLength < 16) throw new BackendError({ code: 'other' })
  const head = new DataView(data, 0, 16)
  const width = head.getUint32(0, true)
  const height = head.getUint32(4, true)
  if (!width || !height || data.byteLength !== 16 + width * height * 4) throw new BackendError({ code: 'other' })
  return { width, height, renderMs: head.getFloat32(8, true), pixels: new Uint8ClampedArray(data, 16) }
}
