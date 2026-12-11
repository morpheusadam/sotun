# Definition reference

An app is a folder in `SOTUN_APPS_DIR` (default `./apps`). `sotun new <app>` scaffolds one,
`sotun validate` checks every app and reports all problems at once, each with a stable `code`, an
exact path such as `apps/crm/models/lead.yaml/fields/amount/type` and a hint.

```text
apps/crm/
  app.yaml            # header (a model may also be written inline under `models:`)
  models/lead.yaml    # one model per file, file stem = model key
  policies.yaml       # permissions (sotun-authz)
  views/*.yaml        # screens: list, form, kanban, calendar
  workflows/*.yaml    # state machines, one per model (M4)
  reports/*.yaml      # group-by reports (M4)
  notifications/*.yaml  # event -> notify rules (M4)
  jobs/*.yaml         # scheduled capability runs (M4)
```

Unknown keys are rejected with a "did you mean" hint, so a typo never silently does nothing.

## app.yaml

```yaml
app: crm                      # key: ^[a-z][a-z0-9_]{0,62}$ ; table names are <app>_<model> (max 63 chars)
                               # reserved: sotun, engine, notify, files, cap, members, notifications, invites, events, meta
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
audit_values: false           # also keep old and new values of changed fields (default false)
archive: true                 # soft delete via archived_at (default true)
sync: false                   # local-first sync: log writes for pull/push (default false)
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
parent:                       # this model is a child of another one (lines of an entry)
  field: entry                # a required `ref` to the parent model; it cannot change later
  editable_when: { status: { eq: draft } }   # children are writable only while the parent matches
  locked_message: { en: The entry is posted }
  inherit: { date: date }     # child field: parent field, always equal to the parent's value
fields:
  name:    { type: string, required: true, max: 200, label: { en: Name, fa: نام } }
  email:   { type: email, unique: true }
  status:  { type: enum, values: [new, won, lost], default: new, index: true }
  amount:  { type: money, scale: 2, min: 0 }
  company: { type: ref, to: company, on_delete: restrict }     # many2one
  tags:    { type: many2many, to: tag }
  total:   { type: money, scale: 2, readonly: true, rollup: { from: line, via: entry, sum: amount } }
  account: { type: ref, to: account, ref_where: { active: true }, ref_message: { en: The account is closed } }
  notes:   { type: text }
```

### Field types

