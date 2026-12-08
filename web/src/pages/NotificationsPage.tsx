import { useCallback, useEffect, useState } from 'react'
import { useApi } from '../api'
import { Badge, Button, Checkbox, EmptyState, ErrorState, Field, Icon, Loading, errorMessage, useToast } from '../components'
import { useI18n } from '../i18n'
import { PageHead } from '../views/shared'

interface Notification {
  id: string
  channel?: string
  title: string
  body?: string | null
  read_at?: string | null
  created_at: string
}

/** The signed-in user's inbox (`GET /notifications`, `POST /notifications/{id}/read`). */
export function NotificationsPage() {
  const { t, fmtDateTime, fmtInt } = useI18n()
  const api = useApi()
  const toast = useToast()
  const [items, setItems] = useState<Notification[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<unknown>(null)
  const [unreadOnly, setUnreadOnly] = useState(false)
  const [nonce, setNonce] = useState(0)

  const load = useCallback(
    async (signal: AbortSignal) => {
      setLoading(true)
      try {
        const res = (await api.listNotifications({ signal })) as { items?: Notification[] }
        if (signal.aborted) return
        setItems(res.items ?? [])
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

  async function markRead(ids: string[]) {
    try {
      await Promise.all(ids.map((id) => api.postApiV1TSlugNotificationsIdRead({ path: { id } })))
      const now = new Date().toISOString()
      setItems((list) => list.map((n) => (ids.includes(n.id) ? { ...n, read_at: n.read_at ?? now } : n)))
    } catch (e) {
      toast.error(errorMessage(e, t))
    }
  }

  const unread = items.filter((n) => !n.read_at)
  const shown = unreadOnly ? unread : items

  return (
    <div className="sk-page">
      <PageHead title={t('notif.title')}>
        <Button variant="ghost" aria-label={t('common.refresh')} onClick={() => setNonce((n) => n + 1)}>
          <Icon name="refresh" />
        </Button>
        <Button variant="secondary" disabled={unread.length === 0} onClick={() => void markRead(unread.map((n) => n.id))}>
          <Icon name="check" />
          {t('notif.markAll')}
        </Button>
      </PageHead>
      <div className="sk-toolbar">
        <Field label={t('notif.unreadOnly', { n: fmtInt(unread.length) })} inline>
          <Checkbox checked={unreadOnly} onChange={setUnreadOnly} />
        </Field>
      </div>
      {error ? (
        <ErrorState error={error} onRetry={() => setNonce((n) => n + 1)} />
      ) : loading && items.length === 0 ? (
        <Loading />
      ) : shown.length === 0 ? (
        <EmptyState title={t('notif.empty')} />
      ) : (
        <ul className="sk-notifs">
          {shown.map((n) => (
            <li key={n.id} className={n.read_at ? 'sk-notif' : 'sk-notif is-unread'}>
              <div className="sk-notif__main">
                <strong>{n.title}</strong>
                {n.body && <p>{n.body}</p>}
                <span className="sk-cell-muted">{fmtDateTime(n.created_at)}</span>
              </div>
              {n.read_at ? (
                <Badge>{t('notif.read')}</Badge>
              ) : (
                <Button size="sm" variant="secondary" onClick={() => void markRead([n.id])}>
                  {t('notif.markRead')}
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
