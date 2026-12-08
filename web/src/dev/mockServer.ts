// In-memory stand-in for the Sotun server, used by `?mock` so the UI can be explored
// (and screenshot-tested) without a backend. It speaks the same REST shape as the real
// server: /api/v1/t/{slug}/{app}/{model}, JSON `filter`, optimistic `If-Match`, workflow
// transitions at /cap/{id}, problem+json errors.
import type { MetaResponse } from '../meta/types'

type Row = Record<string, unknown> & { id: string; version: number; created_at: string; updated_at: string }

const META: MetaResponse = {
  apps: [
    {
      app: 'crm',
      title: { en: 'CRM', fa: 'مشتریان' },
      models: {
        company: {
          title: { en: 'Company', fa: 'شرکت' },
          title_plural: { en: 'Companies', fa: 'شرکت‌ها' },
          display: 'name',
          fields: {
            name: { type: 'string', required: true, max: 80, label: { en: 'Name', fa: 'نام' } },
            industry: {
              type: 'enum',
              label: { en: 'Industry', fa: 'صنعت' },
              values: [
                { value: 'retail', label: { en: 'Retail', fa: 'خرده‌فروشی' } },
                { value: 'software', label: { en: 'Software', fa: 'نرم‌افزار' } },
                { value: 'finance', label: { en: 'Finance', fa: 'مالی' } },
              ],
            },
            website: { type: 'url', label: { en: 'Website', fa: 'وب‌سایت' } },
            active: { type: 'bool', default: true, label: { en: 'Active', fa: 'فعال' } },
          },
        },
        contact: {
          title: { en: 'Contact', fa: 'مخاطب' },
          title_plural: { en: 'Contacts', fa: 'مخاطبان' },
          display: 'full_name',
          fields: {
            full_name: { type: 'string', required: true, label: { en: 'Full name', fa: 'نام کامل' } },
            email: { type: 'email', label: { en: 'Email', fa: 'ایمیل' } },
            phone: { type: 'phone', label: { en: 'Phone', fa: 'تلفن' } },
            company: { type: 'ref', to: 'crm.company', label: { en: 'Company', fa: 'شرکت' } },
            birth_date: { type: 'date', label: { en: 'Birth date', fa: 'تاریخ تولد' } },
          },
        },
        deal: {
          title: { en: 'Deal', fa: 'معامله' },
          title_plural: { en: 'Deals', fa: 'معاملات' },
          display: 'title',
          fields: {
            title: { type: 'string', required: true, label: { en: 'Title', fa: 'عنوان' } },
            amount: { type: 'money', currency: 'USD', scale: 2, min: '0', label: { en: 'Amount', fa: 'مبلغ' } },
            stage: {
              type: 'enum',
              required: true,
              readonly: true,
              default: 'lead',
              label: { en: 'Stage', fa: 'مرحله' },
              values: [
                { value: 'lead', label: { en: 'Lead', fa: 'سرنخ' }, color: '#6b7280' },
                { value: 'proposal', label: { en: 'Proposal', fa: 'پیشنهاد' }, color: '#2563eb' },
                { value: 'won', label: { en: 'Won', fa: 'موفق' }, color: '#16a34a' },
                { value: 'lost', label: { en: 'Lost', fa: 'ازدست‌رفته' }, color: '#dc2626' },
              ],
            },
            close_date: { type: 'date', label: { en: 'Expected close', fa: 'تاریخ پیش‌بینی' } },
            company: { type: 'ref', to: 'crm.company', label: { en: 'Company', fa: 'شرکت' } },
            notes: { type: 'text', label: { en: 'Notes', fa: 'یادداشت' } },
            quantity: { type: 'int', min: 0, label: { en: 'Seats', fa: 'تعداد' } },
            rate: { type: 'decimal', scale: 4, label: { en: 'Discount rate', fa: 'نرخ تخفیف' } },
          },
        },
      },
      workflows: {
        deal: {
          field: 'stage',
          final: ['won', 'lost'],
          transitions: [
            { name: 'propose', from: ['lead'], to: 'proposal', capability: 'crm.deal.propose' },
            { name: 'win', from: ['proposal'], to: 'won', capability: 'crm.deal.win' },
            { name: 'lose', from: ['lead', 'proposal'], to: 'lost', capability: 'crm.deal.lose' },
          ],
        },
      },
      views: {
        'deal.list': { kind: 'list', columns: ['title', 'company', 'stage', { field: 'amount', align: 'end' }, 'close_date'], filters: ['stage'], sort: [{ field: 'created_at', dir: 'desc' }] },
        'deal.kanban': { kind: 'kanban', title: { en: 'Pipeline', fa: 'خط فروش' }, group_by: 'stage', card: { title: 'title', subtitle: 'company', fields: ['amount'] } },
        'deal.calendar': { kind: 'calendar', title: { en: 'Calendar', fa: 'تقویم' }, date: 'close_date', title_field: 'title' },
        'deal.form': {
          kind: 'form',
          sections: [
            { title: { en: 'Deal', fa: 'معامله' }, fields: ['title', 'stage', 'company', { field: 'amount' }, 'close_date', 'quantity', 'rate'] },
            { title: { en: 'Notes', fa: 'یادداشت' }, columns: 1, fields: ['notes'] },
          ],
        },
      },
      reports: [
        {
          key: 'by_stage',
          model: 'deal',
          title: { en: 'Deals by stage', fa: 'معاملات به تفکیک مرحله' },
          capability: 'crm.report.by_stage',
          groups: [{ column: 'stage', field: 'stage' }],
          measures: [
            { name: 'deals', op: 'count', title: { en: 'Deals', fa: 'تعداد' } },
            { name: 'total', op: 'sum', field: 'amount', title: { en: 'Total amount', fa: 'مجموع مبلغ' } },
          ],
          totals: true,
        },
      ],
      nav: [{ model: 'deal' }, { model: 'deal', view: 'deal.kanban', title: { en: 'Pipeline', fa: 'خط فروش' } }, { model: 'company' }, { model: 'contact' }],
    },
  ],
}

