# Status
2026-12-12 (D-PUBLIC-DOOR, branch dpapp/public-door): anonymous REST/capability door, opt-in per workspace with SOTUN_PUBLIC_TENANTS=slug1,slug2 (off by default). No credential -> principal without user/roles, so only policies permitting `anyone` pass; a wrong credential stays 401; unknown slug 404. Migration 0140 (definer lookup sotun.public_tenant + one read policy). Test: tests/public_door.rs.

2026-12-09: files stream both ways, with HTTP `Range`, inline audio/video and a media upload limit (D-FILES-RANGE, D-FILES-STREAM; portal gaps G1, G2).

## Performance Phase 0 (2026-12-09, D-PERF-1..6, branch `perf/phase0`)

Measured on the 4-core Fedora host with Sarbast as the load (`sotun-apps/perf/RESULTS.md` has every number):

| Measure | Before | After |
|---|---|---|
| CRUD get: SQL statements / release p50 | 12 / 2.2 ms | 4 / 0.7 ms |
| CRUD list of 50, c=16 | 1,496 rps | 2,486 rps |
| CRUD get, c=16 | 2,842 rps | 9,153 rps |
| `auth/me`, `ping`: SQL statements | 2, 7 | 0, 0 |
| `journal.post`: statements / p50 / c=8 throughput | 164 / 47.3 ms / 31.5 per s | 139 / 42.6 ms / 53.3 per s |
| Cold dev build, `sotun-cli` (with plugins / without) | 117.2 s | 98.0 s / 55.9 s |
| Cold dev build, `sarbast-server` | 119.9 s | 58.5 s (26.3 s with a warm sccache) |
| Sarbast warm gate (`check.sh`) | 27.6 s | 19.0 s |

Sotun gate: 534 tests through nextest, all green. The per-request auth cache keeps every check
(revocation, membership, token pin, cross-workspace) and has its own tests (`tests/auth_cache.rs`).
The unit of work (D-UOW-1) took `journal.post` from 42.6 ms and 5 commits to 13.7 ms and 1 commit.
It still takes the `sync_state` row lock; done since: opt-in sync (D-SYNC-OPT) and the counter primitive (D-COUNTER).

## Current state (2026-12-08, M8 and the SEC fixes integrated on `main`)

M1-M7 built the PostgreSQL server edition: one definition language, REST, MCP and CLI doors, workflows, computed fields, reports, import/export, the web UI kit and three reference apps. M8 adds most of the pillars of [VISION.md](VISION.md) on top of it. Six M8 branches (`m8/sqlite`, `m8/sync`, `m8/wasm`, `m8/ai-app`, `m8/dev`, `m8/batteries`) were merged into `m8/integrate` on top of parent links and roll-ups (D-M8-13). The SQLite port of parent links was finished there (D-M8-INT-2), and the result was fast-forwarded to `main` (D-M8-INT-1).

### Gate on the integrated tree

All of these ran on Fedora (4 cores, 15 GB) against the dev Postgres. They are the numbers for the commit on `main`.

| Check | Result | How |
|---|---|---|
| Format | pass | `cargo fmt --all --check` |
| Lint | pass, 0 warnings | `cargo clippy --workspace --all-targets -j 4 -- -D warnings` |
| Rust tests | **521 passed, 0 failed, 0 ignored**, no database test skipped (M8 + SEC fixes; the M8 commit alone had 423) | `tools/test_db.sh cargo test --workspace -j 4` |
| Web | 33 vitest tests in 5 files passed; `tsc -b && vite build` clean | `pnpm install --frozen-lockfile`, `pnpm test`, `pnpm build` in `web/` |

Rust tests per crate on the M8 commit (before the SEC merge added 98 tests, most of them in `sotun-server`; SQLite now has 31):

| Crate | Tests | Crate | Tests |
|---|---|---|---|
| `sotun-server` | 122 | `sotun-files` | 15 |
| `sotun-store` | 80 (29 of them SQLite) | `sotun-io` | 15 |
| `sotun-model` | 72 | `sotun-sync` | 15 |
| `sotun-dev` | 54 | `sotun-authz` | 11 |
| `sotun-wasm` | 24 | `sotun-auth` | 8 |
| `sotun-notify` | 5 | `sotun-cli` | 2 |

