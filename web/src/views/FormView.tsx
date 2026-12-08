import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react'
import { ApiError, useApi, type Rec } from '../api'
import { href, navigate } from '../app/router'
import { Button, ConfirmDialog, ErrorState, Field, Form, FormGrid, FormSection, Icon, Loading, errorMessage, useToast } from '../components'
import { useI18n } from '../i18n'
import { asFieldRef } from '../meta/normalize'
import type { FormFieldRef, FormSectionDef, FormViewDef, ModelDef } from '../meta/types'
import { pickWidget, useRegistry, type ViewProps } from '../registry/context'
import { defaultValue, fieldLabel, sameValue, toFormValue, toPayloadValue, validateValue, type Values } from './fields'
import { etag } from './query'
import { PageHead, formViewParam, modelName } from './shared'

function sectionsOf(view: FormViewDef, all: string[]): FormSectionDef[] {
  if (view.sections && view.sections.length > 0) return view.sections
  return [{ fields: view.fields ?? all, columns: 2 }]
}

/** `#/app/model/new?field=value` pre-fills those fields of a new record (the calendar uses it for the clicked day). */
function prefillFromHash(model: ModelDef, base: Values): Values {
  const q = location.hash.split('?')[1]
  if (!q) return base
  const out = { ...base }
  for (const [k, val] of new URLSearchParams(q)) {
    const d = model.fields[k]
    if (k !== 'view' && d && !d.readonly) out[k] = toFormValue(d, val)
  }
  return out
}

