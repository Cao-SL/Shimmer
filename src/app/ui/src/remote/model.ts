// 远程调试的界面状态。打开着的时候每秒问一次外壳（配对码剩多久、有没有人连着）；没打开时不轮询。
import { Store } from '../model/store.ts'
import { type RemoteApi, remoteApi } from './api.ts'
import type { StateView } from './types.ts'

const POLL_MS = 1000

export interface RemoteState {
  readonly view: StateView | null
  readonly busy: boolean
  readonly error: string | null
}

export class RemoteModel {
  readonly store = new Store<RemoteState>({ view: null, busy: false, error: null })
  private readonly api: RemoteApi
  private timer: ReturnType<typeof setTimeout> | undefined

  constructor(api: RemoteApi) {
    this.api = api
  }

  private apply(view: StateView) {
    this.store.set({ view })
    clearTimeout(this.timer)
    if (view.open) this.timer = setTimeout(() => void this.poll(), POLL_MS)
  }

  private async poll() {
    try {
      this.apply(await this.api.state())
    } catch {
      // 问不到时接着问：标识宁可多留，也不能在服务还开着时消失
      this.timer = setTimeout(() => void this.poll(), POLL_MS)
    }
  }

  /** 做一件事，同时只做一件；失败时留下原因，状态不变 */
  async run(f: (api: RemoteApi) => Promise<StateView>) {
    if (this.store.get().busy) return
    this.store.set({ busy: true, error: null })
    try {
      this.apply(await f(this.api))
    } catch (e) {
      this.store.set({ error: e instanceof Error ? e.message : String(e) })
    } finally {
      this.store.set({ busy: false })
    }
  }

  load = () => this.run((a) => a.state())
}

export const remote = new RemoteModel(remoteApi)
