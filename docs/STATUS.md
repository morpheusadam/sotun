# Status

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
