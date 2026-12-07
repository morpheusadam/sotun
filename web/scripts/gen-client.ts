// Generates a typed TypeScript API client from an OpenAPI 3.1 document.
//
//   node scripts/gen-client.ts                         # openapi.json -> src/api/generated.ts
//   node scripts/gen-client.ts --in path/to/spec.json
//   node scripts/gen-client.ts --url http://127.0.0.1:8700/api/openapi.json
//   node scripts/gen-client.ts --out src/api/generated.ts
//
// The spec is the one the server serves (`sotun gen openapi -o web/openapi.json`, or GET
// /api/openapi.json). It has one set of REST operations per model; the client does not: they are
// collapsed into generic record operations (`listRecords`, `getRecord`, ... take `{ app, model }`)
// and one `callCapability` for every other capability (workflow transitions, reports, import).
// The workspace slug is never an argument: the transport fills `{slug}` from the signed-in session.
//
// Erasable TypeScript only (no enums / namespaces) so Node can run it directly (type stripping).
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import process from 'node:process'

type Json = null | boolean | number | string | Json[] | { [k: string]: Json }
interface Schema {
  $ref?: string
  type?: string | string[]
  format?: string
  enum?: Json[]
  const?: Json
  description?: string
  properties?: Record<string, Schema>
  required?: string[]
  additionalProperties?: boolean | Schema
  items?: Schema
  oneOf?: Schema[]
  anyOf?: Schema[]
  allOf?: Schema[]
  nullable?: boolean
}
interface Parameter {
  $ref?: string
  name: string
  in: 'path' | 'query' | 'header' | 'cookie'
  required?: boolean
  style?: string
  explode?: boolean
  description?: string
  schema?: Schema
}
interface MediaType {
  schema?: Schema
}
interface Response {
  $ref?: string
  description?: string
  content?: Record<string, MediaType>
}
interface Operation {
  'x-sotun-capability'?: string
  operationId?: string
  summary?: string
  description?: string
  parameters?: Parameter[]
  requestBody?: { required?: boolean; content?: Record<string, MediaType> }
  responses?: Record<string, Response>
}
type PathItem = { parameters?: Parameter[] } & Record<string, Operation | Parameter[] | undefined>
interface Doc {
  openapi: string
  info?: { title?: string; version?: string }
  paths?: Record<string, PathItem>
  components?: { schemas?: Record<string, Schema>; parameters?: Record<string, Parameter>; responses?: Record<string, Response> }
}

const METHODS = ['get', 'post', 'put', 'patch', 'delete']

function arg(name: string): string | undefined {
  const i = process.argv.indexOf(`--${name}`)
  return i >= 0 ? process.argv[i + 1] : undefined
}

async function loadDoc(): Promise<{ doc: Doc; source: string }> {
  const url = arg('url')
  if (url) {
    const res = await fetch(url)
    if (!res.ok) throw new Error(`GET ${url} -> ${res.status}`)
    return { doc: (await res.json()) as Doc, source: url }
  }
  const file = arg('in') ?? 'openapi.json'
  return { doc: JSON.parse(readFileSync(resolve(file), 'utf8')) as Doc, source: file }
}

const RECORD_VERBS: Array<[string, string]> = [
  ['list', 'listRecords'],
  ['create', 'createRecord'],
  ['get', 'getRecord'],
  ['update', 'updateRecord'],
  ['delete', 'deleteRecord'],
  ['restore', 'restoreRecord'],
]
const TENANT_PREFIX = /^\/api\/v1\/t\/\{slug\}\/[^/]+\/[^/]+/

const pathParam = (name: string, description: string): Parameter => ({ name, in: 'path', required: true, description, schema: { type: 'string' } })

