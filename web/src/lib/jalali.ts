// Jalali (Persian) <-> Gregorian conversion using the 33-year arithmetic cycle.
// Valid for roughly Jalali years 1206..1473, which covers any realistic business date.

export interface YMD {
  y: number
  m: number
  d: number
}

export function gregorianToJalali({ y, m, d }: YMD): YMD {
  const cum = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334]
  let jy = y > 1600 ? 979 : 0
  const gy = y > 1600 ? y - 1600 : y - 621
  const gy2 = m > 2 ? gy + 1 : gy
  let days =
    365 * gy + Math.floor((gy2 + 3) / 4) - Math.floor((gy2 + 99) / 100) + Math.floor((gy2 + 399) / 400) - 80 + d + cum[m - 1]
  jy += 33 * Math.floor(days / 12053)
  days %= 12053
  jy += 4 * Math.floor(days / 1461)
  days %= 1461
  if (days > 365) {
    jy += Math.floor((days - 1) / 365)
    days = (days - 1) % 365
  }
  const jm = days < 186 ? 1 + Math.floor(days / 31) : 7 + Math.floor((days - 186) / 30)
  const jd = 1 + (days < 186 ? days % 31 : (days - 186) % 30)
  return { y: jy, m: jm, d: jd }
}

export function jalaliToGregorian({ y, m, d }: YMD): YMD {
  const jy = y + 1595
  let days = -355668 + 365 * jy + Math.floor(jy / 33) * 8 + Math.floor(((jy % 33) + 3) / 4) + d + (m < 7 ? (m - 1) * 31 : (m - 7) * 30 + 186)
  let gy = 400 * Math.floor(days / 146097)
  days %= 146097
  if (days > 36524) {
    days -= 1
    gy += 100 * Math.floor(days / 36524)
    days %= 36524
    if (days >= 365) days += 1
  }
  gy += 4 * Math.floor(days / 1461)
  days %= 1461
  if (days > 365) {
    gy += Math.floor((days - 1) / 365)
    days = (days - 1) % 365
  }
  let gd = days + 1
  const leap = (gy % 4 === 0 && gy % 100 !== 0) || gy % 400 === 0
  const len = [0, 31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
  let gm = 0
  while (gm < 13 && gd > len[gm]) {
    gd -= len[gm]
    gm += 1
  }
  return { y: gy, m: gm, d: gd }
}

export function isJalaliLeap(y: number): boolean {
  const g = jalaliToGregorian({ y, m: 12, d: 30 })
  const back = gregorianToJalali(g)
  return back.y === y && back.m === 12 && back.d === 30
}

export function jalaliMonthLength(y: number, m: number): number {
  if (m <= 6) return 31
  if (m <= 11) return 30
  return isJalaliLeap(y) ? 30 : 29
}

export function gregorianMonthLength(y: number, m: number): number {
  return new Date(Date.UTC(y, m, 0)).getUTCDate()
}

export const JALALI_MONTHS_FA = ['فروردین', 'اردیبهشت', 'خرداد', 'تیر', 'مرداد', 'شهریور', 'مهر', 'آبان', 'آذر', 'دی', 'بهمن', 'اسفند']
export const JALALI_MONTHS_EN = ['Farvardin', 'Ordibehesht', 'Khordad', 'Tir', 'Mordad', 'Shahrivar', 'Mehr', 'Aban', 'Azar', 'Dey', 'Bahman', 'Esfand']
export const GREGORIAN_MONTHS_EN = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December']
export const GREGORIAN_MONTHS_FA = ['ژانویه', 'فوریه', 'مارس', 'آوریل', 'مه', 'ژوئن', 'ژوئیه', 'اوت', 'سپتامبر', 'اکتبر', 'نوامبر', 'دسامبر']

/** Weekday of a Gregorian date in a week that starts on Saturday (0 = Saturday). */
export function weekdaySatFirst(g: YMD): number {
  const dow = new Date(Date.UTC(g.y, g.m - 1, g.d)).getUTCDay() // 0 = Sunday
  return (dow + 1) % 7
}

/** Weekday of a Gregorian date in a week that starts on Monday (0 = Monday). */
export function weekdayMonFirst(g: YMD): number {
  const dow = new Date(Date.UTC(g.y, g.m - 1, g.d)).getUTCDay()
  return (dow + 6) % 7
}

const ISO_DATE = /^(\d{4})-(\d{2})-(\d{2})$/

export function parseIsoDate(s: string): YMD | null {
  const m = ISO_DATE.exec(s)
  if (!m) return null
  const y = Number(m[1])
  const mo = Number(m[2])
  const d = Number(m[3])
  if (mo < 1 || mo > 12 || d < 1 || d > gregorianMonthLength(y, mo)) return null
  return { y, m: mo, d }
}

export function toIsoDate({ y, m, d }: YMD): string {
  return `${String(y).padStart(4, '0')}-${String(m).padStart(2, '0')}-${String(d).padStart(2, '0')}`
}

export function todayIso(): string {
  const n = new Date()
  return toIsoDate({ y: n.getFullYear(), m: n.getMonth() + 1, d: n.getDate() })
}
