import { createContext, useCallback, useContext, useEffect, useMemo, useState, type FormEvent, type ReactNode } from 'react'
import { ApiError, useApi } from '../api'
import { Button, ErrorState, Field, Loading, TextInput, errorMessage, useToast } from '../components'
import { useI18n } from '../i18n'
import { PrefsMenu } from '../components/PrefsMenu'
import { MetaProvider } from '../meta/context'
import { normalizeMeta } from '../meta/normalize'
import type { MetaIndex, MetaResponse } from '../meta/types'

export interface SessionUser {
  id: string
  email: string
  display_name: string
}
export interface SessionTenant {
  id?: string
  slug: string
  name: string
  roles: string[]
}

export interface Session {
  user: SessionUser
  tenant: SessionTenant
  tenants: SessionTenant[]
  meta: MetaIndex
  signOut(): Promise<void>
  switchTenant(slug: string): void
  reloadMeta(): Promise<void>
}

const Ctx = createContext<Session | null>(null)
export function useSession(): Session {
  const v = useContext(Ctx)
  if (!v) throw new Error('useSession must be used inside <SessionGate>')
  return v
}

// The transport reads the active workspace through this store; it lives outside React
// so the ApiProvider config stays stable.
const KEY = 'sotun.tenant'
let current: string | undefined = typeof localStorage !== 'undefined' ? (localStorage.getItem(KEY) ?? undefined) : undefined
export const tenantStore = {
  get: () => current,
  set(slug: string | undefined) {
    current = slug
    if (slug) localStorage.setItem(KEY, slug)
    else localStorage.removeItem(KEY)
  },
}

const unauthorizedListeners = new Set<() => void>()
export function notifyUnauthorized() {
  unauthorizedListeners.forEach((f) => f())
}

/** Accepts both `[{slug,name}]` and `{items: [{tenant:{slug,name}, roles}]}`. */
function normalizeTenants(raw: unknown): SessionTenant[] {
  const list: unknown[] = Array.isArray(raw) ? raw : Array.isArray((raw as { items?: unknown[] } | null)?.items) ? (raw as { items: unknown[] }).items : []
  const out: SessionTenant[] = []
  for (const it of list) {
    const o = it as { tenant?: { id?: string; slug?: string; name?: string }; id?: string; slug?: string; name?: string; roles?: string[] }
    const t = o.tenant ?? o
    if (t.slug) out.push({ id: t.id, slug: t.slug, name: t.name ?? t.slug, roles: o.roles ?? [] })
  }
  return out
}

/** `#/_/invite/<token>`: the link an inviter sends. The token stays in the fragment, so it never
 *  reaches server or proxy logs. */
export function inviteToken(hash: string = location.hash): string | null {
  return /^#\/_\/invite\/([^/?]+)/.exec(hash)?.[1] ?? null
}
export const inviteLink = (token: string) => `${location.origin}${location.pathname}#/_/invite/${token}`

type Phase =
  | { name: 'loading' }
  | { name: 'invite'; user: SessionUser; token: string }
  | { name: 'login' }
  | { name: 'tenant'; user: SessionUser; tenants: SessionTenant[] }
  | { name: 'meta'; user: SessionUser; tenants: SessionTenant[]; tenant: SessionTenant }
  | { name: 'ready'; session: Omit<Session, 'signOut' | 'switchTenant' | 'reloadMeta'> }
  | { name: 'error'; error: unknown }

