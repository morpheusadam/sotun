import { useEffect, useState } from 'react'
import { applyLang, initialLang, messages, type Lang } from './i18n'

export function App() {
  const [lang, setLang] = useState<Lang>(initialLang)
  const [health, setHealth] = useState<'ok' | 'down' | null>(null)
  const t = messages[lang]

  useEffect(() => applyLang(lang), [lang])
  useEffect(() => {
    fetch('/healthz')
      .then((r) => setHealth(r.ok ? 'ok' : 'down'))
      .catch(() => setHealth('down'))
  }, [])

  return (
    <main style={{ fontFamily: 'system-ui, Vazirmatn, sans-serif', maxWidth: 640, margin: '4rem auto', padding: '0 1rem' }}>
      <h1 style={{ marginBottom: 0 }}>{t.title}</h1>
      <p style={{ marginTop: '.25rem', opacity: 0.7 }}>{t.tagline}</p>
      <p>
        {t.server}: <strong>{health ? t[health] : '…'}</strong>
      </p>
      <button onClick={() => setLang(lang === 'en' ? 'fa' : 'en')}>{t.lang}</button>
    </main>
  )
}
