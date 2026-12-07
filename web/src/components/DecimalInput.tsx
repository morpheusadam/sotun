import { useEffect, useRef, useState } from 'react'
import { useI18n } from '../i18n'
import { cleanDecimalInput, formatDec, formatDecimal, parseDecimal, roundDec, toPersianDigits } from '../lib/decimal'
import { cx } from '../lib/cx'
import { useFieldCtx } from './Form'

export interface DecimalInputProps {
  /** Canonical decimal string ("1234.50") or null. Never a JS number. */
  value: string | null | undefined
  onChange(value: string | null): void
  /** Maximum fraction digits accepted while typing. */
  scale?: number
  /** Pad to `scale` fraction digits on blur (money). */
  padOnBlur?: boolean
  allowNegative?: boolean
  suffix?: string
  id?: string
  disabled?: boolean
  readOnly?: boolean
  invalid?: boolean
  placeholder?: string
  className?: string
  onBlur?(): void
}

const PARTIAL = /^-?\d*\.?\d*$/

/** Canonical string for a cleaned, complete-enough text, else null. */
function canonical(text: string): string | null {
  const d = parseDecimal(text)
  return d ? formatDec(d) : null
}

export function DecimalInput({
  value,
  onChange,
  scale,
  padOnBlur,
  allowNegative = true,
  suffix,
  id,
  disabled,
  readOnly,
  invalid,
  placeholder,
  className,
  onBlur,
}: DecimalInputProps) {
  const { lang, persianDigits } = useI18n()
  const f = useFieldCtx()
  const [focused, setFocused] = useState(false)
  const [text, setText] = useState(value ?? '')
  const lastEmitted = useRef<string | null>(value ?? null)

  // Follow outside changes (reset, server reload) but not our own emissions.
  useEffect(() => {
    if ((value ?? null) !== lastEmitted.current) {
      lastEmitted.current = value ?? null
      setText(value ?? '')
    }
  }, [value])

  const display = focused
    ? persianDigits
      ? toPersianDigits(text)
      : text
    : formatDecimal(value ?? '', { lang, persianDigits, scale: padOnBlur ? scale : undefined })

  function emit(next: string | null) {
    lastEmitted.current = next
    onChange(next)
  }

  function handleChange(raw: string) {
    let cleaned = cleanDecimalInput(raw)
    if (!allowNegative) cleaned = cleaned.replace('-', '')
    if (!PARTIAL.test(cleaned)) return
    const frac = cleaned.split('.')[1]
    if (scale !== undefined && frac !== undefined && frac.length > scale) return
    setText(cleaned)
    emit(cleaned === '' || cleaned === '-' ? null : canonical(cleaned))
  }

  function handleBlur() {
    setFocused(false)
    const d = parseDecimal(text)
    if (d) {
      const fixed = scale !== undefined && padOnBlur ? roundDec(d, scale) : d
      const next = formatDec(fixed)
      setText(next)
      if (next !== lastEmitted.current) emit(next)
    } else if (text === '-' || text === '.') {
      setText('')
    }
    onBlur?.()
  }

  return (
    <span className={cx('sk-decimal', suffix && 'sk-decimal--suffix', className)}>
      <input
        id={id ?? f?.id}
        className="sk-input sk-num"
        type="text"
        inputMode="decimal"
        autoComplete="off"
        dir="ltr"
        value={display}
        placeholder={placeholder}
        disabled={disabled}
        readOnly={readOnly}
        aria-invalid={invalid || f?.invalid || undefined}
        aria-describedby={f?.describedBy}
        aria-required={f?.required || undefined}
        onFocus={() => {
          setText(value ?? '')
          setFocused(true)
        }}
        onChange={(e) => handleChange(e.target.value)}
        onBlur={handleBlur}
      />
      {suffix && <span className="sk-decimal__suffix">{suffix}</span>}
    </span>
  )
}

export interface MoneyInputProps extends Omit<DecimalInputProps, 'padOnBlur' | 'suffix'> {
  currency?: string
}

/** Money = decimal string with fixed scale (default 2) and an optional currency tag. */
export function MoneyInput({ scale = 2, currency, ...rest }: MoneyInputProps) {
  return <DecimalInput scale={scale} padOnBlur suffix={currency} {...rest} />
}
