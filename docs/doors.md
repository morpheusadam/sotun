# Doors: MCP, OpenAPI, CLI remote mode (M3)

Every door ends in `Kernel::execute`; authorization and tenant isolation are the same as REST.

## MCP

Hand-written MCP server (JSON-RPC 2.0, protocol revision 2025-06-18, older revisions are echoed back).
Methods: `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`,
`notifications/*`. Tool name = capability id with `.` replaced by `__` (`crm__lead__create`).
Every capability exposed on the MCP door is a tool, generated CRUD included; the input schema
is the capability's JSON Schema derived from the model; the output schema is attached too.
Failures come back as a tool result with `isError: true` and the problem+json as text.

Resources: `sotun://apps`, `sotun://apps/{app}`, `sotun://apps/{app}/models/{model}`, `sotun://capabilities`,
`sotun://docs/agent-guide` (the loaded definitions and the agent guide; policies are not exposed).

- **Streamable HTTP**: `POST /mcp` (global) and `POST /mcp/{slug}` (workspace). Stateless: a request
  gets `200` with one JSON body, or `202` for notifications. `GET` and `DELETE` return `405`.
  Auth: `Authorization: Bearer stn_...` (API token) or a session. A token pinned to a workspace
  that is used on `/mcp` acts in its own workspace; on `/mcp/{other}` it gets `403 auth.token_tenant_mismatch`.
  A user who is not a member of `{slug}` gets `404 tenant.not_found`.
- **stdio**: `sotun mcp [--tenant <uuid>]` (newline-delimited JSON). With `SOTUN_TOKEN` / `--token`
  the caller is that token's user (same rules as `/mcp`); without one it is the local operator
  (a warning is logged; the operator needs the workspace uuid).
- **Bridge**: `sotun --server URL --token T mcp [--tenant slug]` forwards stdio to a running
  server's `/mcp` or `/mcp/{slug}`. Use this in an MCP client config so the agent never needs DB access.

Client config example (stdio bridge):

```json
{ "mcpServers": { "sotun": { "command": "sotun", "args": ["--server", "http://127.0.0.1:8700", "mcp", "--tenant", "acme"],
  "env": { "SOTUN_TOKEN": "stn_..." } } } }
```

## OpenAPI

`GET /api/openapi.json` (public, no secrets: it describes the registry) returns OpenAPI 3.1 built
from the capability registry: auth, token, tenant routes, `/api/v1/cap/{id}`, and per model the
REST routes with request/response schemas. `sotun gen openapi [-o file] [--apps dir] [--server-url url]`
writes the same document without a running server and without a database (a lazy pool, never used).

## CLI remote mode

```text
sotun --server http://127.0.0.1:8700 login --email you@x.com --password-stdin   # password from stdin or SOTUN_PASSWORD, never argv
sotun --server URL --token $TOKEN caps
sotun --server URL --token $TOKEN call crm.lead.create --tenant acme --json '{"fields":{"name":"A"}}'
sotun --server URL --token $SESSION token create --name ci --tenant acme --days 90
sotun --server URL --token $SESSION token list
sotun --server URL --token $SESSION token revoke <id>
sotun token create --user you@x.com --tenant acme      # local, owner DB role (no server needed)
```

`SOTUN_SERVER` and `SOTUN_TOKEN` can replace the flags. `--json <value>` after `call` is read as `--data`.
`--idempotency-key` is sent as `Idempotency-Key`. API tokens cannot manage tokens (needs a login session,
`403 auth.session_required`).

Transport: `http://` uses a small built-in HTTP/1.1 client; `https://` uses the system `curl` (config on
stdin so the token is not in the process list). There is no TLS library in the build (no openssl headers
on the build host); for untrusted networks put a TLS proxy in front and use `https://`.
