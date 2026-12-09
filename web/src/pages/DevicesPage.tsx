import { useCallback, useEffect, useState } from 'react'
import { useApi } from '../api'
import { Badge, Button, EmptyState, ErrorState, Loading, Table, errorMessage, useToast, type Column } from '../components'
import { useI18n } from '../i18n'
import { PageHead } from '../views/shared'

interface Device {
  id: string
  user_agent?: string | null
  ip?: string | null
  last_seen_at?: string | null
  current?: boolean
}

/** The caller's own login sessions (`sotun.device.list` / `sotun.device.revoke`). */
export function DevicesPage() {
  const { t, fmtDateTime } = useI18n()
  const api = useApi()
  const toast = useToast()
  const [items, setItems] = useState<Device[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<unknown>(null)
  const [nonce, setNonce] = useState(0)

  const load = useCallback(
    async (signal: AbortSignal) => {
      setLoading(true)
      try {
        const res = (await api.callCapability({ path: { id: 'sotun.device.list' }, body: {} }, { signal })) as { items?: Device[] }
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

  async function revoke(d: Device) {
    try {
      await api.callCapability({ path: { id: 'sotun.device.revoke' }, body: { id: d.id } })
      toast.success(t('devices.revoked'))
      setNonce((n) => n + 1)
    } catch (e) {
      toast.error(errorMessage(e, t))
    }
  }

  const columns: Column<Device>[] = [
    {
      key: 'agent',
      header: t('devices.device'),
      title: t('devices.device'),
      render: (d) => (
        <span dir="ltr">
          {d.user_agent || '-'} {d.current && <Badge>{t('devices.current')}</Badge>}
        </span>
      ),
    },
    { key: 'ip', header: t('devices.ip'), title: t('devices.ip'), render: (d) => <span dir="ltr">{d.ip || '-'}</span> },
    { key: 'seen', header: t('devices.lastSeen'), title: t('devices.lastSeen'), render: (d) => (d.last_seen_at ? fmtDateTime(d.last_seen_at) : '-') },
    {
      key: 'actions',
      header: '',
      title: t('devices.revoke'),
      render: (d) =>
        d.current ? null : (
          <Button variant="ghost" onClick={() => void revoke(d)}>
            {t('devices.revoke')}
          </Button>
        ),
    },
  ]

  return (
    <>
      <PageHead title={t('devices.title')} />
      {error ? (
        <ErrorState error={error} onRetry={() => setNonce((n) => n + 1)} />
      ) : loading && items.length === 0 ? (
        <Loading />
      ) : (
        <Table columns={columns} rows={items} rowKey={(d) => d.id} caption={t('devices.title')} empty={<EmptyState title={t('table.empty')} />} />
      )}
    </>
  )
}
