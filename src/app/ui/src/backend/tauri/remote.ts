// 远程调试的外壳命令（remote_cmd.rs）。只有测试版的界面引用它，发布版的界面包里没有。
import { invoke } from '@tauri-apps/api/core'

/** 出错时抛出外壳给的说明文字 */
export async function callRemote<T>(name: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(`remote_debug_${name}`, args)
  } catch (e) {
    const message = typeof e === 'object' && e !== null && 'message' in e ? String(e.message) : String(e)
    throw new Error(message, { cause: e })
  }
}