The other crates (`sotun-core`, `sotun-db`, `sotun-engine`, `sotun-jobs`, `sotun-kernel`, `sotun-mcp`, `sotun-realtime`, `sotun-tenancy`, `sotun-types`) have no tests of their own. They are exercised through the `sotun-server` and `sotun-store` suites.

Re-run on the integrated tree, 2026-12-14 (HEAD 8ab6a72 plus two other uncommitted source edits in sotun-engine and sotun-notify; Fedora, dev Postgres 55432):

| Check | Result | How |
|---|---|---|
| Release build | pass, 0 warnings | `cargo build --workspace --release -j 4` (7 min 42 s from a warm tree) |
| Rust tests | 588 passed, 0 failed, 1 ignored, 110 test binaries | `tools/test_db.sh cargo test --workspace --no-fail-fast -j 4` |
| `sotun serve` end to end (REST, MCP, OpenAPI) | 32 of 32 | `sotun migrate`, `sotun serve` plus `sotun provisioner`, then a script: signup, login, workspace, meta, API token, CRM and accounting seed, CRM CRUD, 409/422 cases, a balanced and an unbalanced journal entry, post and second post, 401/404/405 cases, OpenAPI 3.1 (296 paths), MCP initialize, tools/list (200 tools), tools/call, MCP without token |
| Web | 34 vitest tests in 6 files pass; `tsc -b` and `vite build` pass | `vitest run`, `vite build` |
| Headless browser | 8 of 8 | Chromium over CDP against `sotun serve` serving `web/dist`: sign-in form, sign-in, workspace shell, seeded CRM records shown, no uncaught page errors, unknown route |

Scripts for the end-to-end and browser runs: `tools/e2e_serve.py` and `tools/browser_smoke.mjs` (2026-12-14).

Two test-harness findings, not product defects, not fixed: (1) `a_huge_email_does_not_become_a_limiter_key` (sotun-server/tests/auth_limits.rs) uses a fixed client IP and the lockout rows persist in `sotun.auth_lockouts` of the test database, so it passes on a clean database and fails on every re-run until those rows are deleted. (2) `a_start_function_is_metered_too` (sotun-wasm/tests/adversarial.rs) failed once with `Timeout` instead of `OutOfFuel` while the machine was also building and running a browser, and passed on every run on an idle machine. The e2e and browser scripts of this run were ad hoc and are not in the repository. Still not done: an independent security audit, a real-world deployment, a backup and restore drill, independent benchmarks.

### Security fixes (SEC-1..14, merged 2026-12-08)

The security review of 2026-12-08 found 14 items, SEC-1 and SEC-2 rated High. The fixes were built on `sec/spec` and `sec/aiapp-port` and merged onto the M8 `main` (D-SEC-INT). Each fix applies to the code paths as they are on `main` now: the M8 sync, files and app-authoring paths were checked and fixed where needed (D-SEC-15..22). Where a guard is about stores in general, the SQLite store has it as well.

Fixed:

| Item | What changed | Decisions |
|---|---|---|
| SEC-1 (High) | `sotun serve` no longer holds the owner (DDL) credential. A separate `sotun provisioner` creates the schemas of new tenants, and until it does, serve answers `503 store.provisioning`. `sotun dev` keeps the owner credential. Without that credential `sotun.app.apply` answers `503 app.apply_needs_owner` before it writes anything. | D-SEC-1, 1b, 18, 21 |
| SEC-2 (High) | The kernel confines a workspace-pinned API token to its workspace, and only a login session carries operator power. The same rules hold in `Kernel::check_access`, which sync push uses, and in the authoring tools. | D-SEC-2, 16, 22 |
| SEC-3 | The event stream is filtered per subscriber and each payload is rebuilt for that subscriber. Sync pull sends a `delete` for a record the caller can no longer read. | D-SEC-3, 3b, 15 |
| SEC-4 | `policies.yaml` is validated at load. The files battery was reviewed and left as it is. | D-SEC-4, 17 |
| SEC-5 | A policy pattern outside `<app>.*` is refused at load, in `sotun.app.draft` and in `sotun.app.apply`. An admin-tier capability needs a workspace owner or admin. | D-SEC-5a, 5b, 20 |
| SEC-7 | Every pool connection gets statement, idle-in-transaction and lock timeouts. Migrations raise the lock timeout for their own run. | D-SEC-7, 7b |
| SEC-8 | Login and signup limits are atomic, and their keys are canonical, so an attacker cannot rotate them. | D-SEC-8, 8b |
| SEC-9 (in part) | An inherited field stays hidden unless the caller may read the parent and its source field. A refused `ref` always gets one code, `validation.ref_rejected`, with one text. Update, delete and restore check that the row is in the caller's scope before any link logic runs. All three hold on Postgres and on SQLite. | D-SEC-9a, 9a2, 9b, 9c, 19, INT |
| SEC-10 | A `one2many` or `many2many` field needs `list` permission on its target model. | D-SEC-10 |
| SEC-12 | Only the user whose email matches the invited email can accept an invite. | D-SEC-12 |
| SEC-13 (in part) | The session cookie is `Secure` whenever the public URL uses https. `last_used_at` and `last_seen_at` are written at most once every five minutes. API tokens always expire: 90 days by default, 365 at most. | D-SEC-13a, 13b, 13c, 13e, 13f |
| SEC-14 | A `ref` or `many2many` field that points at `sotun.user` must point at a member of the current workspace. | D-SEC-14, 14b |

Skipped on purpose:
- SEC-6: the row-level-security policies trust the tenant setting alone, and `sotun.is_member` is not used in any of them. This is defence in depth only, since the kernel and the pinned-token check (SEC-2) already resolve the tenant. Adding the check needs its own design: a system setting for the workers (scheduler, provisioner, jobs) and a query-plan check on every table.
- SEC-11: signup answers `409 auth.email_taken`, which reveals that an email is registered. The risk is accepted for now: a uniform answer needs signup results sent by email, which the platform cannot do yet, and signup is rate-limited (SEC-8).
- SEC-13, session rotation: sessions still last 30 days, are not rotated when privileges change, and there is no "log out everywhere". This needs a session-family design. The other SEC-13 parts listed above are done.
- SEC-9, the rest: the definition-time rule that an `inherit` target must be masked whenever its source is masked is not in `sotun-model` validation. The read side already hides such fields (D-SEC-9a, 9a2).

Known limit: the SQLite store does not check that a `ref` to `sotun.user` points at a member (SEC-14). It has no memberships table and no door uses it. It must get the D-SEC-14 check before it serves a door (D-SEC-19).

### The M8 pillars

| Pillar (ROADMAP M8) | State | Guide, decisions |
|---|---|---|
| 1. Embedded SQLite `RecordStore` | built, at the store level: CRUD, tenants, exact decimals, cursors, reports, rebuild migrations, and now parent links, roll-ups, `inherit`, `editable_when` and `ref_where` | [sqlite.md](sqlite.md), D-M8-sqlite-1..8, D-M8-INT-2 |
| 2. Local-first sync | server half built: change log, `_sync/changes`, `_sync/push`, `_sync/conflicts` | [sync.md](sync.md), D-M8-sync-1..13 |
| 3. Sandboxed WASM plugins | built: before/after hooks on writes and transitions, fuel and timeout limits | [plugins.md](plugins.md), D-M8-wasm-1..10 |
| 4. App from prompt | built: MCP/REST/CLI tools `sotun.app.*` and `sotun.model.*`, draft and dry-run apply. Sotun itself makes no model call | [AI-AGENTS.md](AI-AGENTS.md), D-M8-ai-app-1..11 |
| 5. `sotun dev` hot reload | built: definition watcher, migrate on save, web live reload | [writing-an-app.md](writing-an-app.md) section 8, D-M8-dev-1..12 |
| 6. Batteries | partly built: files (local and S3), full-text search, email, signed-webhook and Telegram channels. **Not built:** SMS and push channels, and OAuth/OIDC login | D-M8-batteries-1..10 |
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

### Final review fixes (2026-12-08, `Review-Final-2026-12-08.md`, D-REV-1..10)

