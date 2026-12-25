// 应用入口：建模型、选语言和外观、页面路由、窗口就绪。
// 外壳以测速模式启动时（自动构建里的预览测速）直接进入预览测试页，保持骨架阶段的行为。
import { Suspense, lazy, useEffect, useLayoutEffect, useMemo, useState, useSyncExternalStore } from 'react'
import type { Backend } from './backend/api.ts'
import { FakeBackend } from './backend/fake/index.ts'
import { type DialogTexts, TauriBackend } from './backend/tauri/index.ts'
import { DevPreview } from './dev/DevPreview.tsx'
import { DevStates } from './dev/DevStates.tsx'
import { type Translate, translator } from './i18n.ts'
import { pickLocale } from './locale.ts'
import { AppModel, type Route } from './model/app.ts'
import { EditorModel } from './model/editor.ts'
import { ExportModel } from './model/export.ts'
import { ThumbLoader } from './model/thumbs.ts'
import { type AppInfo, appInfo, inShell, isMac, logError, windowReady } from './platform.ts'
import { EditorScreen } from './screens/Editor.tsx'
import { ExportBar, ExportDialog } from './screens/Export.tsx'
import { GridScreen } from './screens/Grid.tsx'
import { HomeScreen } from './screens/Home.tsx'
import { SettingsScreen } from './screens/Settings.tsx'
import { Sidebar } from './screens/Sidebar.tsx'
import { type Services, ServicesContext, useApp, useServices } from './ui/context.tsx'
import { tokenPx, useShortcuts } from './ui/hooks.ts'
import { Notices } from './ui/notices.tsx'
import { RelinkDialog } from './ui/Locations.tsx'
import { UnsavedDialog } from './ui/UnsavedDialog.tsx'

// ARCH-20261216-02：测试版才有的顶部标识和标题。常量为假时整个分支在构建时去掉
const RemoteBar = __REMOTE_DEBUG__ ? lazy(() => import('./remote/index.tsx').then((m) => ({ default: m.RemoteBar }))) : null

async function windowTitle(services: Services): Promise<string> {
  if (__REMOTE_DEBUG__) return (await import('./remote/i18n.ts')).remoteText(services.locale)('app.title')
  return services.t('app.title')
}

export function App() {
  const [boot, setBoot] = useState<{ info: AppInfo | null } | null>(null)
  useEffect(() => {
    appInfo().then(
      (info) => setBoot({ info }),
      (e: unknown) => {
        logError(`app_info: ${String(e)}`)
        setBoot({ info: null })
      },
    )
  }, [])
  if (!boot) return null
  if (boot.info?.bench) return <DevPreview info={boot.info} standalone />
  return <Shell info={boot.info} />
}

// ---------- 路由和地址栏 ----------

export function routeToHash(r: Route): string {
  switch (r.name) {
    case 'grid':
      return `#/grid/${encodeURIComponent(r.projectId)}`
    case 'editor':
      return `#/edit/${encodeURIComponent(r.projectId)}/${encodeURIComponent(r.photoId)}`
    case 'settings':
      return '#/settings'
    case 'dev-states':
      return '#/dev/states'
    case 'dev-preview':
      return '#/dev/preview'
    default:
      return '#/'
  }
}

