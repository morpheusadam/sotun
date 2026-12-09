import { useEffect, useMemo, useState } from 'react'
import { Dialog } from './Dialog'

export interface Command {
  id: string
  label: string
  /** Extra words the search matches, shown dimmed. */
  hint?: string
  run(): void
}

export interface CommandPaletteProps {
  open: boolean
  onOpenChange(open: boolean): void
  commands: Command[]
  title: string
  placeholder: string
  emptyText: string
}

/** Ctrl/Cmd+K launcher: type to filter, arrows to move, Enter to run. */
export function CommandPalette({ open, onOpenChange, commands, title, placeholder, emptyText }: CommandPaletteProps) {
  const [query, setQuery] = useState('')
  const [at, setAt] = useState(0)

  useEffect(() => {
    // `code`, not `key`: the shortcut must work on a non-Latin keyboard layout
    const onKey = (e: KeyboardEvent) => {
      if (e.code === 'KeyK' && (e.ctrlKey || e.metaKey)) {
        e.preventDefault()
        onOpenChange(!open)
      }
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [open, onOpenChange])

  useEffect(() => {
    setQuery('')
    setAt(0)
  }, [open])

  const shown = useMemo(() => {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean)
    return commands.filter((c) => words.every((w) => `${c.label} ${c.hint ?? ''}`.toLowerCase().includes(w))).slice(0, 50)
  }, [commands, query])

  const run = (c: Command | undefined) => {
    if (!c) return
    onOpenChange(false)
    c.run()
  }

  return (
    <Dialog open={open} onClose={() => onOpenChange(false)} title={title}>
      <div data-testid="command-palette">
        <input
          autoFocus
          className="sk-cmd__input"
          role="combobox"
          aria-expanded="true"
          aria-controls="sk-cmd-list"
          aria-activedescendant={shown[at] ? `sk-cmd-${shown[at].id}` : undefined}
          aria-label={placeholder}
          placeholder={placeholder}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value)
            setAt(0)
          }}
          onKeyDown={(e) => {
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
              e.preventDefault()
              const step = e.key === 'ArrowDown' ? 1 : -1
              if (shown.length) setAt((at + step + shown.length) % shown.length)
            } else if (e.key === 'Enter') {
              e.preventDefault()
              run(shown[at])
            }
          }}
        />
        <ul className="sk-cmd__list" id="sk-cmd-list" role="listbox">
          {shown.map((c, i) => (
            <li key={c.id} id={`sk-cmd-${c.id}`} role="option" aria-selected={i === at} className="sk-cmd__item" onMouseEnter={() => setAt(i)} onClick={() => run(c)}>
              <span>{c.label}</span>
              {c.hint && <small>{c.hint}</small>}
            </li>
          ))}
        </ul>
        {shown.length === 0 && <p className="sk-cmd__empty">{emptyText}</p>}
      </div>
    </Dialog>
  )
}
