# Migration path: moving an existing app onto Sotun models

Worked example: Sarbast (accounting software with its own tables). The same steps apply to any app
that already has a relational schema. The reference app `apps/accounting` (see `docs/apps/accounting.md`)
shows the target shape of a ledger on Sotun; `docs/migrating-sarbast-and-portal.md` is the short plan.

## 0. What Sotun gives you, what it does not

| You keep writing | Sotun generates |
|---|---|
| One YAML file per table (`models/<name>.yaml`) | table, indexes, constraints, RLS tenant isolation, REST + MCP + CLI + OpenAPI |
| A workflow YAML per state field | one capability per transition, guards, role checks, events |
| Reports (group + sum, no joins) | `<app>.report.<key>` on every door |
| Policies (roles to capabilities, row scopes) | authorization on every call |

Not available yet (design around it, see "Gaps" below): write hooks, cross-row rollups, joins in reports,
multi-row transactions. Anything that needs them stays outside the engine (a client, a job, a later plugin).

## 1. Inventory the old schema

For every table list: name, columns with type/null/default, primary key, foreign keys, unique and check
constraints, indexes, and which columns are derived. Group tables into one app per bounded context
(Sarbast: `accounting` for ledger, invoices and partners; gold inventory would be a second app).

## 2. Map tables to models

| Old | Sotun model |
|---|---|
| table `journal_entries` | `models/journal_entry.yaml` (snake_case singular, one file per table) |
| integer / bigint PK | dropped: every record gets a uuid `id` (plus `version`, `created_at/by`, `updated_at/by`, `archived_at`, `tenant_id`) |
| `numeric(18,2)` money | `type: money, scale: 2` (decimal string over the wire, never float) |
| `numeric(18,8)` rate | `type: decimal, scale: 8` |
| `varchar(n)` | `type: string, max: n` (`email`, `phone`, `url` types validate) |
| `text` | `type: text` |
| `boolean`, `date`, `timestamptz`, `jsonb` | `bool`, `date`, `datetime`, `json` |
| enum / lookup table with fixed values | `type: enum, values: [...]` |
| lookup table with user-managed values | its own model + `type: ref` |
| FK column | `type: ref, to: <model>, on_delete: restrict|cascade|set_null` |
| FK to the user table | `type: ref, to: sotun.user` (plain uuid, no FK) |
| `UNIQUE (a, b)` | `unique: [[a, b]]` at model level (a single `unique: true` on a field) |
| `CHECK (...)` | `constraints:` with a filter-language `check` and a bilingual `message` |
| generated / derived column | `compute: "<expression>", stored: true` (or virtual) |
| status column + app-side transitions | enum field `readonly: true` with a `default` + `workflows/<model>.yaml` |
| multi-tenant `tenant_id` | nothing to write: every model is tenant-scoped with RLS |

Rules of thumb used in the reference apps: stored computed fields for anything you filter or sort on,
`readonly` for fields only a transition may set (state, posted_on, amount_paid), and `index: true` on
enums and dates used in filters and reports.

## 3. Behaviour

1. Status columns become workflows. Each old "UPDATE ... SET status" code path becomes a transition with
   `from`, `to`, `guard`, `require`/`accept` (fields the caller may or must send) and `set` (server-side
   values such as `=today()`). Emit an `event` where other things must react (notifications, jobs).
2. Old reporting queries that are a `GROUP BY` of one table become `reports/<key>.yaml`.
3. Old permission checks become `policies.yaml` (role to capability patterns, optional `when:` row scope).
4. Old cron jobs become `jobs/*.yaml` (a schedule calling a capability).
5. Old screens become `views/*.yaml` (list, form, kanban, calendar) for the UI kit; custom screens stay
   in the web app and use the typed client generated from `/api/openapi.json`.

## 4. Check the model before touching data

```sh
sotun validate apps/<app>                 # definitions only, no database
sotun plan --fresh                         # DDL a brand-new workspace would get
sotun plan --tenant <uuid>                 # DDL needed for an existing workspace (diff vs live)
```

Compare the `plan --fresh` DDL with the old schema table by table: types, nullability, unique and check
constraints. Differences you accept go to `docs/DECISIONS.md`.

## 5. Move the data (per tenant)

1. Create the workspace: `POST /api/v1/tenants {slug, name}` (the schema is created on first access or by
   `sotun migrate --tenant <uuid>`).
2. Export each old table as CSV or JSON with the column names of the model. Use the `import` capability:
   `<app>.<model>.import {format: csv|json, data, mode: upsert, key: <unique field>, dry_run: true}` first,
   then without `dry_run`. Every row is validated on its own and failures come back with the row number.
3. Order the loads by foreign keys: currencies, accounts, partners, journals, entries, lines, invoices,
   invoice lines. A model without a natural unique field is loaded once (`mode: create`); self references
   (an account's parent) are loaded in two passes (rows without the parent, then the full rows).
   `tools/seed_apps.py` implements exactly this with `@model:key` references and is a template for the
   migration script: replace the seed JSON by a reader of the old database.
4. Old integer ids do not survive. Keep them in a text column (`legacy_id`, unique) during the migration so
   child rows can be resolved (`@account:<legacy_id>`), then drop the column in a later release.
5. Workflow states: records are created in the default state. Replay history through the transitions
   (`post`, `pay`, ...) in the original order; they set `posted_on`, `paid_on`, `amount_paid` and fire the
   same events. Run with notifications muted for the bulk load (disable the job/notification YAML or load
   before enabling it).
6. Reconcile: run `accounting.report.trial_balance` and `entry_check` and compare totals with the old
   system's trial balance, invoice counts per state, and row counts per table.

## 6. Cut over

1. Freeze writes in the old app, run the delta load (upsert on the unique keys makes it repeatable).
2. Point the client at Sotun (REST/MCP). Keep the old database read-only for one closing period.
3. Remove old code paths that the engine now owns (CRUD, validation, state changes, simple reports).

## Gaps found by the reference apps (design around them)

| Need | Today | Proposed engine feature |
|---|---|---|
| Debits equal credits across the lines of one entry | header `total_debit/total_credit` with `CHECK imbalance = 0`, one-sided line checks, `entry_check` report, post guard on the header | rollup fields (`sum` over a child relation) or a transaction-scoped constraint evaluated at commit |
| Entry or invoice posting creates ledger lines | the client creates the lines, then calls `post` | write hooks / an `on:` event handler that runs capabilities |
| Lines locked once the parent is posted | line `state` plus policy `when: {state: draft}`; the parent state is not visible to a row scope | row scopes that can read a parent field (`when: {entry.state: draft}`) |
| Invoice subtotal = sum of its lines | client sends `subtotal`; `invoice_lines_check` report shows the difference | rollup field |
| Report with a join (invoice lines by customer) | group by a ref (id) and resolve names client side | joins/lookups in reports |

None of these block a migration; each can be added to the engine without changing app YAML that already works.
