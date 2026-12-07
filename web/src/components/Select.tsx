import { forwardRef, type SelectHTMLAttributes } from 'react'
import { useI18n } from '../i18n'
import { cx } from '../lib/cx'
import { useFieldCtx } from './Form'

export interface SelectOption {
  value: string
  label: string
  disabled?: boolean
}

export interface SelectProps extends Omit<SelectHTMLAttributes<HTMLSelectElement>, 'value' | 'onChange'> {
  options: SelectOption[]
  value: string | null | undefined
  onChange(value: string | null): void
  /** Text of the empty option; `false` hides it (required selects). */
  placeholder?: string | false
  invalid?: boolean
}

export const Select = forwardRef<HTMLSelectElement, SelectProps>(function Select(
  { options, value, onChange, placeholder, invalid, className, id, ...rest },
  ref,
) {
  const { t } = useI18n()
  const f = useFieldCtx()
  return (
    <select
      ref={ref}
      id={id ?? f?.id}
      className={cx('sk-input', 'sk-select', className)}
      value={value ?? ''}
      onChange={(e) => onChange(e.target.value === '' ? null : e.target.value)}
      aria-invalid={invalid || f?.invalid || undefined}
      aria-describedby={f?.describedBy}
      aria-required={f?.required || undefined}
      {...rest}
    >
      {placeholder !== false && <option value="">{placeholder ?? t('common.select')}</option>}
      {options.map((o) => (
        <option key={o.value} value={o.value} disabled={o.disabled}>
          {o.label}
        </option>
      ))}
    </select>
  )
})
