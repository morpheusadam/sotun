import { useMemo } from 'react'
import { ErrorState } from '../components'
import { useI18n } from '../i18n'
import { useMeta, findModel } from '../meta/context'
import { defaultViewKey } from '../meta/normalize'
import type { ViewDef } from '../meta/types'
import { pickView, useRegistry } from '../registry/context'
import type { Route } from '../app/router'

type ModelRoute = Extract<Route, { kind: 'model' | 'record' }>

/** Resolves the route to a view definition and renders it through the override registry. */
export function ViewHost({ route }: { route: ModelRoute }) {
  const { t } = useI18n()
  const meta = useMeta()
  const reg = useRegistry()
  const app = meta[route.app]
  const model = app ? findModel(meta, route.app, route.model) : undefined

  const creating = route.kind === 'record' && route.id === 'new'
  const view = useMemo<ViewDef | undefined>(() => {
    if (!app || !model) return undefined
    const kind = route.kind === 'record' ? 'form' : 'list'
    return app.views[route.view ?? defaultViewKey(model.key, kind)]
  }, [app, model, route])

  if (!app) return <ErrorState error={new Error(t('error.unknownApp', { name: route.app }))} />
  if (!model) return <ErrorState error={new Error(t('error.unknownModel', { name: route.model }))} />
  if (!view) return <ErrorState error={new Error(t('error.unknownView', { name: route.view ?? '' }))} />

  const View = pickView(reg, app.app, view)
  if (!View) return <ErrorState error={new Error(t('error.noRenderer', { name: view.kind }))} />

  const recordId = route.kind === 'record' && !creating ? route.id : undefined
  // Remount when the view, model or record changes so no state leaks between screens.
  return <View key={`${app.app}/${model.key}/${view.key}/${recordId ?? (creating ? 'new' : '')}`} app={app} model={model} view={view} recordId={recordId} />
}
