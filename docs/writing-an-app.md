# Writing an app

An app is a folder of YAML files. You do not write SQL, routes, forms or permission checks: Sotun
builds tables, capabilities, REST routes, MCP tools, OpenAPI and screens from the folder. This
walkthrough builds a small **library** app. Every file below passes `sotun validate`.

## 1. Scaffold

```bash
sotun new library            # creates apps/library/ (or: sotun new library --dir /path)
```

Or make the folder by hand. Layout:

```text
apps/library/
  app.yaml
  models/book.yaml
  workflows/book.yaml
  views/book_list.yaml  book_form.yaml  book_kanban.yaml
  reports/by_status.yaml
  notifications/lost.yaml
  jobs/            (optional)
  policies.yaml
  seed/            (optional sample data, loaded by tools/seed_apps.py)
```

One file per thing; the file name (without `.yaml`) is its key. All of these can also be written
inline in `app.yaml`.

## 2. The app and its model

```yaml
# app.yaml
app: library
version: 0.1.0
title: { en: Library, fa: کتابخانه }
```

```yaml
# models/book.yaml
title: { en: Book, fa: کتاب }
title_plural: { en: Books, fa: کتاب‌ها }
display: title                 # the field that names a record in lists and links
sort: [title]
fields:
  title:  { type: string, required: true, max: 200, label: { en: Title, fa: عنوان } }
  isbn:   { type: string, unique: true, max: 20 }
  price:  { type: money, min: 0 }
  copies: { type: int, default: 1, min: 0 }
  status: { type: enum, values: [available, lent, lost], default: available, readonly: true, index: true }
  value:  { type: money, compute: "round(price * copies, 2)" }     # read only, calculated on read
  notes:  { type: text }
```

What you get from this alone: a table `library_book` per workspace, with `id`, `tenant_id`,
`created_at/by`, `updated_at/by`, `archived_at` and `version` added for you, row level security,
audit, soft delete (`archive` is on by default), optimistic locking, and the capabilities
`library.book.list/get/create/update/delete/restore/export/import` on REST, MCP and CLI.

Field types: `string text email phone url int decimal money bool date datetime enum ref many2many
one2many json file`. Money and decimals are exact (strings in JSON). See `definition-reference.md`.

Links between models use `ref`:

```yaml
member: { type: ref, to: member, on_delete: restrict }     # many2one
tags:   { type: many2many, to: tag }
```

## 3. A workflow

A workflow turns an `enum` field into a state machine. The field must be `readonly` (nobody sets it
by hand) and have a default.

```yaml
# workflows/book.yaml
model: book
field: status
final: [lost]
transitions:
  lend:      { from: available, to: lent }
  give_back: { from: lent, to: available }
  lose:      { from: [available, lent], to: lost }
```

Each transition is a capability: `library.book.lend`, `library.book.give_back`, `library.book.lose`. Add
`guard`, `require`, `accept`, `set`, `roles` and `tier` when you need them (see the reference).

## 4. Views

Views tell a UI how to show a model. They never change what the API allows.

```yaml
# views/book_list.yaml
model: book
type: list
columns: [title, isbn, status, price, copies]
sort: [title]
search: [title, isbn]
```

```yaml
# views/book_form.yaml
model: book
type: form
sections:
  - { title: { en: Book }, fields: [title, isbn, status] }
  - { title: { en: Stock }, fields: [price, copies, notes] }
```

```yaml
# views/book_kanban.yaml
model: book
type: kanban
group_by: status
columns: [title, isbn]
```

## 5. A report

```yaml
# reports/by_status.yaml
model: book
title: { en: Books by status }
group_by: [status]
measures:
  books:  { op: count }
  copies: { op: sum, field: copies }
totals: true
```

It becomes the capability `library.report.by_status` (call it on any door).

## 6. A notification and a job

