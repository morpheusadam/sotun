import { createContext, useContext, useId, type FormHTMLAttributes, type ReactNode } from 'react'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'

interface FieldCtx {
  id: string
  describedBy?: string
  invalid: boolean
  required: boolean
}

const Ctx = createContext<FieldCtx | null>(null)

/** Inputs read their id / aria wiring from the surrounding <Field>. */
export function useFieldCtx(): FieldCtx | null {
  return useContext(Ctx)
}

export function Form({ className, ...rest }: FormHTMLAttributes<HTMLFormElement>) {
  return <form className={cx('sk-form', className)} noValidate {...rest} />
}

export function FormSection({ title, children }: { title?: ReactNode; children: ReactNode }) {
  return (
    <fieldset className="sk-section">
      {title && <legend className="sk-section__title">{title}</legend>}
      {children}
    </fieldset>
  )
}

/** Responsive grid; `columns` is the maximum number of columns. */
export function FormGrid({ columns = 2, children }: { columns?: number; children: ReactNode }) {
  return (
    <div className="sk-grid" style={{ ['--sk-cols' as string]: Math.max(1, Math.min(columns, 4)) }}>
      {children}
    </div>
  )
}

export interface FieldProps {
  label?: ReactNode
  hint?: ReactNode
  error?: ReactNode
  required?: boolean
  /** Grid columns to span. */
  span?: number
  children: ReactNode
  /** Render the label after the control (checkboxes). */
  inline?: boolean
}

export function Field({ label, hint, error, required, span, inline, children }: FieldProps) {
  const { t } = useI18n()
  const id = useId()
  const hintId = hint ? `${id}-hint` : undefined
  const errId = error ? `${id}-err` : undefined
  const describedBy = [hintId, errId].filter(Boolean).join(' ') || undefined
  const ctx: FieldCtx = { id, describedBy, invalid: Boolean(error), required: Boolean(required) }
  return (
    <Ctx.Provider value={ctx}>
      <div className={cx('sk-field', inline && 'sk-field--inline')} style={span && span > 1 ? { gridColumn: `span ${span}` } : undefined}>
        {label && !inline && (
          <label className="sk-label" htmlFor={id}>
            {label}
            {required && (
              <span className="sk-req" title={t('common.required')} aria-hidden="true">
                *
              </span>
            )}
          </label>
        )}
        {children}
        {label && inline && (
          <label className="sk-label sk-label--inline" htmlFor={id}>
            {label}
          </label>
        )}
        {hint && (
          <div className="sk-hint" id={hintId}>
            {hint}
          </div>
        )}
        {error && (
          <div className="sk-error" id={errId} role="alert">
            {error}
          </div>
        )}
      </div>
    </Ctx.Provider>
  )
}
