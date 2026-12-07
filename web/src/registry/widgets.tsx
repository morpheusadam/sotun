import { Checkbox, DateInput, DateTimeInput, DecimalInput, MoneyInput, Select, TextArea, TextInput } from '../components'
import { useI18n } from '../i18n'
import { useRefOptions } from '../views/refs'
import { enumOptions } from '../views/fields'
import type { Widget, WidgetProps } from './context'

const str = (v: unknown): string => (v === null || v === undefined ? '' : String(v))

function TextWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def, name }: WidgetProps) {
  const type = def.type === 'email' ? 'email' : def.type === 'url' ? 'url' : def.type === 'phone' ? 'tel' : 'text'
  return (
    <TextInput
      id={id}
      type={type}
      dir={type === 'text' ? undefined : 'ltr'}
      name={name}
      value={str(value)}
      maxLength={def.max}
      disabled={disabled}
      readOnly={readOnly}
      invalid={invalid}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onBlur}
    />
  )
}

function TextAreaWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def, name }: WidgetProps) {
  return (
    <TextArea
      id={id}
      name={name}
      value={str(value)}
      maxLength={def.max}
      disabled={disabled}
      readOnly={readOnly}
      invalid={invalid}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onBlur}
    />
  )
}

function JsonWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, name }: WidgetProps) {
  return (
    <TextArea
      id={id}
      name={name}
      dir="ltr"
      spellCheck={false}
      className="sk-json"
      value={str(value)}
      disabled={disabled}
      readOnly={readOnly}
      invalid={invalid}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onBlur}
    />
  )
}

function IntWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def }: WidgetProps) {
  return (
    <DecimalInput
      id={id}
      scale={0}
      allowNegative={typeof def.min !== 'number' || def.min < 0}
      value={value === null || value === undefined ? null : String(value)}
      onChange={(v) => onChange(v === null || v === '-' ? null : Number(v))}
      disabled={disabled}
      readOnly={readOnly}
      invalid={invalid}
      onBlur={onBlur}
    />
  )
}

function DecimalWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def }: WidgetProps) {
  return (
    <DecimalInput
      id={id}
      scale={def.scale}
      value={value === null || value === undefined ? null : String(value)}
      onChange={onChange}
      disabled={disabled}
      readOnly={readOnly}
      invalid={invalid}
      onBlur={onBlur}
    />
  )
}

function MoneyWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def }: WidgetProps) {
  return (
    <MoneyInput
      id={id}
      scale={def.scale ?? 2}
      currency={def.currency}
      value={value === null || value === undefined ? null : String(value)}
      onChange={onChange}
      disabled={disabled}
      readOnly={readOnly}
      invalid={invalid}
      onBlur={onBlur}
    />
  )
}

function BoolWidget({ value, onChange, id, disabled, readOnly }: WidgetProps) {
  return <Checkbox id={id} checked={value === true} onChange={onChange} disabled={disabled || readOnly} />
}

function DateWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def }: WidgetProps) {
  return (
    <DateInput
      id={id}
      value={typeof value === 'string' ? value : null}
      onChange={onChange}
      min={typeof def.min === 'string' ? def.min : undefined}
      max={typeof def.max === 'string' ? def.max : undefined}
      disabled={disabled}
      readOnly={readOnly}
      invalid={invalid}
      onBlur={onBlur}
    />
  )
}

function DateTimeWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid }: WidgetProps) {
  return (
    <DateTimeInput id={id} value={typeof value === 'string' ? value : null} onChange={onChange} disabled={disabled} readOnly={readOnly} invalid={invalid} onBlur={onBlur} />
  )
}

function EnumWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def }: WidgetProps) {
  const i18n = useI18n()
  const options = enumOptions(i18n, def)
  // Keep an unknown stored value selectable so it is not silently dropped on save.
  if (typeof value === 'string' && value !== '' && !options.some((o) => o.value === value)) options.push({ value, label: value })
  return (
    <Select
      id={id}
      options={options}
      value={typeof value === 'string' ? value : null}
      onChange={onChange}
      placeholder={def.required ? false : undefined}
      disabled={disabled || readOnly}
      invalid={invalid}
      onBlur={onBlur}
    />
  )
}

function RefWidget({ value, onChange, onBlur, id, disabled, readOnly, invalid, def, name }: WidgetProps) {
  const { t } = useI18n()
  const { options, loading, unavailable } = useRefOptions(def.to)
  // Target not described by the metadata (e.g. users): fall back to the raw id.
  if (unavailable) {
    return (
      <TextInput
        id={id}
        name={name}
        dir="ltr"
        value={str(value)}
        disabled={disabled}
        readOnly={readOnly}
        invalid={invalid}
        title={t('field.refMissing')}
        onChange={(e) => onChange(e.target.value)}
        onBlur={onBlur}
      />
    )
  }
  const opts = options.map((o) => ({ value: o.id, label: o.label }))
  if (typeof value === 'string' && value !== '' && !opts.some((o) => o.value === value)) opts.push({ value, label: loading ? '…' : value.slice(0, 8) })
  return (
    <Select
      id={id}
      options={opts}
      value={typeof value === 'string' ? value : null}
      onChange={onChange}
      placeholder={def.required ? false : undefined}
      disabled={disabled || readOnly}
      aria-busy={loading || undefined}
      invalid={invalid}
      onBlur={onBlur}
    />
  )
}

/** File uploads arrive with the storage milestone; until then the stored reference is shown read-only. */
function FileWidget({ value, id, invalid }: WidgetProps) {
  return <TextInput id={id} dir="ltr" value={str(value)} readOnly invalid={invalid} />
}

export const defaultWidgets: Record<string, Widget> = {
  'type:string': TextWidget,
  'type:email': TextWidget,
  'type:phone': TextWidget,
  'type:url': TextWidget,
  'type:text': TextAreaWidget,
  'type:json': JsonWidget,
  'type:int': IntWidget,
  'type:decimal': DecimalWidget,
  'type:money': MoneyWidget,
  'type:bool': BoolWidget,
  'type:date': DateWidget,
  'type:datetime': DateTimeWidget,
  'type:enum': EnumWidget,
  'type:ref': RefWidget,
  'type:file': FileWidget,
}
