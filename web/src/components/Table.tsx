import type { KeyboardEvent, ReactNode } from 'react'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'
import { Icon } from './Icon'
import { EmptyState, Loading } from './feedback'

export interface Column<T> {
  key: string
  header: ReactNode
  render(row: T): ReactNode
  align?: 'start' | 'center' | 'end'
  width?: string
  sortable?: boolean
  /** Plain-text header for assistive tech when `header` is not text. */
  title?: string
}

export interface SortState {
  key: string
  dir: 'asc' | 'desc'
}

export interface TableProps<T> {
  columns: Column<T>[]
  rows: T[]
  rowKey(row: T): string
  onRowClick?(row: T): void
  sort?: SortState | null
  onSort?(key: string): void
  loading?: boolean
  empty?: ReactNode
  footer?: ReactNode
  caption?: string
}

export function Table<T>({ columns, rows, rowKey, onRowClick, sort, onSort, loading, empty, footer, caption }: TableProps<T>) {
  const { t } = useI18n()

  function rowKeys(e: KeyboardEvent, row: T) {
    if (e.key === 'Enter' && onRowClick) onRowClick(row)
  }

  return (
    <div className="sk-table-wrap">
      <div className="sk-table-scroll">
        <table className="sk-table">
          {caption && <caption className="sk-sr">{caption}</caption>}
          <thead>
            <tr>
              {columns.map((c) => {
                const active = sort?.key === c.key
                return (
                  <th
                    key={c.key}
                    scope="col"
                    style={{ width: c.width, textAlign: c.align }}
                    aria-sort={active ? (sort?.dir === 'asc' ? 'ascending' : 'descending') : undefined}
                  >
                    {c.sortable && onSort ? (
                      <button type="button" className="sk-th-btn" onClick={() => onSort(c.key)} title={t('table.sort', { name: c.title ?? '' })}>
                        {c.header}
                        {active && <Icon name={sort?.dir === 'asc' ? 'sort-asc' : 'sort-desc'} size={14} />}
                      </button>
                    ) : (
                      c.header
                    )}
                  </th>
                )
              })}
            </tr>
          </thead>
          <tbody aria-busy={loading || undefined}>
            {rows.map((row) => (
              <tr
                key={rowKey(row)}
                className={cx(onRowClick && 'is-clickable')}
                tabIndex={onRowClick ? 0 : undefined}
                onClick={onRowClick ? () => onRowClick(row) : undefined}
                onKeyDown={onRowClick ? (e) => rowKeys(e, row) : undefined}
              >
                {columns.map((c) => (
                  <td key={c.key} style={{ textAlign: c.align }}>
                    {c.render(row)}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {loading && rows.length === 0 && <Loading />}
      {!loading && rows.length === 0 && (empty ?? <EmptyState title={t('table.empty')} />)}
      {footer && <div className="sk-table-foot">{footer}</div>}
    </div>
  )
}
