// 内核（通用操作接口）和文件访问层返回的结构化错误。
//
// 【临时】内核的错误码按 CORE-20261216-01 2.4 第 13 条（错误码、出错的字段、可翻译的提示）手写；
// 文件层的分类照 IO-20261216-02 2.4 的分类表。第二段换成 N05、N07 生成的类型。
// 界面按 code 取文字（locales 里的 error.<code>），不显示内部信息。

/** 文件访问层的错误分类（IO-02 2.4） */
export const IO_ERROR_CODES = ['offline', 'timeout', 'permission', 'not-found', 'busy', 'cancelled', 'disk-full', 'corrupt', 'other'] as const
export type IoErrorCode = (typeof IO_ERROR_CODES)[number]

/** 通用操作接口的错误 */
export const CORE_ERROR_CODES = [
  'invalid-command',
  'unknown-document',
  'unknown-layer',
  'unknown-op',
  'op-not-allowed-in-layer',
  'param-out-of-range',
  'param-type',
  'base-layer-locked',
  'read-only',
  'nothing-to-undo',
  'nothing-to-redo',
  'render-failed',
  'gpu-lost',
] as const
export type CoreErrorCode = (typeof CORE_ERROR_CODES)[number]

export type ErrorCode = IoErrorCode | CoreErrorCode

export interface ShimmerError {
  readonly code: ErrorCode
  /** 出错的字段，例如 params.exposure */
  readonly field?: string
  readonly params?: Readonly<Record<string, string | number>>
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

export const isIoError = (code: ErrorCode): code is IoErrorCode => (IO_ERROR_CODES as readonly string[]).includes(code)
