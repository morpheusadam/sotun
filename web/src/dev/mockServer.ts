// In-memory stand-in for the Sotun server, used by `?mock` so the UI can be explored
// (and screenshot-tested) without a backend. It speaks the same REST shape as the real
// server: /api/v1/t/{slug}/{app}/{model}, optimistic `version`, problem+json errors.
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
      views: {
        'deal.list': { kind: 'list', columns: ['title', 'company', 'stage', { field: 'amount', align: 'end' }, 'close_date'], filters: ['stage'], sort: [{ field: 'created_at', dir: 'desc' }] },
        'deal.kanban': { kind: 'kanban', title: { en: 'Pipeline', fa: 'خط فروش' }, group_by: 'stage', card: { title: 'title', subtitle: 'company', fields: ['amount'] } },
        'deal.form': {
          kind: 'form',
          sections: [
            { title: { en: 'Deal', fa: 'معامله' }, fields: ['title', 'stage', 'company', { field: 'amount' }, 'close_date', 'quantity', 'rate'] },
            { title: { en: 'Notes', fa: 'یادداشت' }, columns: 1, fields: ['notes'] },
          ],
        },
      },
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

    const [app, model, id] = seg
    const rows = app === 'crm' ? db[model] : undefined
    if (!rows) return problem(404, 'Unknown model', 'not_found')

    if (!id && method === 'GET') {
      let list = [...rows]
      const q = url.searchParams.get('q')?.toLowerCase()
      if (q) list = list.filter((r) => Object.values(r).some((v) => typeof v === 'string' && v.toLowerCase().includes(q)))
      for (const [k, v] of url.searchParams) {
        const m = /^filter\[(.+)\]$/.exec(k)
        if (m) list = list.filter((r) => String(r[m[1]]) === v)
      }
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
      const row: Row = { id: uid(), version: 1, created_at: new Date().toISOString(), updated_at: new Date().toISOString(), ...body }
      rows.unshift(row)
      if (key) idem.set(key, row)
      return json(row, 201)
    }

    const row = rows.find((r) => r.id === id)
    if (!row) return problem(404, 'Record not found', 'not_found')
    if (method === 'GET') return json(row)
    if (method === 'PATCH') {
      if (body.version !== row.version) return problem(409, 'Conflict', 'version_conflict', { detail: 'The record was changed by someone else.' })
      const { version: _v, ...patch } = body
      void _v
      Object.assign(row, patch, { version: row.version + 1, updated_at: new Date().toISOString() })
      return json(row)
    }
    if (method === 'DELETE') {
      if (Number(url.searchParams.get('version')) !== row.version) return problem(409, 'Conflict', 'version_conflict')
      rows.splice(rows.indexOf(row), 1)
      return new Response(null, { status: 204 })
    }
    return problem(405, 'Method not allowed', 'method_not_allowed')
  }
  return handler as typeof fetch
}
