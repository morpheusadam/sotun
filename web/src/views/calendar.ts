import { gregorianToJalali, jalaliMonthLength, jalaliToGregorian, parseIsoDate, toIsoDate, weekdayMonFirst, weekdaySatFirst, type YMD } from '../lib/jalali'

export type CalKind = 'gregorian' | 'jalali'

export interface DayCell {
  /** Gregorian ISO date of the cell. */
  iso: string
  /** Day number shown in the cell, in the active calendar. */
  day: number
  inMonth: boolean
}

export interface MonthGrid {
  year: number
  month: number
  weeks: DayCell[][]
  /** First visible day (inclusive) and the day after the last visible one, both ISO. */
  startIso: string
  endIso: string
}

function addDays(g: YMD, n: number): YMD {
  const d = new Date(Date.UTC(g.y, g.m - 1, g.d + n))
  return { y: d.getUTCFullYear(), m: d.getUTCMonth() + 1, d: d.getUTCDate() }
}

/** Month of the active calendar containing the given Gregorian ISO date. */
export function monthOf(kind: CalKind, iso: string): { year: number; month: number } {
  const g = parseIsoDate(iso) ?? { y: 1970, m: 1, d: 1 }
  if (kind === 'jalali') {
    const j = gregorianToJalali(g)
    return { year: j.y, month: j.m }
  }
  return { year: g.y, month: g.m }
}

export function shiftMonth(year: number, month: number, delta: number): { year: number; month: number } {
  const idx = year * 12 + (month - 1) + delta
  return { year: Math.floor(idx / 12), month: (((idx % 12) + 12) % 12) + 1 }
}

function monthLength(kind: CalKind, year: number, month: number): number {
  return kind === 'jalali' ? jalaliMonthLength(year, month) : new Date(Date.UTC(year, month, 0)).getUTCDate()
}

/** Full weeks covering one month: Saturday-first for the Jalali calendar, Monday-first otherwise. */
export function buildMonth(kind: CalKind, year: number, month: number): MonthGrid {
  const first: YMD = kind === 'jalali' ? jalaliToGregorian({ y: year, m: month, d: 1 }) : { y: year, m: month, d: 1 }
  const offset = kind === 'jalali' ? weekdaySatFirst(first) : weekdayMonFirst(first)
  const len = monthLength(kind, year, month)
  const rows = Math.ceil((offset + len) / 7)
  const weeks: DayCell[][] = []
  for (let r = 0; r < rows; r++) {
    const week: DayCell[] = []
    for (let c = 0; c < 7; c++) {
      const g = addDays(first, r * 7 + c - offset)
      const local = kind === 'jalali' ? gregorianToJalali(g) : g
      week.push({ iso: toIsoDate(g), day: local.d, inMonth: local.y === year && local.m === month })
    }
    weeks.push(week)
  }
  const startIso = weeks[0][0].iso
  const last = parseIsoDate(weeks[rows - 1][6].iso) as YMD
  return { year, month, weeks, startIso, endIso: toIsoDate(addDays(last, 1)) }
}

/** Gregorian ISO day a stored `date` or `datetime` value falls on (local time for datetimes). */
export function dayOf(value: unknown): string | null {
  if (typeof value !== 'string' || value === '') return null
  if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return value
  const d = new Date(value)
  if (Number.isNaN(d.getTime())) return null
  return toIsoDate({ y: d.getFullYear(), m: d.getMonth() + 1, d: d.getDate() })
}

/** Filter selecting the records whose date field lies in `[startIso, endIso)`. */
export function rangeFilter(field: string, isDateTime: boolean, startIso: string, endIso: string): unknown[] {
  const bound = (iso: string) => {
    if (!isDateTime) return iso
    const g = parseIsoDate(iso) as YMD
    return new Date(g.y, g.m - 1, g.d).toISOString()
  }
  return [
    { field, op: 'gte', value: bound(startIso) },
    { field, op: 'lt', value: bound(endIso) },
  ]
}

/** Group records by the day their date field falls on. */
export function groupByDay<T extends Record<string, unknown>>(rows: T[], field: string): Map<string, T[]> {
  const out = new Map<string, T[]>()
  for (const r of rows) {
    const day = dayOf(r[field])
    if (!day) continue
    const list = out.get(day)
    if (list) list.push(r)
    else out.set(day, [r])
  }
  return out
}
