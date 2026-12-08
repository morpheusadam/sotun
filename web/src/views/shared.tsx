import type { ReactNode } from 'react'
import { useI18n, type I18n } from '../i18n'
import { href } from '../app/router'
import { defaultViewKey, viewsOfModel } from '../meta/normalize'
import { humanize, type AppMeta, type FieldDef, type ModelDef, type ViewDef } from '../meta/types'
import { Icon, type IconName } from '../components'
import { cx } from '../lib/cx'

/** Columns that exist on every record besides the model's own fields. */
export const SYSTEM_FIELDS: Record<string, FieldDef> = {
  id: { type: 'string', label: 'ID' },
  version: { type: 'int', label: 'Version' },
  created_at: { type: 'datetime', label: 'Created' },
  updated_at: { type: 'datetime', label: 'Updated' },
}

export function fieldDefOf(model: ModelDef, name: string): FieldDef | undefined {
  return model.fields[name] ?? SYSTEM_FIELDS[name]
}

export function modelName(i: I18n, model: ModelDef, plural = false): string {
  return i.tr(plural ? (model.title_plural ?? model.title) : (model.title ?? model.title_plural), humanize(model.key))
}

/** `?view=` value for a link to a form view: omitted when it is the model's default form. */
export function formViewParam(model: ModelDef, key: string | undefined): string | undefined {
  return key && key !== defaultViewKey(model.key, 'form') ? key : undefined
}

const KIND_ICON: Record<string, IconName> = { list: 'list', kanban: 'kanban', form: 'form', calendar: 'calendar' }

/** Tabs that switch between the list-like views (list, kanban) of a model. */
export function ViewTabs({ app, model, current }: { app: AppMeta; model: ModelDef; current: string }) {
  const i18n = useI18n()
  const views = viewsOfModel(app, model.key).filter((v) => v.kind !== 'form')
  if (views.length < 2) return null
  return (
    <nav className="sk-tabs" aria-label={i18n.t('list.views')}>
      {views.map((v) => (
        <a
          key={v.key}
          className={cx('sk-tab', v.key === current && 'is-active')}
          aria-current={v.key === current ? 'page' : undefined}
          href={href.model(app.app, model.key, v.key === defaultViewKey(model.key, 'list') ? undefined : v.key)}
        >
          <Icon name={KIND_ICON[v.kind] ?? 'list'} size={15} />
          {viewTitle(i18n, v)}
        </a>
      ))}
    </nav>
  )
}

export function viewTitle(i: I18n, v: ViewDef): string {
  return i.tr(v.title, i.t(`view.${v.kind}`))
}

export function PageHead({ title, children }: { title: ReactNode; children?: ReactNode }) {
  return (
    <div className="sk-page__head">
      <h1 className="sk-page__title">{title}</h1>
      {children}
    </div>
  )
}
