# Agent guide: driving Sotun

## Discover
- HTTP: `GET /api/v1/capabilities` returns `{items:[{id,title,description,kind,tier,input_schema,expose,tenant_scoped,idempotent}], apps:[...]}`.
- CLI: `sotun caps --json`.
- MCP: `POST /mcp` or `POST /mcp/{slug}` (`tools/list`); tool name = capability id with `.` replaced by `__`. stdio: `sotun mcp`. See `doors.md`.
- OpenAPI 3.1: `GET /api/openapi.json` or `sotun gen openapi -o openapi.json`.

## Authenticate
1. `POST /api/v1/auth/signup {email,password,display_name}` then `POST /api/v1/auth/login`.
2. `POST /api/v1/auth/tokens {name, tenant_id?, expires_in_days?}` returns a bearer token `stn_…` (shown once).
   A token pinned to a tenant cannot act in another tenant.
3. Send `Authorization: Bearer stn_…`. No CSRF header needed for bearer calls.

## Call
- Global: `POST /api/v1/cap/sotun.system.ping` body `{}`.
- Tenant: `POST /api/v1/t/{slug}/cap/{id}` body = input JSON; add `Idempotency-Key: <uuid>` on commands.
- CLI (local operator, full rights): `sotun call <id> '<json>' --tenant <uuid>`.
- CLI remote: `sotun --server URL --token stn_... call <id> --tenant <slug> --json '<json>'` (see `doors.md`).

## Author apps (app-from-prompt)
An agent can create and evolve apps with MCP tools; Sotun makes no model call itself. Full guide with a prompt template: `AI-AGENTS.md`.
1. `sotun__app__list`, `sotun__model__list`, `sotun__model__describe` (any member) to see what exists; `sotun__app__source` (admin) returns the YAML files of an app.
2. `sotun__app__draft {files}` validates the whole bundle (`{"app.yaml": "...", "models/x.yaml": "..."}`), writes nothing, and returns every error with `path` and `hint`, plus the change against the installed version. Repeat until `ok: true`.
3. `sotun__app__apply {files}` is a dry run by default: it returns the DDL plan (`safe`, `destructive`, `notice`). `dry_run: false` installs and needs a platform operator (`app.apply_requires_operator`); a destructive plan also needs `allow_destructive: true` (`app.destructive_change`). After an apply `restart_required` is true: restart `sotun serve`.

## Errors
problem+json: `{status, code, detail?, errors:[{path,code,message,hint?}], retry_after_secs?}`.
Branch on `code`, apply `hint`s, retry only `conflict.retry`, `rate_limited`, `server.unavailable`.

## Live events
`GET /api/v1/t/{slug}/events?kinds=crm.lead.` (SSE, prefix filter, keep-alive 15 s).
