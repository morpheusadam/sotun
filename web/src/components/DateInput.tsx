import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { useI18n, type CalendarKind } from '../i18n'
import { cx } from '../lib/cx'
import {
  GREGORIAN_MONTHS_EN,
  GREGORIAN_MONTHS_FA,
  JALALI_MONTHS_EN,
  JALALI_MONTHS_FA,
  gregorianMonthLength,
  gregorianToJalali,
  jalaliMonthLength,
  jalaliToGregorian,
  parseIsoDate,
  todayIso,
  toIsoDate,
  weekdayMonFirst,
  weekdaySatFirst,
  type YMD,
} from '../lib/jalali'
import { Button } from './Button'
import { useFieldCtx } from './Form'
import { Icon } from './Icon'

interface CalendarProps {
  /** Selected ISO date. */
  value: string | null
  onPick(iso: string): void
  min?: string
  max?: string
}

/** Month grid in the active calendar (Jalali weeks start on Saturday, Gregorian on Monday). */
export function Calendar({ value, onPick, min, max }: CalendarProps) {
  const { t, lang, num, calendarKind } = useI18n()
  const kind: CalendarKind = calendarKind
  const base = value ? parseIsoDate(value) : null
  const start = base ?? parseIsoDate(todayIso()) ?? { y: 2026, m: 1, d: 1 }
  const startView = kind === 'jalali' ? gregorianToJalali(start) : start
  const [view, setView] = useState({ y: startView.y, m: startView.m })

  const cells = useMemo(() => {
    const len = kind === 'jalali' ? jalaliMonthLength(view.y, view.m) : gregorianMonthLength(view.y, view.m)
    const first: YMD = kind === 'jalali' ? jalaliToGregorian({ ...view, d: 1 }) : { ...view, d: 1 }
    const lead = kind === 'jalali' ? weekdaySatFirst(first) : weekdayMonFirst(first)
    const days: Array<{ d: number; iso: string } | null> = Array.from({ length: lead }, () => null)
    for (let d = 1; d <= len; d++) {
      const g = kind === 'jalali' ? jalaliToGregorian({ ...view, d }) : { ...view, d }
      days.push({ d, iso: toIsoDate(g) })
    }
    return days
  }, [kind, view])

  const monthName =
    kind === 'jalali'
      ? (lang === 'fa' ? JALALI_MONTHS_FA : JALALI_MONTHS_EN)[view.m - 1]
      : (lang === 'fa' ? GREGORIAN_MONTHS_FA : GREGORIAN_MONTHS_EN)[view.m - 1]
  const weekdays = t(kind === 'jalali' ? 'calendar.weekdaysJalali' : 'calendar.weekdays').split(',')
  const today = todayIso()

  function shift(delta: number) {
    setView((v) => {
      const idx = v.y * 12 + (v.m - 1) + delta
      return { y: Math.floor(idx / 12), m: (idx % 12) + 1 }
    })
  }

  return (
    <div className="sk-cal" role="group" aria-label={`${monthName} ${num(view.y)}`}>
      <div className="sk-cal__head">
        <Button variant="ghost" size="sm" aria-label={t('calendar.prev')} onClick={() => shift(-1)}>
          <Icon name="chevron-left" mirror />
        </Button>
        <strong className="sk-cal__title">
          {monthName} {num(view.y)}
        </strong>
        <Button variant="ghost" size="sm" aria-label={t('calendar.next')} onClick={() => shift(1)}>
          <Icon name="chevron-right" mirror />
        </Button>
      </div>
      <div className="sk-cal__grid">
        {weekdays.map((w, i) => (
          <span key={i} className="sk-cal__dow" aria-hidden="true">
            {w}
          </span>
        ))}
        {cells.map((c, i) =>
          c ? (
            <button
              key={i}
              type="button"
              className={cx('sk-cal__day', c.iso === value && 'is-selected', c.iso === today && 'is-today')}
              disabled={(min !== undefined && c.iso < min) || (max !== undefined && c.iso > max)}
              aria-pressed={c.iso === value}
              data-iso={c.iso}
              onClick={() => onPick(c.iso)}
            >
              {num(c.d)}
            </button>
          ) : (
            <span key={i} />
          ),
        )}
      </div>
      <div className="sk-cal__foot">
        <Button variant="ghost" size="sm" onClick={() => onPick(today)}>
          {t('common.today')}
        </Button>
      </div>
    </div>
  )
}

export interface DateInputProps {
  /** ISO date `YYYY-MM-DD` (always Gregorian in the data), or null. */
  value: string | null | undefined
  onChange(value: string | null): void
  min?: string
  max?: string
  id?: string
  disabled?: boolean
  readOnly?: boolean
  invalid?: boolean
  placeholder?: string
  onBlur?(): void
}

