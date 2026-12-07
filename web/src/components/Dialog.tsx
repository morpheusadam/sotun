import { useEffect, useRef, type ReactNode } from 'react'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'
import { Button } from './Button'
import { Icon } from './Icon'

export interface DialogProps {
  open: boolean
  onClose(): void
  title?: ReactNode
  children?: ReactNode
  footer?: ReactNode
  size?: 'sm' | 'md' | 'lg'
}

/** Modal built on the native <dialog>: focus trap, Esc and inert background come from the browser. */
export function Dialog({ open, onClose, title, children, footer, size = 'md' }: DialogProps) {
  const { t } = useI18n()
  const ref = useRef<HTMLDialogElement>(null)

  useEffect(() => {
    const el = ref.current
    if (!el) return
    if (open && !el.open) el.showModal()
    if (!open && el.open) el.close()
  }, [open])

  return (
    <dialog
      ref={ref}
      className={cx('sk-dialog', `sk-dialog--${size}`)}
      onCancel={(e) => {
        e.preventDefault()
        onClose()
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose()
      }}
    >
      {open && (
        <div className="sk-dialog__panel">
          <header className="sk-dialog__head">
            <h2 className="sk-dialog__title">{title}</h2>
            <Button variant="ghost" size="sm" aria-label={t('common.close')} onClick={onClose}>
              <Icon name="close" />
            </Button>
          </header>
          <div className="sk-dialog__body">{children}</div>
          {footer && <footer className="sk-dialog__foot">{footer}</footer>}
        </div>
      )}
    </dialog>
  )
}

export interface ConfirmDialogProps {
  open: boolean
  title: ReactNode
  body?: ReactNode
  confirmLabel?: string
  danger?: boolean
  busy?: boolean
  onConfirm(): void
  onCancel(): void
}

export function ConfirmDialog({ open, title, body, confirmLabel, danger, busy, onConfirm, onCancel }: ConfirmDialogProps) {
  const { t } = useI18n()
  return (
    <Dialog
      open={open}
      onClose={onCancel}
      title={title}
      size="sm"
      footer={
        <>
          <Button onClick={onCancel}>{t('common.cancel')}</Button>
          <Button variant={danger ? 'danger' : 'primary'} loading={busy} onClick={onConfirm}>
            {confirmLabel ?? t('common.confirm')}
          </Button>
        </>
      }
    >
      {body}
    </Dialog>
  )
}
