import type { ReactNode } from 'react'
import { ApiError } from '../api/runtime'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'
import { Button } from './Button'
import { Icon } from './Icon'

export function Spinner({ label }: { label?: string }) {
  return <span className="sk-spinner" role="status" aria-label={label} />
}

export function Loading() {
  const { t } = useI18n()
  return (
    <div className="sk-center" role="status">
      <span className="sk-spinner sk-spinner--lg" aria-hidden="true" />
      <span>{t('common.loading')}</span>
    </div>
  )
}

export function EmptyState({ title, children }: { title: ReactNode; children?: ReactNode }) {
  return (
    <div className="sk-empty">
      <p className="sk-empty__title">{title}</p>
      {children}
    </div>
  )
}

export function errorMessage(e: unknown, t: (k: string) => string): string {
  if (e instanceof ApiError) return e.status === 0 ? t('error.network') : e.message
  return e instanceof Error ? e.message : String(e)
}

export function ErrorState({ error, onRetry }: { error: unknown; onRetry?: () => void }) {
  const { t } = useI18n()
  return (
    <div className="sk-error-state" role="alert">
      <Icon name="alert" size={22} />
      <div>
        <strong>{t('error.title')}</strong>
        <p>{errorMessage(error, t)}</p>
      </div>
      {onRetry && (
        <Button size="sm" onClick={onRetry}>
          {t('common.retry')}
        </Button>
      )}
    </div>
  )
}

export type BadgeTone = 'neutral' | 'primary' | 'success' | 'warning' | 'danger'

export function Badge({ tone = 'neutral', color, children }: { tone?: BadgeTone; color?: string; children: ReactNode }) {
  return (
    <span className={cx('sk-badge', `sk-badge--${tone}`)} style={color ? { ['--sk-badge-color' as string]: color } : undefined}>
      {children}
    </span>
  )
}
