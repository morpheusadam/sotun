import { createContext, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from 'react'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'
import { Button } from './Button'
import { Icon } from './Icon'

export type ToastKind = 'info' | 'success' | 'error'

interface ToastItem {
  id: number
  kind: ToastKind
  message: ReactNode
}

interface ToastApi {
  show(message: ReactNode, kind?: ToastKind, durationMs?: number): void
  success(message: ReactNode): void
  error(message: ReactNode): void
}

const Ctx = createContext<ToastApi | null>(null)

export function ToastProvider({ children }: { children: ReactNode }) {
  const { t } = useI18n()
  const [items, setItems] = useState<ToastItem[]>([])
  const next = useRef(1)

  const dismiss = useCallback((id: number) => setItems((l) => l.filter((x) => x.id !== id)), [])
  const show = useCallback(
    (message: ReactNode, kind: ToastKind = 'info', durationMs = kind === 'error' ? 8000 : 4000) => {
      const id = next.current++
      setItems((l) => [...l.slice(-4), { id, kind, message }])
      window.setTimeout(() => dismiss(id), durationMs)
    },
    [dismiss],
  )
  const api = useMemo<ToastApi>(() => ({ show, success: (m) => show(m, 'success'), error: (m) => show(m, 'error') }), [show])

  return (
    <Ctx.Provider value={api}>
      {children}
      <div className="sk-toasts" aria-live="polite">
        {items.map((it) => (
          <div key={it.id} className={cx('sk-toast', `sk-toast--${it.kind}`)} role={it.kind === 'error' ? 'alert' : 'status'}>
            <Icon name={it.kind === 'error' ? 'alert' : 'check'} />
            <span className="sk-toast__msg">{it.message}</span>
            <Button variant="ghost" size="sm" aria-label={t('common.close')} onClick={() => dismiss(it.id)}>
              <Icon name="close" size={14} />
            </Button>
          </div>
        ))}
      </div>
    </Ctx.Provider>
  )
}

export function useToast(): ToastApi {
  const v = useContext(Ctx)
  if (!v) throw new Error('useToast must be used inside <ToastProvider>')
  return v
}
