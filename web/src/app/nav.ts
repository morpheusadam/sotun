import type { NavGroup } from '../components'
import type { Route } from './router'

/** Which navigation entry is highlighted for a route (shared by the default frame and custom shells). */
export function activeNavId(route: Route, groups: NavGroup[]): string | undefined {
  if (route.kind === 'home') return 'home'
  if (route.kind === 'page') return `${route.app}/p/${route.path}`
  if (route.kind === 'app') return undefined
  if (route.kind === 'workspace') return `_/${route.page}`
  if (route.kind === 'report') return `${route.app}/_reports/${route.key}`
  const ids = groups.flatMap((g) => g.items.map((x) => x.id))
  const exact = route.view ? `${route.app}/${route.model}?${route.view}` : undefined
  if (exact && ids.includes(exact)) return exact
  return ids.find((id) => id === `${route.app}/${route.model}`) ?? ids.find((id) => id.startsWith(`${route.app}/${route.model}?`))
}