export function hashToRoute(hash: string): Route {
  const parts = hash.replace(/^#\/?/, '').split('/').map(decodeURIComponent)
  if (parts[0] === 'grid' && parts[1]) return { name: 'grid', projectId: parts[1] }
  if (parts[0] === 'edit' && parts[1] && parts[2]) return { name: 'editor', projectId: parts[1], photoId: parts[2] }
  if (parts[0] === 'settings') return { name: 'settings' }
  if (parts[0] === 'dev' && parts[1] === 'states') return { name: 'dev-states' }
  if (parts[0] === 'dev' && parts[1] === 'preview') return { name: 'dev-preview' }
  return { name: 'home' }
}

declare global {
  interface Window {
    /** 给自动测试用（截图、键盘、错误注入），只在假后端时存在 */
    __shimmer?: { backend: Backend; app: AppModel; editor: EditorModel; exports: ExportModel; thumbs: ThumbLoader }
  }
}

/** 系统对话框的文字，跟着界面语言换 */
const dialogTexts = (t: Translate): DialogTexts => ({
  pickFolder: t('dialog.pickFolder'),
  pickPhotos: t('dialog.pickPhotos'),
  photoFilter: t('open.filterName'),
  pickProjectsLocation: t('dialog.pickProjectsLocation'),
  pickExportFolder: t('dialog.pickExportFolder'),
})

function Shell({ info }: { info: AppInfo | null }) {
  const [texts] = useState(() => ({ current: dialogTexts(translator(pickLocale(navigator.languages, info?.lang))) }))
  const [models] = useState(() => {
    // 在应用里用真实的外壳命令；浏览器里打开（开发、自动测试、截图）时用假数据
    const backend: Backend = inShell ? new TauriBackend(() => texts.current) : new FakeBackend({ storage: window.localStorage })
    const app = new AppModel(backend)
    const editor = new EditorModel(app)
    const exports = new ExportModel(app)
    const thumbs = new ThumbLoader(backend.project)
    if (backend.kind === 'fake') window.__shimmer = { backend, app, editor, exports, thumbs }
    return { app, editor, exports, thumbs }
  })
  const { app } = models
  const ready = useApp2(app, (s) => s.ready)
  const language = useApp2(app, (s) => s.settings.language)
  const appearance = useApp2(app, (s) => s.settings.appearance)

  const locale = language === 'system' ? pickLocale(navigator.languages, info?.lang) : language
  const services = useMemo<Services>(() => ({ ...models, t: translator(locale), locale, mac: isMac }), [models, locale])

  useEffect(() => {
    // 从地址栏恢复页面（开发时刷新、截图工具直接打开某一页）
    app.store.set({ route: hashToRoute(location.hash) })
    void app.init().then(async () => {
      const r = app.state.route
      if (r.name === 'grid' || r.name === 'editor') app.navigate(r)
      const photos = await app.backend.app.startupPhotos().catch(() => [])
      if (photos.length) await app.openPicked(photos)
    })
    const onHash = () => {
      const r = hashToRoute(location.hash)
      if (routeToHash(r) !== routeToHash(app.state.route)) app.navigate(r)
    }
    window.addEventListener('hashchange', onHash)
    const offClose = app.backend.app.onClose(() => app.windowClosing())
    const unsub = app.store.subscribe(() => {
      const h = routeToHash(app.state.route)
      if (location.hash !== h && !(h === '#/' && location.hash === '')) history.pushState(null, '', h)
    })
    return () => {
      window.removeEventListener('hashchange', onHash)
      unsub()
      offClose()
      models.exports.dispose()
      app.dispose()
    }
  }, [app, models])

  useLayoutEffect(() => {
    texts.current = dialogTexts(services.t)
  }, [texts, services])

  useLayoutEffect(() => {
    const root = document.documentElement
    root.lang = locale
    if (appearance === 'system') delete root.dataset.theme
    else root.dataset.theme = appearance
    root.dataset.platform = isMac ? 'mac' : 'win'
  }, [locale, appearance])

  // 窄窗口（小于 --size-narrow）：侧栏收成图标，检查器可以收起（UI-02 2.2）
  useLayoutEffect(() => {
    const root = document.documentElement
    const update = () => {
      const narrow = window.innerWidth < tokenPx('--size-narrow')
      if (narrow) root.dataset.narrow = ''
      else delete root.dataset.narrow
    }
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [])

  useEffect(() => {
    if (!ready) return
    requestAnimationFrame(() => void windowTitle(services).then(windowReady).catch((e: unknown) => logError(`window_ready: ${String(e)}`)))
    // 只在第一次就绪时通知外壳
  }, [ready])

  return (
    <ServicesContext.Provider value={services}>
      {ready ? (
        <div className="frame">
          {RemoteBar && (
            <Suspense fallback={null}>
              <RemoteBar />
            </Suspense>
          )}
          <div className="frame-page">
            <Routes info={info} />
          </div>
          <ExportBar />
          <ExportDialog />
        </div>
      ) : null}
      <Notices />
      <UnsavedDialog />
      <RelinkDialog />
    </ServicesContext.Provider>
  )
}

/** 在提供 ServicesContext 之前订阅应用状态 */
function useApp2<T>(app: AppModel, select: (s: AppModel['state']) => T): T {
  return useSyncExternalStore(app.store.subscribe, () => select(app.state))
}

function Routes({ info }: { info: AppInfo | null }) {
  const { app } = useServices()
  const route = useApp((s) => s.route)
  useShortcuts('other', (id) => {
    if (id === 'open') void app.openFolder()
    else if (id === 'settings') app.navigate({ name: 'settings' })
    else return false
  })
  if (route.name === 'editor') return <EditorScreen key="editor" projectId={route.projectId} photoId={route.photoId} />
  if (route.name === 'dev-preview') return <DevPreview info={info} />
  return (
    <div className="app">
      <Sidebar />
      <main className="main">
        {route.name === 'home' && <HomeScreen />}
        {route.name === 'grid' && <GridScreen projectId={route.projectId} />}
        {route.name === 'settings' && <SettingsScreen info={info} />}
        {route.name === 'dev-states' && <DevStates />}
      </main>
    </div>
  )
}