```yaml
# notifications/lost.yaml
model: book
on: library.book.lost.v1        # a workflow transition emits an event named after its target state
to: [created_by]
title: { en: "Book lost: {title}" }
body:  { en: "{title} was marked lost" }
```

`to` takes `created_by`, `updated_by`, a user field, a user id, and for `inbox` / `email` also `members` (every active member) or `others` (everyone but the creator).


```yaml
# jobs/nightly_report.yaml
schedule: "0 6 * * *"            # cron in UTC
capability: library.report.by_status
```

## 7. Permissions

Nothing is allowed by default for ordinary members: you grant it.

```yaml
# policies.yaml
permit:
  - roles: [library.librarian]
    capabilities: [library.*]
  - roles: [member]
    capabilities: ["library.*.list", "library.*.get", library.report.by_status]
forbid:
  - roles: [member]
    capabilities: [library.book.lose]
```

Workspace owners and admins can do everything. Roles are `owner`, `admin`, `member` or
`<app>.<role>`, and you assign them with `PATCH /api/v1/t/{slug}/members/{user_id}` with
`{"roles":["library.librarian"]}`. Policies can also narrow rows (`when: {owner: true}`) and hide
fields (`fields: {deny: [notes]}`).

## 8. Check, migrate, run

```bash
sotun validate                 # every problem at once, with file path, code and a hint
sotun plan --fresh             # the SQL a new workspace would get
sotun migrate                  # apply it to every existing workspace
sotun serve
```

If you made a mistake the validator tells you where. A typo such as `colums:` is rejected with a "did
you mean". Migrations are safe by default: create table, add column or index, widen a type run
automatically; drops and lossy changes are planned but skipped unless you pass
`sotun migrate --allow-destructive`. Rename with `renamed_from: old_key` on the model or field so
data is kept.

### Edit with hot reload

```bash
sotun dev apps/library          # one app folder, or a folder of apps
```

`sotun dev` starts the server on `127.0.0.1:8700`, creates a dev workspace `dev` (login
`dev@sotun.local`, the password is printed on start), migrates it and serves the web app. Then it
watches your definition files. Every save is re-validated and applied without a restart: new
models and fields appear in the running server and the open browser page reloads by itself.

If a save is wrong, the terminal and the browser show every problem at once (file path, error code,
hint) and the previous definitions keep serving. Fix the file and save again. Destructive changes
(dropping a field or model) are not run in dev: you get a warning, and `sotun migrate
--allow-destructive` is the explicit way. Flags: `--bind` (loopback only), `--web <dir>`,
`--lang en|fa`, `--poll` (or `SOTUN_DEV_POLL=1`, for network drives and containers). It refuses to
start with `SOTUN_ENV=prod` and against a database on another machine (set `SOTUN_DEV_ALLOW_REMOTE_DB=1` only if you really mean it), and it answers only requests addressed to `localhost` or a loopback IP. Ctrl-C ends it even with browser tabs open; a tab opened before a restart reloads itself. Rust hooks are compiled in and are not reloaded, only YAML.

## 9. Try it

```bash
sotun call library.book.create --tenant demo --json '{"fields":{"title":"Dune","price":"9.99"}}'
sotun call library.book.lend   --tenant demo --json '{"id":"<uuid>"}'
sotun call library.report.by_status --tenant demo --json '{}'
```

Open the web app: the new screens are there, in English and Persian where you wrote both labels.

## Tips

- Model keys and app keys are lowercase with underscores (`^[a-z][a-z0-9_]{0,62}$`). A table is `<app>_<model>` and must fit 63 characters.
- Do not declare the system columns (`id`, `created_at`, ...): they are reserved.
- Prefer a workflow transition over letting people edit a status field. The transition is audited, guarded and emits an event.
- Use `stored: true` on a computed field only when you need to filter, sort or report on it.
- Look at `apps/crm`, `apps/accounting` and `apps/portal` for bigger, working examples.
- For logic that YAML cannot express, see `hooks.md`.