export function DateInput({ value, onChange, min, max, id, disabled, readOnly, invalid, placeholder, onBlur }: DateInputProps) {
  const { t, fmtDate, parseDate, calendarKind, num } = useI18n()
  const f = useFieldCtx()
  const popId = useId()
  const [open, setOpen] = useState(false)
  const [draft, setDraft] = useState<string | null>(null) // text being typed
  const [bad, setBad] = useState(false)
  const wrap = useRef<HTMLSpanElement>(null)

  useEffect(() => {
    if (!open) return
    const onDown = (e: PointerEvent) => {
      if (wrap.current && !wrap.current.contains(e.target as Node)) setOpen(false)
    }
    document.addEventListener('pointerdown', onDown)
    return () => document.removeEventListener('pointerdown', onDown)
  }, [open])

  const shown = draft ?? fmtDate(value ?? '')

  function commit(text: string) {
    const trimmed = text.trim()
    setDraft(null)
    if (trimmed === '') {
      setBad(false)
      onChange(null)
      return
    }
    const iso = parseDate(trimmed)
    if (iso && (min === undefined || iso >= min) && (max === undefined || iso <= max)) {
      setBad(false)
      onChange(iso)
    } else {
      setBad(true)
      setDraft(text)
    }
  }

  return (
    <span
      className="sk-date"
      ref={wrap}
      onKeyDown={(e) => {
        if (e.key === 'Escape' && open) {
          e.stopPropagation()
          setOpen(false)
        }
      }}
    >
      <input
        id={id ?? f?.id}
        className="sk-input sk-num"
        type="text"
        inputMode="numeric"
        autoComplete="off"
        dir="ltr"
        value={shown}
        placeholder={placeholder ?? num(calendarKind === 'jalali' ? '1405/01/01' : '2026-01-31').replace(/-/g, '/')}
        disabled={disabled}
        readOnly={readOnly}
        aria-invalid={invalid || bad || f?.invalid || undefined}
        aria-describedby={f?.describedBy}
        aria-required={f?.required || undefined}
        onChange={(e) => {
          setDraft(e.target.value)
          setBad(false)
        }}
        onBlur={() => {
          if (draft !== null) commit(draft)
          onBlur?.()
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && draft !== null) {
            e.preventDefault()
            commit(draft)
          }
          if (e.key === 'ArrowDown' && e.altKey) setOpen(true)
        }}
      />
      <Button
        variant="ghost"
        size="sm"
        className="sk-date__btn"
        aria-label={t('calendar.open')}
        aria-expanded={open}
        aria-controls={popId}
        disabled={disabled || readOnly}
        onClick={() => setOpen((o) => !o)}
      >
        <Icon name="calendar" />
      </Button>
      {bad && (
        <span className="sk-date__bad" role="alert">
          {t('calendar.invalid')}
        </span>
      )}
      {open && (
        <div className="sk-pop" id={popId}>
          <Calendar
            value={value ?? null}
            min={min}
            max={max}
            onPick={(iso) => {
              setDraft(null)
              setBad(false)
              onChange(iso)
              setOpen(false)
            }}
          />
        </div>
      )}
    </span>
  )
}

export interface DateTimeInputProps extends Omit<DateInputProps, 'value' | 'onChange' | 'min' | 'max'> {
  /** ISO 8601 instant (UTC), or null. Edited in local time. */
  value: string | null | undefined
  onChange(value: string | null): void
}

function localParts(iso: string | null | undefined): { date: string; time: string } {
  if (!iso) return { date: '', time: '' }
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return { date: '', time: '' }
  const p = (n: number) => String(n).padStart(2, '0')
  return { date: `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`, time: `${p(d.getHours())}:${p(d.getMinutes())}` }
}

export function DateTimeInput({ value, onChange, ...rest }: DateTimeInputProps) {
  const { date, time } = localParts(value)

  function join(d: string | null, tm: string) {
    if (!d) return onChange(null)
    const ymd = parseIsoDate(d)
    if (!ymd) return onChange(null)
    const [hh, mm] = (tm || '00:00').split(':').map(Number)
    onChange(new Date(ymd.y, ymd.m - 1, ymd.d, hh || 0, mm || 0).toISOString())
  }

  return (
    <span className="sk-datetime">
      <DateInput {...rest} value={date || null} onChange={(d) => join(d, time)} />
      <input
        className="sk-input sk-time"
        type="time"
        dir="ltr"
        value={time}
        disabled={rest.disabled}
        readOnly={rest.readOnly}
        onChange={(e) => join(date || null, e.target.value)}
        aria-label="time"
      />
    </span>
  )
}
