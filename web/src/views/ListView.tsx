import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useApi, type Rec } from '../api'
import { navigate, href } from '../app/router'
import { Button, EmptyState, ErrorState, Field, Icon, Select, Table, TextInput, type Column, type SortState } from '../components'
import { useI18n } from '../i18n'
import { asFieldRef } from '../meta/normalize'
import type { ColumnDef, FieldDef, ListViewDef } from '../meta/types'
import { pickCell, useRegistry, type ViewProps } from '../registry/context'
import { enumOptions, fieldLabel } from './fields'
import { buildFilter } from './query'
import { ExportButton, ImportButton } from './ImportExport'
import { PageHead, ViewTabs, fieldDefOf, formViewParam, modelName } from './shared'

function toColumnDef(c: string | ColumnDef): ColumnDef {
  return typeof c === 'string' ? { field: c } : c
}

/** Sort parameter convention: comma separated field names, `-` prefix = descending. */
export function sortParam(s: SortState | null): string | undefined {
  return s ? `${s.dir === 'desc' ? '-' : ''}${s.key}` : undefined
}

function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value)
  useEffect(() => {
    const id = setTimeout(() => setV(value), ms)
    return () => clearTimeout(id)
  }, [value, ms])
  return v
}

export function ListView({ app, model, view: v }: ViewProps) {
  const view = v as ListViewDef
  const i18n = useI18n()
  const { t, tr } = i18n
  const api = useApi()
  const reg = useRegistry()

  const initialSort = view.sort?.[0]
  const [sort, setSort] = useState<SortState | null>(initialSort ? { key: initialSort.field, dir: initialSort.dir ?? 'asc' } : null)
  const [search, setSearch] = useState('')
  const q = useDebounced(search.trim(), 300)
  const [filters, setFilters] = useState<Record<string, string>>({})
  const [rows, setRows] = useState<Rec[]>([])
  const [cursor, setCursor] = useState<string | null>(null)
  const [loading, setLoading] = useState(true)
  const [more, setMore] = useState(false)
  const [error, setError] = useState<unknown>(null)
  const [nonce, setNonce] = useState(0)
  const seq = useRef(0)

  const query = useMemo(
    () => ({ limit: view.page_size ?? 50, sort: sortParam(sort), filter: buildFilter(model, view, q, filters) }),
    [filters, sort, q, view, model],
  )

  const load = useCallback(
    async (after: string | null) => {
      const mine = ++seq.current
      if (after) setMore(true)
      else setLoading(true)
      try {
        const res = await api.listRecords({ path: { app: app.app, model: model.key }, query: { ...query, cursor: after ?? undefined } })
        if (mine !== seq.current) return
        setRows((prev) => (after ? [...prev, ...res.items] : res.items))
        setCursor(res.next_cursor ?? null)
        setError(null)
      } catch (e) {
        if (mine === seq.current) setError(e)
      } finally {
        if (mine === seq.current) {
          setLoading(false)
          setMore(false)
        }
      }
    },
    [api, app.app, model.key, query],
  )

  useEffect(() => {
    void load(null)
  }, [load, nonce])

  const columns: Column<Rec>[] = (view.columns ?? Object.keys(model.fields).slice(0, 6)).map((raw) => {
    const c = toColumnDef(raw)
    const def: FieldDef = fieldDefOf(model, c.field) ?? { type: 'string' }
    const Cell = pickCell(reg, model, c.field, def, c.cell)
    const label = fieldLabel(i18n, c.field, def, c.label)
    return {
      key: c.field,
      header: label,
      title: label,
      width: c.width,
      align: c.align ?? (def.type === 'int' || def.type === 'decimal' || def.type === 'money' ? 'end' : undefined),
      sortable: c.sortable ?? (c.field in model.fields ? def.type !== 'json' && def.type !== 'file' : c.field === 'created_at' || c.field === 'updated_at'),
      render: (row) => <Cell name={c.field} def={def} model={model} value={row[c.field]} record={row} />,
    }
  })

  const filterFields = (view.filters ?? []).map(asFieldRef).filter((f) => model.fields[f.field])

  function openRow(row: Rec) {
    navigate(href.record(app.app, model.key, row.id, formViewParam(model, view.open)))
  }

  function toggleSort(key: string) {
    setSort((s) => (s?.key !== key ? { key, dir: 'asc' } : s.dir === 'asc' ? { key, dir: 'desc' } : null))
  }

  const name = modelName(i18n, model)
  const filtered = q !== '' || Object.values(filters).some((x) => x !== '')

  return (
    <div className="sk-page">
      <PageHead title={tr(view.title, modelName(i18n, model, true))}>
        <ViewTabs app={app} model={model} current={view.key} />
        <Button variant="ghost" aria-label={t('common.refresh')} onClick={() => setNonce((n) => n + 1)}>
          <Icon name="refresh" />
        </Button>
        <ExportButton app={app} model={model} filter={query.filter} sort={query.sort} />
        <ImportButton app={app} model={model} onDone={() => setNonce((n) => n + 1)} />
        <Button variant="primary" onClick={() => navigate(href.create(app.app, model.key, formViewParam(model, view.open)))}>
          <Icon name="plus" />
          {t('list.newRecord', { name })}
        </Button>
      </PageHead>

      {(view.search !== false || filterFields.length > 0) && (
        <div className="sk-toolbar" role="search">
          {view.search !== false && (
            <div className="sk-toolbar__search">
              <Field label={t('common.search')}>
                <TextInput type="search" value={search} placeholder={t('list.searchPlaceholder')} onChange={(e) => setSearch(e.target.value)} />
              </Field>
            </div>
          )}
          {filterFields.map((f) => {
            const def = model.fields[f.field]
            const options =
              def.type === 'bool'
                ? [
                    { value: 'true', label: t('common.yes') },
                    { value: 'false', label: t('common.no') },
                  ]
                : def.type === 'enum'
                  ? enumOptions(i18n, def).map((o) => ({ value: o.value, label: o.label }))
                  : null
            if (!options) return null
            return (
              <Field key={f.field} label={fieldLabel(i18n, f.field, def, f.label)}>
                <Select options={options} value={filters[f.field] ?? null} placeholder={t('common.all')} onChange={(val) => setFilters((s) => ({ ...s, [f.field]: val ?? '' }))} />
              </Field>
            )
          })}
        </div>
      )}

      {error ? (
        <ErrorState error={error} onRetry={() => setNonce((n) => n + 1)} />
      ) : (
        <Table
          columns={columns}
          rows={rows}
          rowKey={(r) => r.id}
          onRowClick={openRow}
          sort={sort}
          onSort={toggleSort}
          loading={loading && rows.length === 0}
          caption={modelName(i18n, model, true)}
          empty={<EmptyState title={filtered ? t('list.noResults') : t('table.empty')} />}
          footer={
            <div className="sk-table-foot">
              <span>{t('table.count', { n: i18n.fmtInt(rows.length) })}</span>
              {cursor && (
                <Button variant="secondary" size="sm" loading={more} onClick={() => void load(cursor)}>
                  {t('list.loadMore')}
                </Button>
              )}
            </div>
          }
        />
      )}
    </div>
  )
}
