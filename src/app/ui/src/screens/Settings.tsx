// 设置页（UI-02 2.1）：语言、外观、项目存放位置、缓存大小和清理；快捷键一览；关于。
// 0.1 没有 AI 设置。开发版多一个"开发者"分组，进状态展示页和预览测试页。
import { Suspense, lazy, useState } from 'react'
import { type Appearance, type LanguagePref, ORIGINALS_GB_CHOICES, WATCH_SECONDS_CHOICES } from '../model/settings.ts'
import type { AppInfo } from '../platform.ts'
import { SHORTCUTS, shortcutText } from '../shortcuts.ts'
import { formatBytes } from '../ui/bytes.ts'
import { Banner, Button, Dialog, Segmented, Select } from '../ui/controls.tsx'
import { useApp, useServices } from '../ui/context.tsx'

// ARCH-20261216-02：测试版才有的"远程调试"一节和"测试版"字样
const RemotePanel = __REMOTE_DEBUG__ ? lazy(() => import('../remote/index.tsx').then((m) => ({ default: m.RemotePanel }))) : null
const Edition = __REMOTE_DEBUG__ ? lazy(() => import('../remote/index.tsx').then((m) => ({ default: m.Edition }))) : null

export function SettingsScreen({ info }: { info: AppInfo | null }) {
  const { app, t, mac, locale } = useServices()
  const settings = useApp((s) => s.settings)
  const readOnly = useApp((s) => s.settingsReadOnly)
  const problem = useApp((s) => s.settingsProblem)
  const cache = useApp((s) => s.cache)
  const location = useApp((s) => s.projectsLocation)
  const [confirmClear, setConfirmClear] = useState<null | 'cache' | 'originals'>(null)
  const { info: usage, clearing } = cache
  const gb = settings.originalsGb
  const limits = ORIGINALS_GB_CHOICES.includes(gb) ? ORIGINALS_GB_CHOICES : [...ORIGINALS_GB_CHOICES, gb].sort((a, b) => a - b)
  const every = settings.watchSeconds
  const watches = WATCH_SECONDS_CHOICES.includes(every) ? WATCH_SECONDS_CHOICES : [...WATCH_SECONDS_CHOICES, every]
  const watchText = (n: number) => (!n ? t('settings.watchOff') : n % 60 ? t('settings.watchSeconds', { n }) : t('settings.watchMinutes', { n: n / 60 }))
  const clearingOriginals = confirmClear === 'originals'
  const [confirmReset, setConfirmReset] = useState(false)
  // 假数据阶段一直显示；接上真实后端后只在开发版显示
  const showDev = import.meta.env.DEV || app.backend.kind === 'fake'

  return (
    <section className="view" aria-labelledby="settings-title">
      <header className="toolbar">
        <h1 id="settings-title">{t('nav.settings')}</h1>
      </header>
      <div className="content">
        <div className="settings">
          {readOnly && (
            <Banner
              tone="warning"
              actions={
                <Button variant="ghost" onClick={() => setConfirmReset(true)}>
                  {t('settings.resetDefaults')}
                </Button>
              }
            >
              {problem?.kind === 'newer' ? t('notice.settingsNewer', { version: problem.version }) : t('notice.settingsCorrupt')}
            </Banner>
          )}
          <div className="panel">
            <h2 className="panel-title">{t('settings.appearance')}</h2>
            <div className="srow">
              <div className="srow-text">
                <b id="s-theme">{t('settings.theme')}</b>
              </div>
              <div className="srow-control">
                <Segmented<Appearance>
                  label={t('settings.theme')}
                  value={settings.appearance}
                  onChange={(appearance) => app.updateSettings({ appearance })}
                  options={[
                    { value: 'system', label: t('settings.theme.system') },
                    { value: 'light', label: t('settings.theme.light') },
                    { value: 'dark', label: t('settings.theme.dark') },
                  ]}
                />
              </div>
            </div>
            <div className="srow">
              <div className="srow-text">
                <b>{t('settings.language')}</b>
                <span className="hint">{t('settings.languageHint')}</span>
              </div>
              <div className="srow-control">
                <Select<LanguagePref>
                  label={t('settings.language')}
                  value={settings.language}
                  onChange={(language) => app.updateSettings({ language })}
                  options={[
                    { value: 'system', label: t('settings.language.system') },
                    { value: 'zh-CN', label: '简体中文', lang: 'zh-CN' },
                    { value: 'en', label: 'English', lang: 'en' },
                  ]}
                />
              </div>
            </div>
          </div>

          <div className="panel">
            <h2 className="panel-title">{t('settings.storage')}</h2>
            <div className="srow">
              <div className="srow-text">
                <b>{t('settings.projectsLocation')}</b>
                <span className="hint">{t('settings.projectsLocationHint')}</span>
              </div>
              <div className="srow-control">
                <span className="srow-value ellipsis" title={location ?? undefined} data-user="">
                  {location ?? '…'}
                </span>
                <Button onClick={() => void app.pickProjectsLocation()}>{t('settings.change')}</Button>
              </div>
            </div>
            <div className="srow">
              <div className="srow-text">
                <b>{t('settings.cache')}</b>
                <span className="hint">{t('settings.cacheHint')}</span>
              </div>
              <div className="srow-control">
                <span className="srow-value num">{usage ? formatBytes(usage.bytes, locale) : '…'}</span>
                <Button busy={clearing === 'cache'} disabled={!!clearing || usage?.bytes === 0} onClick={() => setConfirmClear('cache')}>
                  {t('settings.clearCache')}
                </Button>
              </div>
            </div>
            <div className="srow">
              <div className="srow-text">
                <b>{t('settings.originals')}</b>
                <span className="hint">{t('settings.originalsHint')}</span>
              </div>
              <div className="srow-control">
                <span className="srow-value num" data-testid="originals-used">
                  {usage ? t('settings.originalsUsed', { used: formatBytes(usage.originals.bytes, locale) }) : '…'}
                </span>
                <Select
                  label={t('settings.originalsLimit')}
                  value={String(gb)}
                  onChange={(v) => void app.setOriginalsLimit(Number(v))}
                  options={limits.map((n) => ({ value: String(n), label: n ? t('settings.originalsUpTo', { n: n.toLocaleString(locale) }) : t('settings.originalsOff') }))}
                />
                <Button busy={clearing === 'originals'} disabled={!!clearing || usage?.originals.bytes === 0} onClick={() => setConfirmClear('originals')}>
                  {t('settings.clearOriginals')}
                </Button>
              </div>
            </div>
            <div className="srow">
              <div className="srow-text">
                <b>{t('settings.watch')}</b>
                <span className="hint">{t('settings.watchHint')}</span>
              </div>
              <div className="srow-control">
                <Select label={t('settings.watch')} value={String(every)} onChange={(v) => app.setWatch(Number(v))} options={watches.map((n) => ({ value: String(n), label: watchText(n) }))} />
              </div>
            </div>
          </div>

          <div className="panel">
            <h2 className="panel-title">{t('settings.shortcuts')}</h2>
            <dl className="shortcut-list">
              {SHORTCUTS.filter((s) => s.id !== 'redoAlt' && !/^rate[2-5]$/.test(s.id)).map((s) => (
                <div key={s.id} className="shortcut-row">
                  <dt>{t(s.label)}</dt>
                  <dd>
                    <kbd className="kbd">{s.id === 'rate1' ? `1–5` : shortcutText(s, mac)}</kbd>
                  </dd>
                </div>
              ))}
            </dl>
          </div>

          <div className="panel">
            <h2 className="panel-title">{t('settings.about')}</h2>
            <div className="srow">
              <div className="srow-text">
                <b>{t('app.title')}</b>
                <span className="hint">{t('settings.aboutHint')}</span>
                {Edition && (
                  <Suspense fallback={null}>
                    <Edition />
                  </Suspense>
                )}
              </div>
              <div className="srow-control">
                <span className="srow-value num">{info?.version ?? t('settings.devVersion')}</span>
              </div>
            </div>
          </div>

          {RemotePanel && (
            <Suspense fallback={null}>
              <RemotePanel />
            </Suspense>
          )}

          {showDev && (
            <div className="panel">
              <h2 className="panel-title">{t('settings.developer')}</h2>
              <div className="srow">
                <div className="srow-text">
                  <b>{t('settings.devStates')}</b>
                  <span className="hint">{t('settings.devStatesHint')}</span>
                </div>
                <div className="srow-control">
                  <Button onClick={() => app.navigate({ name: 'dev-states' })}>{t('settings.open')}</Button>
                </div>
              </div>
              <div className="srow">
                <div className="srow-text">
                  <b>{t('settings.devPreview')}</b>
                  <span className="hint">{t('settings.devPreviewHint')}</span>
                </div>
                <div className="srow-control">
                  <Button onClick={() => app.navigate({ name: 'dev-preview' })}>{t('settings.open')}</Button>
                </div>
              </div>
            </div>
          )}
        </div>
      </div>
      <Dialog
        open={confirmClear !== null}
        title={t(clearingOriginals ? 'settings.clearOriginalsTitle' : 'settings.clearCacheTitle')}
        onClose={() => setConfirmClear(null)}
        actions={
          <>
            <Button onClick={() => setConfirmClear(null)}>{t('action.cancel')}</Button>
            <Button
              variant="primary"
              onClick={() => {
                setConfirmClear(null)
                void app.clearCache(confirmClear ?? 'cache')
              }}
            >
              {t(clearingOriginals ? 'settings.clearOriginals' : 'settings.clearCache')}
            </Button>
          </>
        }
      >
        {t(clearingOriginals ? 'settings.clearOriginalsBody' : 'settings.clearCacheBody')}
      </Dialog>
      <Dialog
        open={confirmReset}
        title={t('settings.resetDefaultsTitle')}
        onClose={() => setConfirmReset(false)}
        actions={
          <>
            <Button onClick={() => setConfirmReset(false)}>{t('action.cancel')}</Button>
            <Button
              variant="primary"
              onClick={() => {
                setConfirmReset(false)
                app.resetSettings()
              }}
            >
              {t('settings.resetDefaults')}
            </Button>
          </>
        }
      >
        {t('settings.resetDefaultsBody')}
      </Dialog>
    </section>
  )
}
