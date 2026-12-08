# Roadmap

| Milestone | Scope | Crates owned |
|---|---|---|
| **M1** (done) | Workspace, kernel, platform crates (types, core, db, auth, tenancy, authz, jobs, notify, realtime), server, CLI skeleton, web shell, docs draft | all (skeleton) |
| **M2** (done) | Model engine: full definition language + validator, Postgres `RecordStore` (schema per tenant, DDL plan/apply, versioned updates, cursor paging, filters), CRUD capabilities from models, `sotun new/validate/plan`, per-app migrations | `sotun-model`, `sotun-store`, `sotun-engine` (CRUD part) |
| **M3** (done) | Doors: MCP server (stdio + streamable HTTP, `tools/list`, `tools/call`, resources for definitions), OpenAPI 3.1 generation from capabilities, `sotun gen openapi`, `sotun mcp`, CLI with API tokens against a remote server | `sotun-mcp`, `sotun-cli`, OpenAPI module in `sotun-server` |
| **M4** (done) | Behaviour: workflows (state machines -> transition capabilities + events), computed fields, reports (aggregations), import/export (CSV/JSON), notification rules on events, scheduled jobs | `sotun-engine` (workflow/report modules), new `sotun-io` if needed |
| **M5** (done) | UI kit: components, default list/form/kanban renderers from `views/*.yaml`, overridable, theme tokens, typed client generated from OpenAPI, en/fa RTL; app-specific screens per app | `web/` |
| **M6** (done) | Reference apps and migration path: CRM demo, accounting starter (Sarbast concepts), portal concepts; seed data | `apps/` |
| **M7** (done) | Hardening: tests (unit, integration with DB, RLS escape tests), security review, performance, packaging (systemd, container), docs complete | all |
| **M8** (mostly done, see STATUS.md) | The pillars of [VISION.md](VISION.md) that M1-M7 did not build. M1-M7 deliver one engine on PostgreSQL with HTTP, MCP and CLI doors; M8 delivers the rest of the vision: (1) an embedded SQLite `RecordStore` from the same definitions, (2) local-first sync (change log per record, conflict rules in the definition), (3) sandboxed WASM plugins next to the Rust hooks, (4) app-from-prompt: an agent writes definitions over MCP and `sotun plan` shows the diff, (5) `sotun dev` with hot reload of definitions, (6) the batteries still missing: full-text search, files, email/SMS/Telegram/push channels, OAuth/OIDC login, (7) agents defined in YAML | `sotun-store`, `sotun-engine`, `sotun-mcp`, `sotun-cli`, `web/` |

M8 state (2026-12-08): pillars 1-5 are built (1 at the store level only; 2 is the server half). Pillar 6 is partly built: files, full-text search, email and webhook. Pillar 7 (agents in YAML), OAuth/OIDC and Telegram/SMS/push channels are not built. Details and test counts: [STATUS.md](STATUS.md).

Parallel work rule: one milestone per agent; public API changes of shared crates are logged in
DECISIONS.md; one cargo build at a time per machine (`-j 4`).