/** Replace the per-model REST/capability operations with generic ones (see the header comment). */
function collapse(doc: Doc): Doc {
  const paths: Record<string, PathItem> = {}
  const sample = new Map<string, { op: Operation; path: string; method: string }>()
  let capSample: Operation | undefined
  for (const [path, item] of Object.entries(doc.paths ?? {})) {
    let keep: PathItem | undefined
    for (const method of METHODS) {
      const op = item[method] as Operation | undefined
      if (!op || Array.isArray(op)) continue
      const cap = op['x-sotun-capability']
      if (path.includes('/cap/')) {
        if (path.includes('{slug}/cap/')) capSample ??= op
      } else if (cap) {
        const verb = cap.split('.').pop() ?? ''
        if (!sample.has(verb)) sample.set(verb, { op, path, method })
      } else {
        keep ??= {}
        keep[method] = op
      }
    }
    if (keep) paths[path] = keep
  }

  const record = (name: string, desc: string): Schema => ({ $ref: `#/components/schemas/${name}`, description: desc })
  for (const [verb, name] of RECORD_VERBS) {
    const s = sample.get(verb)
    if (!s) continue
    const path = s.path.replace(TENANT_PREFIX, '/api/v1/t/{slug}/{app}/{model}')
    const op: Operation = JSON.parse(JSON.stringify(s.op))
    op.operationId = name
    delete op['x-sotun-capability']
    op.parameters = [
      pathParam('slug', 'Workspace slug.'),
      pathParam('app', 'App key, e.g. `crm`.'),
      pathParam('model', 'Model key, e.g. `deal`.'),
      ...(op.parameters ?? []).filter((p) => p.name !== 'slug'),
    ]
    const ok = Object.keys(op.responses ?? {}).find((c) => /^2\d\d$/.test(c))
    if (ok && op.responses) op.responses[ok] = { description: op.responses[ok].description, content: { 'application/json': { schema: record(verb === 'list' ? 'RecordList' : 'RecordOut', '') } } }
    if (op.requestBody) op.requestBody = { required: op.requestBody.required, content: { 'application/json': { schema: record('RecordInput', '') } } }
    paths[path] = { ...paths[path], [s.method]: op }
  }
  if (capSample) {
    const op: Operation = JSON.parse(JSON.stringify(capSample))
    op.operationId = 'callCapability'
    delete op['x-sotun-capability']
    op.summary = 'Call any capability of the workspace (workflow transition, report, import, ...)'
    op.parameters = [pathParam('slug', 'Workspace slug.'), pathParam('id', 'Capability id, e.g. `crm.deal.win`.'), ...(op.parameters ?? []).filter((p) => p.name === 'Idempotency-Key')]
    op.requestBody = { required: false, content: { 'application/json': { schema: { type: 'object', additionalProperties: true } } } }
    op.responses = { '200': { description: 'The capability result', content: { 'application/json': { schema: { type: 'object', additionalProperties: true } } } } }
    paths['/api/v1/t/{slug}/cap/{id}'] = { post: op }
  }

  const schemas = { ...(doc.components?.schemas ?? {}) }
  schemas.RecordOut = {
    type: 'object',
    description: 'A record: system columns plus the model fields (money and decimal as strings).',
    properties: {
      id: { type: 'string', format: 'uuid' },
      version: { type: 'integer' },
      created_at: { type: 'string' },
      updated_at: { type: 'string' },
      archived_at: { type: ['string', 'null'] },
    },
    required: ['id', 'version'],
    additionalProperties: true,
  }
  schemas.RecordList = {
    type: 'object',
    properties: { items: { type: 'array', items: { $ref: '#/components/schemas/RecordOut' } }, next_cursor: { type: ['string', 'null'] } },
    required: ['items'],
  }
  schemas.RecordInput = { type: 'object', description: 'Field values by field key.', additionalProperties: true }
  return { ...doc, paths, components: { ...doc.components, schemas } }
}

function pascal(s: string): string {
  const out = s
    .replace(/[^A-Za-z0-9]+/g, ' ')
    .trim()
    .split(' ')
    .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
    .join('')
  return /^[0-9]/.test(out) ? `_${out}` : out || 'Unnamed'
}

function camel(s: string): string {
  const p = pascal(s)
  return p.charAt(0).toLowerCase() + p.slice(1)
}

const IDENT = /^[A-Za-z_$][A-Za-z0-9_$]*$/
const prop = (n: string) => (IDENT.test(n) ? n : JSON.stringify(n))

function refName(ref: string): string {
  return pascal(ref.split('/').pop() ?? ref)
}

function lit(v: Json): string {
  return JSON.stringify(v)
}

