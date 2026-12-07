# Roadmap

| Milestone | Scope | Crates owned |
|---|---|---|
| **M1** (done) | Workspace, kernel, platform crates (types, core, db, auth, tenancy, authz, jobs, notify, realtime), server, CLI skeleton, web shell, docs draft | all (skeleton) |
| M2 | Model engine: full definition language + validator, Postgres `RecordStore` (schema per tenant, DDL plan/apply, versioned updates, cursor paging, filters), CRUD capabilities from models, `sotun new/validate/plan`, per-app migrations | `sotun-model`, `sotun-store`, `sotun-engine` (CRUD part) |
| M3 | Doors: MCP server (stdio + streamable HTTP, `tools/list`, `tools/call`, resources for definitions), OpenAPI 3.1 generation from capabilities, `sotun gen openapi`, `sotun mcp`, CLI with API tokens against a remote server | `sotun-mcp`, `sotun-cli`, OpenAPI module in `sotun-server` |
| M4 | Behaviour: workflows (state machines -> transition capabilities + events), computed fields, reports (aggregations), import/export (CSV/JSON), notification rules on events, scheduled jobs | `sotun-engine` (workflow/report modules), new `sotun-io` if needed |
| M5 | UI kit: components, default list/form/kanban renderers from `views/*.yaml`, overridable, theme tokens, typed client generated from OpenAPI, en/fa RTL; app-specific screens per app | `web/` |
| M6 | Reference apps and migration path: CRM demo, accounting starter (Sarbast concepts), portal concepts; seed data | `apps/` |
| M7 | Hardening: tests (unit, integration with DB, RLS escape tests), security review, performance, packaging (systemd, container), docs complete | all |

Parallel work rule: one milestone per agent; public API changes of shared crates are logged in
DECISIONS.md; one cargo build at a time per machine (`-j 4`).