export function SessionGate({ children }: { children: ReactNode }) {
  const api = useApi()
  const [phase, setPhase] = useState<Phase>({ name: 'loading' })
  const [nonce, setNonce] = useState(0)

  useEffect(() => {
    const f = () => setPhase({ name: 'login' })
    unauthorizedListeners.add(f)
    return () => void unauthorizedListeners.delete(f)
  }, [])

  // Step 1: who am I, and which workspaces do I have?
  useEffect(() => {
    const ctl = new AbortController()
    ;(async () => {
      try {
        const me = await api.me({ signal: ctl.signal })
        const raw = await api.listTenants({ signal: ctl.signal })
        if (ctl.signal.aborted) return
        const user = (me as unknown as { user: SessionUser }).user
        const token = inviteToken()
        if (token) {
          setPhase({ name: 'invite', user, token })
          return
        }
        const tenants = normalizeTenants(raw)
        const stored = tenantStore.get()
        const pick = tenants.find((t) => t.slug === stored) ?? (tenants.length === 1 ? tenants[0] : undefined)
        if (pick) {
          tenantStore.set(pick.slug)
          setPhase({ name: 'meta', user, tenants, tenant: pick })
        } else {
          tenantStore.set(undefined)
          setPhase({ name: 'tenant', user, tenants })
        }
      } catch (e) {
        if (ctl.signal.aborted) return
        if (e instanceof ApiError && e.isUnauthorized) setPhase({ name: 'login' })
        else setPhase({ name: 'error', error: e })
      }
    })()
    return () => ctl.abort()
  }, [api, nonce])

  // An invite link opened while already signed in.
  useEffect(() => {
    const f = () => {
      if (!inviteToken()) return
      setPhase({ name: 'loading' })
      setNonce((n) => n + 1)
    }
    window.addEventListener('hashchange', f)
    return () => window.removeEventListener('hashchange', f)
  }, [])

  // Step 2: app / model / view metadata of the workspace.
  const loadMeta = useCallback(
    async (signal?: AbortSignal) => {
      const res = await api.getMeta({ signal })
      return normalizeMeta(res as unknown as MetaResponse)
    },
    [api],
  )
  useEffect(() => {
    if (phase.name !== 'meta') return
    const ctl = new AbortController()
    loadMeta(ctl.signal).then(
      (meta) => {
        if (!ctl.signal.aborted) setPhase({ name: 'ready', session: { user: phase.user, tenant: phase.tenant, tenants: phase.tenants, meta } })
      },
      (e) => {
        if (ctl.signal.aborted) return
        if (e instanceof ApiError && e.isUnauthorized) setPhase({ name: 'login' })
        else setPhase({ name: 'error', error: e })
      },
    )
    return () => ctl.abort()
  }, [phase, loadMeta])

  const signOut = useCallback(async () => {
    try {
      await api.logout()
    } catch {
      // The session is gone either way.
    }
    tenantStore.set(undefined)
    setPhase({ name: 'login' })
  }, [api])

  const switchTenant = useCallback((slug: string) => {
    tenantStore.set(slug)
    location.hash = '#/'
    setPhase({ name: 'loading' })
    setNonce((n) => n + 1)
  }, [])

  const reloadMeta = useCallback(async () => {
    const meta = await loadMeta()
    setPhase((p) => (p.name === 'ready' ? { name: 'ready', session: { ...p.session, meta } } : p))
  }, [loadMeta])

  const value = useMemo<Session | null>(() => {
    if (phase.name !== 'ready') return null
    return { ...phase.session, signOut, switchTenant, reloadMeta }
  }, [phase, signOut, switchTenant, reloadMeta])

  if (phase.name === 'loading' || phase.name === 'meta') return <Loading />
  if (phase.name === 'error') return <ErrorState error={phase.error} onRetry={() => { setPhase({ name: 'loading' }); setNonce((n) => n + 1) }} />
  if (phase.name === 'login') return <LoginPage onDone={() => { setPhase({ name: 'loading' }); setNonce((n) => n + 1) }} />
  if (phase.name === 'invite')
    return (
      <InvitePage
        user={phase.user}
        token={phase.token}
        onJoin={switchTenant}
        onSkip={() => {
          location.hash = '#/'
          setPhase({ name: 'loading' })
          setNonce((n) => n + 1)
        }}
        onSignOut={signOut}
      />
    )
  if (phase.name === 'tenant') return <TenantPage user={phase.user} tenants={phase.tenants} onPick={switchTenant} />
  return (
    <Ctx.Provider value={value}>
      <MetaProvider meta={phase.session.meta}>{children}</MetaProvider>
    </Ctx.Provider>
  )
}

function AuthFrame({ title, children }: { title: string; children: ReactNode }) {
  return (
    <main className="sk-auth">
      <div className="sk-auth__box">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 'var(--sk-space-3)' }}>
          <h1 className="sk-page__title">{title}</h1>
          <PrefsMenu />
        </div>
        {children}
      </div>
    </main>
  )
}

