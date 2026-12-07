import { createContext, useContext, useMemo, type ComponentType, type ReactNode } from 'react'
import type { Rec } from '../api'
import type { AppMeta, FieldDef, ModelDef, ViewDef } from '../meta/types'

// ---- extension points ---------------------------------------------------------------------

/** Editor for one field value. Replace per field, per named widget or per field type. */
export interface WidgetProps {
  name: string
  def: FieldDef
  model: ModelDef
  value: unknown
  onChange(value: unknown): void
  onBlur?(): void
  id?: string
  disabled?: boolean
  readOnly?: boolean
  invalid?: boolean
  /** All current form values (for widgets that depend on sibling fields). */
  values: Record<string, unknown>
}
export type Widget = ComponentType<WidgetProps>

/** Read-only display of one field value (table cells, kanban cards, read-only forms). */
export interface CellProps {
  name: string
  def: FieldDef
  model: ModelDef
  value: unknown
  record: Rec
}
export type Cell = ComponentType<CellProps>

/** A whole view (list, form, kanban or your own kind). */
export interface ViewProps<V extends ViewDef = ViewDef> {
  app: AppMeta
  model: ModelDef
  view: V
  /** Record id for form views: `undefined` = create a new record. */
  recordId?: string
}
export type ViewRenderer = ComponentType<ViewProps>

/** A free-form page at `#/{app}/p/{path}`. */
export interface PageProps {
  app: AppMeta
  path: string
}
export type Page = ComponentType<PageProps>

export interface Registry {
  /** Keys: `app.model.field` | widget name | `type:<fieldtype>`. */
  widgets: Record<string, Widget>
  /** Keys: `app.model.field` | cell name | `type:<fieldtype>`. */
  cells: Record<string, Cell>
  /** Keys: `view.renderer` name | `app.viewKey` | `kind:<kind>`. */
  views: Record<string, ViewRenderer>
  /** Keys: `app/path`. */
  pages: Record<string, Page>
}

export type RegistryOverrides = Partial<Registry>

export function mergeRegistry(base: Registry, ...more: Array<RegistryOverrides | undefined>): Registry {
  const out: Registry = { widgets: { ...base.widgets }, cells: { ...base.cells }, views: { ...base.views }, pages: { ...base.pages } }
  for (const m of more) {
    if (!m) continue
    Object.assign(out.widgets, m.widgets)
    Object.assign(out.cells, m.cells)
    Object.assign(out.views, m.views)
    Object.assign(out.pages, m.pages)
  }
  return out
}

const Ctx = createContext<Registry | null>(null)

export function RegistryProvider({ registry, children }: { registry: Registry; children: ReactNode }) {
  const v = useMemo(() => registry, [registry])
  return <Ctx.Provider value={v}>{children}</Ctx.Provider>
}

export function useRegistry(): Registry {
  const v = useContext(Ctx)
  if (!v) throw new Error('useRegistry must be used inside <RegistryProvider>')
  return v
}

// ---- lookup (most specific wins) ----------------------------------------------------------

export function pickWidget(reg: Registry, model: ModelDef, name: string, def: FieldDef, widgetName?: string): Widget {
  return (
    reg.widgets[`${model.app}.${model.key}.${name}`] ??
    (widgetName ? reg.widgets[widgetName] : undefined) ??
    (def.widget ? reg.widgets[def.widget] : undefined) ??
    reg.widgets[`type:${def.type}`] ??
    reg.widgets['type:string']
  )
}

export function pickCell(reg: Registry, model: ModelDef, name: string, def: FieldDef, cellName?: string): Cell {
  return (
    reg.cells[`${model.app}.${model.key}.${name}`] ??
    (cellName ? reg.cells[cellName] : undefined) ??
    reg.cells[`type:${def.type}`] ??
    reg.cells['type:string']
  )
}

export function pickView(reg: Registry, appName: string, view: ViewDef): ViewRenderer | undefined {
  return (view.renderer ? reg.views[view.renderer] : undefined) ?? reg.views[`${appName}.${view.key}`] ?? reg.views[`kind:${view.kind}`]
}
