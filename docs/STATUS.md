# Status

## Current state (2026-12-08, M8 integrated on `main`)

M1-M7 built the PostgreSQL server edition: one definition language, REST, MCP and CLI doors, workflows, computed fields, reports, import/export, the web UI kit and three reference apps. M8 adds most of the pillars of [VISION.md](VISION.md) on top of it. Six M8 branches (`m8/sqlite`, `m8/sync`, `m8/wasm`, `m8/ai-app`, `m8/dev`, `m8/batteries`) were merged into `m8/integrate` on top of parent links and roll-ups (D-M8-13). The SQLite port of parent links was finished there (D-M8-INT-2), and the result was fast-forwarded to `main` (D-M8-INT-1).

### Gate on the integrated tree

All of these ran on Fedora (4 cores, 15 GB) against the dev Postgres. They are the numbers for the commit on `main`.

| Check | Result | How |
|---|---|---|
| Format | pass | `cargo fmt --all --check` |
| Lint | pass, 0 warnings | `cargo clippy --workspace --all-targets -j 4 -- -D warnings` |
| Rust tests | **423 passed, 0 failed, 0 ignored**, no database test skipped | `tools/test_db.sh cargo test --workspace -j 4` |
| Web | 33 vitest tests in 5 files passed; `tsc -b && vite build` clean | `pnpm install --frozen-lockfile`, `pnpm test`, `pnpm build` in `web/` |

Rust tests per crate:

| Crate | Tests | Crate | Tests |
|---|---|---|---|
| `sotun-server` | 122 | `sotun-files` | 15 |
| `sotun-store` | 80 (29 of them SQLite) | `sotun-io` | 15 |
| `sotun-model` | 72 | `sotun-sync` | 15 |
| `sotun-dev` | 54 | `sotun-authz` | 11 |
| `sotun-wasm` | 24 | `sotun-auth` | 8 |
| `sotun-notify` | 5 | `sotun-cli` | 2 |

The other crates (`sotun-core`, `sotun-db`, `sotun-engine`, `sotun-jobs`, `sotun-kernel`, `sotun-mcp`, `sotun-realtime`, `sotun-tenancy`, `sotun-types`) have no tests of their own. They are exercised through the `sotun-server` and `sotun-store` suites.

Not re-run on the integrated tree: the release build, the `sotun serve` end-to-end script (REST, MCP, OpenAPI), and the headless browser run. Their last results are in the M7 section below and predate M8.

### The M8 pillars

| Pillar (ROADMAP M8) | State | Guide, decisions |
|---|---|---|
| 1. Embedded SQLite `RecordStore` | built, at the store level: CRUD, tenants, exact decimals, cursors, reports, rebuild migrations, and now parent links, roll-ups, `inherit`, `editable_when` and `ref_where` | [sqlite.md](sqlite.md), D-M8-sqlite-1..8, D-M8-INT-2 |
| 2. Local-first sync | server half built: change log, `_sync/changes`, `_sync/push`, `_sync/conflicts` | [sync.md](sync.md), D-M8-sync-1..13 |
| 3. Sandboxed WASM plugins | built: before/after hooks on writes and transitions, fuel and timeout limits | [plugins.md](plugins.md), D-M8-wasm-1..10 |
| 4. App from prompt | built: MCP/REST/CLI tools `sotun.app.*` and `sotun.model.*`, draft and dry-run apply. Sotun itself makes no model call | [AI-AGENTS.md](AI-AGENTS.md), D-M8-ai-app-1..11 |
| 5. `sotun dev` hot reload | built: definition watcher, migrate on save, web live reload | [writing-an-app.md](writing-an-app.md) section 8, D-M8-dev-1..12 |
| 6. Batteries | partly built: files (local and S3), full-text search, email and signed-webhook channels. **Not built:** Telegram, SMS and push channels, and OAuth/OIDC login | D-M8-batteries-1..10 |
| 7. Agents defined in YAML | **not built** | - |

What each pillar covers, with its tests:

