# Sotun vision (owner decision, 2026-12-08)

Sotun is a general application engine: one engine that builds ANY app (CRM, accounting,
fitness, shop, booking, team portal...) fast, simply and at enterprise quality.
It is not a suite of apps. Each app is its own project built on Sotun.

The developer never chooses a database, auth system, job queue, search engine, sync
algorithm or UI kit per app. Everything is already chosen, integrated and ready.

## Pillars (every milestone must respect these)
1. One definition -> whole app. YAML models/workflows/views/policies produce the database,
   REST + MCP API, permissions, web UI and typed clients (web, mobile, desktop) with no glue code.
2. Zero choices. Postgres for servers; an embedded SQLite backend for single-device / offline /
   small installs, from the SAME definition (RecordStore abstraction must stay backend-neutral).
3. AI-native. Describe an app in words -> an agent writes the definitions over MCP ->
   `sotun plan` shows the diff -> apply. Every app is usable by AI agents under the same policies,
   with a full audit trail.
4. Batteries included: auth (password, OAuth/OIDC, API tokens), multi-tenancy with RLS, files,
   full-text search, jobs + cron, realtime, notifications (email/SMS/Telegram/push), audit history,
   import/export, reports, i18n + RTL + Jalali, money as decimal.
5. Local-first. Clients can work offline and sync (change log per record, conflict rules in the
   definition).
6. Safe extension. Rust hooks for core logic; sandboxed WASM plugins (any language) for app code.
7. Instant dev loop. `sotun new <app>` -> `sotun dev` with hot reload of definitions; ships as one
   binary + container.
8. Agents as first-class apps. An agent is defined in YAML like a model: LLM provider (any; local Ollama or free tiers by default), tools = the app capabilities it may call (same policies), memory = records, schedules = cron jobs, channels = notify adapters (Telegram, email, web chat). The engine runs the agent loop, approvals and audit.
9. Open source: MIT OR Apache-2.0, public repo.
