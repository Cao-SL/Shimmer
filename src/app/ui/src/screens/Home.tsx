// 首页：打开文件夹、打开照片、最近项目（UI-02 2.1）。
import { useRef } from 'react'
import type { ProjectSummary } from '../contract/project.ts'
import type { RecentItem } from '../model/app.ts'
import { Button, EmptyState, IconButton } from '../ui/controls.tsx'
import { useApp, useServices } from '../ui/context.tsx'
import { Icon } from '../ui/icons.tsx'
import { StorageIcon } from '../ui/Locations.tsx'
import { Thumb } from '../ui/Thumb.tsx'

const COVER_EDGE = 320

export function HomeScreen() {
  const { app, t } = useServices()
  const opening = useApp((s) => s.opening)
  const recent = useApp((s) => s.recent)
  const home = useRef<HTMLDivElement>(null)
  /** 移除后按钮就没了：先把焦点交给下一个（没有就上一个）卡片的移除按钮，都没有就交给"打开文件夹" */
  const forget = (id: string, i: number) => {
    const rest = home.current?.querySelectorAll<HTMLButtonElement>('.card-remove')
    const next = rest?.[i + 1] ?? rest?.[i - 1] ?? home.current?.querySelector<HTMLButtonElement>('.home-actions button')
    next?.focus()
    app.forgetRecent(id)
  }
  return (
    <section className="view" aria-labelledby="home-title">
      <header className="toolbar">
        <h1 id="home-title">{t('nav.home')}</h1>
      </header>
      <div className="content">
        <div className="home" ref={home}>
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
                {recent.items.map((r, i) => (
                  <li key={r.id}>
                    <RecentCard item={r} />
                    {/* 和卡片并排，不放在卡片按钮里面：点它不会打开项目 */}
                    <IconButton
                      label={t('home.forget')}
                      className="card-remove"
                      aria-describedby={`recent-name-${r.id}`}
                      // 移除后下一张正好移到鼠标底下、焦点也移过去：双击只算一次，按住回车不放不会一路删下去
                      onClick={(e) => {
                        if (e.detail < 2) forget(r.id, i)
                      }}
                      onKeyDown={(e) => {
                        if (e.repeat && e.key === 'Enter') e.preventDefault()
                      }}
                    >
                      <Icon.close />
                    </IconButton>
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
          <b className="ellipsis" id={`recent-name-${item.id}`}>{t('home.missingProject')}</b>
          <span className="card-line">{t('home.missingProjectBody')}</span>
        </span>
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
        <b className="ellipsis" id={`recent-name-${s.id}`} data-user="">{s.kind === 'loose' ? t('project.loose') : s.name}</b>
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
        <span className="ellipsis" title={t('home.offlineHint')}>
          {t('home.offline')}
        </span>
      </>
    )
  const label = summary.kind === 'loose' ? t('home.looseLocation') : summary.locationLabel
  return (
    <>
      <StorageIcon storage={summary.storage} />
      <span className="ellipsis" title={label} data-user="" data-user-attr="">
        {label}
      </span>
    </>
  )
}
