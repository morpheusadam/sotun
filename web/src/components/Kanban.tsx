import { useState, type DragEvent, type KeyboardEvent, type ReactNode } from 'react'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'

export interface KanbanColumn {
  id: string
  title: ReactNode
  color?: string
}

export interface KanbanProps<T> {
  columns: KanbanColumn[]
  cards: T[]
  cardKey(card: T): string
  columnOf(card: T): string
  renderCard(card: T): ReactNode
  /** Called after a drop or Alt+Arrow move; the parent updates data (optimistically). */
  onMove?(card: T, toColumn: string): void
  onOpen?(card: T): void
  /** Accessible name of a card. */
  cardLabel?(card: T): string
}

export function Kanban<T>({ columns, cards, cardKey, columnOf, renderCard, onMove, onOpen, cardLabel }: KanbanProps<T>) {
  const { t, dir } = useI18n()
  const [dragging, setDragging] = useState<string | null>(null)
  const [over, setOver] = useState<string | null>(null)

  function drop(e: DragEvent, col: string) {
    e.preventDefault()
    setOver(null)
    const key = e.dataTransfer.getData('text/plain') || dragging
    setDragging(null)
    const card = cards.find((c) => cardKey(c) === key)
    if (card && columnOf(card) !== col) onMove?.(card, col)
  }

  function keyMove(e: KeyboardEvent, card: T) {
    if (e.key === 'Enter' && onOpen) {
      onOpen(card)
      return
    }
    if (!e.altKey || (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight')) return
    e.preventDefault()
    // Columns are laid out in reading order: in RTL the "next" column is to the left.
    const forward = dir === 'rtl' ? e.key === 'ArrowLeft' : e.key === 'ArrowRight'
    const idx = columns.findIndex((c) => c.id === columnOf(card))
    const target = columns[idx + (forward ? 1 : -1)]
    if (target) onMove?.(card, target.id)
  }

  return (
    <div className="sk-kanban" role="list">
      {columns.map((col) => {
        const items = cards.filter((c) => columnOf(c) === col.id)
        return (
          <section
            key={col.id}
            role="listitem"
            className={cx('sk-kcol', over === col.id && 'is-over')}
            onDragOver={(e) => {
              if (!onMove) return
              e.preventDefault()
              setOver(col.id)
            }}
            onDragLeave={(e) => {
              if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver((o) => (o === col.id ? null : o))
            }}
            onDrop={(e) => drop(e, col.id)}
          >
            <header className="sk-kcol__head">
              <span className="sk-kcol__dot" style={col.color ? { background: col.color } : undefined} />
              <h3 className="sk-kcol__title">{col.title}</h3>
              <span className="sk-kcol__count">{items.length}</span>
            </header>
            <div className="sk-kcol__body">
              {items.map((card) => {
                const key = cardKey(card)
                return (
                  <article
                    key={key}
                    className={cx('sk-kcard', dragging === key && 'is-dragging')}
                    tabIndex={0}
                    draggable={Boolean(onMove)}
                    aria-label={cardLabel?.(card)}
                    onDragStart={(e) => {
                      e.dataTransfer.setData('text/plain', key)
                      e.dataTransfer.effectAllowed = 'move'
                      setDragging(key)
                    }}
                    onDragEnd={() => {
                      setDragging(null)
                      setOver(null)
                    }}
                    onClick={() => onOpen?.(card)}
                    onKeyDown={(e) => keyMove(e, card)}
                  >
                    {renderCard(card)}
                  </article>
                )
              })}
              {items.length === 0 && <p className="sk-kcol__empty">{t('kanban.empty')}</p>}
            </div>
          </section>
        )
      })}
    </div>
  )
}
