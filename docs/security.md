# Security model

What Sotun protects, how, and what it leaves to you. Read this before you put an instance on the
internet.

## The short version

- Every tenant's data sits in its own PostgreSQL schema, and row-level security (RLS) checks it
  again on every query. A bug in application code should not be able to read another tenant.
- The runtime database role cannot change the schema and cannot bypass RLS.
- Passwords are hashed with Argon2id. Session and API token values are stored only as SHA-256.
- All three doors (HTTP, MCP, CLI) end in one `Kernel::execute` call, so one authorisation check
  covers all of them.
- There is no TLS inside the binary. Put a reverse proxy in front. Login failures and sign-ups are rate-limited in the process (see Limits), as a second line behind the proxy.

## Two database roles

| Role | Used by | Can do |
|---|---|---|
| `sotun_owner` | `sotun migrate` and `sotun provisioner` only (`SOTUN_OWNER_DATABASE_URL`) | Create and alter the platform schema, create tenant schemas and tables. `NOBYPASSRLS`. |
| `sotun_app` | `sotun serve` (`SOTUN_DATABASE_URL`) | Read and write rows. No DDL. `NOBYPASSRLS`. |

The server process holds the `sotun_app` password only. `sotun serve` drops any owner URL from its
configuration (and refuses `SOTUN_SERVE_WITH_OWNER=1` in prod), so a flaw in the web process cannot run
DDL. When a workspace needs a schema, the server files a request in `sotun.provision_requests` (a
`sotun_app` insert allowed only for a workspace the caller belongs to) and the separate `sotun provisioner`
process, which holds the owner URL, applies it; until then the request answers `503 store.provisioning`.
DDL is issued from one place in the code, `sotun-store`, and only from the owner pool.

Neither role is a superuser. Do not run Sotun as `postgres`: a superuser bypasses RLS and the whole
isolation story is gone.

## Row-level security

Every request runs in one transaction. At the start the engine sets two transaction-local values:

```
sotun.user_id    the authenticated user
sotun.tenant_id  the workspace of the request
```

The platform tables `sotun.tenants`, `sotun.memberships`, `sotun.invites`, `sotun.audit_log` and
`sotun.notifications` carry policies that read these values through the helpers `sotun.uid()`,
`sotun.tid()` and `sotun.is_member(tenant)`. The tables that are read before a request has a
user or workspace (`sotun.users`, `sotun.sessions`, `sotun.api_tokens`) and the job queue
(`sotun.jobs`) have no RLS: they are reached only through the auth and jobs code, and the runtime
role has just the grants those paths need. Tenant tables use `FORCE ROW LEVEL SECURITY`, so even the table owner is
subject to the policy `tenant_isolation`:

```
tenant_id = sotun.tid()
```

On top of that, each tenant has its own schema `t_<uuid>`; tables are named `<app>_<model>`. The
schema split limits the blast radius of a mistake, and RLS catches what the split cannot.

Because the values are transaction-local (`set_config(..., true)`), a pooled connection cannot
carry one request's identity into the next.

## Authentication

| Credential | Where | Notes |
|---|---|---|
| Session cookie `sotun_session` | Browser | 30 days, `HttpOnly`, `SameSite=Lax`, `Secure` when `SOTUN_ENV=prod`. |
| Session value as Bearer | CLI, scripts | Same value as the cookie, sent as `Authorization: Bearer <value>`. |
| API token `stn_...` | Agents, integrations | Created with `POST /api/v1/auth/tokens`. Shown once. Optional workspace pin. Every token expires: 90 days unless `expires_in_days` says otherwise, at most 365 (the REST API and the CLI share this rule). With `read_only: true` it may only read: every write is refused with `403`. Revoke at any time. |

Only `sha256(secret)` is stored. A database leak does not reveal usable tokens or session values.

Token management (create, list, revoke) requires a session. An API token that tries it gets
`403 auth.session_required`, so a leaked token cannot mint more tokens.

Nobody is a platform operator by default, not even the first user. Grant it on the server with
`sotun operator grant <email>` (also `revoke` and `list`). It needs database access, so it cannot be
done over the network.

A token pinned to a workspace works only in that workspace. Pin tokens whenever you can: an agent
that works on one workspace should hold a token for that one.

### CSRF

A request authenticated by cookie with an unsafe method (`POST`, `PATCH`, `PUT`, `DELETE`) must
carry the header `X-Sotun: 1`. A cross-site form cannot set a custom header, and `SameSite=Lax`
keeps the cookie off cross-site subrequests. Bearer-authenticated requests need no header, since a
browser never attaches a bearer on its own.

### Passwords

- Argon2id with the library defaults (random salt, PHC string).
- At most a few hashes run at the same time (a semaphore sized to the CPU count, 2 to 8). A burst of
  logins or sign-ups waits up to 5 s and then gets `429`, so it cannot pin every core.
- Length 10 to 256 characters, and a list of weak passwords is refused (`422 auth.weak_password`).
- Login gives the same answer (`401`) for an unknown email, a wrong password and a disabled account, and an unknown email still costs one Argon2 verification, so timing does not reveal which emails exist.

## Authorisation

