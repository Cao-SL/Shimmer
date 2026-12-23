// 调用外壳命令（CORE-20261216-02）：通用操作接口和"打开照片"共用一条队列，按顺序一条一条执行，
// 打开照片（会把内存文档和撤销历史从头开始）不会和还没回复的修改交错。
import { invoke } from '@tauri-apps/api/core'
import type { Command, Reply } from './contract/shimmer-contract.ts'
import type { RawWhiteBalance } from './edit.ts'

/** 通用操作接口：发一条命令，得到回复（外壳的 edit_command） */
export async function edit(cmd: Command): Promise<Reply> {
  return JSON.parse(await invoke<string>('edit_command', { request: JSON.stringify(cmd) })) as Reply
}

let queue: Promise<unknown> = Promise.resolve()

/** 排进队列；返回这一项的结果。前一项失败不影响后面的 */
export function serial<T>(job: () => Promise<T>): Promise<T> {
  const next = queue.then(job, job)
  queue = next.catch(() => {})
  return next
}

/** 打开的照片（外壳 photo.rs 的 PhotoInfo） */
export interface PhotoInfo {
  /** 文件名，只在界面上显示 */
  name: string
  format: 'raw' | 'jpeg' | 'png' | 'tiff'
  width: number
  height: number
  raw: RawWhiteBalance | null
  /** 解码时的提示（如"内容可能已损坏"） */
  warnings: string[]
}

export interface OpenRequest {
  /** 对话框标题和文件类型名（按界面语言） */
  title: string
  filter: string
  /** 打开调试启动参数 --open 给的照片 */
  startup?: boolean
}

/** 打开照片：取消时得到 null，打不开时抛出原因代码（见 openFailure.ts，界面按语言取一句话） */
export function openPhoto(request: OpenRequest): Promise<PhotoInfo | null> {
  return serial(() => invoke<PhotoInfo | null>('photo_open', { request }))
}
