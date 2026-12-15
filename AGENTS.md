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
11. Docs sync: any change a Sotun user or AI agent would notice (capability, CLI, config, API, endpoint,
   breaking change, feature status roadmap -> preview -> built) adds one entry under `## Pending` in
   `docs/DOCS-SYNC.md` in the same commit. The docs site (https://sotun.bineret.com) is updated from it
   via the `sotun-docs` MCP (`sotun_changes` -> edit pages -> `deploy` -> `mark_synced`).

## Quality bar (2026-12-14, from the free-programming-books review; details `docs/engineering/QUALITY.md`, phases Q1-Q10)

12. Tenancy and authz first: every new capability ships with a cross-tenant negative test (tenant A can never read or write tenant B) and an allow/deny test through all three doors (REST, MCP, CLI).
13. Authz or policy logic changes need a property test (random principals, rows, policies), not only hand-picked examples. Parsers of external input (YAML definitions, import files, API bodies, sync payloads) get a fuzz target in `fuzz/` (created in Q4) before merge.
14. `unsafe`: every crate keeps `#![forbid(unsafe_code)]` unless it is on the audit list in `docs/engineering/QUALITY.md`; any allowed `unsafe` block carries a `// SAFETY:` comment and a test.
15. No `unwrap()`/`expect()` in non-test code outside process startup; errors follow rule 4.
16. Public contracts (OpenAPI, MCP tool schemas, CLI flags, definition YAML, plugin ABI) change additively inside a major version. A breaking change needs a version bump, a deprecation note and an entry in `docs/DOCS-SYNC.md` marked `breaking`.
17. Migrations are restorable: each one has a rollback or forward-fix note and is covered by the backup/restore drill (Q2).
18. A feature is done only with: a structured log/metric carrying the request correlation id, a docs page (how-to or reference), and a runnable example app or test fixture.
19. Performance claims need a reproducible benchmark (harness from Q5) with hardware, data size and command recorded; never publish a number without it. A regression over 10% on a tracked benchmark blocks the merge.
20. Honest status: `docs/STATUS.md` says built / preview / roadmap and which suites ran on the current tree and when. Never call Sotun "production-ready" until Q1-Q3 are done.
21. Security issues follow `SECURITY.md` (created in Q1): private report, fix, then disclosure; never describe an unfixed vulnerability in a public issue, commit message or doc.
