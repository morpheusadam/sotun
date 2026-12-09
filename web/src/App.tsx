import { useMemo, type ReactNode } from 'react'
import { ApiProvider } from './api'
import { AppShell } from './app/AppShell'
import { SessionGate, notifyUnauthorized, tenantStore } from './app/session'
import { ToastProvider } from './components'
import { I18nProvider, type Lang } from './i18n'
import { createRegistry } from './registry/defaults'
import { RegistryProvider, type RegistryOverrides } from './registry/context'
import { ThemeProvider } from './theme/ThemeProvider'
import { appOverrides } from './apps'

export interface AppProps {
  /** Extra overrides on top of `src/apps` (used by embedders and tests). */
  overrides?: RegistryOverrides
  /** API origin; empty = same origin. */
  baseUrl?: string
  /** Custom fetch (the demo mock server plugs in here). */
  fetchImpl?: typeof fetch
  banner?: ReactNode
  /** First UI language before the user picks one; default = browser language. */
  defaultLang?: Lang
}

export default function App({ overrides, baseUrl = '', fetchImpl, banner, defaultLang }: AppProps) {
  const registry = useMemo(() => createRegistry(appOverrides, overrides ?? {}), [overrides])
  return (
    <ThemeProvider>
      <I18nProvider defaultLang={defaultLang}>
        <ToastProvider>
          <ApiProvider config={{ baseUrl, tenant: tenantStore.get, onUnauthorized: notifyUnauthorized, fetchImpl }}>
            <RegistryProvider registry={registry}>
              <SessionGate>
                <AppShell banner={banner} />
              </SessionGate>
            </RegistryProvider>
          </ApiProvider>
        </ToastProvider>
      </I18nProvider>
    </ThemeProvider>
  )
}
