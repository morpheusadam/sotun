import { useSyncExternalStore } from 'react'

// Hash routes keep the SPA independent of server-side fallbacks:
//   #/                       home (app cards)
//   #/{app}                  first nav entry of the app
//   #/{app}/p/{path}         custom page registered by the app
//   #/{app}/{model}          list view (default `model.list`), ?view=<key> picks another view
//   #/{app}/{model}/new      create form
//   #/{app}/{model}/{id}     edit form
//   #/{app}/_reports/{key}   report of the app
//   #/_/{page}               workspace page (notifications, members)
export type Route =
  | { kind: 'home' }
  | { kind: 'app'; app: string }
  | { kind: 'page'; app: string; path: string }
  | { kind: 'model'; app: string; model: string; view?: string }
  | { kind: 'record'; app: string; model: string; id: string; view?: string }
  | { kind: 'report'; app: string; key: string }
  | { kind: 'workspace'; page: string }

export function parseHash(hash: string): Route {
  const raw = hash.replace(/^#/, '')
  const [pathPart, query = ''] = raw.split('?', 2)
  const view = new URLSearchParams(query).get('view') ?? undefined
  const seg = pathPart.split('/').filter(Boolean).map(decodeURIComponent)
  if (seg.length === 0) return { kind: 'home' }
  const [app, a, b] = seg
  if (app === '_') return { kind: 'workspace', page: a ?? '' }
  if (a === '_reports' && seg.length === 3) return { kind: 'report', app, key: b }
  if (seg.length === 1) return { kind: 'app', app }
  if (a === 'p') return { kind: 'page', app, path: seg.slice(2).join('/') }
  if (seg.length === 2) return { kind: 'model', app, model: a, view }
  return { kind: 'record', app, model: a, id: b, view }
}

const q = (view?: string) => (view ? `?view=${encodeURIComponent(view)}` : '')
const e = encodeURIComponent

export const href = {
  home: () => '#/',
  app: (app: string) => `#/${e(app)}`,
  page: (app: string, path: string) => `#/${e(app)}/p/${path.split('/').map(e).join('/')}`,
  model: (app: string, model: string, view?: string) => `#/${e(app)}/${e(model)}${q(view)}`,
  record: (app: string, model: string, id: string, view?: string) => `#/${e(app)}/${e(model)}/${e(id)}${q(view)}`,
  create: (app: string, model: string, view?: string) => `#/${e(app)}/${e(model)}/new${q(view)}`,
  report: (app: string, key: string) => `#/${e(app)}/_reports/${e(key)}`,
  workspace: (page: string) => `#/_/${e(page)}`,
}

export function navigate(to: string, opts: { replace?: boolean } = {}) {
  if (opts.replace) {
    history.replaceState(null, '', to)
    window.dispatchEvent(new HashChangeEvent('hashchange'))
  } else if (location.hash !== to) location.hash = to
}

function subscribe(cb: () => void) {
  window.addEventListener('hashchange', cb)
  return () => window.removeEventListener('hashchange', cb)
}

const snapshot = () => location.hash

export function useHash(): string {
  return useSyncExternalStore(subscribe, snapshot, () => '')
}

export function useRoute(): Route {
  return parseHash(useHash())
}
