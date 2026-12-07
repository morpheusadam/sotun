import { Badge, Icon } from '../components'
import { useI18n } from '../i18n'
import { enumOption } from '../views/fields'
import { useRefOptions } from '../views/refs'
import type { Cell, CellProps } from './context'

const empty = (v: unknown) => v === null || v === undefined || v === ''
const Dash = () => <span className="sk-cell-muted">—</span>

function TextCell({ value }: CellProps) {
  return empty(value) ? <Dash /> : <span>{String(value)}</span>
}

function LongTextCell({ value }: CellProps) {
  return empty(value) ? <Dash /> : <span className="sk-clamp">{String(value)}</span>
}

function EmailCell({ value }: CellProps) {
  return empty(value) ? <Dash /> : <a href={`mailto:${String(value)}`} dir="ltr" onClick={(e) => e.stopPropagation()}>{String(value)}</a>
}

function PhoneCell({ value }: CellProps) {
  return empty(value) ? <Dash /> : <a href={`tel:${String(value)}`} dir="ltr" onClick={(e) => e.stopPropagation()}>{String(value)}</a>
}

function UrlCell({ value }: CellProps) {
  return empty(value) ? (
    <Dash />
  ) : (
    <a href={String(value)} target="_blank" rel="noreferrer noopener" dir="ltr" onClick={(e) => e.stopPropagation()}>
      {String(value).replace(/^https?:\/\//, '')}
    </a>
  )
}

function IntCell({ value }: CellProps) {
  const { fmtInt } = useI18n()
  return typeof value === 'number' ? <span className="sk-cell-num">{fmtInt(value)}</span> : <Dash />
}

function DecimalCell({ value, def }: CellProps) {
  const { fmtDecimal } = useI18n()
  return empty(value) ? <Dash /> : <span className="sk-cell-num">{fmtDecimal(String(value), def.scale)}</span>
}

function MoneyCell({ value, def }: CellProps) {
  const { fmtDecimal } = useI18n()
  if (empty(value)) return <Dash />
  return (
    <span className="sk-cell-num">
      {fmtDecimal(String(value), def.scale ?? 2)}
      {def.currency && <span className="sk-cell-muted"> {def.currency}</span>}
    </span>
  )
}

function BoolCell({ value }: CellProps) {
  const { t } = useI18n()
  return value === true ? <Icon name="check" size={16} aria-label={t('common.yes')} role="img" /> : <span className="sk-cell-muted">—</span>
}

function DateCell({ value }: CellProps) {
  const { fmtDate } = useI18n()
  return empty(value) ? <Dash /> : <span className="sk-cell-num">{fmtDate(String(value))}</span>
}

function DateTimeCell({ value }: CellProps) {
  const { fmtDateTime } = useI18n()
  return empty(value) ? <Dash /> : <span className="sk-cell-num">{fmtDateTime(String(value))}</span>
}

function EnumCell({ value, def }: CellProps) {
  const i18n = useI18n()
  const o = enumOption(i18n, def, value)
  return o ? <Badge color={o.color}>{o.label}</Badge> : <Dash />
}

function RefCell({ value, def }: CellProps) {
  const { options } = useRefOptions(def.to)
  if (empty(value)) return <Dash />
  const id = String(value)
  const hit = options.find((o) => o.id === id)
  return <span>{hit ? hit.label : id.slice(0, 8)}</span>
}

function JsonCell({ value }: CellProps) {
  if (empty(value)) return <Dash />
  return (
    <code className="sk-clamp" dir="ltr">
      {JSON.stringify(value)}
    </code>
  )
}

export const defaultCells: Record<string, Cell> = {
  'type:string': TextCell,
  'type:text': LongTextCell,
  'type:email': EmailCell,
  'type:phone': PhoneCell,
  'type:url': UrlCell,
  'type:int': IntCell,
  'type:decimal': DecimalCell,
  'type:money': MoneyCell,
  'type:bool': BoolCell,
  'type:date': DateCell,
  'type:datetime': DateTimeCell,
  'type:enum': EnumCell,
  'type:ref': RefCell,
  'type:json': JsonCell,
  'type:file': TextCell,
}
