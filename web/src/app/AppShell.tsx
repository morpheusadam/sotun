import { useEffect, useMemo, type ComponentType, type ReactNode } from 'react'
import { Button, ErrorState, EmptyState, Icon, NavShell, Select, type NavGroup, type NavShellProps } from '../components'
import { PrefsMenu } from '../components/PrefsMenu'
import { useI18n } from '../i18n'
import { humanize } from '../meta/types'
import { defaultViewKey } from '../meta/normalize'
import { useRegistry } from '../registry/context'
import { DevicesPage } from '../pages/DevicesPage'
import { MembersPage } from '../pages/MembersPage'
import { NotificationsPage } from '../pages/NotificationsPage'
import { ReportView } from '../pages/ReportView'
import { ViewHost } from '../views/ViewHost'
import { modelName } from '../views/shared'
import { href, navigate, useRoute, type Route } from './router'
import { activeNavId } from './nav'
import { useSession } from './session'

export function AppShell({ banner, shell: Shell = NavShell, home }: { banner?: ReactNode; shell?: ComponentType<NavShellProps>; home?: ComponentType }) {
  const i18n = useI18n()
  const { t, tr } = i18n
  const session = useSession()
  const route = useRoute()
  const { meta } = session

  const apps = useMemo(() => Object.values(meta).sort((a, b) => a.app.localeCompare(b.app)), [meta])

  const groups = useMemo<NavGroup[]>(() => {
    const home: NavGroup = { id: 'home', items: [{ id: 'home', label: t('nav.home'), href: href.home(), icon: 'home' }] }
    const perApp = apps.map<NavGroup>((a) => ({
      id: a.app,
      label: tr(a.title, humanize(a.app)),
      items: a.nav.map((n, i) => {
        if (n.page) return { id: `${a.app}/p/${n.page}`, label: tr(n.title, humanize(n.page)), href: href.page(a.app, n.page), icon: 'form' as const }
        const m = n.model ? a.models[n.model] : undefined
        const key = n.view ?? (m ? defaultViewKey(m.key, 'list') : '')
        const kind = a.views[key]?.kind
        return {
          id: `${a.app}/${n.model ?? i}${n.view ? `?${n.view}` : ''}`,
          label: n.title ? tr(n.title) : m ? modelName(i18n, m, true) : humanize(n.model ?? ''),
          href: n.model ? href.model(a.app, n.model, n.view && n.view !== defaultViewKey(n.model, 'list') ? n.view : undefined) : href.app(a.app),
          icon: kind === 'kanban' ? ('kanban' as const) : ('list' as const),
        }
      }),
    }))
    const reports = apps.flatMap<NavGroup>((a) =>
      a.reports.length === 0
        ? []
        : [
            {
              id: `${a.app}/_reports`,
              label: `${tr(a.title, humanize(a.app))}: ${t('nav.reports')}`,
              items: a.reports.map((r) => ({ id: `${a.app}/_reports/${r.key}`, label: tr(r.title, humanize(r.key)), href: href.report(a.app, r.key), icon: 'chart' as const })),
            },
          ],
    )
    const workspace: NavGroup = {
      id: '_',
      label: t('nav.workspace'),
      items: [
        { id: '_/notifications', label: t('notif.title'), href: href.workspace('notifications'), icon: 'bell' },
        { id: '_/members', label: t('members.title'), href: href.workspace('members'), icon: 'users' },
        { id: '_/devices', label: t('devices.title'), href: href.workspace('devices'), icon: 'settings' },
      ],
    }
    return [home, ...perApp, ...reports, workspace]
  }, [apps, i18n, t, tr])

  const activeId = useMemo(() => activeNavId(route, groups), [route, groups])

  const tenantOptions = session.tenants.map((x) => ({ value: x.slug, label: x.name }))

  return (
    <Shell
      brand={
        <a href={href.home()} className="sk-brand">
          <span className="sk-brand__mark" aria-hidden="true">
            <Icon name="kanban" size={18} />
          </span>
          {t('app.name')}
        </a>
      }
      groups={groups}
      activeId={activeId}
      banner={banner}
      footer={
        <div className="sk-tenant">
          <span className="sk-cell-muted">{t('tenant.current')}</span>
          {tenantOptions.length > 1 ? (
            <Select options={tenantOptions} value={session.tenant.slug} onChange={(v) => v && v !== session.tenant.slug && session.switchTenant(v)} aria-label={t('tenant.switch')} />
          ) : (
            <strong>{session.tenant.name}</strong>
          )}
        </div>
      }
      topbar={
        <>
          <PrefsMenu />
          <span className="sk-cell-muted" title={session.user.email}>
            {session.user.display_name || session.user.email}
          </span>
          <Button variant="ghost" onClick={() => void session.signOut()}>
            <Icon name="logout" mirror />
            {t('common.signOut')}
          </Button>
        </>
      }
    >
      <Screen route={route} home={home} />
    </Shell>
  )
}

function Screen({ route: r, home: HomeScreen = Home }: { route: Route; home?: ComponentType }) {
  const { t } = useI18n()
  const reg = useRegistry()
  const { meta } = useSession()
  switch (r.kind) {
    case 'home':
      return <HomeScreen />
    case 'app':
      return <AppRedirect app={r.app} />
    case 'page': {
      const Page = reg.pages[`${r.app}/${r.path}`]
      const app = meta[r.app]
      if (!Page || !app) return <ErrorState error={new Error(t('error.notFound'))} />
      return <Page app={app} path={r.path} />
    }
    case 'workspace':
      if (r.page === 'notifications') return <NotificationsPage />
      if (r.page === 'members') return <MembersPage />
      if (r.page === 'devices') return <DevicesPage />
      return <ErrorState error={new Error(t('error.notFound'))} />
    case 'report': {
      const app = meta[r.app]
      const report = app?.reports.find((x) => x.key === r.key)
      if (!app || !report) return <ErrorState error={new Error(t('error.notFound'))} />
      return <ReportView key={`${r.app}/${r.key}`} app={app} report={report} />
    }
    default:
      return <ViewHost route={r} />
  }
}

function Home() {
  const { t, tr } = useI18n()
  const { meta } = useSession()
  const apps = Object.values(meta)
  if (apps.length === 0) return <EmptyState title={t('home.empty')} />
  return (
    <div className="sk-page">
      <div className="sk-page__head">
        <h1 className="sk-page__title">{t('home.title')}</h1>
      </div>
      <ul className="sk-cards" style={{ listStyle: 'none', padding: 0 }}>
        {apps.map((a) => (
          <li key={a.app}>
            <a className="sk-card" href={href.app(a.app)}>
              <h3>{tr(a.title, humanize(a.app))}</h3>
              <span className="sk-cell-muted">{t('home.models', { n: Object.keys(a.models).length })}</span>
            </a>
          </li>
        ))}
      </ul>
    </div>
  )
}

/** `#/{app}` opens the app's first navigation entry. */
function AppRedirect({ app }: { app: string }) {
  const { t } = useI18n()
  const { meta } = useSession()
  const a = meta[app]
  const first = a?.nav[0]
  useEffect(() => {
    if (!a || !first) return
    if (first.page) navigate(href.page(app, first.page), { replace: true })
    else if (first.model) navigate(href.model(app, first.model, first.view), { replace: true })
  }, [a, first, app])
  if (!a || !first) return <ErrorState error={new Error(t('error.unknownApp', { name: app }))} />
  return null
}
