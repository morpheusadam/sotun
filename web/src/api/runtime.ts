// Hand-written runtime the generated client (generated.ts) calls into.

export interface Operation {
  method: string
  path: string
  /** Non-default query encodings by parameter name ('deepObject' | 'form-csv'). */
  queryStyles?: Record<string, string>
}

export interface CallOptions {
  signal?: AbortSignal
  idempotencyKey?: string
}

export interface CallArgs {
  path?: Record<string, unknown>
  query?: Record<string, unknown>
  header?: Record<string, unknown>
  body?: unknown
}

export interface Transport {
  call<T>(op: Operation, args: unknown, opts?: CallOptions): Promise<T>
}

export interface ProblemFieldError {
  path: string
  code: string
  message: string
  hint?: string | null
}

/** RFC 9457 problem+json as raised by every Sotun door. */
export class ApiError extends Error {
  readonly status: number
  readonly code: string
  readonly detail: string | null
  readonly errors: ProblemFieldError[]

  constructor(status: number, code: string, title: string, detail: string | null = null, errors: ProblemFieldError[] = []) {
    super(detail ? `${title}: ${detail}` : title)
    this.name = 'ApiError'
    this.status = status
    this.code = code
    this.detail = detail
    this.errors = errors
  }

  get isConflict(): boolean {
    return this.status === 409 || this.status === 412
  }

  get isUnauthorized(): boolean {
    return this.status === 401
  }

  /** Field errors keyed by the last segment of their path (`fields/amount` -> `amount`). */
  fieldErrors(): Record<string, string> {
    const out: Record<string, string> = {}
    for (const e of this.errors) {
      const key = e.path.split(/[/.]/).filter(Boolean).pop() ?? e.path
      if (!(key in out)) out[key] = e.hint ? `${e.message} (${e.hint})` : e.message
    }
    return out
  }
}

export interface TransportConfig {
  baseUrl?: string
  /** Current workspace slug; tenant-scoped paths become /api/v1/t/{slug}/... */
  tenant?: () => string | undefined
  onUnauthorized?: () => void
  fetchImpl?: typeof fetch
}

const UNSCOPED = [/^\/api\/v1\/auth(\/|$)/, /^\/api\/v1\/tenants(\/|$)/, /^\/api\/v1\/invites(\/|$)/, /^\/api\/v1\/t\//, /^\/api\/v1\/capabilities$/]

/** Insert the tenant segment unless the path is platform-level or already tenant-scoped. */
export function scopePath(path: string, slug: string | undefined): string {
  if (!slug || path.includes('{slug}') || UNSCOPED.some((r) => r.test(path))) return path
  return path.replace(/^\/api\/v1\//, `/api/v1/t/${encodeURIComponent(slug)}/`)
}

function encodeQuery(query: Record<string, unknown> | undefined, styles: Record<string, string> | undefined): string {
  if (!query) return ''
  const parts: string[] = []
  const add = (k: string, v: unknown) => parts.push(`${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`)
  for (const [k, v] of Object.entries(query)) {
    if (v === undefined || v === null || v === '') continue
    if (styles?.[k] === 'deepObject' && typeof v === 'object') {
      for (const [sk, sv] of Object.entries(v as Record<string, unknown>)) if (sv !== undefined && sv !== null && sv !== '') add(`${k}[${sk}]`, sv)
    } else if (Array.isArray(v)) {
      if (styles?.[k] === 'form-csv') add(k, v.join(','))
      else for (const x of v) add(k, x)
    } else add(k, v)
  }
  return parts.length ? `?${parts.join('&')}` : ''
}

export function createTransport(cfg: TransportConfig = {}): Transport {
  const doFetch = cfg.fetchImpl ?? ((...a: Parameters<typeof fetch>) => fetch(...a))
  return {
    async call<T>(op: Operation, rawArgs: unknown, opts?: CallOptions): Promise<T> {
      const args = (rawArgs ?? {}) as CallArgs
      let path = scopePath(op.path, cfg.tenant?.())
      // `{slug}` is the current workspace unless the caller names another one.
      path = path.replace(/\{([^}]+)\}/g, (_, name: string) => {
        const v = args.path?.[name] ?? (name === 'slug' ? cfg.tenant?.() : undefined)
        return encodeURIComponent(String(v ?? ''))
      })
      const url = `${cfg.baseUrl ?? ''}${path}${encodeQuery(args.query, op.queryStyles)}`

      const headers: Record<string, string> = { Accept: 'application/json' }
      for (const [k, v] of Object.entries(args.header ?? {})) if (v !== undefined && v !== null) headers[k] = String(v)
      if (op.method !== 'GET') headers['X-Sotun'] = '1' // CSRF guard for cookie sessions
      if (opts?.idempotencyKey) headers['Idempotency-Key'] = opts.idempotencyKey
      let body: string | undefined
      if (args.body !== undefined) {
        headers['Content-Type'] = 'application/json'
        body = JSON.stringify(args.body)
      }

      let res: Response
      try {
        res = await doFetch(url, { method: op.method, headers, body, credentials: 'same-origin', signal: opts?.signal })
      } catch (e) {
        if (e instanceof DOMException && e.name === 'AbortError') throw e
        throw new ApiError(0, 'network', 'Network error', e instanceof Error ? e.message : null)
      }

      if (res.status === 204) return undefined as T
      const text = await res.text()
      let json: unknown = undefined
      if (text) {
        try {
          json = JSON.parse(text)
        } catch {
          json = undefined
        }
      }
      if (!res.ok) {
        if (res.status === 401) cfg.onUnauthorized?.()
        const p = (json && typeof json === 'object' ? json : {}) as Record<string, unknown>
        throw new ApiError(
          res.status,
          typeof p.code === 'string' ? p.code : `http_${res.status}`,
          typeof p.title === 'string' ? p.title : res.statusText || 'Request failed',
          typeof p.detail === 'string' ? p.detail : null,
          Array.isArray(p.errors) ? (p.errors as ProblemFieldError[]) : [],
        )
      }
      return json as T
    },
  }
}
