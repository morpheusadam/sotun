import { useEffect, useMemo, useState } from 'react'
import { useApi, type Rec } from '../api'
import { href, navigate } from '../app/router'
import { Button, ErrorState, Icon, Loading, errorMessage, useToast } from '../components'
import { useI18n } from '../i18n'
import { GREGORIAN_MONTHS_EN, GREGORIAN_MONTHS_FA, JALALI_MONTHS_EN, JALALI_MONTHS_FA, todayIso } from '../lib/jalali'
import { cx } from '../lib/cx'
import type { CalendarViewDef } from '../meta/types'
import type { ViewProps } from '../registry/context'
import { buildMonth, groupByDay, monthOf, rangeFilter, shiftMonth, type CalKind } from './calendar'
import { recordLabel } from './fields'
import { PageHead, ViewTabs, formViewParam, modelName } from './shared'

const MAX_PAGES = 5
const SHOWN_PER_DAY = 3

export function CalendarView({ app, model, view: v }: ViewProps) {
  const view = v as CalendarViewDef
  const i18n = useI18n()
  const { t, tr, num, fmtInt, lang } = i18n
  const kind: CalKind = i18n.calendarKind
  const api = useApi()
  const toast = useToast()

  const dateDef = model.fields[view.date]
  const isDateTime = dateDef?.type === 'datetime'
  const [cursor, setCursor] = useState(() => monthOf(kind, todayIso()))
  const [rows, setRows] = useState<Rec[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<unknown>(null)
  const [truncated, setTruncated] = useState(false)
  const [nonce, setNonce] = useState(0)

  // The calendar preference can change while the view is open: keep the visible day.
  const [lastKind, setLastKind] = useState(kind)
  if (lastKind !== kind) {
    setLastKind(kind)
    setCursor(monthOf(kind, todayIso()))
  }

  const grid = useMemo(() => buildMonth(kind, cursor.year, cursor.month), [kind, cursor])

  useEffect(() => {
    if (!dateDef) return
    const ctl = new AbortController()
    async function load() {
      setLoading(true)
      try {
        const filter = JSON.stringify({ and: rangeFilter(view.date, isDateTime, grid.startIso, grid.endIso) })
        const all: Rec[] = []
        let after: string | undefined
        let more = false
        for (let page = 0; page < MAX_PAGES; page++) {
          const res = await api.listRecords(
            { path: { app: app.app, model: model.key }, query: { limit: 200, sort: view.date, filter, cursor: after } },
            { signal: ctl.signal },
          )
          all.push(...res.items)
          after = res.next_cursor ?? undefined
          more = !!after
          if (!after) break
        }
        if (ctl.signal.aborted) return
        setRows(all)
        setTruncated(more)
        setError(null)
      } catch (e) {
        if (!ctl.signal.aborted) {
          setError(e)
          toast.error(errorMessage(e, t))
        }
      } finally {
        if (!ctl.signal.aborted) setLoading(false)
      }
    }
    void load()
    return () => ctl.abort()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, app.app, model.key, view.date, isDateTime, grid.startIso, grid.endIso, nonce])

  const byDay = useMemo(() => groupByDay(rows, view.date), [rows, view.date])
  const today = todayIso()

  const monthName = (kind === 'jalali' ? (lang === 'fa' ? JALALI_MONTHS_FA : JALALI_MONTHS_EN) : lang === 'fa' ? GREGORIAN_MONTHS_FA : GREGORIAN_MONTHS_EN)[cursor.month - 1]
  const weekdays = useMemo(() => {
    const fmt = new Intl.DateTimeFormat(lang, { weekday: 'short', timeZone: 'UTC' })
    // 6 Jan 2024 is a Saturday, 1 Jan 2024 a Monday.
    const base = kind === 'jalali' ? 6 : 1
    return Array.from({ length: 7 }, (_, c) => fmt.format(new Date(Date.UTC(2024, 0, base + c))))
  }, [kind, lang])

  function open(rec: Rec) {
    navigate(href.record(app.app, model.key, rec.id, formViewParam(model, view.open)))
  }

  function create(iso: string) {
    const [y, m, d] = iso.split('-').map(Number)
    const value = isDateTime ? new Date(y, m - 1, d, 9).toISOString() : iso
    const base = href.create(app.app, model.key, formViewParam(model, view.open))
    navigate(`${base}${base.includes('?') ? '&' : '?'}${new URLSearchParams({ [view.date]: value })}`)
  }

  function step(delta: number) {
    setCursor((c) => shiftMonth(c.year, c.month, delta))
  }

  if (!dateDef || (dateDef.type !== 'date' && dateDef.type !== 'datetime')) {
    return (
      <div className="sk-page">
        <PageHead title={tr(view.title, modelName(i18n, model, true))} />
        <ErrorState error={new Error(t('calendar.badDate', { field: view.date }))} />
      </div>
    )
  }

  return (
    <div className="sk-page">
      <PageHead title={tr(view.title, modelName(i18n, model, true))}>
        <ViewTabs app={app} model={model} current={view.key} />
        <Button variant="ghost" aria-label={t('common.refresh')} onClick={() => setNonce((n) => n + 1)}>
          <Icon name="refresh" />
        </Button>
        <Button variant="primary" onClick={() => create(today)}>
          <Icon name="plus" />
          {t('list.newRecord', { name: modelName(i18n, model) })}
        </Button>
      </PageHead>

      <div className="sk-calview__bar">
        <Button variant="ghost" aria-label={t('calendar.prev')} onClick={() => step(-1)}>
          <Icon name="chevron-left" mirror />
        </Button>
        <h2 className="sk-calview__title" aria-live="polite">
          {monthName} {num(cursor.year)}
        </h2>
        <Button variant="ghost" aria-label={t('calendar.next')} onClick={() => step(1)}>
          <Icon name="chevron-right" mirror />
        </Button>
        <Button variant="secondary" size="sm" onClick={() => setCursor(monthOf(kind, today))}>
          {t('common.today')}
        </Button>
        {loading && <Loading />}
      </div>

      {error ? (
        <ErrorState error={error} onRetry={() => setNonce((n) => n + 1)} />
      ) : (
        <div className="sk-calview" role="grid" aria-label={`${monthName} ${num(cursor.year)}`}>
          <div className="sk-calview__row sk-calview__row--head" role="row">
            {weekdays.map((w) => (
              <div key={w} className="sk-calview__dow" role="columnheader">
                {w}
              </div>
            ))}
          </div>
          {grid.weeks.map((week) => (
            <div key={week[0].iso} className="sk-calview__row" role="row">
              {week.map((cell) => {
                const items = byDay.get(cell.iso) ?? []
                return (
                  <div key={cell.iso} className={cx('sk-calview__cell', !cell.inMonth && 'is-outside', cell.iso === today && 'is-today')} role="gridcell">
                    <button type="button" className="sk-calview__day" onClick={() => create(cell.iso)} aria-label={`${t('list.newRecord', { name: modelName(i18n, model) })} ${cell.iso}`}>
                      {num(cell.day)}
                    </button>
                    <ul className="sk-calview__events">
                      {items.slice(0, SHOWN_PER_DAY).map((rec) => (
                        <li key={rec.id}>
                          <button type="button" className="sk-calview__event" onClick={() => open(rec)} title={recordLabel(model, rec)}>
                            {recordLabel(model, rec)}
                          </button>
                        </li>
                      ))}
                      {items.length > SHOWN_PER_DAY && <li className="sk-cell-muted sk-calview__more">{t('calendar.more', { n: fmtInt(items.length - SHOWN_PER_DAY) })}</li>}
                    </ul>
                  </div>
                )
              })}
            </div>
          ))}
        </div>
      )}
      {truncated && <p className="sk-cell-muted">{t('calendar.truncated', { n: fmtInt(rows.length) })}</p>}
    </div>
  )
}
