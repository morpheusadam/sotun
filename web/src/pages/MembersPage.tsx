import { useCallback, useContext, useEffect, useState } from 'react'
import { useApi } from '../api'
import { RolePresetsContext, type RolePreset } from '../app/roles'
import { inviteLink, useSession } from '../app/session'
import { Button, Checkbox, ConfirmDialog, Dialog, EmptyState, ErrorState, Field, Icon, Loading, Select, Table, TextInput, errorMessage, useToast, type Column } from '../components'
import { useI18n, type MessageKey } from '../i18n'
import { PageHead } from '../views/shared'

interface Member {
  user_id: string
  email: string
  display_name?: string | null
  roles: string[]
}

const BUILTIN = ['owner', 'admin', 'member']

/** The `role.<name>` message, or the role's own name when there is none. */
function roleLabel(t: (key: MessageKey) => string, role: string): string {
  const key = `role.${role}`
  const label = t(key as MessageKey)
  return label === key ? role : label
}

const sameRoles = (a: string[], b: string[]) => a.length === b.length && a.every((r) => b.includes(r))

/** Workspace members: roles, removal and invitations (`/members`, `/invites`). Changes are admin-only on the server. */
export function MembersPage() {
  const { t } = useI18n()
  const api = useApi()
  const toast = useToast()
  const session = useSession()
  const myRoles = session.tenant.roles
  const isOwner = myRoles.includes('owner')
  const isAdmin = isOwner || myRoles.includes('admin')
  const presetRoles = useContext(RolePresetsContext).flatMap((p) => p.roles)

  const [items, setItems] = useState<Member[]>([])
  const [draft, setDraft] = useState<Record<string, string[]>>({})
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<unknown>(null)
  const [nonce, setNonce] = useState(0)
  const [removing, setRemoving] = useState<Member | null>(null)
  const [busy, setBusy] = useState(false)
  const [invite, setInvite] = useState(false)

  const load = useCallback(
    async (signal: AbortSignal) => {
      setLoading(true)
      try {
        const res = (await api.listMembers({ signal })) as { items?: Member[] }
        if (signal.aborted) return
        setItems(res.items ?? [])
        setDraft({})
        setError(null)
      } catch (e) {
        if (!signal.aborted) setError(e)
      } finally {
        if (!signal.aborted) setLoading(false)
      }
    },
    [api],
  )

  useEffect(() => {
    const ctl = new AbortController()
    void load(ctl.signal)
    return () => ctl.abort()
  }, [load, nonce])

  function toggle(m: Member, role: string, on: boolean) {
    const cur = draft[m.user_id] ?? m.roles
    setDraft((d) => ({ ...d, [m.user_id]: on ? [...cur.filter((r) => r !== role), role] : cur.filter((r) => r !== role) }))
  }

  async function save(m: Member) {
    const roles = draft[m.user_id]
    if (!roles) return
    setBusy(true)
    try {
      await api.patchApiV1TSlugMembersUserId({ path: { user_id: m.user_id }, body: { roles } })
      toast.success(t('members.updated'))
      setNonce((n) => n + 1)
    } catch (e) {
      toast.error(errorMessage(e, t))
    } finally {
      setBusy(false)
    }
  }

  async function remove(m: Member) {
    setBusy(true)
    try {
      await api.deleteApiV1TSlugMembersUserId({ path: { user_id: m.user_id } })
      toast.success(t('members.removed'))
      setRemoving(null)
      if (m.user_id === session.user.id) window.location.reload()
      else setNonce((n) => n + 1)
    } catch (e) {
      toast.error(errorMessage(e, t))
    } finally {
      setBusy(false)
    }
  }

  const columns: Column<Member>[] = [
    { key: 'name', header: t('members.name'), title: t('members.name'), render: (m) => m.display_name || '—' },
    { key: 'email', header: t('members.email'), title: t('members.email'), render: (m) => m.email },
    {
      key: 'roles',
      header: t('members.roles'),
      title: t('members.roles'),
      render: (m) => {
        const cur = draft[m.user_id] ?? m.roles
        const all = [...new Set([...BUILTIN, ...presetRoles, ...m.roles])]
        return (
          <div className="sk-roles">
            {all.map((r) => (
              <label key={r} className="sk-roles__item">
                <Checkbox checked={cur.includes(r)} disabled={!isAdmin || (r === 'owner' && !isOwner)} onChange={(on) => toggle(m, r, on)} />
                {roleLabel(t, r)}
              </label>
            ))}
          </div>
        )
      },
    },
    {
      key: 'actions',
      header: <span className="sk-sr">{t('common.actions')}</span>,
      title: t('common.actions'),
      align: 'end',
      render: (m) => {
        const self = m.user_id === session.user.id
        const dirty = draft[m.user_id] && !sameRoles(draft[m.user_id], m.roles)
        return (
          <div className="sk-row-actions">
            {isAdmin && dirty && (
              <Button size="sm" variant="primary" disabled={busy} onClick={() => void save(m)}>
                {t('common.save')}
              </Button>
            )}
            {(isAdmin || self) && (
              <Button size="sm" variant="danger" disabled={busy} onClick={() => setRemoving(m)}>
                {self ? t('members.leave') : t('members.remove')}
              </Button>
            )}
          </div>
        )
      },
    },
  ]

  return (
    <div className="sk-page">
      <PageHead title={t('members.title')}>
        <Button variant="ghost" aria-label={t('common.refresh')} onClick={() => setNonce((n) => n + 1)}>
          <Icon name="refresh" />
        </Button>
        {isAdmin && (
          <Button variant="primary" onClick={() => setInvite(true)}>
            <Icon name="plus" />
            {t('members.invite')}
          </Button>
        )}
      </PageHead>
      {!isAdmin && <p className="sk-hint">{t('members.adminOnly')}</p>}
      {error ? (
        <ErrorState error={error} onRetry={() => setNonce((n) => n + 1)} />
      ) : loading && items.length === 0 ? (
        <Loading />
      ) : (
        <Table columns={columns} rows={items} rowKey={(m) => m.user_id} caption={t('members.title')} empty={<EmptyState title={t('table.empty')} />} />
      )}
      <ConfirmDialog
        open={removing !== null}
        title={removing?.user_id === session.user.id ? t('members.leave') : t('members.remove')}
        body={t('members.removeConfirm', { name: removing?.display_name || removing?.email || '' })}
        confirmLabel={removing?.user_id === session.user.id ? t('members.leave') : t('members.remove')}
        danger
        busy={busy}
        onConfirm={() => removing && void remove(removing)}
        onCancel={() => setRemoving(null)}
      />
      <InviteDialog open={invite} isOwner={isOwner} onClose={() => setInvite(false)} />
    </div>
  )
}

