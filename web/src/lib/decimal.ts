// String-based decimal arithmetic on BigInt. Money and decimals never pass through JS `number`:
// the canonical form is a plain string such as "-1234.50" (ASCII digits, '.' separator).

export interface Dec {
  /** Signed integer holding value * 10^scale. */
  v: bigint
  scale: number
}

const CANON = /^([+-]?)(\d+)(?:\.(\d*))?$/

export function parseDecimal(s: string): Dec | null {
  const m = CANON.exec(s.trim())
  if (!m) return null
  const frac = m[3] ?? ''
  let v = BigInt(m[2] + frac)
  if (m[1] === '-') v = -v
  return { v, scale: frac.length }
}

export function isDecimal(s: unknown): s is string {
  return typeof s === 'string' && CANON.test(s.trim())
}

export function formatDec(d: Dec): string {
  const neg = d.v < 0n
  let digits = (neg ? -d.v : d.v).toString()
  if (d.scale > 0) {
    digits = digits.padStart(d.scale + 1, '0')
    digits = `${digits.slice(0, digits.length - d.scale)}.${digits.slice(digits.length - d.scale)}`
  }
  return (neg && d.v !== 0n ? '-' : '') + digits
}

function rescale(d: Dec, scale: number): Dec {
  if (scale === d.scale) return d
  if (scale > d.scale) return { v: d.v * 10n ** BigInt(scale - d.scale), scale }
  return roundDec(d, scale)
}

/** Round half away from zero to `scale` decimals. */
export function roundDec(d: Dec, scale: number): Dec {
  if (scale >= d.scale) return rescale(d, scale)
  const div = 10n ** BigInt(d.scale - scale)
  let q = d.v / div
  const r = d.v % div
  const twice = (r < 0n ? -r : r) * 2n
  if (twice >= div) q += d.v < 0n ? -1n : 1n
  return { v: q, scale }
}

export function cmpDec(a: Dec, b: Dec): -1 | 0 | 1 {
  const s = Math.max(a.scale, b.scale)
  const x = rescale(a, s).v
  const y = rescale(b, s).v
  return x < y ? -1 : x > y ? 1 : 0
}

export function addDec(a: Dec, b: Dec): Dec {
  const s = Math.max(a.scale, b.scale)
  return { v: rescale(a, s).v + rescale(b, s).v, scale: s }
}

export function subDec(a: Dec, b: Dec): Dec {
  const s = Math.max(a.scale, b.scale)
  return { v: rescale(a, s).v - rescale(b, s).v, scale: s }
}

/** Compare two canonical strings; null when either is not a decimal. */
export function compareDecimalStrings(a: string, b: string): -1 | 0 | 1 | null {
  const x = parseDecimal(a)
  const y = parseDecimal(b)
  return x && y ? cmpDec(x, y) : null
}

/** Sum canonical strings exactly; invalid entries are skipped. */
export function sumDecimalStrings(values: Array<string | null | undefined>, scale?: number): string {
  let acc: Dec = { v: 0n, scale: scale ?? 0 }
  for (const s of values) {
    const d = typeof s === 'string' ? parseDecimal(s) : null
    if (d) acc = addDec(acc, d)
  }
  return formatDec(scale === undefined ? acc : roundDec(acc, scale))
}

/** Number of fraction digits of a canonical string. */
export function fractionDigits(s: string): number {
  const d = parseDecimal(s)
  return d ? d.scale : 0
}

/** Map Persian (U+06F0) and Arabic-Indic (U+0660) digits to ASCII. */
export function toAsciiDigits(s: string): string {
  return s.replace(/[۰-۹٠-٩]/g, (ch) => {
    const c = ch.charCodeAt(0)
    return String(c >= 0x06f0 ? c - 0x06f0 : c - 0x0660)
  })
}

export function toPersianDigits(s: string): string {
  return s.replace(/[0-9]/g, (d) => String.fromCharCode(0x06f0 + Number(d)))
}

/**
 * Clean what a user typed into a partial canonical decimal: localized digits become ASCII, group
 * separators are dropped, the Arabic decimal separator becomes '.'. The result may be incomplete
 * ("", "-", "12."); use `isDecimal` to know whether it is complete.
 */
export function cleanDecimalInput(raw: string): string {
  let s = toAsciiDigits(raw)
    .replace(/[٬،,\s ']/g, '')
    .replace(/[٫]/g, '.')
    .replace(/[−‒–]/g, '-')
  const neg = s.startsWith('-')
  s = s.replace(/[^0-9.]/g, '')
  const dot = s.indexOf('.')
  if (dot >= 0) s = s.slice(0, dot + 1) + s.slice(dot + 1).replace(/\./g, '')
  return (neg ? '-' : '') + s
}

export interface FormatDecimalOptions {
  /** Pad (never round) to at least this many fraction digits. */
  scale?: number
  group?: boolean
  persianDigits?: boolean
  /** Locale of separators: 'fa' uses U+066C / U+066B, 'en' uses ',' / '.'. */
  lang?: 'en' | 'fa'
}

export function formatDecimal(value: string | null | undefined, o: FormatDecimalOptions = {}): string {
  if (value === null || value === undefined || value === '') return ''
  const d = parseDecimal(value)
  if (!d) return value
  let str = formatDec(d.scale < (o.scale ?? 0) ? rescale(d, o.scale ?? 0) : d)
  const neg = str.startsWith('-')
  if (neg) str = str.slice(1)
  let [int, frac] = str.split('.')
  const group = o.group ?? true
  const fa = o.lang === 'fa'
  if (group) int = int.replace(/\B(?=(\d{3})+(?!\d))/g, fa ? '٬' : ',')
  let out = (neg ? '-' : '') + int + (frac ? (fa ? '٫' : '.') + frac : '')
  if (o.persianDigits) out = toPersianDigits(out)
  return out
}

/** Validate a canonical string against model constraints; returns a message key or null. */
export function checkDecimal(
  value: string,
  c: { scale?: number; min?: number | string; max?: number | string },
): 'invalid' | 'scale' | 'min' | 'max' | null {
  const d = parseDecimal(value)
  if (!d) return 'invalid'
  if (c.scale !== undefined && trimmedScale(d) > c.scale) return 'scale'
  if (c.min !== undefined && c.min !== null) {
    const m = parseDecimal(String(c.min))
    if (m && cmpDec(d, m) < 0) return 'min'
  }
  if (c.max !== undefined && c.max !== null) {
    const m = parseDecimal(String(c.max))
    if (m && cmpDec(d, m) > 0) return 'max'
  }
  return null
}

function trimmedScale(d: Dec): number {
  let { v, scale } = d
  while (scale > 0 && v % 10n === 0n) {
    v /= 10n
    scale -= 1
  }
  return scale
}