`Kernel::execute` checks the caller in a fixed order:

1. Does the capability exist? (`404 kernel.unknown_capability`)
2. Is it exposed on this door? (`403 kernel.door_not_allowed`)
3. Does it need a workspace and is there one? (`400 tenant.required`)
4. The authorizer decides: **operator > forbid > admin > permit > deny**.

The authorizer is the YAML `policies.yaml` of each app (see `definition-reference.md`). A `forbid`
rule beats a `permit`; with no matching rule the answer is deny. Roles are per workspace
(`PATCH /api/v1/t/{slug}/members/{user_id}` with `{"roles": [...]}`).

### Owners

Only an owner (or a platform operator) can invite someone as owner, give the owner role, change
the roles of an owner, or remove another owner. An admin manages every other member
(`403 tenant.owner_required` otherwise). A workspace always keeps at least one owner. Accepting an
invite adds a member; it never rewrites the roles of someone who is already in.

Policies can also narrow rows (`when`) and hide fields (`fields`). These run inside the engine on
every read, list, export and report, whichever door the request came through. The live event
stream (`GET /events`) applies the same policy on its own path, described below.

A policy file is checked when it loads. A `fields` value that is not a list of names, or an object
with only `allow`, `deny`, `read` and `write` (each a list of names), is refused with
`policy.invalid_fields`; a `when` that is not a valid row filter is refused with
`policy.invalid_when`. Both errors name the file and the index of the rule. If a malformed mask
still reaches the engine, it denies every field (read and write) instead of ignoring the mask.

### Related records and inherited fields
A member who may read an order does not automatically read everything it points at:
- A `one2many` or `many2many` field is hidden unless the caller may `list` the target model with
  no row scope. A target that does not exist, is forbidden, or is limited by `when` hides the field.
- A field a child copies from its parent (`parent.inherit`) is hidden unless the caller may `get`
  the parent, read the source field there, and the parent has no `when` row scope for them (the
  child row cannot be tied to one parent row here, so a scoped parent hides the copy).
Owners, admins and operators see every field.

