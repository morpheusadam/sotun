# Definition reference

An app is a folder in `SOTUN_APPS_DIR` (default `./apps`). `sotun new <app>` scaffolds one,
`sotun validate` checks every app and reports all problems at once, each with a stable `code`, an
exact path such as `apps/crm/models/lead.yaml/fields/amount/type` and a hint.

```text
apps/crm/
  app.yaml            # header (a model may also be written inline under `models:`)
  models/lead.yaml    # one model per file, file stem = model key
  policies.yaml       # permissions (sotun-authz)
  views/*.yaml        # M5 (list, form, kanban, calendar)
  workflows/*.yaml    # M4
  reports/*.yaml      # M4
```

Unknown keys are rejected with a "did you mean" hint, so a typo never silently does nothing.

## app.yaml

```yaml
app: crm                      # key: ^[a-z][a-z0-9_]{0,62}$ ; table names are <app>_<model> (max 63 chars)
version: 0.1.0
title: { en: CRM, fa: مدیریت مشتری }
depends_on: [contacts]        # apps whose models this app references; checked for cycles
```

## models/<model>.yaml

```yaml
title: { en: Lead, fa: سرنخ }
title_plural: { en: Leads, fa: سرنخ‌ها }
display: name                 # field used as the record label (default: first string field)
audit: true                   # audit every change (default true)
archive: true                 # soft delete via archived_at (default true)
sort: [-created_at]           # default list order; -field = descending
unique: [[email], [company, name]]
indexes:
  - { fields: [status, created_at] }
  - { name: lead_email_ci, fields: [email], unique: false }
constraints:                  # database CHECKs written in the filter language
  - name: amount_positive
    check: { amount: { gte: 0 } }
    message: { en: Amount cannot be negative }
renamed_from: old_model_key   # rename the table instead of drop + create
fields:
  name:    { type: string, required: true, max: 200, label: { en: Name, fa: نام } }
  email:   { type: email, unique: true }
  status:  { type: enum, values: [new, won, lost], default: new, index: true }
  amount:  { type: money, scale: 2, min: 0 }
  company: { type: ref, to: company, on_delete: restrict }     # many2one
  tags:    { type: many2many, to: tag }
  notes:   { type: text }
```

### Field types

| Type | Stored as | JSON in / out | Options |
|---|---|---|---|
| `string` `text` | text | string | `max`, `min` (length) |
| `email` `phone` `url` | text | string, format-checked | `max` |
| `int` | bigint | number | `min`, `max` |
| `decimal` `money` | numeric (`scale` digits) | **string** `"1234.50"` (never a float; numbers are rejected) | `scale` (money 2, decimal 6), `min`, `max` |
| `bool` | boolean | true / false | |
| `date` | date | `"2026-12-01"` | |
| `datetime` | timestamptz | RFC 3339 string | |
| `enum` | text + check | one of `values` | `values` (required) |
| `ref` (alias `many2one`) | uuid foreign key | uuid string | `to: model`, `to: app.model` or `to: sotun.user`; `on_delete: restrict` (default), `set_null`, `cascade` |
| `many2many` | join table `<app>_<model>__<field>` | array of uuids (full replace on write) | `to`; max 1000 ids per write |
| `one2many` | none (read only) | array of uuids, listed only when asked for via `fields` | `to`, `inverse` (the `ref` field on the target) |
| `json` | jsonb | any JSON | |
| `file` | jsonb | the JSON object returned by the file upload | storage arrives in a later milestone |

Common options: `required`, `default`, `label`, `help`, `unique`, `index`, `readonly` (not writable
through the API), `renamed_from` (rename the column instead of drop + add), `compute` (M4; not
stored).

### Columns every table has (do not declare)

`id` (uuid v7), `tenant_id`, `created_at`, `created_by`, `updated_at`, `updated_by`, `archived_at`,
`version` (starts at 1, +1 on every change). They can be used in filters and sorting; they cannot
be written.

### Capabilities

Each model gets `<app>.<model>.list|get|create|update|delete` and, with `archive: true`,
`<app>.<model>.restore`. Workflow transitions come later as `<app>.<model>.<transition>` (M4).
See `docs/api.md` for inputs and the REST routes.

## Filter language

One small language is shared by list queries, policy row scopes (`when`), `constraints` and views.
It is JSON or YAML:

```yaml
{ field: amount, op: gt, value: 100 }           # canonical
{ status: won, amount: { gt: 100, lte: 900 } }  # shorthand: keys are fields, AND-ed
{ status: [won, lost] }                         # array = in
{ email: null }                                 # is null
{ or: [ {status: won}, {amount: {gte: 1000}} ] }   # and / or / not
```

Operators: `eq ne lt lte gt gte in nin like ilike is_null`. `like`/`ilike` use `%` and `_` and work
on text types only. Only stored fields and system columns can be filtered. In policies the string
`"$user"` means the caller's user id.

## policies.yaml

```yaml
permit:
  - roles: [crm.sales]
    capabilities: [crm.lead.*, crm.company.get]
  - roles: [member]
    capabilities: [crm.lead.list, crm.lead.get, crm.lead.create, crm.lead.update]
    when: { owner: true }            # row scope: only records the caller created
    fields: { deny: [notes] }        # field mask
  - roles: [crm.viewer]
    capabilities: ["crm.*.list", "crm.*.get"]
forbid:
  - roles: [crm.intern]
    capabilities: [crm.lead.delete]
    doors: [mcp, ai]
```

Roles are `owner`, `admin`, `member` or `<app>.<role>` (a bare `viewer` is not a role; use
`crm.viewer`). `"*"` = any signed-in user, `"anyone"` = also anonymous.
Order: operator > forbid > tenant owner/admin > permit > deny.

Row scopes (`when`)
: `{owner: true}` is `created_by = caller`. Any filter works, e.g. `{status: new}` or
  `{created_by: "$user"}`. The scope is ANDed into every list, get, update, delete and restore, and
  re-checked after a write. A record outside the scope answers `404 record.not_found`, never 403,
  so ids do not leak. Several matching rules OR their scopes; a rule without `when` opens
  everything.

Field masks (`fields`)
: An array or `allow:` list is an allow-list for reads and writes. `deny:` removes fields from an
  all-fields default. `read:` / `write:` set one direction only. Masks of several matching rules are
  unioned. Reading a masked field leaves it out of the answer; writing one is
  `403 forbidden.field`.
