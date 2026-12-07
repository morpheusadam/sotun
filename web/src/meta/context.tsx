import { createContext, useContext, type ReactNode } from 'react'
import type { MetaIndex, ModelDef, ViewDef, AppMeta } from './types'

const Ctx = createContext<MetaIndex | null>(null)

export function MetaProvider({ meta, children }: { meta: MetaIndex; children: ReactNode }) {
  return <Ctx.Provider value={meta}>{children}</Ctx.Provider>
}

export function useMeta(): MetaIndex {
  const v = useContext(Ctx)
  if (!v) throw new Error('useMeta must be used inside <MetaProvider>')
  return v
}

export function splitRef(to: string): { app: string; model: string } | null {
  const i = to.indexOf('.')
  if (i <= 0 || i === to.length - 1) return null
  return { app: to.slice(0, i), model: to.slice(i + 1) }
}

export function findModel(meta: MetaIndex, app: string, model: string): ModelDef | undefined {
  return meta[app]?.models[model]
}

export function findView(app: AppMeta, key: string): ViewDef | undefined {
  return app.views[key]
}