function tsType(s: Schema | undefined, indent = ''): string {
  if (!s) return 'unknown'
  if (s.$ref) return refName(s.$ref)
  if (s.const !== undefined) return lit(s.const)
  if (s.enum) return s.enum.map(lit).join(' | ') || 'never'
  if (s.allOf) return s.allOf.map((x) => tsType(x, indent)).join(' & ')
  const alt = s.oneOf ?? s.anyOf
  if (alt) return alt.map((x) => tsType(x, indent)).join(' | ')

  const types = Array.isArray(s.type) ? s.type : s.type ? [s.type] : []
  if (s.nullable && !types.includes('null')) types.push('null')
  if (types.length === 0) return s.properties ? objectType(s, indent) : 'unknown'
  return types.map((t) => single(t, s, indent)).join(' | ')
}

function single(t: string, s: Schema, indent: string): string {
  switch (t) {
    case 'string':
      return 'string'
    case 'integer':
    case 'number':
      return 'number'
    case 'boolean':
      return 'boolean'
    case 'null':
      return 'null'
    case 'array':
      return `Array<${tsType(s.items, indent)}>`
    case 'object':
      return objectType(s, indent)
    default:
      return 'unknown'
  }
}

function objectType(s: Schema, indent: string): string {
  const props = Object.entries(s.properties ?? {})
  const ap = s.additionalProperties
  if (props.length === 0) {
    if (ap && typeof ap === 'object') return `Record<string, ${tsType(ap, indent)}>`
    return ap === false ? 'Record<string, never>' : 'Record<string, unknown>'
  }
  const inner = indent + '  '
  const lines = props.map(([name, ps]) => {
    const req = s.required?.includes(name) ? '' : '?'
    const doc = ps.description ? `${inner}/** ${ps.description.replace(/\*\//g, '* /')} */\n` : ''
    return `${doc}${inner}${prop(name)}${req}: ${tsType(ps, inner)}`
  })
  if (ap === true) lines.push(`${inner}[key: string]: unknown`)
  else if (ap && typeof ap === 'object') lines.push(`${inner}[key: string]: ${tsType(ap, inner)}`)
  return `{\n${lines.join('\n')}\n${indent}}`
}

function resolveParam(doc: Doc, p: Parameter): Parameter {
  if (!p.$ref) return p
  const key = p.$ref.split('/').pop() ?? ''
  const found = doc.components?.parameters?.[key]
  if (!found) throw new Error(`Unresolved parameter ${p.$ref}`)
  return found
}

function resolveResponse(doc: Doc, r: Response): Response {
  if (!r.$ref) return r
  const key = r.$ref.split('/').pop() ?? ''
  return doc.components?.responses?.[key] ?? r
}

function jsonSchemaOf(content: Record<string, MediaType> | undefined): Schema | undefined {
  if (!content) return undefined
  const k = Object.keys(content).find((m) => m.includes('json'))
  return k ? content[k].schema : undefined
}

function opName(method: string, path: string, op: Operation): string {
  if (op.operationId) return camel(op.operationId)
  return camel(method + ' ' + path.replace(/[{}]/g, ''))
}

function group(params: Parameter[], where: string, indent: string): string | null {
  const ps = params.filter((p) => p.in === where)
  if (ps.length === 0) return null
  const allOptional = ps.every((p) => !p.required)
  const body = ps
    .map((p) => {
      const doc = p.description ? `${indent}  /** ${p.description.replace(/\*\//g, '* /')} */\n` : ''
      return `${doc}${indent}  ${prop(p.name)}${p.required ? '' : '?'}: ${tsType(p.schema, indent + '  ')}`
    })
    .join('\n')
  return `${where}${allOptional ? '?' : ''}: {\n${body}\n${indent}}`
}

