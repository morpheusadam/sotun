import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { formatDecimal, toPersianDigits } from '../lib/decimal'
import { gregorianToJalali, jalaliToGregorian, parseIsoDate, toIsoDate, type YMD } from '../lib/jalali'
import { getMessages, type Lang, type MessageKey } from './messages'

export { extendMessages, type Lang, type MessageKey } from './messages'

/** User text inside definitions: a plain string or a map by language. */
export type I18nText = string | Partial<Record<string, string>>
export type CalendarKind = 'gregorian' | 'jalali'
export type DigitsPref = 'auto' | 'latin' | 'persian'
export type CalendarPref = 'auto' | CalendarKind

interface Prefs {
  lang: Lang
  digits: DigitsPref
  calendar: CalendarPref
}

const STORE_KEY = 'sotun.ui'

function loadPrefs(defaultLang?: Lang): Prefs {
  const base: Prefs = {
    lang: defaultLang ?? (navigator.language.toLowerCase().startsWith('fa') ? 'fa' : 'en'),
    digits: 'auto',
    calendar: 'auto',
  }
  try {
    const raw = localStorage.getItem(STORE_KEY)
    if (!raw) return base
    const p = JSON.parse(raw) as Partial<Prefs>
    return {
      lang: p.lang === 'fa' || p.lang === 'en' ? p.lang : base.lang,
      digits: p.digits === 'latin' || p.digits === 'persian' ? p.digits : 'auto',
      calendar: p.calendar === 'gregorian' || p.calendar === 'jalali' ? p.calendar : 'auto',
    }
  } catch {
    return base
  }
}

export interface I18n {
  lang: Lang
  dir: 'ltr' | 'rtl'
  digits: DigitsPref
  calendar: CalendarPref
  persianDigits: boolean
  calendarKind: CalendarKind
  setLang(l: Lang): void
  setDigits(d: DigitsPref): void
  setCalendar(c: CalendarPref): void
  /** Translate a UI message key, `{name}` placeholders are replaced. */
  t(key: MessageKey | (string & {}), params?: Record<string, string | number>): string
  /** Resolve definition text (string or {en, fa}) for the current language. */
  tr(text: I18nText | undefined | null, fallback?: string): string
  /** Localize digits of any string (Persian digits option). */
  num(s: string | number): string
  fmtDecimal(value: string | null | undefined, scale?: number): string
  fmtInt(n: number): string
  /** ISO date (YYYY-MM-DD) -> display string in the active calendar. */
  fmtDate(iso: string | null | undefined): string
  /** ISO datetime -> display string in local time and the active calendar. */
  fmtDateTime(iso: string | null | undefined): string
  /** Parse display text typed by the user (active calendar) into an ISO date. */
  parseDate(text: string): string | null
}

const Ctx = createContext<I18n | null>(null)

function pad(n: number, w = 2) {
  return String(n).padStart(w, '0')
}

/** `defaultLang` = the app's first language before the user picks one (else the browser language). */
export function I18nProvider({ children, defaultLang }: { children: ReactNode; defaultLang?: Lang }) {
  const [prefs, setPrefs] = useState<Prefs>(() => loadPrefs(defaultLang))
  const { lang } = prefs
  const persianDigits = prefs.digits === 'auto' ? lang === 'fa' : prefs.digits === 'persian'
  const calendarKind: CalendarKind = prefs.calendar === 'auto' ? (lang === 'fa' ? 'jalali' : 'gregorian') : prefs.calendar

  useEffect(() => {
    const el = document.documentElement
    el.lang = lang
    el.dir = lang === 'fa' ? 'rtl' : 'ltr'
    try {
      localStorage.setItem(STORE_KEY, JSON.stringify(prefs))
    } catch {
      /* storage may be unavailable */
    }
  }, [lang, prefs])

  const setLang = useCallback((l: Lang) => setPrefs((p) => ({ ...p, lang: l })), [])
  const setDigits = useCallback((digits: DigitsPref) => setPrefs((p) => ({ ...p, digits })), [])
  const setCalendar = useCallback((calendar: CalendarPref) => setPrefs((p) => ({ ...p, calendar })), [])

  const value = useMemo<I18n>(() => {
    const msgs = getMessages(lang)
    const num = (s: string | number) => (persianDigits ? toPersianDigits(String(s)) : String(s))
    const t: I18n['t'] = (key, params) => {
      let s = msgs[key] ?? getMessages('en')[key] ?? key
      if (params) for (const [k, v] of Object.entries(params)) s = s.split(`{${k}}`).join(typeof v === 'number' ? num(v) : v)
      return s
    }
    const tr: I18n['tr'] = (text, fallback = '') => {
      if (text === undefined || text === null) return fallback
      if (typeof text === 'string') return text
      return text[lang] ?? text.en ?? Object.values(text).find((v) => typeof v === 'string' && v) ?? fallback
    }
    const fmtYmd = (g: YMD) => {
      const v = calendarKind === 'jalali' ? gregorianToJalali(g) : g
      return num(`${pad(v.y, 4)}/${pad(v.m)}/${pad(v.d)}`)
    }
    const fmtDate = (iso: string | null | undefined) => {
      if (!iso) return ''
      const g = parseIsoDate(iso.slice(0, 10))
      return g ? fmtYmd(g) : iso
    }
    const fmtDateTime = (iso: string | null | undefined) => {
      if (!iso) return ''
      const d = new Date(iso)
      if (Number.isNaN(d.getTime())) return iso
      const g: YMD = { y: d.getFullYear(), m: d.getMonth() + 1, d: d.getDate() }
      return `${fmtYmd(g)} ${num(`${pad(d.getHours())}:${pad(d.getMinutes())}`)}`
    }
    const parseDate = (text: string) => {
      const m = /^\s*(\d{1,4})\s*[/\-.]\s*(\d{1,2})\s*[/\-.]\s*(\d{1,4})\s*$/.exec(
        text.replace(/[۰-۹٠-٩]/g, (ch) => String(ch.charCodeAt(0) >= 0x06f0 ? ch.charCodeAt(0) - 0x06f0 : ch.charCodeAt(0) - 0x0660)),
      )
      if (!m) return null
      let a = Number(m[1])
      const b = Number(m[2])
      let c = Number(m[3])
      if (m[1].length <= 2 && m[3].length === 4) [a, c] = [c, a] // dd/mm/yyyy
      const g = calendarKind === 'jalali' ? jalaliToGregorian({ y: a, m: b, d: c }) : { y: a, m: b, d: c }
      const iso = toIsoDate(g)
      if (!parseIsoDate(iso)) return null
      if (calendarKind === 'jalali') {
        const back = gregorianToJalali(g)
        if (back.y !== a || back.m !== b || back.d !== c) return null
      }
      return iso
    }
    return {
      lang,
      dir: lang === 'fa' ? 'rtl' : 'ltr',
      digits: prefs.digits,
      calendar: prefs.calendar,
      persianDigits,
      calendarKind,
      setLang,
      setDigits,
      setCalendar,
      t,
      tr,
      num,
      fmtDecimal: (v, scale) => formatDecimal(v, { lang, persianDigits, scale }),
      fmtInt: (n) => formatDecimal(String(Math.trunc(n)), { lang, persianDigits }),
      fmtDate,
      fmtDateTime,
      parseDate,
    }
  }, [lang, persianDigits, calendarKind, prefs.digits, prefs.calendar, setLang, setDigits, setCalendar])

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>
}

export function useI18n(): I18n {
  const v = useContext(Ctx)
  if (!v) throw new Error('useI18n must be used inside <I18nProvider>')
  return v
}
