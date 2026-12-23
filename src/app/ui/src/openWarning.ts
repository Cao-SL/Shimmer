// 打开照片时解码层给的提示（照片能打开，但有些地方不对）。
// 解码层给的是中文句子，而且跟着解码结果存进了缓存，所以在界面上按句子换成当前语言的文字（locales 里的 open.warning.*）。
// 不认识的句子（更新的解码层、以前的缓存）用一句通用的说明，不把别的语言的原文露出来。
// 测试（tests/openWarning.test.mjs）读解码层的源码，核对它给的每一句这里都有。
import type { MessageKey, Translate } from './i18n.ts'

const KNOWN: readonly (readonly [RegExp, MessageKey])[] = [
  [/^拍摄白平衡不可用，已改用自动白平衡$/, 'open.warning.whiteBalance'],
  [/^解包时遇到 (?<n>\d+) 处数据错误，文件可能已损坏$/, 'open.warning.dataErrors'],
  [/^解码结果与相机内嵌的预览图差别很大，文件可能已损坏$/, 'open.warning.previewMismatch'],
  [/^照片数据不完整（文件可能被截断或已损坏），缺失的部分显示为灰色$/, 'open.warning.incomplete'],
  [/^照片里的色彩配置文件无法使用，已按 sRGB 处理$/, 'open.warning.profile'],
  [/^照片的 gAMA、cHRM 信息不合理，已按 sRGB 处理$/, 'open.warning.pngColor'],
]

export function openWarningMessage(text: string): { readonly key: MessageKey; readonly vars?: Record<string, string> } {
  for (const [pattern, key] of KNOWN) {
    const m = pattern.exec(text)
    if (m) return m.groups ? { key, vars: { ...m.groups } } : { key }
  }
  return { key: 'open.warning.other' }
}

/** 几条提示连成一句；换成通用说明后重复的只说一次 */
export function openWarningText(t: Translate, warnings: readonly string[], separator: string): string {
  return [...new Set(warnings.map((w) => openWarningMessage(w)).map((m) => t(m.key, m.vars)))].join(separator)
}
