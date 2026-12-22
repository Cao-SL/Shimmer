// 左侧栏：首页、当前项目的照片、最近项目、设置（讨论稿 UI-01 5.4）。窄窗口时只显示图标。
import type { ProjectSummary } from '../contract/project.ts'
import { LogoMark, Icon } from '../ui/icons.tsx'
import { useApp, useServices } from '../ui/context.tsx'

const SIDEBAR_RECENT = 6

export function Sidebar() {
  const { app, t } = useServices()
  const route = useApp((s) => s.route)
  const project = useApp((s) => s.project)
  const recent = useApp((s) => s.recent.items)
  const current = (name: string, id?: string) =>
    route.name === name && (id === undefined || (route.name === 'grid' && route.projectId === id)) ? ('page' as const) : undefined

  const nameOf = (s: ProjectSummary) => (s.kind === 'loose' ? t('project.loose') : s.name)
  const projectName = project ? nameOf(project.summary) : null
  return (
    <nav className="sidebar" aria-label={t('nav.label')}>
      <div className="sidebar-head">
        <LogoMark />
        <span className="sidebar-name">{t('app.title')}</span>
      </div>
      <button type="button" className="nav-item" aria-current={current('home')} title={t('nav.home')} onClick={() => app.navigate({ name: 'home' })}>
        <Icon.home />
        <span className="nav-label">{t('nav.home')}</span>
      </button>
      {project && (
        <button
          type="button"
          className="nav-item"
          aria-current={current('grid', project.summary.id)}
          title={projectName ?? undefined}
          data-user-attr=""
          onClick={() => app.navigate({ name: 'grid', projectId: project.summary.id })}
        >
          <Icon.grid />
          <span className="nav-label" data-user="">{projectName}</span>
          <span className="nav-tail num">{project.photos.length}</span>
        </button>
      )}
      {recent.length > 0 && <div className="side-title">{t('nav.recent')}</div>}
      {recent
        .filter((r) => r.summary && r.id !== project?.summary.id)
        .slice(0, SIDEBAR_RECENT)
        .map((r) => (
          <button
            key={r.id}
            type="button"
            className="nav-item"
            aria-current={current('grid', r.id)}
            title={nameOf(r.summary!)}
            data-user-attr=""
            onClick={() => void app.openProject(r.id)}
          >
            {r.summary!.online ? <Icon.folder /> : <Icon.offline />}
            <span className="nav-label" data-user="">{nameOf(r.summary!)}</span>
          </button>
        ))}
      <div className="spacer" />
      <button type="button" className="nav-item" aria-current={current('settings')} title={t('nav.settings')} onClick={() => app.navigate({ name: 'settings' })}>
        <Icon.settings />
        <span className="nav-label">{t('nav.settings')}</span>
      </button>
    </nav>
  )
}
