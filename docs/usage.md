# Using Sotun: REST, MCP and CLI

Sotun has three doors. They all end in the same function (`Kernel::execute`), so the same
permissions, tenant isolation, audit trail and events apply whichever you use.

| Door | Best for | Auth |
|---|---|---|
| REST over HTTP | web apps, scripts, integrations | session cookie or `Authorization: Bearer` |
| MCP | AI agents (Claude, Cursor, any MCP client) | `Authorization: Bearer stn_...` |
| CLI | operators, cron, quick checks | token for a remote server, or the database for local use |

Everything an app defines is a **capability** with an id `<app>.<model>.<verb>`, for example
`crm.deal.create`, `crm.deal.win` (a workflow transition), `crm.report.pipeline`,
`crm.company.import`. List them all: `GET /api/v1/capabilities` or `sotun caps`.

## Authentication

- **Session**: `POST /api/v1/auth/login` returns `{user, token}` and sets the cookie
  `sotun_session` (HttpOnly, SameSite=Lax, Secure when `SOTUN_ENV=prod`, 30 days). The same value
  works as `Authorization: Bearer <token>`.
- **API token**: `POST /api/v1/auth/tokens` with `{name, tenant_id?, expires_in_days?, read_only?}`. Returns
  `stn_...` once. Optional pin to one workspace. Revoke with `DELETE /api/v1/auth/tokens/{id}`.
- **Cookie writes need a header**: a request authenticated by the cookie that uses POST, PATCH or
  DELETE must also send `X-Sotun: 1` (CSRF guard). Bearer requests do not need it.
- `GET /api/v1/auth/me` tells you who you are, plus `memberships` (tenant_id, slug, name, roles per active workspace) so a client can show the right area after login (D-ME-ROLES, DP App G15).

## REST

Base: `/api/v1`. Errors are `application/problem+json` with a stable `code`; validation errors carry an
`errors[]` list with `path`, `code`, `message` and `hint`.

### Platform routes

| Route | What |
|---|---|
| `GET /healthz` | liveness |
| `POST /api/v1/auth/{signup,login,logout}`, `GET /api/v1/auth/me`, `PATCH /api/v1/auth/me` (own `display_name` and `email`, needs `current_password` and a session) | accounts |
| `GET/POST /api/v1/auth/tokens`, `DELETE /api/v1/auth/tokens/{id}` | API tokens (session only) |
| `GET/POST /api/v1/tenants`, `GET /api/v1/t/{slug}` | workspaces |
| `GET /api/v1/t/{slug}/members`, `PATCH/DELETE .../members/{user_id}` | members and roles |
| `POST /api/v1/t/{slug}/invites`, `POST /api/v1/invites/accept` | invitations |
| `GET /api/v1/t/{slug}/notifications`, `POST .../notifications/{id}/read` | in-app inbox |
| `GET /api/v1/t/{slug}/events?kinds=crm.,sotun.` | live events (Server-Sent Events); `kinds` is a list of prefixes |
| `GET /api/v1/t/{slug}/meta` | app, model, view and workflow definitions for UI clients |
| `GET /api/v1/capabilities` | every capability with its JSON Schema |
| `POST /api/v1/cap/{id}` and `POST /api/v1/t/{slug}/cap/{id}` | call any capability by id |
| `GET /api/openapi.json` | OpenAPI 3.1 of all of the above and every model route |

### Model routes

`/api/v1/t/{slug}/{app}/{model}`

| Request | Does | Notes |
|---|---|---|
| `GET /` | list | query: `filter` (JSON), `q` (full-text search, needs `fulltext` on the model), `sort` (`name`, `-created_at`), `limit` (default 50, max 200), `cursor`, `include_archived`, `fields` |
| `POST /` | create | body is the field object; `201` + `ETag` |
| `GET /{id}` | read | `ETag` is the record version |
| `PATCH /{id}` | update | send the version you read: `If-Match: "3"` or `?version=3`; stale is `412 record.version_conflict` |
| `DELETE /{id}` | delete or archive | same version rule |
| `POST /{id}/restore` | restore an archived record | models with `archive: true` |

```bash
T="Authorization: Bearer $SOTUN_TOKEN"; B=http://127.0.0.1:8700/api/v1/t/demo
curl -s -H "$T" "$B/crm/company?limit=5&sort=-created_at"
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST "$B/crm/company" -d '{"name":"Acme Ltd"}'
curl -s -G -H "$T" "$B/crm/deal" --data-urlencode 'filter={"stage":"won","amount":{"gte":"1000"}}'
```