async function main() {
  const loaded = await loadDoc()
  const source = loaded.source
  const doc = collapse(loaded.doc)
  if (!doc.openapi?.startsWith('3.')) throw new Error('Not an OpenAPI 3.x document')
  const out: string[] = []
  out.push(`// AUTO-GENERATED by scripts/gen-client.ts from ${source}. Do not edit; run \`pnpm gen:client\`.`)
  out.push(`// ${doc.info?.title ?? 'API'} ${doc.info?.version ?? ''}`.trimEnd())
  out.push(`import type { Operation, Transport, CallOptions } from './runtime'\n`)

  // --- schemas
  for (const [name, schema] of Object.entries(doc.components?.schemas ?? {})) {
    if (schema.description) out.push(`/** ${schema.description.replace(/\*\//g, '* /')} */`)
    const t = tsType(schema)
    out.push(t.startsWith('{') ? `export interface ${pascal(name)} ${t}\n` : `export type ${pascal(name)} = ${t}\n`)
  }

  // --- operations
  const descriptors: string[] = []
  const methods: string[] = []
  const argTypes: string[] = []
  const seen = new Set<string>()
  for (const [path, item] of Object.entries(doc.paths ?? {})) {
    const shared = (item.parameters ?? []).map((p) => resolveParam(doc, p))
    for (const method of METHODS) {
      const op = item[method] as Operation | undefined
      if (!op || Array.isArray(op)) continue
      const name = opName(method, path, op)
      if (seen.has(name)) throw new Error(`Duplicate operationId ${name}`)
      seen.add(name)
      const own = (op.parameters ?? []).map((p) => resolveParam(doc, p))
      const params = [...shared.filter((p) => !own.some((o) => o.name === p.name && o.in === p.in)), ...own].filter(
        (p) => !(p.in === 'path' && p.name === 'slug'),
      )
      const Name = pascal(name)

      // args type
      const parts: string[] = []
      for (const where of ['path', 'query', 'header']) {
        const g = group(params, where, '  ')
        if (g) parts.push(`  ${g.replace(/\n/g, '\n  ')}`)
      }
      const bodySchema = jsonSchemaOf(op.requestBody?.content)
      if (bodySchema) parts.push(`  body${op.requestBody?.required === false ? '?' : ''}: ${tsType(bodySchema, '  ')}`)
      const argsRequired = parts.some((p) => !/^ {2}(query|header)\?:/.test(p) && !/^ {2}body\?:/.test(p))
      if (parts.length > 0) argTypes.push(`${op.summary ? `/** ${op.summary} */\n` : ''}export interface ${Name}Args {\n${parts.join('\n')}\n}\n`)

      // result type
      const okCode = Object.keys(op.responses ?? {}).find((c) => /^2\d\d$/.test(c))
      const okSchema = okCode && op.responses ? jsonSchemaOf(resolveResponse(doc, op.responses[okCode]).content) : undefined
      argTypes.push(`export type ${Name}Result = ${okSchema ? tsType(okSchema) : 'void'}\n`)

      // descriptor
      const queryStyles = params
        .filter((p) => p.in === 'query' && (p.style === 'deepObject' || (p.schema?.type === 'array' && p.explode === false)))
        .map((p) => `${prop(p.name)}: ${JSON.stringify(p.style ?? 'form-csv')}`)
      descriptors.push(
        `  ${name}: { method: '${method.toUpperCase()}', path: '${path}'${queryStyles.length ? `, queryStyles: { ${queryStyles.join(', ')} }` : ''} },`,
      )
      const sig = parts.length > 0 ? `args${argsRequired ? '' : '?'}: ${Name}Args, ` : ''
      methods.push(
        `${op.summary ? `    /** ${op.summary} */\n` : ''}    ${name}: (${sig}opts?: CallOptions) => rt.call<${Name}Result>(operations.${name}, ${parts.length > 0 ? 'args' : 'undefined'}, opts),`,
      )
    }
  }

  out.push(...argTypes)
  out.push(`export const operations = {\n${descriptors.join('\n')}\n} as const satisfies Record<string, Operation>\n`)
  out.push(`export function createApi(rt: Transport) {\n  return {\n${methods.join('\n')}\n  }\n}\n`)
  out.push(`export type Api = ReturnType<typeof createApi>\n`)

  const dest = resolve(arg('out') ?? 'src/api/generated.ts')
  mkdirSync(dirname(dest), { recursive: true })
  writeFileSync(dest, out.join('\n'))
  console.log(`wrote ${dest} (${Object.keys(doc.paths ?? {}).length} paths, ${seen.size} operations)`)
}

main().catch((e: unknown) => {
  console.error(e instanceof Error ? e.message : e)
  process.exit(1)
})