### Live events
`GET /api/v1/t/{slug}/events` filters every event on the subscriber's own principal:
- A record event (`<app>.<model>.<verb>.v1` with `app`, `model` and `id` in the payload) reaches a
  member only if `<app>.<model>.get` is permitted for them and the record is inside their row scope
  (the stream reads the record back with the member's own access). A record the member cannot read,
  an unknown model, or a record that was hard deleted is not delivered.
- Every other kind (imports, `sotun.*`, custom events) is delivered to owners and admins only.
- A workflow transition event carries `transition`, `from` and `to` only for members who can read
  the workflow's state field; for everyone else only `app`, `model`, `id` and `version` remain.
- The principal is fixed when the stream opens, so a stream ends after 15 minutes and the client
  reconnects: a role change or a removed member takes effect within that time.
- One user can hold 5 open streams; the sixth gets `429 rate_limited`.
Event payloads carry ids and versions, never field values.

### Agents get the same checks

MCP and CLI calls carry a `Principal` built from the verified credential; nothing inside a
JSON-RPC message can change it. An agent is limited to what its token's user may do, and to the
workspace the token is pinned to.

Capabilities decide their exposure: `expose()` on the descriptor lists the doors that may call it.
Mark destructive or administrative capabilities as HTTP-only if agents should not have them.

## MCP specifics

`POST /mcp` and `POST /mcp/{slug}` use the same credential extractors as REST. The transport spec
asks servers to defend against DNS rebinding, so if an `Origin` header is present it must match the
request `Host` or the host of `SOTUN_PUBLIC_URL`. Set `SOTUN_PUBLIC_URL` correctly behind a proxy.
Requests without an `Origin` (command-line clients, agents) are accepted.

## Audit trail

Every create, update, delete and restore of a model record writes a row to `sotun.audit_log` in the
same transaction as the change: workspace, user, door (`http`, `mcp`, `cli`), action, target
(`crm.lead:<id>`), request id and time. For create and update the row lists the names of the
changed fields, not their values, so the log is not a second place where personal data lives.
Because the row commits with the change, there is no change without an audit row and no audit row
without a change. The log is itself under RLS. Workspace admins read it with the capability
`sotun.audit.list` (filters `action`, `target`, `user_id`; cursor `before_id`; HTTP
`POST /api/v1/t/{slug}/cap/sotun.audit.list`, MCP tool of the same name); members cannot.

## Imports and exports

- CSV and JSON import have size and row limits.
- On export, any text cell that a spreadsheet could read as a formula (starts with `=`, `+`, `-`,
  `@`, tab or carriage return; a plain signed number such as `-2` is data) gets a leading `'`. The
  import undoes it. This stops formula injection through exported files.
- Row scopes and field masks apply to exports exactly as to reads.

## Process hardening

The shipped systemd unit (`packaging/systemd/sotun.service`) runs the service as an unprivileged
user with `NoNewPrivileges`, `ProtectSystem=strict` (only `/var/lib/sotun` is writable),
`ProtectHome`, `PrivateTmp`, `PrivateDevices`, kernel and cgroup protections, a syscall filter
(`@system-service`, no `@privileged`, no `@resources`), no capabilities, and `MemoryDenyWriteExecute`.
`UMask=0077` keeps files private. Check the result with `systemd-analyze security sotun`.

`MemoryDenyWriteExecute` blocks JIT. WASM plugins (`plugins.md`) run on an interpreter by default, so
the line stays on; only `SOTUN_WASM_BACKEND=native` needs it off.

The container image runs as a non-root user; the compose file adds `read_only: true`,
`cap_drop: ALL` and `no-new-privileges`.

## Limits that protect the server

| Setting | Default | Effect |
|---|---|---|
| Statement timeout | 15 s (fixed) | A query that runs longer is cancelled. |
| DB acquire timeout | 5 s (fixed) | A request waits at most this long for a pooled connection. |
| `SOTUN_REQUEST_TIMEOUT_SECS` | 60 | Slow request returns `408`. |
| `SOTUN_BODY_LIMIT_BYTES` | 8 MiB | Larger body returns `400 request.invalid_json`. |
| `SOTUN_DB_POOL_MAX` | 20 | Connections per process. |
| Login failures | 10 per 10 min per email, 30 per 10 min per client IP | Further attempts get `429` with `Retry-After`. A success clears the email counter. Counting is in memory; a block of an (account, address) is also stored in , so it survives a restart and is shared by instances on the same database; repeat blocks within 24 h double the lock (10 min up to 24 h). |
| Sign-up | 10 per hour per client IP | `429` after that. |
| `SOTUN_TRUST_PROXY` | `false` | When `true`, the client IP is the rightmost valid `X-Forwarded-For` entry (the one your proxy appended; entries to its left are client-controlled and ignored). Set it only behind a proxy you control. IPv6 clients are limited per /64. Otherwise the TCP peer address is used. |
| `SOTUN_MAX_TENANTS_PER_USER` | 10 | Workspaces one user may own (`403 tenant.quota_exceeded`); `0` = unlimited. Operators are exempt. |
| Job handler | 10 min | A handler that panics or runs longer is a failed attempt and goes through the normal retry. Jobs stuck in `running` are recovered every minute. |

## What Sotun does not do (your side)

| Gap | What to do |
|---|---|
| No TLS in the binary. | Terminate TLS in Caddy, nginx or a cloud load balancer. Set `SOTUN_ENV=prod` and `SOTUN_PUBLIC_URL=https://...`. |
| Counters are per process and in memory (a restart resets them; several instances do not share them); only login lockouts are persistent (D-LOCKOUT). | Also rate-limit `/api/v1/auth/login` and `/api/v1/auth/signup` in the proxy (for example 10 per minute per IP). |
| No account lockout, no two-factor sign-in. | Use strong passwords; prefer API tokens for automation; put the instance behind a VPN or SSO proxy if it is internal. |
| Open sign-up by default. `POST /api/v1/auth/signup` is public. | Set `SOTUN_SIGNUP=closed`, or `SOTUN_SIGNUP_DOMAINS=a.com,b.org` for an e-mail domain allowlist (D-SIGNUP-POLICY); or restrict it in the proxy. |
| No encryption of data at rest. | Use disk or volume encryption; encrypt backups. |
| Secrets live in the environment. | Keep `/etc/sotun/sotun.env` at mode 0600, owned by root or the service user. Never commit `.env`. |

## Reporting a problem

Open a private security advisory on the GitHub repository (Security tab, "Report a vulnerability").
Please do not file a public issue for a vulnerability.

## Files, search and outbound channels

- Files: stored under `<tenant>/<file id>`; every access re-checks the `sotun.files` row under row-level security first, so a
  guessed id from another workspace is a 404. Uploads are limited by size and type, and the first bytes must match the declared
  image, pdf, zip or Office type. A model `file` field accepts only the `id` of a file of the same workspace and
  rebuilds the rest from the files table, so name, type and size cannot be forged. Downloads are `Content-Disposition: attachment` with `X-Content-Type-Options: nosniff` and a
  sandboxing CSP; `?inline` is allowed only for png, jpeg, gif and webp. The filename is cleaned before it is stored.
- Search: the user's text is always a bound parameter of `websearch_to_tsquery`, so it cannot change the SQL. A caller who
  cannot read a field is never searched over it.
- Email and webhook are off unless configured. The webhook needs https (http only for loopback), does not follow redirects,
  times out after 10 s and signs `"{timestamp}.{body}"` with HMAC-SHA256 so the receiver can verify and reject replays.
  Email recipients come from this workspace's memberships only; subject newlines are stripped. SMTP credentials and the
  webhook secret live in the environment, never in a definition or the database.

## Members and devices

Admins manage members with `sotun.member.set_roles|set_active|remove`; every member may call
`sotun.member.list`. `sotun.device.list|revoke` show and end the caller own login sessions only
(D-MEMBER, D-DEVICE).

Jobs: every member may `sotun.job.list|get|cancel` in the own workspace. `sotun.job.claim|heartbeat|complete|fail` need the `sotun.runner` role (D-JOBS-RUNNER) and only touch jobs of the caller tenant; a runner cannot finish a job that is not `running`.
