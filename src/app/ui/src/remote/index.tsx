// 远程调试的两处界面：设置页"开发者"里的一节，和打开期间一直在顶部的标识。
// App.tsx 和 Settings.tsx 在构建常量 __REMOTE_DEBUG__ 为真时才动态引用本文件。
import { useEffect, useState, useSyncExternalStore } from 'react'
import { Banner, Button, Segmented, Switch } from '../ui/controls.tsx'
import { useServices } from '../ui/context.tsx'
import { remoteApi } from './api.ts'
import { type RemoteKey, remoteText } from './i18n.ts'
import { remote } from './model.ts'
import './remote.css'
import type { Entry, OpenView } from './types.ts'

const useRemote = () => useSyncExternalStore(remote.store.subscribe, () => remote.store.get())
const useText = () => remoteText(useServices().locale)

const when = (iso: string, locale: string) => new Date(iso).toLocaleString(locale, { dateStyle: 'short', timeStyle: 'medium' })
/** 12345678 → 1234 5678，好念 */
const spaced = (code: string) => code.replace(/(\d{4})(?=\d)/g, '$1 ')
const clock = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`

/** 顶部标识：整条都是按钮，点一下断开并关闭服务 */
export function RemoteBar() {
  const { view, busy } = useRemote()
  const r = useText()
  useEffect(() => void remote.load(), [])
  const open = view?.open
  if (!open) return null
  const n = open.connected.length
  return (
    <button type="button" className="remote-bar" disabled={busy} onClick={() => void remote.run((a) => a.close())}>
      <b>{r('bar.title')}</b>
      <span>{n ? r('bar.connected', { n }) : r('bar.waiting')}</span>
      <span className="remote-bar-action">{r('bar.close')}</span>
    </button>
  )
}

/** "关于"里写明是测试版 */
export function Edition() {
  return <span className="hint">{useText()('about.edition')}</span>
}

function Pairing({ open }: { open: OpenView }) {
  const r = useText()
  const { busy } = useRemote()
  const p = open.pairing
  return (
    <div className="srow">
      <div className="srow-text">
        <b>{r('code.title')}</b>
        <span className="hint">
          {p.kind === 'open' ? r('code.hint', { time: clock(p.secondsLeft), n: p.attemptsLeft }) : r(`code.${p.reason}`)}
        </span>
      </div>
      <div className="srow-control">
        {p.kind === 'open' && (
          <span className="remote-code num" data-user="">
            {spaced(p.code)}
          </span>
        )}
        <Button disabled={busy} onClick={() => void remote.run((a) => a.newCode())}>
          {r('code.renew')}
        </Button>
      </div>
    </div>
  )
}

function AuditList() {
  const r = useText()
  const { locale } = useServices()
  const [entries, setEntries] = useState<readonly Entry[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const load = () => {
    setError(null)
    remoteApi.audit().then(setEntries, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))
  }
  return (
    <>
      <div className="srow">
        <div className="srow-text">
          <b>{r('audit.title')}</b>
          <span className="hint">{r('audit.hint')}</span>
        </div>
        <div className="srow-control">
          <Button onClick={load}>{r(entries ? 'audit.refresh' : 'audit.show')}</Button>
        </div>
      </div>
      {error && <Banner tone="error">{error}</Banner>}
      {entries && (
        <div className="remote-audit" tabIndex={0} role="region" aria-label={r('audit.title')} data-user="">
          <table>
            <tbody>
              {entries.length === 0 && (
                <tr>
                  <td>{r('audit.empty')}</td>
                </tr>
              )}
              {entries.map((e) => (
                <tr key={e.seq}>
                  <td className="num">{when(e.time, locale)}</td>
                  <td>{e.client?.name ?? '—'}</td>
                  <td>{e.event === 'request' ? e.cmd : r(`event.${e.event}` as RemoteKey, { n: e.count ?? 1 })}</td>
                  <td>
                    {r(`outcome.${e.outcome}` as RemoteKey)}
                    {e.code && ` · ${e.code}`}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </>
  )
}

/** 设置 → 开发者 */
export function RemotePanel() {
  const r = useText()
  const { locale } = useServices()
  const { view, busy, error } = useRemote()
  const [scope, setScope] = useState<'lan' | 'local'>('lan')
  const [level, setLevel] = useState<'observe' | 'test'>('test')
  const [portText, setPortText] = useState<string | null>(null)
  const open = view?.open ?? null
  const port = portText === null ? (view?.defaultPort ?? 0) : Number(portText)
  const portOk = Number.isInteger(port) && port >= 1024 && port <= 65535
  const toggle = (on: boolean) => void remote.run((a) => (on ? a.open({ scope, port, level }) : a.close()))

  return (
    <div className="panel">
      <h2 className="panel-title">{r('panel.title')}</h2>
      {error && <Banner tone="error">{error}</Banner>}
      <div className="srow">
        <div className="srow-text">
          <b>{r('allow.title')}</b>
          <span className="hint">{r('allow.hint')}</span>
        </div>
        <div className="srow-control">
          <Switch label={r('allow.title')} checked={open !== null} disabled={busy || !view || (!open && !portOk)} onChange={toggle} />
        </div>
      </div>
      {!open && (
        <>
          <div className="srow">
            <div className="srow-text">
              <b>{r('level.title')}</b>
              <span className="hint">{r('level.hint')}</span>
            </div>
            <div className="srow-control">
              <Segmented
                label={r('level.title')}
                value={level}
                onChange={setLevel}
                options={[
                  { value: 'observe', label: r('level.observe') },
                  { value: 'test', label: r('level.test') },
                ]}
              />
            </div>
          </div>
          <div className="srow">
            <div className="srow-text">
              <b>{r('scope.title')}</b>
              <span className="hint">{r('scope.hint')}</span>
              {scope === 'lan' && <span className="hint">{r('scope.warn')}</span>}
            </div>
            <div className="srow-control">
              <Segmented
                label={r('scope.title')}
                value={scope}
                onChange={setScope}
                options={[
                  { value: 'lan', label: r('scope.lan') },
                  { value: 'local', label: r('scope.local') },
                ]}
              />
            </div>
          </div>
          <div className="srow">
            <div className="srow-text">
              <b id="remote-port">{r('port.title')}</b>
              <span className="hint">{r(portOk || !view ? 'port.hint' : 'port.bad')}</span>
            </div>
            <div className="srow-control">
              <input
                className="remote-port num"
                aria-labelledby="remote-port"
                aria-invalid={!portOk}
                inputMode="numeric"
                maxLength={5}
                value={portText ?? String(view?.defaultPort ?? '')}
                onChange={(e) => setPortText(e.currentTarget.value.trim())}
              />
            </div>
          </div>
        </>
      )}
      {open && (
        <>
          <div className="srow">
            <div className="srow-text">
              <b>{r('address.title')}</b>
              <span className="hint">{r(open.scope === 'lan' ? 'address.hint' : 'address.local')}</span>
            </div>
            <div className="srow-control">
              <span className="srow-value num remote-addresses" data-user="">
                {open.addresses.length ? open.addresses.map((a) => <span key={a}>{`${a}:${open.port}`}</span>) : r('address.none', { port: open.port })}
              </span>
            </div>
          </div>
          <Pairing open={open} />
          {open.running && (
            <div className="srow">
              <div className="srow-text">
                <b>{r('running.title')}</b>
              </div>
              <div className="srow-control">
                <span className="srow-value num">{`${open.running.suite} ${open.running.done} / ${open.running.total}`}</span>
              </div>
            </div>
          )}
        </>
      )}
      {view?.clients.map((c) => (
        <div className="srow" key={c.id}>
          <div className="srow-text">
            <b data-user="">{c.name}</b>
            <span className="hint">
              {open?.connected.includes(c.id)
                ? r('client.connected')
                : r('client.paired', { time: when(c.pairedAt, locale), last: c.lastSeenAt ? when(c.lastSeenAt, locale) : '—' })}
            </span>
          </div>
          <div className="srow-control">
            <Button disabled={busy} onClick={() => void remote.run((a) => a.revoke(c.id))}>
              {r('client.revoke')}
            </Button>
          </div>
        </div>
      ))}
      {view && view.clients.length === 0 && (
        <div className="srow">
          <span className="hint">{r('client.none')}</span>
        </div>
      )}
      <AuditList />
    </div>
  )
}
