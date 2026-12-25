// 远程调试（ARCH-20261216-02）界面用到的数据形状和外壳命令。只在测试版的界面包里有（见 vite.config.ts）。
// 在浏览器里打开时用一份假状态，给截图和界面检查用，不监听任何端口。
import type { Entry, StateView } from './types.ts'
import { callRemote } from '../backend/tauri/remote.ts'
import { inShell } from '../platform.ts'

export interface OpenOptions {
  readonly scope: 'lan' | 'local'
  readonly port: number
  readonly level: 'observe' | 'test'
}

export interface RemoteApi {
  state(): Promise<StateView>
  open(o: OpenOptions): Promise<StateView>
  close(): Promise<StateView>
  newCode(): Promise<StateView>
  revoke(id: string): Promise<StateView>
  audit(): Promise<readonly Entry[]>
}

const shell: RemoteApi = {
  state: () => callRemote('state'),
  open: (o) => callRemote('open', { ...o }),
  close: () => callRemote('close'),
  newCode: () => callRemote('new_code'),
  revoke: (id) => callRemote('revoke', { id }),
  audit: () => callRemote('audit'),
}

function demo(): RemoteApi {
  const time = '2026-12-25T08:00:00.000Z'
  let s: StateView = { open: null, clients: [{ id: 'a', name: 'Demo client', pairedAt: time, lastSeenAt: null }], defaultPort: 47615 }
  const code = () => ({ kind: 'open', code: '12345678', secondsLeft: 599, attemptsLeft: 5 }) as const
  const set = (p: Partial<StateView>) => Promise.resolve((s = { ...s, ...p }))
  return {
    state: () => Promise.resolve(s),
    open: (o) => set({ open: { ...o, addresses: ['127.0.0.1'], pairing: code(), connected: ['a'], running: null } }),
    close: () => set({ open: null }),
    newCode: () => set({ open: s.open && { ...s.open, pairing: code() } }),
    revoke: (id) => set({ clients: s.clients.filter((c) => c.id !== id) }),
    audit: () =>
      Promise.resolve([
        { seq: 2, time, event: 'request', outcome: 'ok', client: { id: 'a', name: 'Demo client' }, cmd: 'testStart golden' },
        { seq: 1, time, event: 'connectRejected', outcome: 'denied', code: 'authFailed' },
      ]),
  }
}

export const remoteApi: RemoteApi = inShell ? shell : demo()
