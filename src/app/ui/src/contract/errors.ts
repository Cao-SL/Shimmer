// 后端返回的结构化错误。
//
// - 通用操作接口的错误码来自契约（shimmer-contract.ts 的 ErrorCode，由 N05 生成）。
// - 文件访问层的分类对应 shimmer_io::ErrorKind（写法在 backend/tauri/errors.ts 里换）；另加一个
//   photoUnopenable：照片解不开，args.reason 是原因代码（openFailure.ts）。
// 界面按 code 取文字（locales 里的 error.<code>）；不认识的错误码按"失败"处理，显示通用说明和错误码，
// 不显示后端给的 message（那是给开发者看的中文默认说明）。
import type { ErrorCode as CoreErrorCode } from './shimmer-contract.ts'

export type { CoreErrorCode }

/** 契约里的全部错误码。写成 Record 是为了让生成的类型增减错误码时这里编译不过、提醒补文字 */
const CORE_CODES: Record<CoreErrorCode, true> = {
  invalidJson: true,
  truncatedJson: true,
  tooDeep: true,
  invalidCommand: true,
  wrongFormat: true,
  unsupportedVersion: true,
  readOnly: true,
  invalidDocument: true,
  unknownLayer: true,
  duplicateId: true,
  invalidId: true,
  baseLayerLocked: true,
  layerKindMismatch: true,
  unknownOperationType: true,
  operationNotAllowed: true,
  operationNotFound: true,
  duplicateOperation: true,
  unknownParam: true,
  paramTypeMismatch: true,
  paramOutOfRange: true,
  notFinite: true,
  invalidValue: true,
  pixelAssetRequired: true,
  invalidAsset: true,
  invalidIndex: true,
  notEditCommand: true,
  nothingToUndo: true,
  nothingToRedo: true,
  notImplemented: true,
  viewerFailed: true,
  unknownDocument: true,
}
export const CORE_ERROR_CODES = Object.keys(CORE_CODES) as CoreErrorCode[]

/** 文件访问层的错误分类（IO-02 2.4），和打开照片失败 */
export const IO_ERROR_CODES = ['offline', 'timeout', 'permission', 'not-found', 'busy', 'cancelled', 'disk-full', 'corrupt', 'other', 'photoUnopenable'] as const
export type IoErrorCode = (typeof IO_ERROR_CODES)[number]

export type ErrorCode = CoreErrorCode | IoErrorCode
export const ALL_ERROR_CODES: readonly ErrorCode[] = [...CORE_ERROR_CODES, ...IO_ERROR_CODES]

export interface ShimmerError {
  /** 认识的错误码，或者来自更新版本的、这个版本不认识的错误码 */
  readonly code: ErrorCode | (string & {})
  /** 出错的字段，例如 params.exposure、commands[1].layerId */
  readonly field?: string | null
  /** 翻译用的参数，例如 {min, max, value} */
  readonly args?: Readonly<Record<string, unknown>>
}

/** 调用失败时抛出的异常，界面只看 error 字段 */
export class BackendError extends Error {
  readonly error: ShimmerError
  constructor(error: ShimmerError) {
    super(error.code)
    this.name = 'BackendError'
    this.error = error
  }
}

/** 任何异常都换成结构化错误；不认识的归为 other */
export function toShimmerError(e: unknown): ShimmerError {
  if (e instanceof BackendError) return e.error
  return { code: 'other' }
}

export const isKnownError = (code: string): code is ErrorCode => (ALL_ERROR_CODES as readonly string[]).includes(code)
export const isIoError = (code: string): code is IoErrorCode => (IO_ERROR_CODES as readonly string[]).includes(code)

/** 翻译参数里只留数字和文字 */
export function messageArgs(args: ShimmerError['args']): Record<string, string | number> {
  const out: Record<string, string | number> = {}
  for (const [k, v] of Object.entries(args ?? {})) if (typeof v === 'number' || typeof v === 'string') out[k] = v
  return out
}
