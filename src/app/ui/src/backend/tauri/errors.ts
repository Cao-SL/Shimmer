// 外壳命令抛出的错误 → 界面的结构化错误。外壳给的形状是 {code, message, ...}：
// code 是 io 时，具体分类在 io.kind；message 和 io.path 只给开发者看（可能带完整路径），这里丢掉。
import { BackendError, type IoErrorCode, isKnownError, type ShimmerError } from '../../contract/errors.ts'
import type { Unsaved } from '../../contract/project.ts'

/** 文件访问层的分类（shimmer_io::ErrorKind）→ 界面的错误码 */
const IO_KINDS: Record<string, IoErrorCode> = {
  offline: 'offline',
  timeout: 'timeout',
  permissionDenied: 'permission',
  notFound: 'not-found',
  busy: 'busy',
  cancelled: 'cancelled',
  diskFull: 'disk-full',
  corrupt: 'corrupt',
  other: 'other',
}

/** 照片状态的原因；没有原因时为 null */
export const ioCode = (kind: string | null | undefined): IoErrorCode | null => (kind ? (IO_KINDS[kind] ?? 'other') : null)

/** 外壳和项目层自己的错误码里，界面用已有说明就讲得清的 */
const SHELL_CODES = new Map<string, ShimmerError['code']>([
  ...['unknownToken', 'unknownProject', 'unknownPhoto', 'unknownVariant', 'unknownScan'].map((c) => [c, 'not-found'] as const),
  ...['editsUnreadable', 'unreadable'].map((c) => [c, 'corrupt'] as const),
  ...['lastVariant', 'invalidInput'].map((c) => [c, 'invalidValue'] as const),
])

export function mapError(raw: unknown): ShimmerError {
  if (!raw || typeof raw !== 'object') return { code: 'other' }
  const e = raw as { code?: unknown; field?: unknown; reason?: unknown; io?: { kind?: unknown } }
  const code = typeof e.code === 'string' ? e.code : 'other'
  if (code === 'io') return { code: IO_KINDS[String(e.io?.kind)] ?? 'other' }
  if (code === 'photoUnopenable') return { code, args: { reason: String(e.reason ?? 'other') } }
  const mapped = SHELL_CODES.get(code) ?? code
  const field = typeof e.field === 'string' ? { field: e.field } : {}
  return isKnownError(mapped) ? { code: mapped, ...field } : { code: 'other' }
}

/** 外壳的 CloseError（shimmer_io::CloseError） */
export interface RawUnsaved {
  readonly projectId: string
  readonly unsavedProject: boolean
  readonly unsavedPhotos: readonly string[]
  readonly error: unknown
}

/** error 里有完整路径，换的时候丢掉 */
export const unsavedOf = (u: RawUnsaved): Unsaved => ({
  projectId: u.projectId,
  marks: u.unsavedProject,
  photoIds: u.unsavedPhotos,
  error: mapError({ code: 'io', io: u.error }),
})

export const toBackendError = (raw: unknown): BackendError => (raw instanceof BackendError ? raw : new BackendError(mapError(raw)))
