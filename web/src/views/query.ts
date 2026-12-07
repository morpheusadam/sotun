import type { FieldDef, ListViewDef, ModelDef } from '../meta/types'

/** `If-Match` value for a record version (`"3"`, the same form the server sends as `ETag`). */
export const etag = (version: number): string => `"${version}"`

const TEXT_TYPES = new Set(['string', 'text', 'email', 'phone', 'url'])

/** Escape the SQL wildcards of a user typed search term. */
const BACKSLASH = String.fromCharCode(92)
const likeTerm = (q: string) => `%${[...q].map((c) => (c === BACKSLASH || c === '%' || c === '_' ? BACKSLASH + c : c)).join('')}%`

/** Fields a text search looks at: the view's `search` list, else every text-like field. */
function searchFields(model: ModelDef, view: Pick<ListViewDef, 'search'>): string[] {
  const named = Array.isArray(view.search) ? view.search.filter((f) => model.fields[f]) : []
  if (named.length > 0) return named
  return Object.entries(model.fields)
    .filter(([, d]) => TEXT_TYPES.has(d.type))
    .map(([k]) => k)
}

function filterValue(def: FieldDef | undefined, raw: string): unknown {
  return def?.type === 'bool' ? raw === 'true' : raw
}

/**
 * The `filter` query parameter (JSON, see the filter language in docs/definition-reference.md):
 * quick filters are AND-ed equalities, the search term is an OR of `ilike` over the text fields.
 */
export function buildFilter(
  model: ModelDef,
  view: Pick<ListViewDef, 'search'>,
  q: string,
  quick: Record<string, string>,
  extra: unknown[] = [],
): string | undefined {
  const all: unknown[] = [...extra]
  for (const [k, val] of Object.entries(quick)) if (val !== '') all.push({ field: k, op: 'eq', value: filterValue(model.fields[k], val) })
  if (q !== '' && view.search !== false) {
    const fields = searchFields(model, view)
    if (fields.length > 0) all.push({ or: fields.map((f) => ({ field: f, op: 'ilike', value: likeTerm(q) })) })
  }
  if (all.length === 0) return undefined
  return JSON.stringify(all.length === 1 ? all[0] : { and: all })
}
