import { describe, expect, it } from 'vitest'
import {
  gregorianToJalali,
  isJalaliLeap,
  jalaliMonthLength,
  jalaliToGregorian,
  parseIsoDate,
  toIsoDate,
} from './jalali'

describe('jalali calendar', () => {
  it('converts known dates', () => {
    expect(gregorianToJalali({ y: 2026, m: 3, d: 21 })).toEqual({ y: 1405, m: 1, d: 1 })
    expect(gregorianToJalali({ y: 2026, m: 12, d: 8 })).toEqual({ y: 1405, m: 9, d: 17 })
    expect(jalaliToGregorian({ y: 1405, m: 1, d: 1 })).toEqual({ y: 2026, m: 3, d: 21 })
  })
  it('round-trips every day of several years', () => {
    for (let y = 2019; y <= 2031; y++) {
      for (let m = 1; m <= 12; m++) {
        const len = new Date(Date.UTC(y, m, 0)).getUTCDate()
        for (let d = 1; d <= len; d++) {
          const g = { y, m, d }
          expect(jalaliToGregorian(gregorianToJalali(g))).toEqual(g)
        }
      }
    }
  })
  it('knows leap years and month lengths', () => {
    expect(isJalaliLeap(1403)).toBe(true)
    expect(isJalaliLeap(1404)).toBe(false)
    expect(jalaliMonthLength(1403, 12)).toBe(30)
    expect(jalaliMonthLength(1404, 12)).toBe(29)
    expect(jalaliMonthLength(1404, 1)).toBe(31)
    expect(jalaliMonthLength(1404, 7)).toBe(30)
  })
  it('parses and formats ISO dates', () => {
    expect(parseIsoDate('2026-12-08')).toEqual({ y: 2026, m: 12, d: 8 })
    expect(parseIsoDate('nope')).toBeNull()
    expect(toIsoDate({ y: 2026, m: 3, d: 5 })).toBe('2026-03-05')
  })
})
