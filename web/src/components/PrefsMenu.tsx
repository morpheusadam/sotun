import { useEffect, useRef, useState } from 'react'
import { useI18n, type CalendarPref, type DigitsPref } from '../i18n'
import { useTheme, type ThemeMode } from '../theme/ThemeProvider'
import { Button } from './Button'
import { Icon } from './Icon'
import { Select } from './Select'

/** Language, theme, digits and calendar preferences in one popover. */
export function PrefsMenu() {
  const i = useI18n()
  const { t } = i
  const theme = useTheme()
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    const onDown = (e: PointerEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false)
    }
    document.addEventListener('pointerdown', onDown)
    return () => document.removeEventListener('pointerdown', onDown)
  }, [open])

  return (
    <div className="sk-prefs" ref={ref} onKeyDown={(e) => e.key === 'Escape' && setOpen(false)}>
      <Button variant="ghost" aria-label={t('common.language')} aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <Icon name="settings" />
        <span>{i.lang === 'fa' ? 'فا' : 'EN'}</span>
      </Button>
      {open && (
        <div className="sk-pop sk-prefs__pop" role="dialog" aria-label={t('common.language')}>
          <label className="sk-prefs__row">
            <span>{t('common.language')}</span>
            <Select
              placeholder={false}
              value={i.lang}
              onChange={(v) => v && i.setLang(v as 'en' | 'fa')}
              options={[
                { value: 'en', label: 'English' },
                { value: 'fa', label: 'فارسی' },
              ]}
            />
          </label>
          <label className="sk-prefs__row">
            <span>{t('common.theme')}</span>
            <Select
              placeholder={false}
              value={theme.mode}
              onChange={(v) => v && theme.setMode(v as ThemeMode)}
              options={(['system', 'light', 'dark'] as const).map((m) => ({ value: m, label: t(`theme.${m}`) }))}
            />
          </label>
          <label className="sk-prefs__row">
            <span>{t('common.digits')}</span>
            <Select
              placeholder={false}
              value={i.digits}
              onChange={(v) => v && i.setDigits(v as DigitsPref)}
              options={[
                { value: 'auto', label: 'Auto' },
                { value: 'persian', label: '۱۲۳' },
                { value: 'latin', label: '123' },
              ]}
            />
          </label>
          <label className="sk-prefs__row">
            <span>{t('common.calendar')}</span>
            <Select
              placeholder={false}
              value={i.calendar}
              onChange={(v) => v && i.setCalendar(v as CalendarPref)}
              options={[
                { value: 'auto', label: 'Auto' },
                { value: 'jalali', label: t('calendar.jalali') },
                { value: 'gregorian', label: t('calendar.gregorian') },
              ]}
            />
          </label>
        </div>
      )}
    </div>
  )
}
