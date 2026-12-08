# Model engine API (M2)

How an app definition becomes tables, capabilities and REST routes. Crates: `sotun-model`
(definitions), `sotun-store` (Postgres), `sotun-engine` (capabilities), `sotun-server` (REST door),
`sotun-cli` (commands).

## Storage

- One Postgres schema per tenant: `t_<tenant uuid without dashes>`. One table per model:
  `<app>_<model>`. Many2many fields get a join table `<app>_<model>__<field>`.
- Every table has the system columns (see `definition-reference.md`), `enable` + `force row level
  security` and the policy `tenant_isolation` (`tenant_id = sotun.tid()`), so a tenant can never see
  another tenant's rows even through a bug in the engine.
- The schema is created on the tenant's first access (lazy) or by `sotun migrate`. DDL runs as the
  `sotun_owner` role; every query of the engine runs as `sotun_app` inside a transaction that sets
  `sotun.user_id` and `sotun.tenant_id` (`statement_timeout` 15 s).
- `<schema>.sotun_migrations` records the applied table manifest per app (fingerprint, version,
  who, when). Planning compares the definitions with the live catalogue and the manifest.
- Safe steps (create table/column/index, widen a type, add a column) run automatically. A required column without a default on a table that has rows is added as nullable and reported as a notice. Destructive steps
  (drop table or column, a lossy type change) are
  planned but skipped unless `sotun migrate --allow-destructive`. Use `renamed_from` to rename.
- Unique constraints are partial unique indexes `where archived_at is null`, so an archived record
  does not block its value.

## Capabilities

`<app>.<model>.<verb>`, registered with the kernel, tenant scoped, exposed on every door.

| Verb | Input | Output |
|---|---|---|
| `list` | `{filter?, q?, sort?, limit?, cursor?, include_archived?, fields?}` | `{items, next_cursor}` |
| `get` | `{id, fields?}` | record |
| `create` | `{fields: {...}}` (REST: the body is the fields) | record |
| `update` | `{id, version, fields: {...}}` (partial) | record |
| `delete` | `{id, version}` | the record as it was before deleting |
| `restore` | `{id}` (only models with `archive: true`) | record |

- `sort`: `"name"`, `"-created_at"`, or an array; the record id is the final tie-breaker.
  `limit` default 50, max 200. `cursor` is opaque (base64url JSON); using it with a different
  filter or sort is `400 cursor.invalid`.
- `fields`: array or comma string. Many2many and one2many values are only read when named here.
- `update` and `delete` require the `version` you read. A stale version is
  `412 record.version_conflict` and says the current version. Every change bumps `version`.
- `delete` archives (sets `archived_at`) when the model has `archive: true`, else deletes the row.
  Foreign keys follow `on_delete` for hard deletes only; archiving never triggers them.
- Events are emitted after commit: `<app>.<model>.created.v1`, `.updated.v1`, `.deleted.v1`,
  `.restored.v1`, with `{app, model, id, version}`.
- Audit rows (`sotun.audit_log`) name the changed fields, never their values.

## REST door

Base: `/api/v1/t/{slug}/{app}/{model}`. Auth as in M1 (session cookie or `Authorization: Bearer`).

| Method and path | Capability | Success |
|---|---|---|
| `GET /` | `list` (query: `filter` as JSON, `q` full-text, `sort`, `limit`, `cursor`, `include_archived`, `fields`) | 200 |
| `POST /` | `create` (body = field object) | 201 + `ETag` |
| `GET /{id}` | `get` | 200 + `ETag` |
| `PATCH /{id}` | `update` (body = fields to change; version in `If-Match: "3"` or `?version=3`) | 200 + `ETag` |
| `DELETE /{id}` | `delete` (version as above) | 200 |
| `POST /{id}/restore` | `restore` | 200 + `ETag` |

`ETag` is the record version. Money and decimals are strings. Errors are problem+json with a
stable `code` (`validation.failed` with per-field `errors[]`, `record.not_found`,
`record.version_conflict`, `record.archived`, `conflict.duplicate`, `conflict.reference`, `conflict.retry`,
`forbidden.field`, `authz.denied`, `cursor.invalid`, `query.bad_filter`, `filter.unknown_field`; authoring tools add `app.not_found`, `model.not_found`,
`app.apply_requires_operator`, `app.destructive_change`, `app.destructive_other_app`, `definition.app_missing`, `definition.bad_file_name`,
`definition.file_too_large`, `definition.too_many_files`, `definition.bundle_too_large`, see `AI-AGENTS.md`).
Unknown field names answer with a "did you mean" hint. A record hidden by a row scope answers 404.

