// "这张照片打不开"的原因（CORE-20261216-02）：外壳只给原因代码（shimmer_decode::reason），
// 界面按语言取一句话（locales 里的 open.reason.*），不显示解码库给的英文原文。

/** 外壳给的原因代码，和 Rust 的 shimmer_decode::reason::ALL 一致（外壳的测试核对语言文件里每个都有） */
export const OPEN_FAILURE_REASONS = [
  'unsupported',
  'corrupt',
  'offline',
  'noResponse',
  'noPermission',
  'missing',
  'busy',
  'unreadable',
  'tooLarge',
  'timeout',
  'decoderUnavailable',
  'outOfMemory',
  'other',
] as const

export type OpenFailureReason = (typeof OPEN_FAILURE_REASONS)[number]

/** 打开照片抛出的错误 → 原因代码；不认识的（旧版外壳、意外的文字）一律算 other */
export function openFailureReason(error: unknown): OpenFailureReason {
  const code = typeof error === 'string' ? error : ''
  return (OPEN_FAILURE_REASONS as readonly string[]).includes(code) ? (code as OpenFailureReason) : 'other'
}
