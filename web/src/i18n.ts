// M1 shell i18n. M5 replaces this with the UI kit's message catalogs (en + fa, RTL aware).
export type Lang = 'en' | 'fa'

export const messages: Record<Lang, Record<string, string>> = {
  en: { title: 'Sotun', tagline: 'Agent-first business app engine', server: 'Server', ok: 'online', down: 'offline', lang: 'فارسی' },
  fa: { title: 'ستون', tagline: 'موتور ساخت نرم‌افزار کسب‌وکار، اول برای عامل‌ها', server: 'سرور', ok: 'آنلاین', down: 'آفلاین', lang: 'English' },
}

export function applyLang(lang: Lang) {
  document.documentElement.lang = lang
  document.documentElement.dir = lang === 'fa' ? 'rtl' : 'ltr'
  localStorage.setItem('sotun.lang', lang)
}

export function initialLang(): Lang {
  const saved = localStorage.getItem('sotun.lang')
  if (saved === 'en' || saved === 'fa') return saved
  return navigator.language.startsWith('fa') ? 'fa' : 'en'
}