export function FormView({ app, model, view: v, recordId }: ViewProps) {
  const view = v as FormViewDef
  const i18n = useI18n()
  const { t, tr } = i18n
  const api = useApi()
  const reg = useRegistry()
  const toast = useToast()
  const creating = recordId === undefined

  const sections = useMemo(() => sectionsOf(view, Object.keys(model.fields)), [view, model]) // eslint-disable-line react-hooks/exhaustive-deps
  const laid = useMemo(() => sections.flatMap((s) => s.fields.map(asFieldRef)).filter((f) => model.fields[f.field]), [sections, model])

  const blank = useCallback((): Values => {
    const out: Values = {}
    for (const [k, d] of Object.entries(model.fields)) out[k] = toFormValue(d, defaultValue(d))
    return creating ? prefillFromHash(model, out) : out
  }, [model, creating])

  const [rec, setRec] = useState<Rec | null>(null)
  const [values, setValues] = useState<Values>(blank)
  const [errors, setErrors] = useState<Record<string, string>>({})
  const [formError, setFormError] = useState<string | null>(null)
  const [conflict, setConflict] = useState(false)
  const [loading, setLoading] = useState(!creating)
  const [loadError, setLoadError] = useState<unknown>(null)
  const [saving, setSaving] = useState(false)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const [nonce, setNonce] = useState(0)
  const idemKey = useRef<string>(crypto.randomUUID())

  const baseline = useMemo<Values>(() => {
    if (!rec) return blank()
    const out: Values = {}
    for (const [k, d] of Object.entries(model.fields)) out[k] = toFormValue(d, rec[k])
    return out
  }, [rec, model, blank])

  // Load (or reload) the record being edited.
  useEffect(() => {
    if (creating) {
      setRec(null)
      setValues(blank())
      setLoading(false)
      return
    }
    const ctl = new AbortController()
    setLoading(true)
    setLoadError(null)
    api
      .getRecord({ path: { app: app.app, model: model.key, id: recordId } }, { signal: ctl.signal })
      .then((r) => {
        setRec(r)
        const next: Values = {}
        for (const [k, d] of Object.entries(model.fields)) next[k] = toFormValue(d, r[k])
        setValues(next)
        setErrors({})
        setFormError(null)
        setConflict(false)
        setLoading(false)
      })
      .catch((e) => {
        if (ctl.signal.aborted) return
        setLoadError(e)
        setLoading(false)
      })
    return () => ctl.abort()
  }, [api, app.app, model, recordId, creating, blank, nonce])

  const dirty = useMemo(() => Object.keys(model.fields).some((k) => !sameValue(values[k], baseline[k])), [values, baseline, model])

  useEffect(() => {
    if (!dirty) return
    const h = (e: BeforeUnloadEvent) => e.preventDefault()
    window.addEventListener('beforeunload', h)
    return () => window.removeEventListener('beforeunload', h)
  }, [dirty])

  const listHref = href.model(app.app, model.key)

  function setValue(name: string, val: unknown) {
    setValues((s) => ({ ...s, [name]: val }))
    if (errors[name]) setErrors((e) => ({ ...e, [name]: '' }))
  }

  function validate(): Record<string, string> {
    const out: Record<string, string> = {}
    for (const f of laid) {
      const def = model.fields[f.field]
      if (f.readonly || def.readonly) continue
      const p = validateValue(def, values[f.field])
      if (p) out[f.field] = t(p.key, p.params)
    }
    return out
  }

  async function submit(e: FormEvent) {
    e.preventDefault()
    if (saving) return
    const problems = validate()
    setErrors(problems)
    setFormError(null)
    if (Object.keys(problems).length > 0) {
      setFormError(t('form.fixErrors'))
      return
    }
    // Only fields placed on the form and not read-only are sent.
    const editable = laid.filter((f) => !f.readonly && !model.fields[f.field].readonly).map((f) => f.field)
    setSaving(true)
    try {
      if (creating) {
        const body: Record<string, unknown> = {}
        for (const k of editable) {
          const val = toPayloadValue(model.fields[k], values[k])
          if (val !== null) body[k] = val
        }
        const created = await api.createRecord({ path: { app: app.app, model: model.key }, body }, { idempotencyKey: idemKey.current })
        idemKey.current = crypto.randomUUID()
        toast.success(t('form.created'))
        setRec(created)
        navigate(href.record(app.app, model.key, created.id, formViewParam(model, view.key)), { replace: true })
      } else if (rec) {
        const body: Record<string, unknown> = {}
        for (const k of editable) if (!sameValue(values[k], baseline[k])) body[k] = toPayloadValue(model.fields[k], values[k])
        if (Object.keys(body).length === 0) {
          setSaving(false)
          return
        }
        const updated = await api.updateRecord({ path: { app: app.app, model: model.key, id: rec.id }, header: { 'If-Match': etag(rec.version) }, body })
        setRec(updated)
        const next: Values = {}
        for (const [k, d] of Object.entries(model.fields)) next[k] = toFormValue(d, updated[k])
        setValues(next)
        toast.success(t('form.saved'))
      }
    } catch (err) {
      if (err instanceof ApiError && err.isConflict) {
        setConflict(true)
      } else if (err instanceof ApiError && err.errors.length > 0) {
        const fe = err.fieldErrors()
        const known: Record<string, string> = {}
        let rest = 0
        for (const [k, msg] of Object.entries(fe)) {
          if (model.fields[k]) known[k] = msg
          else rest++
        }
        setErrors(known)
        setFormError(rest > 0 || Object.keys(known).length === 0 ? err.message : t('form.fixErrors'))
      } else {
        setFormError(errorMessage(err, t))
      }
    } finally {
      setSaving(false)
    }
  }

  async function remove() {
    if (!rec) return
    setDeleting(true)
    try {
      await api.deleteRecord({ path: { app: app.app, model: model.key, id: rec.id }, header: { 'If-Match': etag(rec.version) } })
      toast.success(t('form.deleted'))
      setConfirmDelete(false)
      navigate(listHref)
    } catch (err) {
      setConfirmDelete(false)
      if (err instanceof ApiError && err.isConflict) setConflict(true)
      else toast.error(errorMessage(err, t))
    } finally {
      setDeleting(false)
    }
  }

  if (loading) return <Loading />
  if (loadError) return <ErrorState error={loadError} onRetry={() => setNonce((n) => n + 1)} />

  const name = modelName(i18n, model)
  const title = creating ? t('form.newTitle', { name }) : tr(view.title, '') || recordTitle()

  function recordTitle() {
    const d = model.display && model.fields[model.display] ? model.display : undefined
    const val = d && rec ? rec[d] : undefined
    return val !== undefined && val !== null && val !== '' ? String(val) : name
  }

  function renderField(f: FormFieldRef) {
    const def = model.fields[f.field]
    const Widget = pickWidget(reg, model, f.field, def, f.widget)
    const readOnly = f.readonly || def.readonly || undefined
    return (
      <Field
        key={f.field}
        label={fieldLabel(i18n, f.field, def, f.label)}
        hint={f.help || def.help ? tr(f.help ?? def.help) : undefined}
        error={errors[f.field] || undefined}
        required={def.required && def.type !== 'bool'}
        span={f.span}
        inline={def.type === 'bool'}
      >
        <Widget
          name={f.field}
          def={def}
          model={model}
          value={values[f.field]}
          onChange={(val) => setValue(f.field, val)}
          values={values}
          readOnly={readOnly}
          invalid={!!errors[f.field]}
        />
      </Field>
    )
  }

  return (
    <div className="sk-page">
      <PageHead title={title}>
        {dirty && <span className="sk-hint">{t('form.unsaved')}</span>}
        <Button variant="ghost" onClick={() => navigate(listHref)}>
          <Icon name="chevron-left" mirror />
          {t('common.back')}
        </Button>
      </PageHead>

      {conflict && (
        <div className="sk-error-state" role="alert">
          <Icon name="alert" size={20} />
          <p>{t('form.conflict')}</p>
          {!creating && (
            <Button variant="secondary" size="sm" onClick={() => setNonce((n) => n + 1)}>
              {t('form.reload')}
            </Button>
          )}
        </div>
      )}
      {formError && (
        <p className="sk-error" role="alert">
          {formError}
        </p>
      )}

      <Form onSubmit={submit} noValidate>
        {sections.map((s, i) => {
          const refs = s.fields.map(asFieldRef).filter((f) => model.fields[f.field])
          if (refs.length === 0) return null
          return (
            <FormSection key={i} title={s.title ? tr(s.title) : undefined}>
              <FormGrid columns={s.columns ?? 2}>{refs.map(renderField)}</FormGrid>
            </FormSection>
          )
        })}

        {rec && (
          <dl className="sk-meta" aria-label={t('form.meta')}>
            <span>
              {t('form.version')}: {i18n.num(rec.version)}
            </span>
            {rec.created_at && (
              <span>
                {t('form.createdAt')}: {i18n.fmtDateTime(rec.created_at)}
              </span>
            )}
            {rec.updated_at && (
              <span>
                {t('form.updatedAt')}: {i18n.fmtDateTime(rec.updated_at)}
              </span>
            )}
          </dl>
        )}

        <div className="sk-formbar">
          <Button type="submit" variant="primary" loading={saving} disabled={conflict || (!creating && !dirty)}>
            <Icon name="check" />
            {creating ? t('common.create') : t('common.save')}
          </Button>
          <Button type="button" variant="secondary" onClick={() => navigate(listHref)}>
            {t('common.cancel')}
          </Button>
          <span className="sk-formbar__spacer" />
          {!creating && rec && (
            <Button type="button" variant="danger" onClick={() => setConfirmDelete(true)}>
              <Icon name="trash" />
              {t('common.delete')}
            </Button>
          )}
        </div>
      </Form>

      <ConfirmDialog
        open={confirmDelete}
        title={t('form.confirmDeleteTitle')}
        body={t('form.confirmDeleteBody')}
        confirmLabel={t('common.delete')}
        danger
        busy={deleting}
        onConfirm={() => void remove()}
        onCancel={() => setConfirmDelete(false)}
      />
    </div>
  )
}