function InviteDialog({ open, isOwner, onClose }: { open: boolean; isOwner: boolean; onClose(): void }) {
  const { t } = useI18n()
  const api = useApi()
  const [email, setEmail] = useState('')
  const [role, setRole] = useState('member')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [token, setToken] = useState<string | null>(null)
  const presets: RolePreset[] = useContext(RolePresetsContext).filter((p) => isOwner || !p.roles.includes('owner'))

  function close() {
    setEmail('')
    setRole('member')
    setError(null)
    setToken(null)
    onClose()
  }

  async function send() {
    setBusy(true)
    setError(null)
    try {
      const res = (await api.postApiV1TSlugInvites({ body: { email: email.trim(), roles: presets.find((p) => p.value === role)?.roles ?? ['member'] } })) as { token?: string }
      setToken(res.token ?? '')
    } catch (e) {
      setError(errorMessage(e, t))
    } finally {
      setBusy(false)
    }
  }

  const roles = presets.map((p) => ({ value: p.value, label: roleLabel(t, p.value) }))

  return (
    <Dialog
      open={open}
      onClose={close}
      title={t('members.invite')}
      footer={
        token === null ? (
          <>
            <Button variant="ghost" onClick={close}>
              {t('common.cancel')}
            </Button>
            <Button variant="primary" loading={busy} disabled={email.trim() === ''} onClick={() => void send()}>
              {t('members.createInvite')}
            </Button>
          </>
        ) : (
          <Button variant="primary" onClick={close}>
            {t('common.close')}
          </Button>
        )
      }
    >
      {token === null ? (
        <div className="sk-stack">
          <Field label={t('members.email')} required>
            <TextInput type="email" value={email} onChange={(e) => setEmail(e.target.value)} />
          </Field>
          <Field label={t('members.roles')}>
            <Select placeholder={false} options={roles} value={role} onChange={(v) => setRole(v ?? 'member')} />
          </Field>
          {error && (
            <p role="alert" className="sk-error">
              {error}
            </p>
          )}
        </div>
      ) : (
        <div className="sk-stack">
          <p>{t('members.invited')}</p>
          <Field label={t('members.token')}>
            <TextInput readOnly value={inviteLink(token)} onFocus={(e) => e.currentTarget.select()} dir="ltr" />
          </Field>
          <Button variant="secondary" onClick={() => void navigator.clipboard?.writeText(inviteLink(token))}>
            {t('members.copy')}
          </Button>
        </div>
      )}
    </Dialog>
  )
}
