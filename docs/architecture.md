# Architecture

## Layers (a crate may depend only on crates in lower layers)

| Layer | Crates | Role |
|---|---|---|
| 0 | `sotun-types` | `Error`, `FieldError`, `Principal`, `Door`, key/slug validators. No web, no workspace deps. |
| 1 | `sotun-kernel` | Capability registry, `Plugin`/`Registrar`, `Authorizer` hook, event bus, extension points, resources. No HTTP, no SQL. |
| 1 | `sotun-model` | Definition language types + loader/validator (M2). No DB, no HTTP. |
| 2 | `sotun-core` | `Config` (env), `ApiError` (problem+json), `Json` extractor, secret/cookie helpers. |
| 2 | `sotun-db` | Pool, migrations, RLS-scoped `Tx`, `audit()`. |
| 3 | `sotun-auth` | Users, password (argon2id), sessions (cookie), API tokens (bearer `stn_…`), CSRF. |
| 3 | `sotun-tenancy` | Tenants, memberships, roles, invites, `TenantCtx` extractor. |
| 3 | `sotun-authz` | YAML `PolicySet`, implements `Authorizer`. |
| 3 | `sotun-jobs`, `sotun-notify`, `sotun-realtime` | Job queue, notifications, SSE. |
| 4 | `sotun-store` | `RecordStore` trait + Postgres impl: DDL plan/apply per tenant schema, filter and query compiler, versioned writes (M2). Owner-role DDL lives only here (D-M2-02). |
| 4 | `sotun-io` | CSV/JSON reading and writing for import/export: parsing, limits, formula-injection guard. No database code (M4). |
| 4 | `sotun-sqldump` | Streaming reader for SQL dump files (MySQL/MariaDB, SQLite): parsed as data, never executed. Depends on `sotun-types` only. |
| 4 | `sotun-engine` | `AppPlugin`: app definition -> CRUD capabilities, row scopes and field masks from policies (M2); workflows, computed fields, reports, import/export, notification rules and the job scheduler (M4). |
| 4 | `sotun-fusion` | Capability map of a foreign repository and `fusion.db` (docs/fusion). Used by `sotun-cli` only. |
| 5 | `sotun-server`, `sotun-mcp`, `sotun-cli` | Doors. |

## Request flow

```
HTTP / MCP / CLI  ->  door builds Principal (auth, tenancy)  ->  Ctx::new(&kernel, principal, door)
                  ->  Kernel::execute(ctx, "crm.lead.create", input)
                        1. capability exists            else 404 kernel.unknown_capability
                        2. exposed on this door          else 403 kernel.door_not_allowed
                        3. tenant_scoped needs tenant    else 400 tenant.required
                        4. Authorizer::authorize          (PolicySet: operator > forbid > admin > permit > deny)
                        5. handler(ctx, input) -> Result<Value>
                  ->  door renders Value or Error (problem+json / JSON-RPC error / CLI JSON)
```

Door details (MCP tools, `/api/openapi.json`, remote CLI): `doors.md`. Usage examples: `usage.md`.
Writing plugins and hooks: `hooks.md`. Security: `security.md`. Deployment: `deployment.md`.

Handlers get resources with `ctx.resource::<PgPool>()` / `ctx.resource::<Config>()` (the server
registers both) and open a scoped transaction with `sotun_db::begin(&pool, &ctx.principal)`.

## Tenancy and RLS

- Platform tables live in schema `sotun` (`migrations/0001_platform.sql`): users, sessions,
  api_tokens, tenants, memberships, invites, audit_log, jobs, notifications.
- `sotun_db::begin` sets transaction-local `sotun.user_id` / `sotun.tenant_id`
  (`set_config(..., true)`); SQL helpers `sotun.uid()`, `sotun.tid()`, `sotun.is_member(uuid)`
  read them. Tenant tables have FORCE ROW LEVEL SECURITY.
- Roles: `sotun_owner` (owns schema, runs migrations, NOBYPASSRLS) and `sotun_app` (runtime).
- App (model) data: one schema per tenant, table `<app>_<model>`, plus RLS on `tenant_id` as
  defence in depth (D-003). Created lazily by `sotun-store`; see docs/api.md.

## HTTP surface

| Route | Crate |
|---|---|
| `GET /healthz`, `GET /api/openapi.json` | server |
| `POST /api/v1/auth/{signup,login,logout}`, `GET /api/v1/auth/me`, `POST /api/v1/auth/password`, `GET/POST /api/v1/auth/tokens`, `DELETE /api/v1/auth/tokens/{id}` | auth |
| `GET/POST /api/v1/tenants`, `GET /api/v1/t/{slug}`, `GET /api/v1/t/{slug}/members`, `PATCH/DELETE /api/v1/t/{slug}/members/{user_id}`, `POST /api/v1/t/{slug}/invites`, `POST /api/v1/invites/accept` | tenancy |
| `GET /api/v1/t/{slug}/notifications?unread=`, `POST /api/v1/t/{slug}/notifications/{id}/read` | notify |
| `GET /api/v1/t/{slug}/events?kinds=a,b` (SSE) | realtime |
| `GET/POST/PATCH/DELETE /api/v1/t/{slug}/{app}/{model}[/{id}[/restore]]` (REST CRUD, see `api.md` and `usage.md`) | server |
| `GET /api/v1/t/{slug}/meta` (models, fields, views, workflows for the browser app) | server |
| `GET /api/v1/capabilities`, `POST /api/v1/cap/{id}`, `POST /api/v1/t/{slug}/cap/{id}` | server |
| `POST /mcp`, `POST /mcp/{slug}` (MCP over Streamable HTTP, stateless) | server |
| everything else: `web/dist` (SPA fallback) when built | server |

Auth: cookie `sotun_session` (web) or `Authorization: Bearer stn_…` (agents). Cookie-authenticated
unsafe requests must send header `X-Sotun: 1` (CSRF). Errors: RFC 9457 problem+json with `code`.
