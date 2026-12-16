// 界面里与平台有关的一点点东西：是不是在应用外壳里运行、修饰键的写法、通知外壳"界面已就绪"、写错误日志。
// 只有这里、preview.ts 和 backend/tauri/ 可以引用 @tauri-apps/api（tools/dev/check-ui-boundary.mjs 检查）。
import { invoke } from '@tauri-apps/api/core'
import type { PreviewKind } from './preview.ts'

export interface AppInfo {
  readonly version: string
  readonly lang: string | null
  readonly preview: PreviewKind
  readonly bench: { readonly repeats: number; readonly seconds: number } | null
}

/** 在 Tauri 外壳里运行（不是浏览器里的开发页面） */
export const inShell = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window

/** macOS 用 ⌘，其他用 Ctrl（讨论稿 UI-01 5.7） */
export const isMac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent)

export async function appInfo(): Promise<AppInfo | null> {
  if (!inShell) return null
  return invoke<AppInfo>('app_info')
}

/** 界面画好了：外壳设置标题并显示窗口（窗口创建时是隐藏的，避免白屏闪烁） */
export async function windowReady(title: string) {
  if (inShell) await invoke('window_ready', { title })
  else document.title = title
}

/** 写进本机日志。不写照片内容和路径 */
export function logError(message: string) {
  if (inShell) void invoke('log_error', { message }).catch(() => {})
  else console.error(message)
}
