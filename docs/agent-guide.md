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

## Errors
problem+json: `{status, code, detail?, errors:[{path,code,message,hint?}], retry_after_secs?}`.
Branch on `code`, apply `hint`s, retry only `conflict.retry`, `rate_limited`, `server.unavailable`.

## Live events
`GET /api/v1/t/{slug}/events?kinds=crm.lead.` (SSE, prefix filter, keep-alive 15 s).