| Type | Stored as | JSON in / out | Options |
|---|---|---|---|
| `string` `text` | text | string | `max`, `min` (length) |
| `email` `phone` `url` | text | string, format-checked | `max` |
| `int` | bigint | number | `min`, `max` |
| `decimal` `money` | numeric (`scale` digits) | **string** `"1234.50"` (never a float). A JSON number is accepted only when its decimal text is exact and fits `scale` (`0.1` becomes `0.10`); a float that is not exactly representable, or more fraction digits than `scale`, is rejected | `scale` (money 2, decimal 6), `min`, `max` |
| `bool` | boolean | true / false | |
| `date` | date | `"2026-12-01"` | |
| `datetime` | timestamptz | RFC 3339 string | |
| `enum` | text + check | one of `values` | `values` (required) |
| `ref` (alias `many2one`) | uuid foreign key | uuid string | `to: model`, `to: app.model` or `to: sotun.user`; `on_delete: restrict` (default), `set_null`, `cascade` |
| `many2many` | join table `<app>_<model>__<field>` | array of uuids (full replace on write) | `to`; max 1000 ids per write |
| `one2many` | none (read only) | array of uuids, listed only when asked for via `fields` | `to`, `inverse` (the `ref` field on the target) |
| `json` | jsonb | any JSON | |
| `file` | jsonb | the JSON object returned by the file upload (`id`, `name`, `size`, ...) | see [Files](#files); the id is not checked at write time |

Common options: `required`, `default`, `label`, `help`, `unique`, `index`, `readonly` (not writable
through the API), `renamed_from` (rename the column instead of drop + add), `compute` (an expression,
read only; see Computed fields) with `stored: true` to keep it in a column.

### Parent links, roll-ups and `ref_where`
- `parent` (model key) makes the model a child of another model of the same app. `field` must be a
  `required: true` `ref` to it; changing it later answers `422 validation.immutable`.
  `editable_when` is a filter on the parent (no `$` variables): while the parent does not match it,
  creating, updating, deleting or restoring a child answers `409 parent.locked` with
  `locked_message`. `inherit` maps a child field to a parent field of the same stored scalar type
  (same enum `values`; a decimal or money child needs at least the parent's `scale`; not computed,
  not a roll-up). Left out, the value is copied from the parent; a different value answers
  `422 validation.inherited` (decimals compare as numbers, so `1.5` equals `1.50`); changing the
  parent field rewrites the value in every child in the same transaction.
- `rollup: { from, via, sum }` (field option) keeps a stored number equal to an aggregate over the
  live (not archived) child records: `from` is the child model, `via` its `ref` field that points at
  this model, `sum` a stored `int`, `decimal` or `money` field of the child (left out: count the
  children). The field must be `readonly: true` and `int`, `decimal` or `money` (a count needs
  `int`); it cannot be computed, required or unique. The summed field cannot have more decimal
  places than the roll-up, and cannot itself be a roll-up or an inherited field. The store updates
  the roll-up in the same transaction as every child write (the parent row is locked first) and
  fills it in on migrate; each update adds 1 to the parent's `version`.
- A stored computed field (`stored: true`) cannot read a roll-up or an inherited field, directly or
  through other computed fields: the store writes those after the computed fields are evaluated.
- `ref_where` (option of a `ref` to a model of the same app) is a filter the target record must
  match (no `$` variables), checked on create and whenever the reference is written. A target that
  fails it, or is archived, answers `422 validation.ref_rejected` with `ref_message`.
- Definition mistakes are reported as `definition.bad_parent`, `definition.bad_rollup`,
  `definition.constraint_variable` (a `$` variable in `editable_when` or `ref_where`),
  `definition.not_applicable` (`locked_message` without `editable_when`, `ref_message` without
  `ref_where`), `definition.unknown_field` and `definition.unknown_model`.
### Columns every table has (do not declare)

`id` (uuid v7), `tenant_id`, `created_at`, `created_by`, `updated_at`, `updated_by`, `archived_at`,
`version` (starts at 1, +1 on every change). They can be used in filters and sorting; they cannot
be written.

### Capabilities

Each model gets `<app>.<model>.list|get|create|update|delete` and, with `archive: true`,
`<app>.<model>.restore`. Workflow transitions are `<app>.<model>.<transition>`, reports `<app>.report.<key>`, and every
model also has `<app>.<model>.export` and `<app>.<model>.import` (see the M4 sections below).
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

## Computed fields (M4)
```yaml
# models/line.yaml
fields:
  quantity:   { type: int, required: true }
  unit_price: { type: money, required: true }
  discount:   { type: decimal, default: 0 }
  total:      { type: money, compute: "round(quantity * unit_price * (1 - discount / 100), 2)", stored: true }
  age_days:   { type: int, compute: "days_between(created_at, today())" }
```
- `compute: "<expression>"` makes the field read only. By default it is **virtual**: no column, the
  engine evaluates it after every read (list, get, create, update, workflow results, exports,
  notifications) in dependency order. A virtual field is left out of a record when a field it reads
  is missing, for instance hidden by the caller's field mask. Virtual fields cannot be filtered,
  sorted, indexed or reported on.
- `stored: true` gives the field a real column (type from `type`). The engine recomputes it on every
  create, update, workflow transition and import row, so it can be filtered, sorted and used in
  reports. Callers cannot write it (`422 validation.readonly`). An expression that depends on the
  clock (`today()`, `now()`) cannot be stored.
- The type of the field must match what the expression returns (`decimal`/`money`/`int` for
  numbers, `string`/`text`/`enum` for text, `bool`, `date`, `datetime`). The validator type-checks
  every expression and rejects unknown fields, cycles and wrong argument counts, with a path and a hint.

### Expression language
```text
round(quantity * unit_price * (1 - discount / 100), 2)
if(status == 'won', amount, 0)
days_between(created_at, today())
```
- Numbers are decimals, never floats. Literals: `12`, `0.15`, `'text'` or `"text"`, `true`, `false`, `null`.
  Identifiers are field keys or system columns (`created_at`, `created_by`, `version`, ...).
- Operators, loosest to tightest: `or ||`, `and &&`, `not !`, `== != < <= > >=`, `+ -`, `* / %`, unary `-`.
- `null` propagates through arithmetic. Ordering comparisons with `null` are unknown, which `if`, `and`,
  `or` and `not` treat as false. Division by zero is `null`. `x == null` tests for a missing value.
- Dates: `date + days`, `date - days`, `date - date` (days). `today()` is the UTC date, `now()` the UTC time.
- Functions: `round(x, n)` `floor` `ceil` `abs` `min(a, b, ..)` `max` `coalesce(a, b, ..)` `if(cond, a, b)`
  `concat(a, b, ..)` `len` `upper` `lower` `trim` `today()` `now()` `user()` `days_between(a, b)` `year`
  `month` `day`. At most 2000 characters. There is no way to call anything else: the evaluator
  cannot reach the database, the network or the file system.

## workflows/<key>.yaml (M4)
A state machine over one `enum` field of one model (one workflow per model). Every transition becomes the capability
`<app>.<model>.<transition>` on every door (REST, MCP, CLI) and emits events.
```yaml
# workflows/deal.yaml  (file stem = workflow key)
model: deal                    # the model it drives
field: stage                   # an enum field; must be readonly: true and have a default
title: { en: Deal pipeline }
final: [won, lost]             # no transition may leave these
transitions:
  qualify:
    from: new                  # a state, a list of states, or "*"
    to: qualified
    roles: [sales]             # empty = anyone the policies allow; tenant admins and operators always pass
  win:
    title: { en: Mark as won }
    from: [qualified, proposal]
    to: won
    guard: { amount: { gt: 0 } }               # filter language, checked on the current record
    guard_message: { en: The deal needs an amount }
    require: [amount, close_date]              # must be set after the move (record or input)
    accept: [close_date, amount]               # fields the caller may send with the call
    set: { closed_by: "=user()", closed_on: "=today()", probability: 100 }   # "=expr" or a literal
    event: deal_won            # default: the target state; emitted as crm.deal.deal_won.v1
    tier: post                 # draft | post (default) | admin
```
Capability input: `{ id, version?, fields? }`. `version` is optional; when sent, a stale one is
`412 record.version_conflict`. Output: the record after the move. Checks run in this order and
stop at the first failure:

| Step | Failure |
|---|---|
| policy access (and the caller's row scope) | 403 `authz.denied` |
| `fields` not in `accept` | 422 `workflow.field_not_accepted` |
| record archived | 409 `workflow.archived` |
| record in a `final` state | 409 `workflow.final_state` |
| record not in `from` | 409 `workflow.invalid_transition` |
| caller lacks a role in `roles` | 403 `workflow.role_required` |
| `guard` does not match | 409 `workflow.guard_failed` |
| `require` field empty after `accept` + `set` + the new state | 422 `workflow.required` |

The move is one versioned update (stored computed fields are recomputed). Events after commit:
`<app>.<model>.<event>.v1` and `<app>.<model>.transitioned.v1` with
`{app, model, id, version, transition, from, to}`. The validator checks that the field exists and is
an enum with a default, that every state exists, that `set`/`require`/`accept` name real writable
fields, that a transition id does not collide with a standard verb or another model's capability,
and that `final` states have no outgoing transitions. `roles` are matched against the caller's roles (`Principal::has_role`).

## reports/<key>.yaml (M4)
Group by, aggregate and bucket dates. Exposed as the query capability `<app>.report.<key>`.
```yaml
model: deal
title: { en: Pipeline by month }
filter: { stage: { ne: lost } }          # fixed; $user and $tenant are substituted
group_by:
  - owner
  - { field: close_date, bucket: month, as: month }   # day | week | month | quarter | year
measures:
  deals:  { op: count }
  value:  { op: sum, field: amount }                  # count | count_distinct | sum | avg | min | max
  biggest: { op: max, field: amount }
sort: [-value, month]                    # output columns, "-" = descending; default: group columns
limit: 500                               # default 1000, max 10000
totals: true                             # add a totals row over the whole filtered set
```
Capability input: `{ filter?, limit?, include_archived? }` (the caller's filter is ANDed with the
fixed one, plus the policy row scope). Output: `{ rows: [{<group columns>, <measures>}], totals? }`.
Money and decimal measures come back as strings with the field's scale. Group and measure fields must
be stored fields (a virtual computed field cannot be aggregated; make it `stored: true`). Fields the
caller's mask hides cannot be grouped or aggregated either.

## notifications/<key>.yaml (M4)
Runs on the event bus and tells people when something happens.
```yaml
model: deal
on: crm.deal.deal_won.v1       # exact kind, or a prefix ending in `*`: crm.deal.*
when: { amount: { gte: 10000 } }   # optional, filter language on the record ($user is not available)
to: [owner, created_by]            # a user field of the record, created_by, updated_by, or a user uuid
channel: inbox                     # default; or a registered channel: log, email, webhook
title: { en: "Deal won: {name}", fa: "معامله بسته شد: {name}" }
body:  { en: "{name} closed at {amount}" }
```
The record is read as the system (every field, virtual computed fields applied) after the event, so
the text always shows current values; `{field}` placeholders are filled from it. Recipients are
deduplicated and a missing recipient is skipped. `inbox` writes the in-app notification in one
transaction; every other channel is queued as a `notify.deliver` job (retried with backoff) and
delivered by the registered `Notifier` of that name; an unknown channel fails the job visibly instead
of dropping the message. Built-in channels: `inbox`, `log` (always on), `email` (SMTP, on when
`SOTUN_SMTP_URL` and `SOTUN_SMTP_FROM` are set) and `webhook` (signed HTTPS POST, on when
`SOTUN_WEBHOOK_URL` and `SOTUN_WEBHOOK_SECRET` are set; see deployment.md). SMS, Telegram and push are
not built.

## jobs/<key>.yaml (M4)
A capability run on a schedule, once per tenant, as the system.
```yaml
schedule: "0 6 * * 1-5"        # five-field cron in UTC, or @hourly @daily @weekly @monthly @yearly
utc_offset: "+03:30"            # optional fixed offset the schedule is read in (default UTC, no daylight saving)
capability: crm.deal.expire_stale   # any capability, e.g. a workflow transition on a filtered set, or a report
input: {}
enabled: true
title: { en: Expire stale deals }
```
Cron: `minute hour day-of-month month day-of-week`; each field takes `*`, `*/n`, `a`, `a-b`, `a-b/n`,
`a/n` and comma lists; day-of-week is 0-7 (0 and 7 = Sunday); when both day fields are restricted a
time matches when either does. The scheduler ticks every 30 seconds, looks back 10 minutes, and
records each (job, tenant, slot) once in `sotun.jobs` under an advisory lock, so several server
processes never double-run a slot and a restart does not skip one. The run executes through the
normal kernel path (policy, audit, events) as an operator principal of that tenant, on the internal door.
A job whose definition was removed is dropped quietly; one that fails is retried with backoff.

## Import and export (M4)
Every model gets two more capabilities.

| Capability | Kind / tier | Input | Output |
|---|---|---|---|
| `<app>.<model>.export` | query / read | `{format: csv\|json, filter?, sort?, include_archived?, limit?, fields?}` | `{format, count, truncated, columns, data}` (csv: text; json: `rows` array) |
| `<app>.<model>.import` | command / draft | `{format, data, mode?: create\|upsert, key?, dry_run?, on_error?: skip\|stop}` | `{dry_run, total, created, updated, failed, skipped?, ignored_columns, errors, errors_truncated?}` |

- Export pages through the normal list path, so row scopes and field masks apply. It returns at most
  20000 rows (`truncated: true` when there were more). Columns: `id`, every readable field (computed
  ones too; `one2many` is left out), `created_at`, `updated_at`; `many2many` values are id lists. CSV cells that start with `=`, `+`, `-`,
  `@` get a leading `'` (spreadsheet formula-injection guard); import strips it again.
- Import `format: csv` takes the file text (header row required, RFC 4180 quoting, comma delimited);
  `json` takes an array of objects (or a JSON string of one). At most 5000 rows and 5 MB.
- `mode: create` (default) inserts every row. `mode: upsert` updates the record whose `key` field
  (default `id`; any stored `unique` field) equals the row's value, else inserts it. Rows are
  validated like a normal create/update (types, required, enum, ref existence, unique). System,
  computed and `readonly` columns in the file are ignored and listed in `ignored_columns`, so an
  exported file can be imported again; any other unknown column is `import.unknown_column`. Empty
  CSV cells mean "not given".
- `on_error: skip` (default) carries on and reports each bad row; `stop` ends at the first one.
  Each row commits on its own through the same create/update path as the REST routes, so events,
  audit, versions and workflows' stored fields behave as for single writes. `dry_run: true` only
  type-checks rows, so unique and foreign-key violations show up on the real run, not the dry one.
- Row errors are `{row, code, message, errors[]}` (`row` is the position in the file: for CSV the
  header is row 1 so data starts at 2; for JSON it is the array index + 1), at most 500 returned.
  Codes: `import.not_found`, `import.ambiguous_key`, `import.missing_key`, `import.bad_value`, plus the
  usual `validation.*`, `conflict.duplicate` and foreign-key codes of single writes. File-level 422s: `import.key_missing`,
  `import.bad_key`, `import.unknown_column`, `import.duplicate_column`, `import.too_many_rows`,
  `import.too_large`, `import.bad_json`, `import.bad_csv`, `import.empty`.
- A summary event `<app>.<model>.imported.v1` `{created, updated, failed, mode}` is emitted once.
- The crate `sotun-io` holds the CSV/JSON parsing and writing (no database code).

## views/<key>.yaml
A view describes one screen of one model for UI clients. It does not change tables, capabilities or
permissions: it only tells a client which fields to show and how. The web app reads the views
through `GET /api/v1/t/{slug}/meta`; any other client (a mobile app, an agent) can use the same data.
The file stem is the view key. Without a view file a model still gets a default list and form.

```yaml
# views/lead_list.yaml
model: lead                     # required: a model of this app
type: list                      # required: list | form | kanban | calendar
title: { en: Leads, fa: سرنخ‌ها }
columns: [name, company, stage, expected_value]
sort: [-created_at]             # -field = descending
filter: { stage: { ne: lost } } # filter language; fixed part of the screen
search: [name, email]           # text fields the search box looks in
```

| Key | Used by | Meaning |
|---|---|---|
| `model` | all | The model key. Required. |
| `type` | all | `list`, `form`, `kanban` or `calendar`. Required. |
| `title` | all | Screen title, a string or a language map. |
| `columns` | list, kanban, calendar | Fields to show (list columns, kanban card fields, calendar event labels). System columns such as `created_at` are allowed. |
| `sort` | list | Field keys, `-field` for descending. Fields must be stored (not virtual computed). |
| `filter` | all | Filter language, applied on top of the filters a user sets. Checked against the model. |
| `group_by` | kanban (required), list | Field that makes the columns: `enum` or `ref` for kanban, `enum`, `ref` or `bool` elsewhere. |
| `sections` | form | List of `{title, fields}` blocks; each block is a group of fields on the form. |
| `search` | list | Text-like, stored fields the search box matches against. |
| `date` | calendar (required) | A `date` or `datetime` field the events sit on. |

```yaml
# views/deal_kanban.yaml
model: deal
type: kanban
group_by: stage
columns: [name, company, amount]
```

```yaml
# views/lead_form.yaml
model: lead
type: form
sections:
  - { title: { en: Lead }, fields: [name, company, source] }
  - { title: { en: Value }, fields: [expected_value, close_date] }
```

Rules the validator enforces (`sotun validate`): `model` must exist; every field named in `columns`,
`sort`, `search`, `sections`, `group_by` and `date` must exist (`definition.unknown_field`, with a
"did you mean"); `sort` fields must be sortable (`definition.bad_sort`); `search` fields must be
text (`definition.bad_search`); `group_by` must be an allowed type (`definition.bad_group_by`);
a kanban without `group_by` or a calendar without `date` is `definition.view_requires`; `date` must be a date or datetime
(`definition.bad_date_field`); unknown keys are rejected.

In the `meta` answer the first view of each kind for a model replaces the built-in default
(`<model>.list`, `<model>.form`, `<model>.kanban`); further views of the same kind are keyed
`<model>.<view key>`. A list view links to the model's form view when there is one. Calendar views are
validated and stored but are not yet part of the `meta` answer.

## plugins/<key>.yaml (M8)
A WASM plugin: one sandboxed module plus the hooks it serves. Full text, ABI and security model in
`plugins.md`.

```yaml
# plugins/guard.yaml  (file stem = plugin key)
module: guard.wasm              # .wasm or .wat in this folder
abi: 1
on_failure: abort               # abort (default) | skip
limits: { fuel: 5000000, timeout_ms: 100, memory_mb: 8, max_reads: 4 }
reads: [product]                # models read_record may reach (same app)
errors:
  plugin.bad_name: { en: That name is not allowed, fa: این نام مجاز نیست }
hooks:
  - { model: item, on: create, phase: before, run: on_create, writes: [code] }
```

`on` is `create`, `update`, `delete`, `restore` or a workflow transition key. `writes` is only for
`before` hooks on `create`, `update` or a transition. Keys inline in `app.yaml` under `plugins:` work like the other maps.

## Where behaviour files may live, and how they are checked
`workflows/`, `reports/`, `notifications/`, `jobs/` and `plugins/` hold one definition per file (the file stem is
its key). The same maps can be written inline in `app.yaml` under `workflows:`, `reports:`,
`notifications:` and `jobs:`; a key defined in both places is `definition.duplicate_<kind>`.
`sotun validate` reports every problem at once with the file path and a hint. Codes, by area:

| Area | Codes |
|---|---|
| computed | `definition.bad_compute`, `definition.compute_cycle`, `definition.not_applicable`, `definition.unknown_field` |
| workflows | `workflow.bad_field`, `bad_state_field`, `state_not_readonly`, `no_initial_state`, `no_transitions`, `unknown_state`, `bad_from`, `bad_role`, `bad_value`, `bad_expression`, `leaves_final`, `reserved_verb`, `reserved_event`, `duplicate` |
| reports | `report.bad_field`, `bad_group`, `bad_bucket`, `bad_sort`, `bad_limit`, `no_measures`, `missing_field`, `duplicate_column`, `model_named_report` |
| notifications | `notification.bad_event`, `bad_recipient`, `no_recipients`, `bad_placeholder` |
| jobs | `job.bad_schedule`, `bad_capability`, `unknown_capability`, `bad_input` |
| plugins | `plugin.bad_abi`, `bad_module_path`, `module_missing`, `module_too_large`, `module_invalid`, `unknown_model`, `duplicate_read`, `bad_error_code`, `empty_message`, `no_hooks`, `too_many_hooks`, `duplicate_hook`, `bad_limit`, `bad_export`, `unknown_event`, `unknown_field`, `duplicate_write`, `writes_after`, `writes_unsupported`, `field_not_writable` (runtime: `plugin.failed`, `plugin.rejected`) |

## Full-text search

Opt in per model with `fulltext`, a list of stored `string`, `text`, `email`, `phone`, `url` or `enum` fields
(each at most once; anything else is `definition.bad_fulltext`):

```yaml
models:
  customer:
    fulltext: [name, notes]
```

`sotun migrate` adds one GIN index over `to_tsvector('simple', ...)` of those fields. Then `GET .../customer?q=alice wonder`
and the `q` input of `<app>.<model>.list` and `.export` (also over MCP) search it, ANDed with `filter`.

- Syntax is web-search style: words are ANDed, `"a phrase"`, `a or b`, `-excluded`. Case does not matter.
- The `simple` configuration does no stemming and no stop words, so English and Persian behave alike. There is no
  prefix matching (`alic` does not find `Alice`) and no relevance ranking: rows keep the normal list order.
- A blank `q` is ignored. Over 200 characters is `400 query.bad_search`. A model without `fulltext` is
  `400 query.no_fulltext`.
- A caller who may not read some of the fields is searched over only the readable ones (none readable: no rows),
  so a masked field cannot be probed. That path scans instead of using the index.

## Files

Files are stored outside the database, behind a store chosen by the server (`SOTUN_FILES_BACKEND`: `local` disk or an
S3-compatible `s3`; see [deployment.md](deployment.md)). Each file belongs to one workspace, is read through the same
row-level security as records, and is audited (`files.file.upload` and `.delete`).

| Capability | REST | Notes |
|---|---|---|
| `files.file.upload` | `POST /api/v1/t/{slug}/files?name=report.pdf` with the raw bytes and `Content-Type` | `201` and `{id, name, content_type, size, sha256, created_at}` |
| `files.file.list` | `GET .../files?limit=&before_id=` | `{items, next_before_id}` |
| `files.file.get` | capability call (MCP, CLI, `POST .../cap/files.file.get`) | metadata only; `GET .../files/{id}` is the download |
| `files.file.download` | `GET .../files/{id}` | attachment; `?inline` only for png, jpeg, gif, webp; not an MCP tool |
| `files.file.delete` | `DELETE .../files/{id}` | |

Errors: `file.too_large` 413, `file.type_not_allowed` and `file.type_mismatch` 415, `file.empty` 400, `file.not_found` 404.
Put the returned object in a `file` field to attach it to a record. The id is not validated when the record is saved and
deleting a file does not edit records that mention it.
