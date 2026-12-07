import { useEffect, useState } from 'react'
import type { Api } from '../api'
import { useApi } from '../api'
import { findModel, splitRef, useMeta } from '../meta/context'
import type { MetaIndex } from '../meta/types'
import { recordLabel } from './fields'

export interface RefOption {
  id: string
  label: string
}

const REF_LIMIT = 200
const caches = new WeakMap<object, Map<string, Promise<RefOption[]>>>()

/** Options of a `to: app.model` reference, cached per API client (i.e. per workspace). */
export function loadRefOptions(api: Api, meta: MetaIndex, to: string): Promise<RefOption[]> {
  let m = caches.get(api)
  if (!m) caches.set(api, (m = new Map()))
  const hit = m.get(to)
  if (hit) return hit
  const ref = splitRef(to)
  const model = ref ? findModel(meta, ref.app, ref.model) : undefined
  const p: Promise<RefOption[]> =
    ref && model
      ? api
          .listRecords({ path: { app: ref.app, model: ref.model }, query: { limit: REF_LIMIT, sort: model.display ?? undefined } })
          .then((r) => r.items.map((rec) => ({ id: rec.id, label: recordLabel(model, rec) })))
      : Promise.reject(new Error('unknown ref target'))
  m.set(to, p)
  p.catch(() => m.delete(to))
  return p
}

export function invalidateRefOptions(api: Api, to?: string) {
  const m = caches.get(api)
  if (!m) return
  if (to) m.delete(to)
  else m.clear()
}

export interface RefState {
  options: RefOption[]
  loading: boolean
  /** True when the target model is unknown to the metadata or loading failed. */
  unavailable: boolean
}

export function useRefOptions(to: string | undefined): RefState {
  const api = useApi()
  const meta = useMeta()
  const [state, setState] = useState<RefState>({ options: [], loading: !!to, unavailable: false })
  useEffect(() => {
    if (!to) {
      setState({ options: [], loading: false, unavailable: true })
      return
    }
    let live = true
    setState((s) => ({ ...s, loading: true }))
    loadRefOptions(api, meta, to).then(
      (options) => live && setState({ options, loading: false, unavailable: false }),
      () => live && setState({ options: [], loading: false, unavailable: true }),
    )
    return () => {
      live = false
    }
  }, [api, meta, to])
  return state
}
