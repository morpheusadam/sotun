import { describe, expect, it } from 'vitest'
import { buildMonth, dayOf, groupByDay, monthOf, rangeFilter, shiftMonth } from './calendar'

describe('calendar grid', () => {
  it('lays out a Gregorian month Monday-first', () => {
    const g = buildMonth('gregorian', 2026, 12)
    // 1 Dec 2026 is a Tuesday: one leading cell from November
    expect(g.weeks[0][0]).toEqual({ iso: '2026-11-30', day: 30, inMonth: false })
    expect(g.weeks[0][1]).toEqual({ iso: '2026-12-01', day: 1, inMonth: true })
    expect(g.weeks.every((w) => w.length === 7)).toBe(true)
    expect(g.weeks.flat().filter((c) => c.inMonth)).toHaveLength(31)
    expect(g.startIso).toBe('2026-11-30')
    expect(g.endIso).toBe('2027-01-04')
  })

  it('lays out a Jalali month Saturday-first', () => {
    // Azar 1405 starts on 1405-09-01 = 2026-11-22 (a Sunday): one leading Saturday cell
    const g = buildMonth('jalali', 1405, 9)
    expect(g.weeks[0][0].inMonth).toBe(false)
    expect(g.weeks[0][1]).toEqual({ iso: '2026-11-22', day: 1, inMonth: true })
    expect(g.weeks.flat().filter((c) => c.inMonth)).toHaveLength(30)
  })

  it('shifts months across year boundaries', () => {
    expect(shiftMonth(2026, 12, 1)).toEqual({ year: 2027, month: 1 })
    expect(shiftMonth(2026, 1, -1)).toEqual({ year: 2025, month: 12 })
    expect(shiftMonth(2026, 3, -15)).toEqual({ year: 2024, month: 12 })
  })

  it('finds the month of a date in either calendar', () => {
    expect(monthOf('gregorian', '2026-12-08')).toEqual({ year: 2026, month: 12 })
    expect(monthOf('jalali', '2026-12-08')).toEqual({ year: 1405, month: 9 })
  })

  it('bins dates and datetimes by day and builds a range filter', () => {
    expect(dayOf('2026-12-08')).toBe('2026-12-08')
    expect(dayOf(null)).toBeNull()
    expect(dayOf('nonsense')).toBeNull()
    const m = groupByDay([{ d: '2026-12-08', n: 1 }, { d: '2026-12-08', n: 2 }, { d: null, n: 3 }], 'd')
    expect(m.get('2026-12-08')).toHaveLength(2)
    expect(m.size).toBe(1)
    expect(rangeFilter('due', false, '2026-11-30', '2027-01-04')).toEqual([
      { field: 'due', op: 'gte', value: '2026-11-30' },
      { field: 'due', op: 'lt', value: '2027-01-04' },
    ])
  })
})
