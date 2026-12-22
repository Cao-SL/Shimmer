// 通用操作接口在外壳里的适配：一条命令序列化成 JSON 文本，交给 Tauri 命令 edit_command，
// 收到的 JSON 文本解析成回复。命令和回复的形状来自契约（contract/shimmer-contract.ts），这里不解释命令。
import { invoke } from '@tauri-apps/api/core'
import { BackendError } from '../../contract/errors.ts'
import type { Reply } from '../../contract/shimmer-contract.ts'
import type { CoreApi, CoreCommand, DocRef } from '../api.ts'

/** 回复至少要有 apiVersion 和 ok；其他字段按契约原样交给调用方 */
export function parseReply(text: unknown): Reply {
  if (typeof text !== 'string') throw new BackendError({ code: 'other' })
  let value: unknown
  try {
    value = JSON.parse(text)
  } catch {
    throw new BackendError({ code: 'other' })
  }
  const r = value as Partial<Reply> | null
  if (!r || typeof r !== 'object' || typeof r.apiVersion !== 'string' || typeof r.ok !== 'boolean') throw new BackendError({ code: 'other' })
  return r as Reply
}

export class TauriCore implements CoreApi {
  async execute(command: CoreCommand, doc: DocRef | null): Promise<Reply> {
    let text: unknown
    try {
      text = await invoke<string>('edit_command', { request: JSON.stringify(command), doc })
    } catch {
      // 送不到：外壳出错或通道断了。命令本身的失败在回复里，不会走到这里
      throw new BackendError({ code: 'other' })
    }
    return parseReply(text)
  }
}
