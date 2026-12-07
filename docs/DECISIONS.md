# Decision log

Chosen by the builder (owner asked: pick the recommended option and log it).

| ID | Date | Decision | Why |
|---|---|---|---|
| D-001 | 2026-12-07 | Rust 2024 + axum 0.8 + sqlx 0.9 + Postgres, versions pinned by copying Portal-v2's `Cargo.lock` | Same stack as Portal-v2, proven on this machine; reuse its RLS design |
| D-002 | 2026-12-07 | Kernel + plugins; every action is a capability `<owner>.<aggregate>.<verb>` executed through `Kernel::execute` | One path for HTTP, MCP, CLI and AI; one place for authz, audit, tracing (Sarbast Blueprint) |
| D-003 | 2026-12-07 | App data: schema per tenant (`<app>_<model>` tables) + RLS on `tenant_id` as defence; platform tables in schema `sotun` with FORCE RLS | Hard isolation, easy per-tenant export/drop; RLS catches query bugs |
| D-004 | 2026-12-07 | Two DB roles: `sotun_owner` (migrations, NOBYPASSRLS) and `sotun_app` (runtime) | Runtime can never bypass RLS (Portal-v2 lesson) |
| D-005 | 2026-12-07 | Own YAML policy engine (`sotun-authz`) instead of Cedar/Oso | Small, readable by agents, no extra licence or runtime; capability-level + `when`/`fields` hooks |
| D-006 | 2026-12-07 | Own definition validator in `sotun-model` instead of a JSON Schema crate | All errors at once with paths and fix hints for agents |
| D-007 | 2026-12-07 | Hand-written MCP JSON-RPC (stdio first) instead of the `rmcp` SDK | Few messages needed, avoids churn of a young SDK; revisit in M3 |
| D-008 | 2026-12-07 | Auth: cookie session for web + bearer API tokens `stn_…` for agents; CSRF by required `X-Sotun` header on cookie writes | Simple, no token in URLs, works for both humans and agents |
| D-009 | 2026-12-07 | Lean rewrite of Portal-v2 platform code (auth, tenancy, jobs, notify) rather than copying whole modules | Portal code is coupled to its own domain; kept the patterns (hashing, RLS helpers) |
| D-010 | 2026-12-07 | Runtime SQL only, no `query!` macros | Builds need no database; parallel agents build anywhere |
| D-011 | 2026-12-07 | Errors: one `sotun_types::Error`, problem+json (RFC 9457) with stable `code` | Same shape on every door |
| D-012 | 2026-12-07 | mold linker skipped (neither mold nor clang installed; owner said do not install); dev profile `debug = "line-tables-only"`, argon2/blake2 at opt-level 3 | Faster links and usable password hashing in dev |
| D-013 | 2026-12-07 | Web: React 19 + Vite 8 + TypeScript, pnpm; en/fa with `dir` switch | Owner's portal stack; RTL from day one |
| D-014 | 2026-12-07 | Repo pushed directly from Fedora (gh logged in as morpheusadam); repo private | Owner's coordinator instruction |
| D-015 | 2026-12-07 | LICENSE = "All rights reserved — licence to be chosen by owner"; dependencies limited to MIT/Apache-2.0/BSD/ISC/MPL-2.0 | Owner's instruction |
