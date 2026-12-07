import { forwardRef, type InputHTMLAttributes, type TextareaHTMLAttributes } from 'react'
import { cx } from '../lib/cx'
import { useFieldCtx } from './Form'

export interface TextInputProps extends InputHTMLAttributes<HTMLInputElement> {
  invalid?: boolean
}

export const TextInput = forwardRef<HTMLInputElement, TextInputProps>(function TextInput({ invalid, className, id, ...rest }, ref) {
  const f = useFieldCtx()
  return (
    <input
      ref={ref}
      id={id ?? f?.id}
      className={cx('sk-input', className)}
      aria-invalid={invalid || f?.invalid || undefined}
      aria-describedby={f?.describedBy}
      aria-required={f?.required || undefined}
      {...rest}
    />
  )
})

export interface TextAreaProps extends TextareaHTMLAttributes<HTMLTextAreaElement> {
  invalid?: boolean
}

export const TextArea = forwardRef<HTMLTextAreaElement, TextAreaProps>(function TextArea({ invalid, className, id, rows = 4, ...rest }, ref) {
  const f = useFieldCtx()
  return (
    <textarea
      ref={ref}
      id={id ?? f?.id}
      rows={rows}
      className={cx('sk-input', 'sk-textarea', className)}
      aria-invalid={invalid || f?.invalid || undefined}
      aria-describedby={f?.describedBy}
      aria-required={f?.required || undefined}
      {...rest}
    />
  )
})

export interface CheckboxProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'type' | 'onChange'> {
  checked: boolean
  onChange(checked: boolean): void
}

export function Checkbox({ checked, onChange, className, id, ...rest }: CheckboxProps) {
  const f = useFieldCtx()
  return (
    <input
      type="checkbox"
      id={id ?? f?.id}
      className={cx('sk-check', className)}
      checked={checked}
      onChange={(e) => onChange(e.target.checked)}
      aria-describedby={f?.describedBy}
      {...rest}
    />
  )
}
