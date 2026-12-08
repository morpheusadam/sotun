# FAQ

## General

**What is Sotun?**
An engine that turns a folder of YAML files (models, views, workflows, reports, policies) into a
multi-tenant business app with a REST API, an MCP server for AI agents, a command line and a
browser UI. Behaviour that YAML cannot express goes in Rust plugins.

**How is it different from a low-code tool?**
The definition is plain text in your repository, so it is reviewed, diffed and tested like code.
There is no designer to click through, and agents write and read the same files that people do.

**Which database?**
PostgreSQL 16 or newer. Row-level security is the isolation mechanism, so another database is not
a drop-in choice.

**Is it ready for production?**
The engine, the three doors, the reference apps and the packaging work; see `STATUS.md` for what is tested.
Read `security.md` for the parts you must add yourself (TLS, login rate limit) before exposing it.

**What licence?**
MIT or Apache-2.0, at your option.

## Definitions

**Why does `sotun validate` reject my file with `definition.unknown_field`?**
Definition files are strict: an unknown key is an error, so typos do not pass silently. The message
names the file and the key. The full list of keys is in `definition-reference.md`.

**How do I add a field to a model that already holds data?**
Add it to `models/<name>.yaml`, run `sotun plan` to read the generated `ALTER TABLE`, then
`sotun migrate`. Adding is always safe. Dropping or narrowing is not run unless you pass
`--allow-destructive`.

**Can I rename a field?**
Yes: give the new field `renamed_from: old_key`. The migration renames the column instead of
dropping and adding it, so the data stays.

**Where do computed values and formulas go?**
In the model, as a `computed` field with an expression, and in `constraints`. The expression
language is the same one used by list filters and policy row scopes.

**What does a view change?**
Only how the browser app shows a model: columns, sort, grouping (kanban), form sections. It does
not change the API. Calendar views are validated but not shown yet.

**Why does my workflow event have a strange name?**
The default event name is the target state: a transition `lose` that ends in `lost` emits
`library.book.lost.v1`. Notification rules and hooks match on that name. Set `event:` on the
transition to choose another.

## API and agents

**Why do I get 403 on a state-changing call with a cookie?**
Add the header `X-Sotun: 1`. It is the CSRF guard for cookie sessions. Bearer tokens do not need it.

**Why does `POST /api/v1/auth/tokens` return `auth.session_required` with my API token?**
Tokens cannot create tokens. Log in (cookie or session value as Bearer) and create it there.

**How do I connect an AI agent?**
Create an API token pinned to one workspace, then either point an MCP client at
`https://host/mcp` with `Authorization: Bearer stn_...`, or run `sotun mcp --server https://host
--token stn_...` as a local stdio bridge. Tool names are the capability ids with `.` replaced by
`__` (`crm__lead__create`). See `usage.md`.

**What can an agent do that a user cannot?**
Nothing. The agent acts as the token's user, through the same authorizer, row scopes and field
masks. If you want an agent to be narrower than its user, give it a separate user with fewer roles.

**What is the difference between the REST model routes and `POST /cap/{id}`?**
The model routes are the friendly shape (`POST /api/v1/t/{slug}/crm/lead` with the fields as body).
`/cap/{id}` calls any capability by id, including reports, imports and custom plugin ones, and wraps
fields as `{"fields": {...}}` for create. Both end in the same kernel call.

**How do I get live updates?**
`GET /api/v1/t/{slug}/events?kinds=crm.,sotun.` is a server-sent-events stream. `kinds` is a comma
list of prefixes. A proxy that buffers responses will stall it. Members only get events of records
they may read; other kinds (imports, `sotun.*`) go to owners and admins. One user can keep 5 streams
open (then `429`); see `security.md`.

**Why is a big upload answered with `400 request.invalid_json`?**
The body limit (`SOTUN_BODY_LIMIT_BYTES`, 8 MiB) cuts the body, and the JSON then fails to parse.
Raise the limit or import in batches.

**A request returned 408.**
It ran longer than `SOTUN_REQUEST_TIMEOUT_SECS` (60). Slow queries are cut earlier by the 15 s
statement timeout, which returns an error from the database layer.

## Operations

**How do I know the runtime role cannot bypass RLS?**
`select rolname, rolsuper, rolbypassrls from pg_roles where rolname like 'sotun_%'` must show
`false` in both columns for `sotun_app` and `sotun_owner`. If you connected the server as a
superuser, create the roles as shown in `deployment.md` and switch the URL to `sotun_app`.
(`sotun doctor` does not check this.)

**My database passwords stopped working after I ran `setup_db.sh`.**
The script reset them because it ran without the `.env` it wrote earlier. Restore the old URLs from a
backup of the file, or set the role passwords again with `ALTER ROLE` and update the env file.

**`sotun plan --fresh` shows no steps.**
Run it from the repository, or set `SOTUN_APPS_DIR`, so the apps are found.

**How many users can one instance serve?**
`performance.md` has numbers from a 4-core machine: about 600 list requests per second and 450
writes per second on one process, with about 50 MB of memory. A single process is enough for
a small or mid-sized team; measure with your own data and usage, and scale up the database before you scale out the engine.

**Can I run several instances?**
The engine keeps no state in memory that matters (sessions are in the database), so yes, behind a
load balancer, with the pool sized so that the total stays below PostgreSQL `max_connections`.
The scheduler takes an advisory lock per time slot and workers claim jobs with row locks (skip locked), so each job runs once.

**How do I back up?**
`pg_dump -Fc` plus a copy of the data directory. See `deployment.md`.

## Extending

**Can I add my own capability?**
Yes, with a Rust plugin: implement `Plugin`, register capabilities with the `Registrar`, and add
the plugin to the kernel builder. See `hooks.md`. There is no scripting or WASM hook runtime yet.

**Can I react to a record change without Rust?**
Use a notification rule (`notifications/*.yaml`) for messages and a job (`jobs/*.yaml`) for
scheduled work. Arbitrary code on an event needs a plugin.
