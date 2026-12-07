import type { I18n } from '../i18n'
import { checkDecimal } from '../lib/decimal'
import { enumValueOf } from '../meta/normalize'
import { humanize, type FieldDef, type ModelDef } from '../meta/types'
import type { I18nText } from '../i18n'

export type Values = Record<string, unknown>

export function fieldLabel(i: I18n, name: string, def: FieldDef | undefined, override?: I18nText): string {
  return i.tr(override ?? def?.label, humanize(name))
}

export interface EnumOption {
  value: string
  label: string
  color?: string
}

export function enumOptions(i: I18n, def: FieldDef): EnumOption[] {
  return (def.values ?? []).map((v) => {
    const value = enumValueOf(v)
    if (typeof v === 'string') return { value, label: humanize(value) }
    return { value, label: i.tr(v.label, humanize(value)), color: v.color }
  })
}

export function enumOption(i: I18n, def: FieldDef, value: unknown): EnumOption | undefined {
  if (typeof value !== 'string') return undefined
  return enumOptions(i, def).find((o) => o.value === value) ?? { value, label: humanize(value) }
}

/** Value a form field starts with on a new record. */
export function defaultValue(def: FieldDef): unknown {
  if (def.default !== undefined) return def.default
  if (def.type === 'bool') return false
  return null
}

/** Record value -> value held by the form state (json is edited as text). */
export function toFormValue(def: FieldDef, v: unknown): unknown {
  if (def.type === 'json') return v === null || v === undefined ? '' : JSON.stringify(v, null, 2)
  if (v === undefined) return defaultValue(def)
  if (def.type === 'bool') return v === true
  return v
}

export type FieldProblem = { key: string; params?: Record<string, string | number> }

/** Client-side validation of one form value; returns a message key or null. Server stays authoritative. */
export function validateValue(def: FieldDef, v: unknown): FieldProblem | null {
  const empty = v === null || v === undefined || v === ''
  if (empty) return def.required && def.type !== 'bool' ? { key: 'common.required' } : null
  switch (def.type) {
    case 'string':
    case 'text':
    case 'phone':
      if (def.max !== undefined && typeof v === 'string' && v.length > def.max) return { key: 'field.maxLength', params: { n: def.max } }
      return null
    case 'email':
      return typeof v === 'string' && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(v) ? null : { key: 'field.email' }
    case 'url':
      try {
        const u = new URL(String(v))
        return u.protocol === 'http:' || u.protocol === 'https:' ? null : { key: 'field.url' }
      } catch {
        return { key: 'field.url' }
      }
    case 'int': {
      if (typeof v !== 'number' || !Number.isInteger(v)) return { key: 'field.int' }
      if (typeof def.min === 'number' && v < def.min) return { key: 'field.min', params: { n: def.min } }
      if (def.max !== undefined && v > def.max) return { key: 'field.max', params: { n: def.max } }
      return null
    }
    case 'decimal':
    case 'money': {
      const r = checkDecimal(String(v), {
        scale: def.scale ?? (def.type === 'money' ? 2 : undefined),
        min: def.min === undefined ? undefined : String(def.min),
        max: def.max === undefined ? undefined : String(def.max),
      })
      if (r === 'invalid') return { key: 'field.invalidDecimal' }
      if (r === 'scale') return { key: 'field.scale', params: { n: def.scale ?? 2 } }
      if (r === 'min') return { key: 'field.min', params: { n: String(def.min) } }
      if (r === 'max') return { key: 'field.max', params: { n: String(def.max) } }
      return null
    }
    case 'json':
      try {
        JSON.parse(String(v))
        return null
      } catch {
        return { key: 'field.json' }
      }
    default:
      return null
  }
}

/** Form state -> API payload value (json text parsed, empty strings become null). */
export function toPayloadValue(def: FieldDef, v: unknown): unknown {
  if (def.type === 'json') return typeof v === 'string' && v.trim() !== '' ? JSON.parse(v) : null
  if (v === '' || v === undefined) return null
  return v
}

/** Whether two form values are equal (used for the dirty check and the PATCH diff). */
export function sameValue(a: unknown, b: unknown): boolean {
  if ((a === null || a === undefined || a === '') && (b === null || b === undefined || b === '')) return true
  return a === b
}

export function editableFields(m: ModelDef): string[] {
  return Object.keys(m.fields)
}

/** Label of a record for titles, ref options and kanban cards. */
export function recordLabel(m: ModelDef | undefined, rec: Record<string, unknown>, fallbackId = true): string {
  const f = m?.display && m.fields[m.display] ? m.display : Object.entries(m?.fields ?? {}).find(([, d]) => d.type === 'string')?.[0]
  const v = f ? rec[f] : undefined
  if (v !== null && v !== undefined && v !== '') return String(v)
  return fallbackId && typeof rec.id === 'string' ? rec.id.slice(0, 8) : ''
}
