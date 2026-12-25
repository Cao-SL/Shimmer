// 外壳 remote_cmd.rs 的 StateView、shimmer-remote 的 ServerView 和审计记录 Entry
export interface ClientView {
  readonly id: string
  readonly name: string
  readonly pairedAt: string
  readonly lastSeenAt: string | null
}

export type Pairing =
  | { readonly kind: 'closed'; readonly reason: 'used' | 'expired' | 'voided' }
  | { readonly kind: 'open'; readonly code: string; readonly secondsLeft: number; readonly attemptsLeft: number }

export interface OpenView {
  readonly port: number
  readonly scope: 'lan' | 'local'
  readonly level: 'observe' | 'test'
  readonly addresses: readonly string[]
  readonly pairing: Pairing
  readonly connected: readonly string[]
  readonly running: { readonly suite: string; readonly done: number; readonly total: number } | null
}

export interface StateView {
  readonly open: OpenView | null
  readonly clients: readonly ClientView[]
  readonly defaultPort: number
}

export const EVENTS = [
  'serviceStarted',
  'serviceStopped',
  'codeIssued',
  'codeVoided',
  'paired',
  'pairFailed',
  'revoked',
  'connected',
  'connectRejected',
  'tampered',
  'disconnected',
  'request',
  'suppressed',
] as const
export const OUTCOMES = ['started', 'ok', 'denied', 'failed'] as const

export interface Entry {
  readonly seq: number
  readonly time: string
  readonly event: (typeof EVENTS)[number]
  readonly outcome: (typeof OUTCOMES)[number]
  readonly client?: { readonly id: string; readonly name: string }
  readonly cmd?: string
  readonly code?: string
  /** 只有 suppressed 有：合并了几条 */
  readonly count?: number
}