function LoginPage({ onDone }: { onDone(): void }) {
  const { t } = useI18n()
  const api = useApi()
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState('')
  const [name, setName] = useState('')
  const invited = inviteToken() !== null
  const [signup, setSignup] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function submit(e: FormEvent) {
    e.preventDefault()
    setBusy(true)
    setError(null)
    try {
      if (signup) await api.signup({ body: { email: email.trim(), password, display_name: name.trim() } })
      else await api.login({ body: { email: email.trim(), password } })
      onDone()
    } catch (err) {
      setError(err instanceof ApiError && err.isUnauthorized ? t('auth.invalid') : errorMessage(err, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <AuthFrame title={t(signup ? 'auth.signup' : 'auth.title')}>
      {invited && <p className="sk-hint">{t('invite.signInFirst')}</p>}
      <form className="sk-form" onSubmit={submit}>
        {signup && (
          <Field label={t('auth.name')} required>
            <TextInput autoComplete="name" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
        )}
        <Field label={t('auth.email')} required>
          <TextInput type="email" autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} dir="ltr" />
        </Field>
        <Field label={t('auth.password')} required>
          <TextInput type="password" autoComplete={signup ? 'new-password' : 'current-password'} value={password} onChange={(e) => setPassword(e.target.value)} dir="ltr" />
        </Field>
        {error && (
          <p className="sk-error" role="alert">
            {error}
          </p>
        )}
        <Button type="submit" variant="primary" loading={busy} disabled={!email || !password || (signup && !name.trim())}>
          {t(signup ? 'auth.signup' : 'auth.title')}
        </Button>
        <Button
          variant="ghost"
          onClick={() => {
            setSignup(!signup)
            setError(null)
          }}
        >
          {t(signup ? 'auth.haveAccount' : 'auth.createAccount')}
        </Button>
      </form>
    </AuthFrame>
  )
}

function InvitePage({ user, token, onJoin, onSkip, onSignOut }: { user: SessionUser; token: string; onJoin(slug: string): void; onSkip(): void; onSignOut(): void }) {
  const { t } = useI18n()
  const api = useApi()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function join() {
    setBusy(true)
    setError(null)
    try {
      const res = (await api.postApiV1InvitesAccept({ body: { token } })) as { tenant: { slug: string } }
      onJoin(res.tenant.slug)
    } catch (err) {
      setError(errorMessage(err, t))
      setBusy(false)
    }
  }

  return (
    <AuthFrame title={t('invite.title')}>
      <p className="sk-hint">{t('invite.as', { email: user.email })}</p>
      {error && (
        <p className="sk-error" role="alert">
          {error}
        </p>
      )}
      <div className="sk-form">
        <Button variant="primary" loading={busy} onClick={() => void join()}>
          {t('invite.accept')}
        </Button>
        <Button variant="ghost" onClick={onSkip}>
          {t('common.cancel')}
        </Button>
        <Button variant="ghost" onClick={onSignOut}>
          {t('common.signOut')}
        </Button>
      </div>
    </AuthFrame>
  )
}

function slugify(s: string): string {
  return s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 40)
}

function TenantPage({ user, tenants, onPick }: { user: SessionUser; tenants: SessionTenant[]; onPick(slug: string): void }) {
  const { t } = useI18n()
  const api = useApi()
  const toast = useToast()
  const [name, setName] = useState('')
  const [slug, setSlug] = useState('')
  const [touched, setTouched] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function create(e: FormEvent) {
    e.preventDefault()
    setBusy(true)
    setError(null)
    try {
      const made = await api.createTenant({ body: { name: name.trim(), slug: slug || slugify(name) } })
      const created = normalizeTenants([made])[0]
      toast.success(t('tenant.created'))
      if (created) onPick(created.slug)
    } catch (err) {
      setError(errorMessage(err, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <AuthFrame title={t('tenant.title')}>
      <p className="sk-hint">{t('tenant.hello', { name: user.display_name || user.email })}</p>
      {tenants.length > 0 && (
        <ul className="sk-cards" style={{ listStyle: 'none', padding: 0 }}>
          {tenants.map((x) => (
            <li key={x.slug}>
              <button type="button" className="sk-card" onClick={() => onPick(x.slug)}>
                <strong>{x.name}</strong>
                <span className="sk-cell-muted" dir="ltr">
                  {x.slug}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
      <form className="sk-form" onSubmit={create}>
        <h2 className="sk-section">{t('tenant.new')}</h2>
        <Field label={t('tenant.name')} required>
          <TextInput
            value={name}
            onChange={(e) => {
              setName(e.target.value)
              if (!touched) setSlug(slugify(e.target.value))
            }}
          />
        </Field>
        <Field label={t('tenant.slug')} hint={t('tenant.slugHint')} required>
          <TextInput
            value={slug}
            dir="ltr"
            onChange={(e) => {
              setTouched(true)
              setSlug(slugify(e.target.value))
            }}
          />
        </Field>
        {error && (
          <p className="sk-error" role="alert">
            {error}
          </p>
        )}
        <Button type="submit" variant="primary" loading={busy} disabled={!name.trim() || !slug}>
          {t('tenant.create')}
        </Button>
      </form>
    </AuthFrame>
  )
}
