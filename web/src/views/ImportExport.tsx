import { useRef, useState } from 'react'
import { useApi } from '../api'
import { Button, Checkbox, Dialog, Field, Icon, Select, errorMessage, useToast } from '../components'
import { useI18n } from '../i18n'
import type { AppMeta, ModelDef } from '../meta/types'
import { modelName } from './shared'

type Obj = Record<string, unknown>

function download(name: string, text: string, mime: string) {
  const url = URL.createObjectURL(new Blob([text], { type: mime }))
  const a = document.createElement('a')
  a.href = url
  a.download = name
  document.body.appendChild(a)
  a.click()
  a.remove()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

/** Downloads the records the list currently shows (same filter and sort) as CSV through `<app>.<model>.export`. */
export function ExportButton({ app, model, filter, sort }: { app: AppMeta; model: ModelDef; filter?: string; sort?: string }) {
  const { t, fmtInt } = useI18n()
  const api = useApi()
  const toast = useToast()
  const [busy, setBusy] = useState(false)

  async function run() {
    setBusy(true)
    try {
      const res = (await api.callCapability({
        path: { id: `${app.app}.${model.key}.export` },
        body: { format: 'csv', filter: filter ? JSON.parse(filter) : undefined, sort: sort ? [sort] : undefined },
      })) as Obj
      download(`${app.app}-${model.key}.csv`, String(res.data ?? ''), 'text/csv;charset=utf-8')
      const n = fmtInt(Number(res.count ?? 0))
      if (res.truncated) toast.show(t('io.exportTruncated', { n }), 'info')
      else toast.success(t('io.exported', { n }))
    } catch (e) {
      toast.error(errorMessage(e, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Button variant="ghost" loading={busy} onClick={() => void run()} title={t('io.export')}>
      <Icon name="download" />
      {t('io.export')}
    </Button>
  )
}

interface RowError {
  row?: number
  code?: string
  message?: string
}

interface ImportResult {
  dry_run?: boolean
  total?: number
  created?: number
  updated?: number
  failed?: number
  skipped?: number
  errors?: RowError[]
  errors_truncated?: boolean
}

function formatOf(file: File): 'csv' | 'json' {
  return file.name.toLowerCase().endsWith('.json') || file.type === 'application/json' ? 'json' : 'csv'
}

/** Import dialog: pick a CSV/JSON file, optionally check it first (dry run), then load it through `<app>.<model>.import`. */
export function ImportButton({ app, model, onDone }: { app: AppMeta; model: ModelDef; onDone(): void }) {
  const i18n = useI18n()
  const { t, fmtInt } = i18n
  const api = useApi()
  const toast = useToast()
  const input = useRef<HTMLInputElement>(null)
  const [open, setOpen] = useState(false)
  const [file, setFile] = useState<File | null>(null)
  const [mode, setMode] = useState<'create' | 'upsert'>('create')
  const [key, setKey] = useState<string | null>(null)
  const [dryRun, setDryRun] = useState(true)
  const [onError, setOnError] = useState<'skip' | 'stop'>('skip')
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<ImportResult | null>(null)
  const [error, setError] = useState<string | null>(null)

  const keyOptions = [{ value: 'id', label: 'id' }, ...Object.keys(model.fields).map((f) => ({ value: f, label: f }))]

  function close() {
    setOpen(false)
    setFile(null)
    setResult(null)
    setError(null)
    setDryRun(true)
  }

  async function run() {
    if (!file) {
      setError(t('io.noFile'))
      return
    }
    setBusy(true)
    setError(null)
    try {
      const data = await file.text()
      const res = (await api.callCapability({
        path: { id: `${app.app}.${model.key}.import` },
        body: { format: formatOf(file), data, mode, key: mode === 'upsert' ? (key ?? 'id') : undefined, dry_run: dryRun, on_error: onError },
      })) as ImportResult
      setResult(res)
      if (!res.dry_run && ((res.created ?? 0) > 0 || (res.updated ?? 0) > 0)) {
        toast.success(t('io.imported', { created: fmtInt(res.created ?? 0), updated: fmtInt(res.updated ?? 0) }))
        onDone()
      }
    } catch (e) {
      setError(errorMessage(e, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      <Button variant="ghost" onClick={() => setOpen(true)} title={t('io.import')}>
        <Icon name="upload" />
        {t('io.import')}
      </Button>
      <Dialog
        open={open}
        onClose={close}
        title={t('io.importTitle', { name: modelName(i18n, model, true) })}
        footer={
          <>
            <Button variant="ghost" onClick={close}>
              {t('common.close')}
            </Button>
            <Button variant="primary" loading={busy} onClick={() => void run()}>
              {dryRun ? t('io.check') : t('io.run')}
            </Button>
          </>
        }
      >
        <div className="sk-stack">
          <Field label={t('io.file')} hint={t('io.fileHint')}>
            <input
              ref={input}
              type="file"
              accept=".csv,.json,text/csv,application/json"
              className="sk-input"
              onChange={(e) => {
                setFile(e.target.files?.[0] ?? null)
                setResult(null)
                setError(null)
              }}
            />
          </Field>
          <Field label={t('io.mode')}>
            <Select
              placeholder={false}
              options={[
                { value: 'create', label: t('io.modeCreate') },
                { value: 'upsert', label: t('io.modeUpsert') },
              ]}
              value={mode}
              onChange={(v) => setMode(v === 'upsert' ? 'upsert' : 'create')}
            />
          </Field>
          {mode === 'upsert' && (
            <Field label={t('io.key')}>
              <Select placeholder={false} options={keyOptions} value={key ?? 'id'} onChange={(v) => setKey(v)} />
            </Field>
          )}
          <Field label={t('io.onError')}>
            <Select
              placeholder={false}
              options={[
                { value: 'skip', label: t('io.skip') },
                { value: 'stop', label: t('io.stop') },
              ]}
              value={onError}
              onChange={(v) => setOnError(v === 'stop' ? 'stop' : 'skip')}
            />
          </Field>
          <Field label={t('io.dryRun')} inline>
            <Checkbox checked={dryRun} onChange={setDryRun} />
          </Field>
          {error && (
            <p role="alert" className="sk-error">
              {error}
            </p>
          )}
          {result && <ImportReport result={result} />}
        </div>
      </Dialog>
    </>
  )
}

function ImportReport({ result: r }: { result: ImportResult }) {
  const { t, fmtInt } = useI18n()
  const errors = r.errors ?? []
  return (
    <div className="sk-io-result" role="status">
      <strong>{r.dry_run ? t('io.dryResult') : t('io.result')}</strong>
      <p>
        {t('io.counts', {
          total: fmtInt(r.total ?? 0),
          created: fmtInt(r.created ?? 0),
          updated: fmtInt(r.updated ?? 0),
          failed: fmtInt(r.failed ?? 0),
        })}
      </p>
      {errors.length > 0 && (
        <>
          <strong>{t('io.errors')}</strong>
          <ul className="sk-io-errors">
            {errors.map((e, i) => (
              <li key={i}>
                {t('io.row', { n: fmtInt(e.row ?? 0) })}: {e.message ?? e.code ?? ''}
              </li>
            ))}
          </ul>
          {r.errors_truncated && <p className="sk-cell-muted">{t('io.errorsMore')}</p>}
        </>
      )}
    </div>
  )
}
