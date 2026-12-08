/**
 * Live reload for `sotun dev`. The dev server publishes `/__dev/events` (server-sent events) every
 * time the app definition files are re-applied. This module asks `/__dev/status` first: a production
 * server (or the plain Vite dev server) answers with something that is not the dev JSON, and then
 * nothing is started, so the code is inert outside `sotun dev`.
 *
 * - `reloaded`: the metadata changed, so the page reloads and reads the new definitions.
 * - `failed`: the last save was rejected; the old definitions keep serving. A banner lists the problems.
 * - `unchanged`: the failure banner (if any) goes away.
 * - a different `run` id (the dev server was restarted): the page reloads.
 */

export interface DevProblem {
  path: string
  code: string
  message: string
  hint?: string | null
}

export type DevEvent =
  | { type: 'reloaded'; seq: number; run?: number }
  | { type: 'unchanged'; seq: number; run?: number }
  | { type: 'failed'; seq: number; problems: DevProblem[]; summary: string; run?: number }

/** Turn the JSON of one server event into a DevEvent, or null when it is not one. */
export function parseDevEvent(data: string): DevEvent | null {
  let v: unknown
  try {
    v = JSON.parse(data)
  } catch {
    return null
  }
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  const seq = typeof o.seq === 'number' ? o.seq : 0
  const run = typeof o.run === 'number' ? { run: o.run } : {}
  if (o.type === 'reloaded' || o.type === 'unchanged') return { type: o.type, seq, ...run }
  if (o.type === 'failed') {
    const e = (o.error ?? {}) as Record<string, unknown>
    const list = Array.isArray(e.errors) ? (e.errors as Record<string, unknown>[]) : []
    const problems = list.map((p) => ({
      path: String(p.path ?? ''),
      code: String(p.code ?? ''),
      message: String(p.message ?? ''),
      hint: typeof p.hint === 'string' ? p.hint : null,
    }))
    const summary = String(e.detail ?? e.code ?? 'reload failed')
    return { type: 'failed', seq, problems, summary, ...run }
  }
  return null
}

/** Plain-text body of the failure banner. */
export function failureText(ev: Extract<DevEvent, { type: 'failed' }>, lang: 'en' | 'fa'): string {
  const head =
    lang === 'fa'
      ? 'ذخیرهٔ آخر اعمال نشد؛ تعریف‌های قبلی هنوز در حال سرویس‌اند'
      : 'The last save was not applied; the previous definitions are still serving'
  const lines = ev.problems.length
    ? ev.problems.map((p) => `${p.path}  [${p.code}]  ${p.message}${p.hint ? ` (${p.hint})` : ''}`)
    : [ev.summary]
  return [head, ...lines].join('\n')
}

export interface LiveReloadEnv {
  fetchStatus: () => Promise<Response>
  open: (url: string) => {
    addEventListener: (name: string, fn: (e: { data: string }) => void) => void
    close: () => void
  }
  reload: () => void
  showFailure: (text: string | null) => void
  lang: () => 'en' | 'fa'
}

/**
 * Start listening when the server is a `sotun dev` server. Resolves to a stop function (a no-op when
 * dev mode is not detected). The server replays its last event on connect, so the page reloads only
 * for an event whose sequence number is past the one it was loaded with.
 */
export async function startLiveReload(env: LiveReloadEnv): Promise<() => void> {
  let status: { dev?: boolean; run?: number; last?: { seq?: number } | null }
  try {
    const r = await env.fetchStatus()
    if (!r.ok || !(r.headers.get('content-type') ?? '').includes('json')) return () => {}
    status = await r.json()
  } catch {
    return () => {}
  }
  if (status.dev !== true) return () => {}
  let seen = status.last?.seq ?? 0
  const run = typeof status.run === 'number' ? status.run : null
  const src = env.open('/__dev/events')
  const on = (name: string) =>
    src.addEventListener(name, (e) => {
      const ev = parseDevEvent(e.data)
      if (!ev) return
      // A different run id means the dev server was restarted since this page loaded: event
      // numbers start again, so the page is stale whatever the number says.
      if (run !== null && ev.run !== undefined && ev.run !== run) {
        env.reload()
        return
      }
      if (ev.seq <= seen) return
      seen = ev.seq
      if (ev.type === 'reloaded') env.reload()
      else if (ev.type === 'failed') env.showFailure(failureText(ev, env.lang()))
      else env.showFailure(null)
    })
  on('reloaded')
  on('unchanged')
  on('failed')
  return () => src.close()
}

/** The browser wiring: a fixed banner element and EventSource. */
export function startBrowserLiveReload(): void {
  let banner: HTMLPreElement | null = null
  void startLiveReload({
    fetchStatus: () => fetch('/__dev/status', { headers: { accept: 'application/json' } }),
    open: (url) => new EventSource(url),
    reload: () => location.reload(),
    lang: () => (document.documentElement.lang === 'fa' ? 'fa' : 'en'),
    showFailure: (text) => {
      if (text === null) {
        banner?.remove()
        banner = null
        return
      }
      if (!banner) {
        banner = document.createElement('pre')
        banner.setAttribute('role', 'alert')
        banner.style.cssText =
          'position:fixed;inset:auto 0 0 0;max-height:40vh;overflow:auto;margin:0;padding:12px 16px;z-index:99999;' +
          'background:#7f1d1d;color:#fff;font:13px/1.5 ui-monospace,monospace;white-space:pre-wrap'
        document.body.appendChild(banner)
      }
      banner.textContent = text
    },
  })
}
