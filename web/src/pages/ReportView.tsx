import { useCallback, useEffect, useState } from 'react'
import { useApi } from '../api'
import { Button, EmptyState, ErrorState, Icon, Table, type Column } from '../components'
import { useI18n, type I18n } from '../i18n'
import { enumOption } from '../views/fields'
import { PageHead, fieldDefOf } from '../views/shared'
import { humanize, type AppMeta, type ReportMeta } from '../meta/types'

type Row = Record<string, unknown>

const NUMERIC = /^-?\d+(\.\d+)?$/

function fmtValue(i: I18n, v: unknown): string {
  if (v === null || v === undefined || v === '') return '—'
  if (typeof v === 'number') return i.num(String(v))
  if (typeof v === 'boolean') return i.t(v ? 'common.yes' : 'common.no')
  if (typeof v === 'string' && NUMERIC.test(v)) return i.fmtDecimal(v)
  return i.num(String(v))
}

/** Runs the report capability `<app>.report.<key>` and shows its rows (and totals, when the report has them). */
export function ReportView({ app, report }: { app: AppMeta; report: ReportMeta }) {
  const i18n = useI18n()
  const { t, tr } = i18n
  const api = useApi()
  const [rows, setRows] = useState<Row[]>([])
  const [totals, setTotals] = useState<Row | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<unknown>(null)
  const [nonce, setNonce] = useState(0)

  const load = useCallback(
    async (signal: AbortSignal) => {
      setLoading(true)
      try {
        const res = (await api.callCapability({ path: { id: report.capability }, body: {} }, { signal })) as { rows?: Row[]; totals?: Row | null }
        if (signal.aborted) return
        setRows(res.rows ?? [])
        setTotals(res.totals ?? null)
        setError(null)
      } catch (e) {
        if (!signal.aborted) setError(e)
      } finally {
        if (!signal.aborted) setLoading(false)
      }
    },
    [api, report.capability],
  )

  useEffect(() => {
    const ctl = new AbortController()
    void load(ctl.signal)
    return () => ctl.abort()
  }, [load, nonce])

  const model = app.models[report.model]
  const columns: Column<Row>[] = [
    ...report.groups.map<Column<Row>>((g) => {
      const def = model ? fieldDefOf(model, g.field) : undefined
      const label = def?.label ? tr(def.label) : humanize(g.column)
      return {
        key: g.column,
        header: label,
        title: label,
        render: (r) => {
          const v = r[g.column]
          if (def?.type === 'enum' && v != null) return enumOption(i18n, def, v)?.label ?? String(v)
          if (def?.type === 'date' && typeof v === 'string') return i18n.fmtDate(v)
          return fmtValue(i18n, v)
        },
      }
    }),
    ...report.measures.map<Column<Row>>((m) => {
      const label = tr(m.title, humanize(m.name))
      return { key: m.name, header: label, title: label, align: 'end', render: (r) => fmtValue(i18n, r[m.name]) }
    }),
  ]

  return (
    <div className="sk-page">
      <PageHead title={tr(report.title, humanize(report.key))}>
        <Button variant="ghost" aria-label={t('common.refresh')} onClick={() => setNonce((n) => n + 1)}>
          <Icon name="refresh" />
        </Button>
      </PageHead>
      {error ? (
        <ErrorState error={error} onRetry={() => setNonce((n) => n + 1)} />
      ) : (
        <Table
          columns={columns}
          rows={rows}
          rowKey={(r) => report.groups.map((g) => String(r[g.column] ?? '')).join('\u0000') || JSON.stringify(r)}
          loading={loading && rows.length === 0}
          caption={tr(report.title, humanize(report.key))}
          empty={<EmptyState title={t('report.empty')} />}
          footer={
            totals ? (
              <div className="sk-table-foot">
                <strong>{t('report.totals')}</strong>
                <span className="sk-report-totals">
                  {report.measures.map((m) => (
                    <span key={m.name}>
                      {tr(m.title, humanize(m.name))}: <strong>{fmtValue(i18n, totals[m.name])}</strong>
                    </span>
                  ))}
                </span>
              </div>
            ) : undefined
          }
        />
      )}
    </div>
  )
}
