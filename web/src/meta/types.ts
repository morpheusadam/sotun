// Shapes of the app/model/view metadata the server delivers as JSON (GET /api/v1/t/{slug}/meta).
// Models mirror models/*.yaml, views mirror views/*.yaml (see docs/ui-kit.md).
import type { I18nText } from '../i18n'

export type FieldType =
  | 'string'
  | 'text'
  | 'int'
  | 'decimal'
  | 'money'
  | 'bool'
  | 'date'
  | 'datetime'
  | 'enum'
  | 'ref'
  | 'email'
  | 'phone'
  | 'url'
  | 'json'
  | 'file'

export type EnumValue = string | { value: string; label?: I18nText; color?: string }

export interface FieldDef {
  type: FieldType
  label?: I18nText
  help?: I18nText
  required?: boolean
  readonly?: boolean
  max?: number
  min?: number | string
  scale?: number
  values?: EnumValue[]
  default?: unknown
  /** `app.model` target of a ref field. */
  to?: string
  /** ISO 4217 code shown next to money amounts. */
  currency?: string
  /** Name of a registered widget that replaces the default one for this field. */
  widget?: string
}

export interface ModelDef {
  key: string
  app: string
  title?: I18nText
  title_plural?: I18nText
  display?: string
  archive?: boolean
  fields: Record<string, FieldDef>
}

// ---- views --------------------------------------------------------------------------------

export interface ColumnDef {
  field: string
  label?: I18nText
  width?: string
  align?: 'start' | 'center' | 'end'
  /** Registered cell renderer name. */
  cell?: string
  sortable?: boolean
}

export interface SortSpec {
  field: string
  dir?: 'asc' | 'desc'
}

interface ViewBase {
  key: string
  model: string
  title?: I18nText
  /** Registered renderer name that replaces the default for this view. */
  renderer?: string
}

export interface ListViewDef extends ViewBase {
  kind: 'list'
  columns?: Array<string | ColumnDef>
  sort?: SortSpec[]
  /** `true` = server-side text search `q`; array = names of searched fields (informational). */
  search?: boolean | string[]
  /** Fields shown as quick filters (enum, bool, ref). */
  filters?: string[]
  page_size?: number
  /** View key opened when a row is clicked (default: the model's form view). */
  open?: string
}

export interface FormFieldRef {
  field: string
  label?: I18nText
  help?: I18nText
  widget?: string
  readonly?: boolean
  /** Grid columns spanned inside the section (1..columns). */
  span?: number
}

export interface FormSectionDef {
  title?: I18nText
  columns?: number
  fields: Array<string | FormFieldRef>
}

export interface FormViewDef extends ViewBase {
  kind: 'form'
  /** Either `sections` or a flat `fields` list. */
  sections?: FormSectionDef[]
  fields?: Array<string | FormFieldRef>
}

export interface KanbanViewDef extends ViewBase {
  kind: 'kanban'
  /** Enum (or bool) field whose values are the columns. */
  group_by: string
  /** Optional explicit column order / subset (enum values). */
  columns?: string[]
  card?: {
    title?: string
    subtitle?: string
    fields?: string[]
  }
  page_size?: number
  /** Form view opened when a card is clicked. */
  open?: string
}

export interface CalendarViewDef extends ViewBase {
  kind: 'calendar'
  /** Date or datetime field the events sit on. */
  date: string
  title_field?: string
  columns?: string[]
  /** Form view opened when an event is clicked. */
  open?: string
}

export type ViewDef = ListViewDef | FormViewDef | KanbanViewDef | CalendarViewDef
export type ViewKind = ViewDef['kind']
type ViewInput = ViewDef extends infer V ? (V extends unknown ? Omit<V, 'key' | 'model'> & { key?: string; model?: string } : never) : never

export interface AppDef {
  app: string
  version?: string
  title?: I18nText
  /** Optional sidebar order / grouping. */
  nav?: Array<{ model?: string; view?: string; page?: string; title?: I18nText }>
  models: Record<string, Omit<ModelDef, 'key' | 'app'> & Partial<Pick<ModelDef, 'key' | 'app'>>>
  /** Keyed by view key (`model.name`); `key` and `model` may be left out and are derived from the map key. */
  views?: Record<string, ViewInput>
  /** Workflows keyed by model; a state field with a workflow changes only through its transitions. */
  workflows?: Record<string, WorkflowMeta>
  /** Reports of the app; each is a capability `<app>.report.<key>`. */
  reports?: ReportMeta[]
}

export interface ReportMeasure {
  name: string
  op: string
  field?: string | null
  title?: I18nText
}

export interface ReportMeta {
  key: string
  model: string
  title?: I18nText
  capability: string
  /** Group columns: `column` is the key in each output row. */
  groups: Array<{ column: string; field: string }>
  measures: ReportMeasure[]
  totals?: boolean
}

/** One transition of a model's workflow; `capability` is what the UI calls (`<app>.<model>.<name>`). */
export interface WorkflowTransition {
  name: string
  title?: I18nText
  from: string[]
  to: string
  capability: string
  accept?: string[]
}

export interface WorkflowMeta {
  /** The (read-only) state field the workflow drives. */
  field: string
  title?: I18nText
  final?: string[]
  transitions: WorkflowTransition[]
}

export interface MetaResponse {
  apps: AppDef[]
}

/** Metadata after normalization (keys filled in, default views synthesized). */
export interface AppMeta {
  app: string
  version?: string
  title?: I18nText
  models: Record<string, ModelDef>
  views: Record<string, ViewDef>
  workflows: Record<string, WorkflowMeta>
  reports: ReportMeta[]
  nav: Array<{ model?: string; view?: string; page?: string; title?: I18nText }>
}

export type MetaIndex = Record<string, AppMeta>

export function humanize(name: string): string {
  return name
    .replace(/_/g, ' ')
    .replace(/^./, (c) => c.toUpperCase())
}
