// 导出的数据形状（IO-20261216-03），和外壳 export_cmd.rs、shimmer-export 的 ExportSettings 一致。
// 导出的界面和假后端只认这里的类型。

export const EXPORT_FORMATS = ['jpeg', 'png', 'tiff', 'webp'] as const
export type ExportFormat = (typeof EXPORT_FORMATS)[number]
export const COLOR_SPACES = ['srgb', 'displayP3', 'adobeRgb', 'proPhotoRgb'] as const
export type ColorSpace = (typeof COLOR_SPACES)[number]
export const SIZE_MODES = ['original', 'longEdge', 'shortEdge', 'percent'] as const
export type SizeMode = (typeof SIZE_MODES)[number]
export const SHARPEN_LEVELS = ['off', 'low', 'medium', 'high'] as const
export type SharpenLevel = (typeof SHARPEN_LEVELS)[number]
export const SHARPEN_MEDIA = ['screen', 'print'] as const
export type SharpenMedium = (typeof SHARPEN_MEDIA)[number]
export const METADATA_MODES = ['all', 'shooting', 'none'] as const
export type MetadataMode = (typeof METADATA_MODES)[number]

/** 导出设置，带自己的版本号；"上一次的导出设置"原样存在本机设置里 */
export interface ExportSettings {
  readonly version: number
  readonly format: ExportFormat
  /** JPEG、有损 WebP 的质量，1～100 */
  readonly quality: number
  /** PNG、TIFF：8 或 16 */
  readonly bitDepth: number
  readonly tiffCompress: boolean
  readonly webpLossless: boolean
  readonly colorSpace: ColorSpace
  readonly size: { readonly mode: SizeMode; readonly value: number; readonly enlarge: boolean }
  readonly sharpen: { readonly level: SharpenLevel; readonly medium: SharpenMedium }
  readonly metadata: MetadataMode
  readonly nameTemplate: string
}

/** 导出到哪里：令牌给外壳，说明给人看（只有最后两级文件夹名） */
export interface ExportTarget {
  readonly token: string
  readonly label: string
}

export interface ExportInfo {
  readonly target: ExportTarget
}

export interface ExportEstimate {
  readonly bytes: number
  /** 是准数，不是经验值 */
  readonly exact: boolean
  readonly freeBytes: number | null
  /** 只导出一张时的宽高 */
  readonly size: readonly [number, number] | null
  /** 尺寸超过格式上限的张数 */
  readonly tooLarge: number
}

/** 要导出的一张；variantId 为 null 时取当前修法 */
export interface ExportPick {
  readonly photoId: string
  readonly variantId: string | null
}

export interface ExportItem {
  readonly projectId: string
  readonly photoId: string
  /** 照片已经不在项目里时是空的 */
  readonly fileName: string
}

/** 一张没导出来的原因（shimmer_export::Reason） */
export const EXPORT_REASONS = [
  'cancelled',
  'originalMissing',
  'notInProject',
  'cannotOpen',
  'editsUnreadable',
  'noSpace',
  'permissionDenied',
  'unsupportedFolder',
  'offline',
  'timeout',
  'folderMissing',
  'badPath',
  'tooLarge',
  'outOfMemory',
  'other',
] as const
export type ExportReason = (typeof EXPORT_REASONS)[number]

/** 一批导出的进展 */
export interface ExportStatus {
  readonly id: number
  readonly phase: 'waiting' | 'running' | 'finished' | 'cancelled'
  readonly total: number
  readonly succeeded: number
  readonly failures: readonly (ExportItem & { readonly reason: ExportReason | (string & {}) })[]
  readonly current: ExportItem | null
  /** 整批的进度，0～1 */
  readonly progress: number
  /** 成片已经写好、但没记进项目导出记录的张数 */
  readonly unrecorded: number
  /** 导出成功的里面，含有这个版本做不了、因此没有应用的修改的张数 */
  readonly incomplete: number
}
