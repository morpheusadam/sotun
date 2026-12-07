import { useCallback, useEffect, useMemo, useState } from 'react'
import { useApi, type Rec } from '../api'
import { href, navigate } from '../app/router'
import { Button, EmptyState, ErrorState, Icon, Kanban, Loading, errorMessage, useToast, type KanbanColumn } from '../components'
import { useI18n } from '../i18n'
import type { FieldDef, KanbanViewDef } from '../meta/types'
import { pickCell, useRegistry, type ViewProps } from '../registry/context'
import { enumOptions, fieldLabel, recordLabel } from './fields'
import { etag } from './query'
import { PageHead, ViewTabs, fieldDefOf, formViewParam, modelName } from './shared'

const NONE = '__none__'

/** Value of the grouping field as a column id. */
function columnId(def: FieldDef, v: unknown): string {
  if (v === null || v === undefined || v === '') return NONE
  return String(v)
}

function toValue(def: FieldDef, col: string): unknown {
  if (col === NONE) return null
  return def.type === 'bool' ? col === 'true' : col
}

export function KanbanView({ app, model, view: v }: ViewProps) {
  const view = v as KanbanViewDef
  const i18n = useI18n()
  const { t, tr } = i18n
  const api = useApi()
  const reg = useRegistry()
  const toast = useToast()

  const groupDef = model.fields[view.group_by]
  const [cards, setCards] = useState<Rec[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<unknown>(null)
  const [nonce, setNonce] = useState(0)
  const [truncated, setTruncated] = useState(false)

  const limit = view.page_size ?? 200

  const load = useCallback(
    async (signal: AbortSignal) => {
      setLoading(true)
      try {
        const res = await api.listRecords({ path: { app: app.app, model: model.key }, query: { limit } }, { signal })
        if (signal.aborted) return
        setCards(res.items)
        setTruncated(!!res.next_cursor)
        setError(null)
      } catch (e) {
        if (!signal.aborted) setError(e)
      } finally {
        if (!signal.aborted) setLoading(false)
      }
    },
    [api, app.app, model.key, limit],
  )

  useEffect(() => {
    const ctl = new AbortController()
    void load(ctl.signal)
    return () => ctl.abort()
  }, [load, nonce])

  const columns = useMemo<KanbanColumn[]>(() => {
    if (!groupDef) return []
    let cols: KanbanColumn[]
    if (groupDef.type === 'bool') {
      cols = [
        { id: 'true', title: t('common.yes') },
        { id: 'false', title: t('common.no') },
      ]
    } else {
      const opts = enumOptions(i18n, groupDef)
      const chosen = view.columns?.length ? view.columns.map((c) => opts.find((o) => o.value === c) ?? { value: c, label: c }) : opts
      cols = chosen.map((o) => ({ id: o.value, title: o.label, color: 'color' in o ? o.color : undefined }))
    }
    const known = new Set(cols.map((c) => c.id))
    const loose = cards.some((c) => !known.has(columnId(groupDef, c[view.group_by])))
    return loose ? [...cols, { id: NONE, title: t('kanban.noColumn') }] : cols
  }, [groupDef, view.columns, view.group_by, cards, i18n, t])

  const titleField = view.card?.title ?? model.display
  const subtitleField = view.card?.subtitle
  const extraFields = (view.card?.fields ?? []).filter((f) => f !== titleField && f !== subtitleField)

  async function move(card: Rec, to: string) {
    if (!groupDef) return
    const prev = cards
    const nextValue = toValue(groupDef, to)
    setCards((list) => list.map((c) => (c.id === card.id ? { ...c, [view.group_by]: nextValue } : c)))
    try {
      // A state field driven by a workflow is read-only: move the card by calling the transition.
      const wf = app.workflows[model.key]
      let updated: Rec
      if (wf && wf.field === view.group_by) {
        const step = wf.transitions.find((x) => x.to === String(nextValue) && x.from.includes(columnId(groupDef, card[view.group_by])))
        if (!step) throw new Error(t('kanban.noTransition', { column: String(nextValue) }))
        await api.callCapability({ path: { id: step.capability }, body: { id: card.id, version: card.version } })
        updated = await api.getRecord({ path: { app: app.app, model: model.key, id: card.id } })
      } else {
        updated = await api.updateRecord({
          path: { app: app.app, model: model.key, id: card.id },
          header: { 'If-Match': etag(card.version) },
          body: { [view.group_by]: nextValue },
        })
      }
      setCards((list) => list.map((c) => (c.id === card.id ? updated : c)))
      const col = columns.find((c) => c.id === to)
      toast.success(t('kanban.moved', { column: typeof col?.title === 'string' ? col.title : String(nextValue) }))
    } catch (e) {
      setCards(prev)
      toast.error(errorMessage(e, t))
    }
  }

  function renderCard(card: Rec) {
    const sub = subtitleField ? fieldDefOf(model, subtitleField) : undefined
    return (
      <>
        <strong className="sk-kcard__title">{titleField ? String(card[titleField] ?? '') || recordLabel(model, card) : recordLabel(model, card)}</strong>
        {subtitleField && sub && (
          <div className="sk-kcard__sub">
            {(() => {
              const Cell = pickCell(reg, model, subtitleField, sub)
              return <Cell name={subtitleField} def={sub} model={model} value={card[subtitleField]} record={card} />
            })()}
          </div>
        )}
        {extraFields.map((f) => {
          const def = fieldDefOf(model, f)
          if (!def) return null
          const Cell = pickCell(reg, model, f, def)
          return (
            <div key={f} className="sk-kcard__row">
              <span className="sk-cell-muted">{fieldLabel(i18n, f, def)}</span>
              <Cell name={f} def={def} model={model} value={card[f]} record={card} />
            </div>
          )
        })}
      </>
    )
  }

  const name = modelName(i18n, model)

  if (!groupDef || (groupDef.type !== 'enum' && groupDef.type !== 'bool')) {
    return (
      <div className="sk-page">
        <PageHead title={tr(view.title, modelName(i18n, model, true))}>
          <ViewTabs app={app} model={model} current={view.key} />
        </PageHead>
        <ErrorState error={new Error(t('kanban.badGroup', { field: view.group_by }))} />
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
        <Button variant="primary" onClick={() => navigate(href.create(app.app, model.key, formViewParam(model, view.open)))}>
          <Icon name="plus" />
          {t('list.newRecord', { name })}
        </Button>
      </PageHead>
      <p className="sk-hint">{t('kanban.hint')}</p>

      {error ? (
        <ErrorState error={error} onRetry={() => setNonce((n) => n + 1)} />
      ) : loading && cards.length === 0 ? (
        <Loading />
      ) : cards.length === 0 ? (
        <EmptyState title={t('table.empty')} />
      ) : (
        <>
          <Kanban
            columns={columns}
            cards={cards}
            cardKey={(c) => c.id}
            columnOf={(c) => {
              const id = columnId(groupDef, c[view.group_by])
              return columns.some((col) => col.id === id) ? id : NONE
            }}
            renderCard={renderCard}
            onMove={(c, to) => void move(c, to)}
            onOpen={(c) => navigate(href.record(app.app, model.key, c.id, formViewParam(model, view.open)))}
            cardLabel={(c) => recordLabel(model, c)}
          />
          {truncated && <p className="sk-hint">{t('kanban.truncated', { n: i18n.fmtInt(cards.length) })}</p>}
        </>
      )}
    </div>
  )
}
