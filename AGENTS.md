# AGENTS.md: rules for agents working on Sotun

1. Read `docs/architecture.md` and `docs/framework-rules.md` first. Respect the crate layers.
2. Own only your milestone's crates (table in `docs/ROADMAP.md`). Changing a public API of
   another crate (kernel, types, db, auth, tenancy, authz) needs a note in `docs/DECISIONS.md`.
3. Every user-facing action is a kernel capability `<owner>.<aggregate>.<verb>` registered by a
   `Plugin`. Doors (HTTP, MCP, CLI) never contain business logic; they build a `Ctx` and call
   `Kernel::execute`.
4. Errors: return `sotun_types::Error` with a stable `code` (`<area>.<reason>`), field errors with
   exact `path` and a `hint`. Never leak SQL or internals in `detail`.
5. Data access goes through `sotun_db::begin(pool, &principal)` so RLS applies. The runtime role
   `sotun_app` has no BYPASSRLS; never add a code path that connects as the owner at runtime
   (exception: schema DDL in `sotun-store`, M2, documented there).
6. Runtime SQL only (`sqlx::query` / `query_as` / `query_scalar`), no compile-time `query!` macros:
   builds must not need a database.
7. Dependencies: MIT, Apache-2.0, BSD, ISC, MPL-2.0 only. Never copy GPL/LGPL/AGPL code. Odoo,
   ERPNext/Frappe, Loco, PocketBase, Supabase, Directus are sources of ideas only.
8. Never commit secrets (`.env`, keys, tokens, passwords). `.env.example` holds placeholders only.
9. Build: `CARGO_BUILD_JOBS=4 cargo build --workspace -j 4`. One cargo build at a time per machine.
10. Commit messages: imperative subject, body explains why.
