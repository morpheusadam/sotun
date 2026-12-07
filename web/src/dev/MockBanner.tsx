import { useI18n } from '../i18n'

export function MockBanner() {
  const { t } = useI18n()
  return (
    <div className="sk-banner" role="status">
      {t('mock.banner')}
    </div>
  )
}