Money and decimals are JSON **strings** (`"1234.50"`), never floats. Filter language: see
`definition-reference.md`.

### Calling a capability by id

Use this for anything that is not plain CRUD: workflow transitions, reports, import and export.
The body is the capability input. Note the CRUD verbs take `{fields: {...}}` here, unlike the REST
route where the body is the fields.

```bash
C="$B/cap"
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.company.create -d '{"fields":{"name":"Acme Ltd"}}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.company.list -d '{"limit":10}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.report.pipeline -d '{}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.deal.win -d '{"id":"<uuid>","fields":{"amount":"5000.00"}}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.company.import \
  -d '{"format":"json","data":[{"name":"A"},{"name":"B"}],"mode":"upsert","key":"name"}'
```

Send `Idempotency-Key: <string>` on a command to make a retry safe.

### Live events

```bash
curl -N -H "$T" "$B/events?kinds=crm.deal."
```

Event kinds look like `crm.deal.created.v1`, `crm.deal.deal_won.v1`, `crm.deal.transitioned.v1`.

## MCP (for agents)

Sotun is an MCP server. Every capability that is exposed on the MCP door becomes a tool whose name
is the capability id with `.` replaced by `__` (`crm__deal__create`), with its JSON Schema as the
input schema. The agent also gets resources: `sotun://apps`, `sotun://apps/{app}`,
`sotun://capabilities` and `sotun://docs/agent-guide`.

**Streamable HTTP** (stateless): `POST /mcp` (global) or `POST /mcp/{slug}` (inside a workspace).

```bash
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST http://127.0.0.1:8700/mcp/demo \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST http://127.0.0.1:8700/mcp/demo \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"crm__company__list","arguments":{"limit":3}}}'
```

A failed tool call returns a normal result with `isError: true` and the problem+json as text, so the
agent can read the reason and fix its input.

**stdio bridge** for clients that start a command (Claude Desktop, Cursor, Claude Code):

```json
{ "mcpServers": { "sotun": {
    "command": "sotun",
    "args": ["--server", "http://127.0.0.1:8700", "mcp", "--tenant", "demo"],
    "env": { "SOTUN_TOKEN": "stn_..." } } } }
```

The bridge forwards to the running server, so the agent never needs database access. Agents act with
the token owner's permissions: give an agent its own token for a user whose role is limited (policies
can also `forbid` capabilities on the `mcp` and `ai` doors). The MCP endpoint checks the `Origin`
header against the request host or `SOTUN_PUBLIC_URL`, to stop a web page from driving it.

Read `docs/agent-guide.md` (also served as `sotun://docs/agent-guide`): it is written for the agent.

## CLI

```text
sotun serve                               run the HTTP server (SOTUN_* env / .env)
sotun dev <path> [--bind addr] [--web dir] [--lang en|fa] [--poll]
                                          run an app folder and apply every save live (loopback, not prod)
sotun migrate [--tenant uuid] [--allow-destructive] [--platform-only]
                                          platform migrations, app tables, open provisioning requests
sotun provisioner [--once]                create the model schemas `serve` asked for (owner URL)
sotun doctor                              check config, database and loaded apps
sotun validate [dir]                      check app definitions, every problem at once
sotun new <app> [--dir apps]              scaffold an app folder
sotun plan [--tenant uuid | --fresh]      print the DDL a migration would run
sotun gen openapi [-o file]               OpenAPI without a database
sotun caps                                list capabilities
sotun call <capability> ['{...}' | - | @file] [--data '{...}'] [--tenant t] [--idempotency-key k]
                                          call one capability (input from an argument, stdin or a file)
sotun login --email you@x.com             prints a session token (password: SOTUN_PASSWORD or --password-stdin)
sotun token create|list|revoke            API tokens
sotun operator grant|revoke <email> | list
                                          platform operators (local database only)
sotun mcp [--tenant ...]                  MCP over stdio
```

Local mode (no `--server`) talks to the database directly as the operator and needs the two database URLs.
Remote mode (`--server URL` or `SOTUN_SERVER`, plus `--token` or `SOTUN_TOKEN`) goes through HTTP as the
token's user. `--json` makes any command print JSON.

`https://` servers are reached with the system `curl` (there is no TLS library inside the binary).
