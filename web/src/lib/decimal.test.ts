import { describe, expect, it } from 'vitest'
import {
  checkDecimal,
  cleanDecimalInput,
  compareDecimalStrings,
  formatDecimal,
  fractionDigits,
  isDecimal,
  parseDecimal,
  roundDec,
  formatDec,
  sumDecimalStrings,
  toAsciiDigits,
  toPersianDigits,
} from './decimal'

describe('decimal strings (money never goes through number)', () => {
  it('parses and rejects', () => {
    expect(parseDecimal('12.50')).toEqual({ v: 1250n, scale: 2 })
    expect(parseDecimal('-0.05')).toEqual({ v: -5n, scale: 2 })
    expect(parseDecimal('1e3')).toBeNull()
    expect(parseDecimal('abc')).toBeNull()
    expect(parseDecimal('')).toBeNull()
    expect(isDecimal('1.')).toBe(true)
    expect(isDecimal(1.5)).toBe(false)
  })

  it('sums exactly where floats drift', () => {
    expect(0.1 + 0.2).not.toBe(0.3)
    expect(sumDecimalStrings(['0.1', '0.2'])).toBe('0.3')
    expect(sumDecimalStrings(['0.10', '0.20', null, undefined, 'junk'], 2)).toBe('0.30')
    expect(sumDecimalStrings(['99999999999999999999.99', '0.01'], 2)).toBe('100000000000000000000.00')
  })

  it('rounds half away from zero', () => {
    const r = (s: string, n: number) => formatDec(roundDec(parseDecimal(s)!, n))
    expect(r('2.345', 2)).toBe('2.35')
    expect(r('-2.345', 2)).toBe('-2.35')
    expect(r('2.344', 2)).toBe('2.34')
    expect(r('1', 2)).toBe('1.00')
  })

  it('compares by value, not by text', () => {
    expect(compareDecimalStrings('1.0', '1.00')).toBe(0)
    expect(compareDecimalStrings('1.01', '1.1')).toBe(-1)
    expect(compareDecimalStrings('-1', '-2')).toBe(1)
    expect(compareDecimalStrings('x', '1')).toBeNull()
  })

  it('counts fraction digits', () => {
    expect(fractionDigits('1.250')).toBe(3)
    expect(fractionDigits('7')).toBe(0)
  })

  it('maps Persian and Arabic-Indic digits', () => {
    expect(toAsciiDigits('۱۲۳٤٥٦')).toBe('123456')
    expect(toPersianDigits('1,234.5')).toBe('۱,۲۳۴.۵')
  })
})

describe('cleanDecimalInput (what a user typed)', () => {
  it('normalizes localized input to canonical text', () => {
    expect(cleanDecimalInput('۱٬۲۳۴٫۵۰')).toBe('1234.50')
    expect(cleanDecimalInput('1,234.50')).toBe('1234.50')
    expect(cleanDecimalInput(' 12 ')).toBe('12')
    expect(cleanDecimalInput('−5')).toBe('-5')
  })
  it('keeps partial input and drops junk', () => {
    expect(cleanDecimalInput('')).toBe('')
    expect(cleanDecimalInput('-')).toBe('-')
    expect(cleanDecimalInput('12.')).toBe('12.')
    expect(cleanDecimalInput('1.2.3')).toBe('1.23')
    expect(cleanDecimalInput('12abc')).toBe('12')
  })
})

describe('formatDecimal (display only)', () => {
  it('groups, pads, never rounds', () => {
    expect(formatDecimal('1234567.5', { scale: 2 })).toBe('1,234,567.50')
    expect(formatDecimal('1.239', { scale: 2 })).toBe('1.239')
    expect(formatDecimal('-1234', { group: true })).toBe('-1,234')
    expect(formatDecimal('1234', { group: false })).toBe('1234')
  })
  it('handles fa digits and separators', () => {
    expect(formatDecimal('1234.5', { lang: 'fa', persianDigits: true })).toBe('۱٬۲۳۴٫۵')
  })
  it('passes through empty and non-decimal values', () => {
    expect(formatDecimal(null)).toBe('')
    expect(formatDecimal('')).toBe('')
    expect(formatDecimal('n/a')).toBe('n/a')
  })
})

describe('checkDecimal mirrors the server rules', () => {
  it('scale ignores trailing zeros', () => {
    expect(checkDecimal('1.50', { scale: 2 })).toBeNull()
    expect(checkDecimal('1.500', { scale: 2 })).toBeNull()
    expect(checkDecimal('1.505', { scale: 2 })).toBe('scale')
  })
  it('min, max, invalid', () => {
    expect(checkDecimal('-1', { min: 0 })).toBe('min')
    expect(checkDecimal('101', { max: '100' })).toBe('max')
    expect(checkDecimal('100', { min: 0, max: 100 })).toBeNull()
    expect(checkDecimal('x', {})).toBe('invalid')
  })
})