- **SQLite**: 21 store tests (`sqlite_store.rs`) cover CRUD, archive and restore, unique answers, tenant isolation, decimal order, paging, scopes, field allow-lists, reports, audit, migrations that keep data, concurrent writers and a version race. 8 link tests (`sqlite_link.rs`, the `ledger` fixture) cover:
  - roll-up sum and count through create, update, delete and restore, with exact decimals past 2^53 cents;
  - the parent version and stamp moving on a refresh and not on a no-op;
  - a posted parent locking its lines (409 `parent.locked` with the definition's message), plus restore while locked;
  - the immutable parent link, and missing or archived parents;
  - inherit fill, decimal-equal values accepted, mismatches rejected, parent changes propagated (null included);
  - `ref_where` on create and patch;
  - tenant isolation;
  - the backfill of a definition-only change on the next migrate.
- **Sync**: 15 unit tests (HLC, wire types). 22 Postgres tests (`sotun-server/tests/sync.rs`) cover idempotency, per-field LWW, delete/restore order, create-as-upsert, rejections, limits, paging, tenant isolation, field masks and read scope, conflicts, permissions and hard delete.
- **WASM**: 24 runtime and adversarial tests (traps, fuel, timeout, confinement to `plugins/`), 7 definition tests, and 13 end-to-end server tests (refuse, set a field, merge, `read_record` limits, workflow hooks, after hooks, import). `sotun validate` rejects a bad module (2 CLI tests).
- **App from prompt**: 17 tests through `tools/call` (`ai_app.rs`) and 6 loader tests.
- **`sotun dev`**: 53 unit tests (diff, debounce, watcher with poll fallback, en/fa errors, routes, Host and remote-database guards). One Postgres reload test covers a new field and model, a broken save, revert, destructive warning, and model removal. 8 web tests cover live reload.
- **Batteries**: 15 files unit tests, 8 files and 8 search integration tests, 5 notify unit tests and 5 channel integration tests.

### Final verification (2026-12-08, fresh clone of `a1e5baa`)

A fresh clone of `main` was built and tested on Fedora. `sotun serve` then ran with the bundled apps
against the dev database and was driven over REST, `/cap`, MCP and the sync endpoints.

| Area | Result |
|---|---|
| Gate on the clone | fmt, clippy `-D warnings`, `tools/test_db.sh cargo test --workspace` (423 passed, 0 failed, 72 test binaries), release build, web test (33 tests in 5 files) and web build: all pass |
| Accounting over REST | a balanced entry (1500.25) is accepted and an unbalanced one answers 422; lines get their signed amount; a line with both debit and credit answers 422; a duplicate `line_no` answers 409; post works, a second post answers 409; a stale `If-Match` answers 412; a read-only field answers 422; the trial balance adds up |
| Platform | sign-in, tokens, tenant isolation, idempotent seed, OpenAPI, MCP |
| Sync | pull, push, duplicate `op_id`, `lww_lost`, `clock_skew`, reserved app refused, conflicts, cursor paging |
| Files | upload, list, download, error answers, another user's file refused, delete, a `file` field |
| Search | `q` full-text search after a restart, a bad search answers 400, `no_fulltext` on a model without search |
| Notifications | the signed webhook channel delivered 3 of 3 events and the receiver accepted every signature |
| App from prompt | list, describe, source, draft and dry run; apply without operator answers 403; apply as operator passes its 3 checks |
| WASM plugins | 5 of 5 smoke checks |
| `sotun dev` | 8 of 8 smoke checks |
| SQLite | the accounting app through the engine on a file database gives the same answers as Postgres: computed `imbalance` and `signed`, the `balanced` and `one_side_only` constraints, the unique `entry` + `line_no`, the `post` workflow |

Found and fixed on `fv/final-verify` (D-FV-1); with the fixes the workspace test gives 426 passed, 0 failed,
73 test binaries:
- A nested definition error (a typo in a field type or key) lost its code and its "did you mean" hint
  and came back as `definition.parse`.
- The app examples in both agent guides had a model without its required `title`, so copying them
  failed `sotun.app.draft`. A test now loads and validates those examples.
- The reference listed email/SMS as future channels; it now lists `inbox`, `log`, `email` and
  `webhook`.

Notes:
- The engine fills stored computed fields, not the store. A write that bypasses the engine (a direct
  `RecordStore` call) leaves them empty, and a `check` on an empty value passes. Every door goes
  through the engine.
- The bundled apps use none of the M8 features (sync rules, plugins, `file` fields, search, channels);
  those were exercised with test apps.

### Not done (honest list)

The engine:
- `sotun serve` and the CLI still need PostgreSQL for users, sessions, tokens, tenants and jobs (D-M8-sqlite-8). A zero-database server needs those behind traits first.
- No Telegram, SMS or push channel. No OAuth/OIDC login. No agents in YAML.

SQLite:
- Reports hold the filtered rows in memory, capped at 250 000 (D-M8-sqlite-6). `ilike` is ASCII only (D-M8-sqlite-2).
- A roll-up refresh re-reads all live children of the parent: O(children) per write (D-M8-INT-2).
- A few helpers are still copies of the Postgres ones.

Sync:
- Server half only: no SQLite recorder, no client SDK or web offline store, and no log compaction.
- No backfill of records written before the change log, no conflict rules in the definition, and no retraction of records that leave a read scope.

WASM:
- Plugins cannot define new capabilities; only writes and workflow transitions carry hooks.
- The native (Cranelift) backend is covered by one agreement test; the server suite runs on the interpreter.
- A dry-run import does not run hooks.

App from prompt:
- A new definition needs a restart.
- There is no web screen to review a draft.
- Apply migrates only the calling workspace; others migrate on first use.

`sotun dev`:
- A change reloads the whole page; there is no state-preserving hot module replacement.
- Only the dev workspace is migrated.
- The watcher was tested on Linux (inotify and poll) only.
- Rust hooks are not reloaded.

Batteries:
- Search has no ranking and no prefix match.
- A `file` field's id is not checked at write time.
- The web UI has no upload widget, and its list search still uses `ilike`. `web/openapi.json` was not regenerated for `q`.
- S3 and SMTP were exercised only with unit tests and fakes, never against a real server.

Carried over from M7, still open:
- Posting a journal entry does not post its lines.
- The production web bundle still contains the mock server chunk.
- The container image was never built.
- A hard-delete foreign-key violation is not mapped to `conflict.reference`, and `tools/list` is not filtered by authorization (D-M3-05).
- `https://` remote CLI is untested, and there is no TLS in the binary.
- `sotun doctor` does not check roles or RLS.
- Scheduler and notification delivery have no end-to-end tests, and web components have no DOM unit tests.
- Error messages are English only.

Open security findings from the 2026-12-08 review (SEC-1..14) are handled on separate `sec/*` branches and are not part of this state.

## M7 final verified state (2026-12-08, before M8)

| Check | Result | How |
|---|---|---|
| Clean build, no warnings | pass | `cargo clean`, then `cargo build --workspace --release -j 4` and the debug build |
| Rust tests | 162 passed, 0 failed | `tools/test_db.sh cargo test --workspace -j 4` |
| Web | 25 vitest tests | `pnpm install --frozen-lockfile`, `pnpm build`, `pnpm test` |
| Database and migrate | pass | dev Postgres 55432; `sotun migrate` is idempotent |
| REST, MCP, OpenAPI end to end | 31 of 31 | `sotun serve`, then a script: signup, workspace, meta, CRM CRUD, a balanced and an unbalanced journal entry, workflow post, MCP initialize/list/call, 401/405/404 cases |
| `sotun gen openapi` | pass | OpenAPI 3.1.0, 265 paths |
| Web served and rendering data | 9 of 9 | headless Chromium over CDP against `sotun serve` serving `web/dist` |

Defect fixed in that step (D-M8-12): a violated YAML `constraints:` check and a duplicate unique key returned raw Postgres text. They now answer `422 validation.failed` with the definition's message, and `409 conflict.duplicate` naming the field.

## History

**M1 complete** (2026-12-07).

- `cargo build --workspace -j 4` succeeds on Fedora (4 cores, 15 GB), no warnings.
- `web/` builds (`pnpm install && pnpm build`).
- Not yet done in M1: live database smoke test (`tools/setup_db.sh` needs the Postgres superuser
  password on stdin; run it, then `sotun migrate && sotun serve`, `curl /healthz`).
- No tests yet (owner's instruction: tests at the end, M7).

Next: M2-M7 in parallel, see ROADMAP.md.
- 2026-12-08 M5 web UI kit: components, default list/form/kanban, registry, i18n en/fa RTL, Jalali, typed client generator; tsc and build clean. See web/UI-KIT.md.
- 2026-12-08 M2 model engine: sotun-model, sotun-store (Postgres), sotun-engine CRUD, REST routes, CLI new/validate/plan/migrate; docs/api.md. Verified live on a dev Postgres (CRUD, paging, filters, versions, restore, row scopes, field masks, idempotent migrate). No tests yet (M7).
- 2026-12-08 M3 doors: MCP (stdio + streamable HTTP `/mcp`), OpenAPI 3.1 (`/api/openapi.json`, `sotun gen openapi`), CLI remote mode (`--server/--token`, login, token create/list/revoke). Verified live on dev Postgres (initialize, tools/list, tools/call, tenant isolation, bridge, tokens). Not verified: `https://` (curl path). See doors.md.
- 2026-12-08 M4 behaviour: workflows (state machines as capabilities), computed fields (virtual + stored, decimal expression language), reports (group by, aggregates, date buckets), CSV/JSON import/export with per-row errors, notification rules, cron jobs via sotun-jobs; new crate sotun-io; docs/definition-reference.md. Workspace builds clean, clippy clean. Verified live on the dev Postgres with a throwaway CRM app (stored+virtual computed, workflow checks, report with totals, CSV export, import create/upsert with row errors, inbox notification, cron job run); automated tests are M7.
- 2026-12-08 Integration of M2-M5: `GET /api/v1/t/{slug}/meta` added (sotun-server); web client regenerated from the real `/api/openapi.json` (`web/openapi.json`), web wired to the real REST shape (If-Match writes, JSON filter search, workflow transitions via capabilities, auth shapes); `cargo build --workspace` and `cargo clippy --workspace --all-targets` clean (zero warnings), `cargo fmt --all` applied, `tsc -b` and `pnpm build` clean. Verified live on the dev Postgres with `apps/crm`: migrate, serve, `/healthz`, meta, REST create/list/get/update/delete/restore (412 on stale version, 422 on a read-only field), workflow transition, report, MCP `tools/call` create and list. Server stopped afterwards.
- Known gaps (not fixed, no tests until M7): hard-delete FK violation is not mapped to `conflict.reference`; a model with `archive: false` has not been run live; lint for a bare `viewer` role is missing; `plan`/`migrate` over all tenants is untested; `concat()` of money drops trailing zeros; the scheduler skips tenants with no records; `tools/list` is not filtered by authorization (D-M3-05); `https://` remote CLI (curl path) untested; DELETE returns the pre-archive record; web UI has not been exercised in a real browser against the live server (only typecheck, build and the mock server); calendar views and to-many fields are not in the meta/UI yet.
- 2026-12-08 M6 reference apps: `apps/crm` (v0.2.0), `apps/accounting`, `apps/portal`: all pass `sotun validate` and `sotun plan`, migrated into the dev DB, seeded in workspace `demo` (`tools/seed_apps.py`, idempotent) and smoke-checked (`tools/smoke_apps.py`: every model lists, every report runs, trial balance nets 0). Docs: `docs/apps/*.md`, `docs/migration-path.md`. Known gaps (no tests until M7): see the Gaps table in `docs/migration-path.md`; row scopes and role policies were not exercised with a non-owner user.
- 2026-12-08 M7 tests: 156 Rust tests and 17 web tests, all green (`tools/test_db.sh cargo test --workspace -j 4`, `cd web && pnpm test`). Unit: expression language, validator, filter compiler (injection is parameterised or rejected), SQL and DDL planner, decimal coercion, password policy, policies, CSV/JSON io. DB integration on dev Postgres 55432 (skips with a message when `SOTUN_TEST_DATABASE_URL` is unset): CRUD, version conflicts (412), cursor paging, filters, soft delete and restore, workflows, computed fields, reports, import/export, field masks and row scopes with a non-owner member, migration idempotency. RLS escape tests via REST, MCP and raw `sotun_app` SQL. MCP protocol: initialize, tools/list, tools/call, JSON-RPC errors. Bug fixed: CSV export formula guard (D-M7-05). Not covered or still open: hard-delete FK violation is not mapped to `conflict.reference`; `tools/list` is not filtered by authorization (D-M3-05); scheduler/cron and notification delivery have no automated tests; `https://` remote CLI; web component rendering (no DOM tests); performance and security review are not part of this step.
- 2026-12-08 M7 packaging + docs: release profile, systemd system and user units, `packaging/install.sh`, Containerfile, compose.yaml, kube.yaml, entrypoint, new env vars `SOTUN_DB_POOL_MAX` / `SOTUN_REQUEST_TIMEOUT_SECS` / `SOTUN_BODY_LIMIT_BYTES`, `docs/performance.md` (measured with `ab`), and the full doc set in English and Persian (`docs/*.md`, `docs/fa/*.md`, `README.fa.md`, `llms.txt`). Decisions D-M7P-01..12. NOT verified: the container image was never built and compose/kube never started (the node and rust base images would not download through the proxy); only `--locked` build, `sh -n`, and YAML parse were checked. Known gaps: `sotun doctor` does not check roles or RLS; no login rate limit; no TLS in the binary; POST capability list is slower than the REST list (cause not found); `plan --fresh` needs the repo as cwd. Gotcha: `tools/setup_db.sh` resets the dev role passwords on every run, including from a copy of the repo.
- 2026-12-08 Review fixes (D-M8-01 to D-M8-11): owner-role guard, operator CLI (`sotun operator grant|revoke|list`), login/signup rate limits and Argon2 cap, workspace quota, job panic and stale-job recovery, loud stored-computed failures, exact decimal JSON numbers, `sotun.audit.list`, web calendar, reports, notifications, members and import/export screens. Not built: the M8 pillars in ROADMAP.md.
- 2026-12-08 Parent links, roll-ups and `ref_where` (D-M8-13): 180 Rust tests passed, 0 failed (`tools/test_db.sh cargo test --workspace -j 4`; 18 new: 13 validator, 5 database); `cargo clippy --workspace --all-targets -j 4 -- -D warnings` clean.
