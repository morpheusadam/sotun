# Status

## Final verified state (2026-12-08, final verify step)

M1-M7 are built and verified on one machine (Fedora, 4 cores, 15 GB). That is the PostgreSQL server edition of the engine: one definition language, REST, MCP and CLI doors, workflows, computed fields, reports, import/export, UI kit and three reference apps. The pillars of VISION.md that go beyond it (SQLite backend, local-first sync, WASM plugins, app-from-prompt, `sotun dev` hot reload, full-text search, files, more notification channels, OIDC, agents in YAML) are milestone M8 and are NOT built.

| Check | Result | How |
|---|---|---|
| Clean build, no warnings | pass | `cargo clean`, then `cargo build --workspace --release -j 4` and the debug build: 0 warnings |
| Format and lint | pass | `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -j 4 -- -D warnings`: 0 warnings |
| Rust tests | 162 passed, 0 failed | `tools/test_db.sh cargo test --workspace -j 4` against the dev Postgres (no test was skipped) |
| Web | pass | `pnpm install --frozen-lockfile`, `pnpm build`, `pnpm test`: 25 vitest tests green |
| Database and migrate | pass | dev Postgres 55432 (private `initdb` cluster, the podman image would not download); `sotun migrate` is idempotent; old dev tenants still list `skipped_destructive` steps, which is the engine refusing to drop columns without `--allow-destructive` |
| REST, MCP, OpenAPI end to end | 31 of 31 | `sotun serve`, then a script (signup, workspace, `/healthz`, meta, crm create/list/get/duplicate/invalid, accounting: a balanced journal entry accepted, an unbalanced one and a line with both sides rejected with 422, workflow post, MCP initialize, tools/list, tools/call create and list, MCP 401 and 405, REST 401, a non-member gets 404) |
| `sotun gen openapi` | pass | OpenAPI 3.1.0, 265 paths, parses as JSON |
| Web served and rendering data | 9 of 9 | headless Chromium driven over CDP against `sotun serve` serving `web/dist`: login form, login, home, CRM company list and form show the API record, journal entry list and form show the posted record, trial balance report renders, the New Company form posts and the API answers 201; no page error, only the expected 401 of `/auth/me` before login |

Defect found and fixed in this step (D-M8-12): a violated YAML `constraints:` check, and a duplicate unique key, returned the raw Postgres sentence (internal table and hashed constraint names) as `detail`, and the definition's own `message` was never shown. Now the unbalanced entry answers `422 validation.failed` with the error `/constraints/balanced` and the message "Total debit must equal total credit"; a duplicate answers `409 conflict.duplicate` naming the field. Checked live (REST and MCP) and no raw database text is left in the body.

Known gaps (honest list, not fixed):
- Posting a journal entry does not post its lines; lines are posted separately and the trial balance counts posted lines only.
- The production web bundle still contains the mock server chunk.
- The container image was never built and compose/kube never started (base images would not download through the proxy); only `--locked` build, `sh -n` and YAML parse were checked.
- A hard-delete foreign-key violation is not mapped to `conflict.reference`; `tools/list` is not filtered by authorization (D-M3-05); `https://` remote CLI (curl path) is untested; no TLS in the binary; `sotun doctor` does not check roles or RLS; scheduler and notification delivery have no automated tests; web components have no DOM unit tests (the browser run above is a smoke test, not a suite).
- The constraint message is returned in English only; a language chosen per request is not wired into the store.

## M8 batteries (2026-12-08, branch `m8/batteries`)

Files, full-text search and two more notification channels. `cargo test --workspace` against a real
Postgres: 198 passed, 0 failed (new: 6 files, 5 notify channels, 8 search, 2 store unit tests, 1 model
validator test, plus the files and notify crate unit tests). `cargo clippy --workspace --all-targets -D warnings` is clean.

| Battery | What works | Where |
|---|---|---|
| Files | `file` field type; local disk or S3-compatible store (own SigV4 client) behind the `FileStore` trait; size and type limits; per-workspace isolation (row level security plus tenant-prefixed keys); upload, get, list, download, delete; audit rows | `crates/sotun-files`, `migrations/0030_files.sql`, `docs/DECISIONS.md` D-M8-batteries-1..4 |
| Full-text search | model key `fulltext: [fields]`, one GIN index per model, `?q=` on REST list and `q` on MCP list and export; `websearch_to_tsquery('simple')` syntax; masked fields are never searchable by a caller who cannot read them | `sotun-store` (`sql.rs`, `pg.rs`, `ddl.rs`), `sotun-engine`, D-M8-batteries-5..7 |
| Notifications | optional `email` (SMTP via lettre, rustls) and `webhook` (HMAC-SHA256 signed JSON) channels, both off unless configured by env | `crates/sotun-notify`, D-M8-batteries-8..10 |

Limits, stated plainly:

- Search has no ranking and no prefix matching. A caller whose field-read masking narrows the vector gets a scan, not the index.
- A `file` field stores the upload's JSON; its id is not checked at write time, and deleting a file does not touch records that point at it.
- The web UI has no upload widget, and its list search still uses `ilike`, not `q`. `web/openapi.json` and `generated.ts` were not regenerated for `q`.
- S3 was exercised only by unit tests (signing, config), never against a real S3 or MinIO. SMTP was exercised only with a fake transport, never against a mail server.
- `email` and `webhook` pass definition validation even when the server has them off; the delivery job then fails visibly with a clear message.
- No Telegram, SMS or push channel. No server-side error-code message catalog exists, so there is no en/fa catalog entry to add; the docs carry the codes in both languages.
- README and ROADMAP lines for M8 were left alone on purpose, to avoid merge conflicts with the other M8 branches.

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
