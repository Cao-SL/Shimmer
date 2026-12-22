// 首页：打开文件夹、打开照片、最近项目（UI-02 2.1）。
import type { ProjectSummary } from '../contract/project.ts'
import type { RecentItem } from '../model/app.ts'
import { Button, EmptyState, IconButton } from '../ui/controls.tsx'
import { useApp, useServices } from '../ui/context.tsx'
import { Icon } from '../ui/icons.tsx'
import { Thumb } from '../ui/Thumb.tsx'

const COVER_EDGE = 320

export function HomeScreen() {
  const { app, t } = useServices()
  const opening = useApp((s) => s.opening)
  const recent = useApp((s) => s.recent)
  return (
    <section className="view" aria-labelledby="home-title">
      <header className="toolbar">
        <h1 id="home-title">{t('nav.home')}</h1>
      </header>
      <div className="content">
        <div className="home">
          <div>
            <h2 className="home-title">{t('home.title')}</h2>
            <p className="home-lead">{t('home.lead')}</p>
          </div>
          <div className="home-actions">
            <Button variant="primary" size="lg" icon={<Icon.folderOpen />} busy={opening} disabled={opening} onClick={() => void app.openFolder()}>
              {t('home.openFolder')}
            </Button>
            <Button size="lg" icon={<Icon.image />} disabled={opening} onClick={() => void app.openPhotos()}>
              {t('home.openPhotos')}
            </Button>
          </div>
          <section aria-labelledby="home-recent">
            <h2 id="home-recent" className="section-title">
              {t('nav.recent')}
            </h2>
            {recent.status === 'loading' && recent.items.length === 0 ? (
              <div className="cards" aria-busy="true">
                {[0, 1, 2].map((i) => (
                  <div key={i} className="card is-skeleton" aria-hidden="true">
                    <span className="card-cover" />
                    <span className="card-meta">
                      <span className="skeleton-line" />
                      <span className="skeleton-line is-short" />
                    </span>
                  </div>
                ))}
              </div>
            ) : recent.items.length === 0 ? (
              <EmptyState icon={<Icon.recent />} title={t('home.noRecent')} body={t('home.noRecentBody')} />
            ) : (
              <ul className="cards" role="list">
                {recent.items.map((r) => (
                  <li key={r.id}>
                    <RecentCard item={r} />
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      </div>
    </section>
  )
}

function RecentCard({ item }: { item: RecentItem }) {
  const { app, t, locale } = useServices()
  const s = item.summary
  if (!s) {
    return (
      <div className="card is-missing">
        <span className="card-cover">
          <Icon.unsupported />
        </span>
        <span className="card-meta">
          <b className="ellipsis">{t('home.missingProject')}</b>
          <span className="card-line">{t('home.missingProjectBody')}</span>
        </span>
        <IconButton label={t('home.forget')} className="card-remove" onClick={() => app.forgetRecent(item.id)}>
          <Icon.close />
        </IconButton>
      </div>
    )
  }
  const when = new Date(s.lastOpened).toLocaleDateString(locale, { month: 'short', day: 'numeric' })
  return (
    <button type="button" className="card" onClick={() => void app.openProject(s.id)} aria-describedby={`recent-${s.id}`}>
      <span className="card-cover">
        {s.coverPhotoId ? <Thumb projectId={s.id} photo={{ id: s.coverPhotoId, kind: 'photo', status: 'ok' }} edge={COVER_EDGE} /> : <Icon.folder />}
      </span>
      <span className="card-meta">
        <b className="ellipsis" data-user="">{s.kind === 'loose' ? t('project.loose') : s.name}</b>
        <span className="card-line" id={`recent-${s.id}`}>
          <Location summary={s} />
        </span>
        <span className="card-line num">
          {t('home.photoCount', { n: s.photoCount.toLocaleString(locale) })} · {when}
        </span>
      </span>
    </button>
  )
}

function Location({ summary }: { summary: ProjectSummary }) {
  const t = useServices().t
  if (!summary.online)
    return (
      <>
        <Icon.offline />
        <span className="ellipsis">{t('home.offline')}</span>
      </>
    )
  return (
    <>
      {summary.storage === 'shared' ? <Icon.folder /> : <Icon.local />}
      <span className="ellipsis" data-user="">{summary.kind === 'loose' ? t('home.looseLocation') : summary.locationLabel}</span>
    </>
  )
}