The same capabilities are reachable through the generic door `POST /api/v1/t/{slug}/cap/{id}`.

## Rust API

`sotun-store`
: `PgStore::new(pool, owner_url, apps)`; `plan_tenant(uuid)`, `migrate_tenant(uuid,
  allow_destructive)`, `plan_fresh(&Catalog)`, `tenant_schemas()`; the `RecordStore` trait
  (`list/get/create/update/delete/restore`) behind `StoreHandle`, which the server registers as a
  kernel resource. `Plan` has `steps` (`StepKind::Safe | Destructive | Notice`), `is_empty()`,
  `has_destructive()` and `render()` (an SQL script).

`sotun-engine`
: `AppPlugin::new(app_def)` registers the capabilities of one app with the kernel; `Access` turns
  the caller's policy rules into a row scope and field masks for the store.

`sotun-model`
: `load_app(dir)`, `validate_app`, `validate_apps` (cross-app), `Filter`, `dependency_order`.

## CLI

```text
sotun new <app> [--dir apps]          scaffold app.yaml, a model and policies.yaml, then validate it
sotun validate                        check every app in SOTUN_APPS_DIR
sotun plan [--tenant <uuid>|--fresh]  print the SQL a migrate would run (no changes)
sotun migrate [--tenant <uuid>] [--allow-destructive] [--platform-only]
                                      platform migrations, then every tenant schema (or one)
```

`plan`/`migrate` find tenants by the schemas that exist (the tenants table is under RLS), so a
tenant is created in the database on its first request; `--tenant` takes the uuid.

M3 doors (MCP, `/api/openapi.json`, remote CLI, tokens): see `doors.md`.

## Behaviour capabilities (M4)
| Capability | Kind / tier | Input | Output |
|---|---|---|---|
| `<app>.<model>.<transition>` | command / `post` (or the transition's `tier`) | `{id, version?, fields?}` | the record after the move |
| `<app>.report.<key>` | query / read | `{filter?, limit?, include_archived?}` | `{rows, totals?}` |
| `<app>.<model>.export` | query / read | `{format, filter?, q?, sort?, include_archived?, limit?, fields?}` | `{format, count, truncated, columns, data}` |
| `<app>.<model>.import` | command / draft | `{format, data, mode?, key?, dry_run?, on_error?}` | `{dry_run, total, created, updated, failed, errors, ...}` |

Transition errors: 403 `workflow.role_required`, 409 `workflow.invalid_transition`,
`workflow.final_state`, `workflow.archived`, `workflow.guard_failed`, 422 `workflow.required`,
`workflow.field_not_accepted`, 412 `record.version_conflict`. Events: `<app>.<model>.<event>.v1` and
`<app>.<model>.transitioned.v1`. Computed fields appear in every record the API returns (virtual ones
only when all inputs are readable by the caller); `stored` ones can be filtered and sorted, and writing
either kind is `422 validation.readonly`. Full details and examples: `definition-reference.md`.

## Meta endpoint (integration)

`GET /api/v1/t/{slug}/meta` (any member of the workspace) returns what the web UI kit needs to draw an app:
`{apps: [{app, version, title, models, views, workflows?}]}`. Fields come with type, label, required,
readonly (also for computed fields), enum values, scale and `to` (`<app>.<model>`); one2many and many2many
fields are not listed. `views` are keyed `<model>.list|form|kanban` (the app's first view of a kind replaces the
default, later ones are `<model>.<view key>`). `workflows` is keyed by model with the transitions
(`name, title, from[], to, capability, accept`); call a transition with `POST /api/v1/t/{slug}/cap/{capability}`
and body `{id, version}`, because the state field itself is read-only. See D-INT-01 to D-INT-07.

## Files

Raw-body routes under `/api/v1/t/{slug}/files` (not JSON): `POST ?name=` upload (`201`), `GET` list, `GET /{id}` download,
`DELETE /{id}`; metadata only through the `files.file.get` capability. Capabilities `files.file.upload|get|list|delete` are also MCP tools;
`files.file.download` is REST and CLI only. Errors: `file.too_large` 413, `file.type_not_allowed` / `file.type_mismatch`
415, `file.empty` 400, `file.not_found` 404. Details in [definition-reference.md](definition-reference.md#files).

## Full-text search

`?q=` on a model list (and `q` in the MCP `list` and `export` tools) searches the fields in the model's `fulltext` key.
Errors: `query.bad_search` (over 200 characters), `query.no_fulltext` (model has no `fulltext`). See
[definition-reference.md](definition-reference.md#full-text-search).