| Id | Status |
|---|---|
| ARC-3 | already fixed (D-M8-INT-1: `carry_modules`, test `install_carries_plugin_modules_over_but_never_an_outside_file`) |
| API-1 | already fixed (D-SEC-21: `app.apply_needs_owner`) |
| COR-1 | fixed: timed-out handler aborted and awaited (D-REV-1, `tests/jobs.rs`) |
| COR-2 | fixed: stale jobs fail at `max_attempts` (D-REV-1, `tests/jobs.rs`) |
| COR-4 | fixed: stable notification id across retries (D-REV-2) |
| COR-5 | fixed: Vixie day-of-month/day-of-week semantics (D-REV-3, cron tests) |
| ARC-6 | fixed: roll-up and inherited changes reach the sync log (D-REV-4, link test) |
| ARC-9 | fixed in packaging (D-REV-10); moving `SOTUN_WASM_*`/`SOTUN_FILES_*` into `Config` skipped (redesign of two readers) |
| PER-1 | fixed: scheduler memo + `jobs_slot_idx` (D-REV-2) |
| PER-4 | fixed: `audit_tenant_id_idx` (D-REV-1) |
| PER-5 | fixed with COR-1 |
| PER-6 | fixed: `resync` event on lag (D-REV-5) |
| PER-7 | partial: lag handled by PER-6; batching or caching the per-event visibility read skipped (redesign of the realtime fan-out) |
| PER-8 | fixed: per-tenant migrate gate + semaphore (D-REV-9) |
| PER-9 | fixed for jobs and sessions (D-REV-1); audit retention skipped (`audit_log` is append-only by design) |
| TES-1 | fixed: DB tests fail closed (D-REV-8); a CI workflow file is not added |
| TES-5 | fixed: concurrent line inserts and same-version updates test (`tests/link.rs`) |
| API-2 | fixed: `definition.reserved_app` (D-REV-6) |
| API-5 | fixed: `sotun dev` names the missing owner URL (D-REV-7) |
| API-7 | fixed: CLI list in `docs/usage.md` matches the binary |
| ARC-8 | skipped: hiding delete tombstones outside the caller's row scope needs a scope key in `sync_changes` (sync log redesign) |
| PER-2 | skipped: bounding EventBus tasks needs a queue/worker redesign |
| PER-3 | skipped: a default-sort index changes DDL generation for every tenant schema (planner change + migration of existing tenants) |
| PER-12 | skipped: background import needs a durable job with progress (redesign) |
| API-4 | skipped: `/files` and `/_sync` in OpenAPI need real schemas and a route-coverage test (separate change) |
| API-6 | skipped: changing paging/idempotency conventions of files/sync breaks existing clients |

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
- 2026-12-12 DP App G1 (D-SIGNUP-JOIN): migration 0150 adds `sotun.signup_defaults(slug, roles)` + an after-insert trigger on `sotun.users` that joins a new sign-up to that workspace with those roles (opt-in, empty table = nothing changes; owner-only table, app role has no grant). tests/signup_join.rs green, sotun-server/auth/tenancy suites green, clippy clean.

2026-12-14 (D-OAS-IDS, DP App G6): OpenAPI operationIds are lowerCamelCase with no dots (dp.van.list.rest -> dpVanListRest), unique; original id kept in x-sotun-operation-id. Typed Kotlin/Swift generators now get valid method names. Errors already share the Problem schema.
2026-12-14 (D-PUSH, DP App G5): push device registry (migration 0160, REST push/devices) + `push` notify channel, providers local and fcm-stub (SOTUN_PUSH), tests in crates/sotun-server/tests/push.rs; sotun-notify+server+db tests 212 passed, 0 failed.

2026-12-14 (D-SIGNUP-POLICY, DP App G10): `SOTUN_SIGNUP=open|closed` and `SOTUN_SIGNUP_DOMAINS` restrict sign-up per deployment (crates/sotun-auth/src/signup_policy.rs, 3 unit tests, 403 signup.closed / signup.domain_not_allowed).
2026-12-14 (D-FILES-THUMB, DP App G8): `?thumb=<px>` on file download returns a scaled JPEG (jpeg/png/webp sources, 16..1024 px, own ETag, decode limits); upload cap was already `SOTUN_FILES_MAX_BYTES`. 4 unit tests + 1 integration test.