const iso = (d: number) => new Date(Date.now() - d * 86_400_000).toISOString()
const uid = () => crypto.randomUUID()

function seed(): Record<string, Row[]> {
  const mk = (extra: Record<string, unknown>, d: number): Row => ({ id: uid(), version: 1, created_at: iso(d), updated_at: iso(d), ...extra })
  const companies = [
    mk({ name: 'Acme Trading', industry: 'retail', website: 'https://acme.example', active: true }, 30),
    mk({ name: 'نوین‌سافت', industry: 'software', website: 'https://novin.example', active: true }, 20),
    mk({ name: 'Delta Capital', industry: 'finance', website: null, active: false }, 10),
  ]
  const stages = ['lead', 'proposal', 'won', 'lost']
  const deals: Row[] = Array.from({ length: 28 }, (_, i) =>
    mk(
      {
        title: i % 4 === 0 ? `قرارداد شماره ${i + 1}` : `Deal #${i + 1}`,
        amount: `${(i + 1) * 1250}.${String((i * 7) % 100).padStart(2, '0')}`,
        stage: stages[i % 4],
        close_date: new Date(Date.now() + i * 86_400_000).toISOString().slice(0, 10),
        company: companies[i % 3].id,
        notes: null,
        quantity: i + 1,
        rate: '0.1250',
      },
      i,
    ),
  )
  const contacts = [
    mk({ full_name: 'Sara Ahmadi', email: 'sara@acme.example', phone: '+44 20 7946 0000', company: companies[0].id, birth_date: '1990-03-21' }, 5),
    mk({ full_name: 'رضا کریمی', email: 'reza@novin.example', phone: '+98 21 5555 0000', company: companies[1].id, birth_date: '1985-12-01' }, 3),
  ]
  return { company: companies, deal: deals, contact: contacts }
}

/** Evaluates the JSON filter language subset the views send: field/op, and, or, not. */
function matches(row: Row, f: unknown): boolean {
  if (!f || typeof f !== 'object') return true
  const o = f as Record<string, unknown>
  if (Array.isArray(o.and)) return o.and.every((x) => matches(row, x))
  if (Array.isArray(o.or)) return o.or.some((x) => matches(row, x))
  if (o.not) return !matches(row, o.not)
  const v = row[String(o.field)]
  const w = o.value
  switch (o.op) {
    case 'eq':
      return v === w
    case 'ne':
      return v !== w
    case 'ilike': {
      const needle = String(w).split('%').join('').toLowerCase()
      return typeof v === 'string' && v.toLowerCase().includes(needle)
    }
    default:
      return true
  }
}

