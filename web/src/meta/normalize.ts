import type {
  AppDef,
  AppMeta,
  EnumValue,
  FormFieldRef,
  FormViewDef,
  KanbanViewDef,
  ListViewDef,
  MetaIndex,
  MetaResponse,
  ModelDef,
  ViewDef,
} from './types'

/** Turn the server payload into a keyed index and synthesize default views for every model. */
export function normalizeMeta(meta: MetaResponse): MetaIndex {
  const out: MetaIndex = {}
  for (const a of meta.apps) out[a.app] = normalizeApp(a)
  return out
}

function normalizeApp(a: AppDef): AppMeta {
  const models: Record<string, ModelDef> = {}
  for (const [key, m] of Object.entries(a.models)) models[key] = { ...m, key, app: a.app }

  const views: Record<string, ViewDef> = {}
  for (const m of Object.values(models)) {
    for (const v of synthesizeViews(m)) views[v.key] = v
  }
  for (const [key, v] of Object.entries(a.views ?? {})) views[key] = { ...v, key, model: v.model ?? key.split('.')[0] } as ViewDef

  const nav = a.nav ?? Object.keys(models).map((model) => ({ model }))
  return { app: a.app, version: a.version, title: a.title, models, views, workflows: a.workflows ?? {}, reports: a.reports ?? [], nav }
}

export const defaultViewKey = (model: string, kind: ViewDef['kind']) => `${model}.${kind}`

/** Fields rendered by default: everything except json/file blobs in lists. */
function listableFields(m: ModelDef): string[] {
  return Object.entries(m.fields)
    .filter(([, f]) => f.type !== 'json' && f.type !== 'file' && f.type !== 'text')
    .map(([k]) => k)
}

export function synthesizeViews(m: ModelDef): ViewDef[] {
  const cols = listableFields(m).slice(0, 7)
  const list: ListViewDef = {
    key: defaultViewKey(m.key, 'list'),
    model: m.key,
    kind: 'list',
    columns: cols,
    search: true,
    filters: Object.entries(m.fields)
      .filter(([, f]) => f.type === 'enum' || f.type === 'bool')
      .map(([k]) => k)
      .slice(0, 3),
    open: defaultViewKey(m.key, 'form'),
  }
  const form: FormViewDef = {
    key: defaultViewKey(m.key, 'form'),
    model: m.key,
    kind: 'form',
    fields: Object.keys(m.fields),
  }
  const views: ViewDef[] = [list, form]
  const grp = Object.entries(m.fields).find(([, f]) => f.type === 'enum')
  if (grp) {
    const k: KanbanViewDef = {
      key: defaultViewKey(m.key, 'kanban'),
      model: m.key,
      kind: 'kanban',
      group_by: grp[0],
      card: { title: m.display ?? firstStringField(m), fields: cols.filter((c) => c !== grp[0] && c !== (m.display ?? '')).slice(0, 3) },
      open: defaultViewKey(m.key, 'form'),
    }
    views.push(k)
  }
  return views
}

function firstStringField(m: ModelDef): string | undefined {
  return Object.entries(m.fields).find(([, f]) => f.type === 'string')?.[0]
}

export function enumValueOf(v: EnumValue): string {
  return typeof v === 'string' ? v : v.value
}

export function asFieldRef(f: string | FormFieldRef): FormFieldRef {
  return typeof f === 'string' ? { field: f } : f
}

export function viewsOfModel(app: AppMeta, model: string): ViewDef[] {
  return Object.values(app.views).filter((v) => v.model === model)
}

/** Resolve the field used as a record's label. */
export function displayField(m: ModelDef): string | undefined {
  if (m.display && m.fields[m.display]) return m.display
  return firstStringField(m)
}
