import { createContext, useContext, useMemo, type ReactNode } from 'react'
import { createApi, type Api, type RecordOut } from './generated'
import { createTransport, type TransportConfig } from './runtime'

export * from './runtime'
export type { Api, RecordOut } from './generated'

/** A record as the views handle it: system columns plus model fields (money/decimal as strings). */
export type Rec = RecordOut

const Ctx = createContext<Api | null>(null)

export function ApiProvider({ config, children }: { config: TransportConfig; children: ReactNode }) {
  const { baseUrl, tenant, onUnauthorized, fetchImpl } = config
  const api = useMemo(() => createApi(createTransport({ baseUrl, tenant, onUnauthorized, fetchImpl })), [baseUrl, tenant, onUnauthorized, fetchImpl])
  return <Ctx.Provider value={api}>{children}</Ctx.Provider>
}

export function useApi(): Api {
  const v = useContext(Ctx)
  if (!v) throw new Error('useApi must be used inside <ApiProvider>')
  return v
}