function problem(status: number, title: string, code: string, extra: Record<string, unknown> = {}) {
  return new Response(JSON.stringify({ type: 'about:blank', title, status, code, ...extra }), { status, headers: { 'Content-Type': 'application/problem+json' } })
}
const json = (v: unknown, status = 200) => new Response(JSON.stringify(v), { status, headers: { 'Content-Type': 'application/json' } })

export function createMockFetch(): typeof fetch {
  const db = seed()
  const tenants = [{ tenant: { id: uid(), slug: 'demo', name: 'Demo workspace' }, roles: ['owner'] }]
  let signedIn = true
  const user = { id: uid(), email: 'demo@sotun.example', display_name: 'Demo User', locale: 'en', is_operator: false }
  const idem = new Map<string, Row>()
  const notifications = [
    { id: uid(), tenant_id: tenants[0].tenant.id, user_id: user.id, channel: 'inapp', title: 'Deal won', body: 'Deal #3 moved to won.', data: {}, read_at: null as string | null, created_at: iso(0.1) },
    { id: uid(), tenant_id: tenants[0].tenant.id, user_id: user.id, channel: 'inapp', title: 'Welcome to Sotun', body: 'This is the demo workspace.', data: {}, read_at: iso(1) as string | null, created_at: iso(2) },
  ]
  const members = [
    { user_id: user.id, email: user.email, display_name: user.display_name, roles: ['owner'] },
    { user_id: uid(), email: 'sara@acme.example', display_name: 'Sara Ahmadi', roles: ['member'] },
  ]

  const handler = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    await new Promise((r) => setTimeout(r, 120))
    const url = new URL(typeof input === 'string' ? input : input instanceof URL ? input.href : input.url, location.origin)
    const method = (init?.method ?? 'GET').toUpperCase()
    const path = url.pathname.replace(/^\/api\/v1\//, '').replace(/^t\/[^/]+\//, '')
    const body = init?.body ? (JSON.parse(String(init.body)) as Record<string, unknown>) : {}
    const seg = path.split('/').filter(Boolean)

    if (seg[0] === 'auth') {
      if (seg[1] === 'login' && method === 'POST') {
        if (body.password !== 'demo' && body.password !== '') return problem(401, 'Invalid credentials', 'unauthorized')
        signedIn = true
        return json({ user, via: 'cookie', token_tenant: null })
      }
      if (seg[1] === 'logout') {
        signedIn = false
        return new Response(null, { status: 204 })
      }
      if (seg[1] === 'me') return signedIn ? json({ user, via: 'cookie', token_tenant: null }) : problem(401, 'Not signed in', 'unauthorized')
    }
    if (!signedIn) return problem(401, 'Not signed in', 'unauthorized')
    if (seg[0] === 'tenants') return method === 'GET' ? json({ items: tenants }) : json({ tenant: { id: uid(), slug: String(body.slug), name: String(body.name) }, roles: ['owner'] })
    if (seg[0] === 'meta') return json(META)

    const headers = (init?.headers ?? {}) as Record<string, string>
    const ifMatchRaw = headers['If-Match']
    const ifMatch = ifMatchRaw === undefined ? undefined : Number(ifMatchRaw.replace(/"/g, ''))

    if (seg[0] === 'notifications') {
      if (method === 'GET') return json({ items: notifications })
      const n = notifications.find((x) => x.id === seg[1])
      if (!n) return problem(404, 'Notification not found', 'not_found')
      n.read_at = new Date().toISOString()
      return json({ ok: true })
    }
    if (seg[0] === 'members') {
      if (method === 'GET') return json({ items: members })
      const m = members.find((x) => x.user_id === seg[1])
      if (!m) return problem(404, 'Member not found', 'not_found')
      if (method === 'PATCH') {
        m.roles = (body.roles as string[]) ?? m.roles
        return json({ ok: true })
      }
      members.splice(members.indexOf(m), 1)
      return json({ ok: true })
    }
    if (seg[0] === 'invites' && method === 'POST') return json({ id: uid(), token: `sotun_inv_${uid().slice(0, 8)}`, note: 'Shown once.' }, 201)

    if (seg[0] === 'cap' && seg[1] === 'crm.report.by_stage' && method === 'POST') {
      const out = ['lead', 'proposal', 'won', 'lost'].map((st) => {
        const ds = db.deal.filter((d) => d.stage === st)
        return { stage: st, deals: String(ds.length), total: ds.reduce((a, d) => a + Number(d.amount), 0).toFixed(2) }
      })
      return json({ rows: out, totals: { deals: String(db.deal.length), total: db.deal.reduce((a, d) => a + Number(d.amount), 0).toFixed(2) } })
    }
    const ioCap = /^crm\.(company|contact|deal)\.(export|import)$/.exec(seg[1] ?? '')
    if (seg[0] === 'cap' && ioCap && method === 'POST') {
      const list = db[ioCap[1]]
      if (ioCap[2] === 'export') {
        const cols = Object.keys(META.apps[0].models[ioCap[1]].fields)
        const data = [cols.join(','), ...list.map((r) => cols.map((c) => JSON.stringify(r[c] ?? '')).join(','))].join('\n')
        return json({ format: 'csv', count: list.length, truncated: false, columns: cols, data })
      }
      const lines = String(body.data ?? '').split('\n').filter((l) => l.trim() !== '')
      const total = Math.max(0, lines.length - 1)
      return json({ dry_run: body.dry_run === true, total, created: body.mode === 'upsert' ? 0 : total, updated: body.mode === 'upsert' ? total : 0, failed: 0, errors: [] })
    }

    if (seg[0] === 'cap' && method === 'POST') {
      const wf = META.apps[0].workflows?.deal
      const step = wf?.transitions.find((x) => x.capability === seg[1])
      const target = db.deal.find((r) => r.id === body.id)
      if (!step || !target) return problem(404, 'Unknown capability or record', 'not_found')
      if (body.version !== target.version) return problem(412, 'Precondition failed', 'record.version_conflict')
      if (!step.from.includes(String(target.stage))) return problem(409, 'Invalid transition', 'workflow.invalid_transition')
      Object.assign(target, { stage: step.to, version: target.version + 1, updated_at: new Date().toISOString() })
      return json(target)
    }

    const [app, model, id] = seg
    const rows = app === 'crm' ? db[model] : undefined
    if (!rows) return problem(404, 'Unknown model', 'not_found')

    if (!id && method === 'GET') {
      let list = [...rows]
      const filter = url.searchParams.get('filter')
      if (filter) list = list.filter((r) => matches(r, JSON.parse(filter)))
      const sort = url.searchParams.get('sort')
      if (sort) {
        for (const part of sort.split(',').reverse()) {
          const desc = part.startsWith('-')
          const key = desc ? part.slice(1) : part
          list.sort((a, b) => {
            const x = a[key] as string | number | null
            const y = b[key] as string | number | null
            const c = x === y ? 0 : x === null ? 1 : y === null ? -1 : typeof x === 'number' && typeof y === 'number' ? x - y : String(x).localeCompare(String(y), undefined, { numeric: true })
            return desc ? -c : c
          })
        }
      }
      const limit = Number(url.searchParams.get('limit') ?? 50)
      const start = Number(url.searchParams.get('cursor') ?? 0)
      const items = list.slice(start, start + limit)
      return json({ items, next_cursor: start + limit < list.length ? String(start + limit) : null })
    }

    if (!id && method === 'POST') {
      const key = (init?.headers as Record<string, string> | undefined)?.['Idempotency-Key']
      if (key && idem.has(key)) return json(idem.get(key), 200)
      if (model === 'deal' && !body.title) return problem(422, 'Validation failed', 'validation', { errors: [{ path: 'fields/title', code: 'required', message: 'Title is required' }] })
      const row: Row = { id: uid(), version: 1, created_at: new Date().toISOString(), updated_at: new Date().toISOString(), ...(model === 'deal' ? { stage: 'lead' } : {}), ...body }
      rows.unshift(row)
      if (key) idem.set(key, row)
      return json(row, 201)
    }

    const row = rows.find((r) => r.id === id)
    if (!row) return problem(404, 'Record not found', 'not_found')
    if (method === 'GET') return json(row)
    if (method === 'PATCH') {
      if (ifMatch !== row.version) return problem(412, 'Precondition failed', 'record.version_conflict', { detail: 'The record was changed by someone else.' })
      Object.assign(row, body, { version: row.version + 1, updated_at: new Date().toISOString() })
      return json(row)
    }
    if (method === 'DELETE') {
      if ((ifMatch ?? Number(url.searchParams.get('version'))) !== row.version) return problem(412, 'Precondition failed', 'record.version_conflict')
      rows.splice(rows.indexOf(row), 1)
      return json(row)
    }
    return problem(405, 'Method not allowed', 'method_not_allowed')
  }
  return handler as typeof fetch
}
