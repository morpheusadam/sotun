# Sotun quality track (Q1-Q10)

Source: review of free books from github.com/EbookFoundation/free-programming-books (2026-12-14). Rules that follow from it: AGENTS.md rules 12-21. Runs next to F4a/F4b (patterns, algorithms) and K2a/K2b (services, craft).

## unsafe audit list

Empty: no crate uses `unsafe` today (2026-12-14). Add an entry (crate, file, why, test) before allowing any.

## 1. Books picked (14)

| # | Book | Link | Why it fits Sotun | Key points to apply |
|---|---|---|---|---|
| 1 | Building Secure and Reliable Systems (Google) | https://google.github.io/building-secure-and-reliable-systems/raw/toc.html | One kernel, three doors, one authz path = exactly its "secure by design" model | Threat model per door; least privilege + "default deny"; safe APIs that make misuse impossible (typed capability, no raw SQL); recovery + incident response; design for audits and rollbacks |
| 2 | OWASP Web Security Testing Guide v4.2 | https://owasp.org/www-project-web-security-testing-guide/v42/ | Checklist an external auditor will use against the REST door | Test IDs for authn/authz (IDOR, privilege escalation), session, input validation, business-logic, API testing; map each ID to a Sotun test or "N/A + why" |
| 3 | Security Engineering (Ross Anderson) | https://www.cl.cam.ac.uk/~rja14/book.html | Policy engine, audit trail, multi-tenant isolation are its core themes | Access-control models (RBAC vs ABAC, confused deputy), audit/accountability design, protocol and crypto failure modes, "security economics" for the audit budget |
| 4 | Multi-tenant Applications for the Cloud, 3rd ed. (Microsoft) | https://www.microsoft.com/en-us/download/details.aspx?id=29263 | Sotun = schema-per-tenant + RLS | Isolation models trade-offs, tenant onboarding/offboarding, per-tenant backup/restore, noisy-neighbour limits, tenant-aware monitoring, schema migration across N tenants |
| 5 | The Internals of PostgreSQL (interdb.jp) + Postgres docs (RLS, PITR, pg_dump) | http://www.interdb.jp/pg | Correctness and speed of schema-per-tenant + RLS depend on planner/MVCC/WAL behaviour | RLS and the planner (leakproof functions, policy cost), MVCC/vacuum bloat per tenant, catalog size with thousands of schemas, WAL + base backup = PITR, lock levels for migrations |
| 6 | Site Reliability Engineering + The SRE Workbook (Google) | https://sre.google/sre-book/table-of-contents/ , https://sre.google/workbook/table-of-contents/ | Needed to claim "production ready" with numbers | SLI/SLO/error budget, golden signals, monitoring alerts on symptoms, release engineering, canary, postmortems (blameless), toil, capacity planning, backup/restore + "disaster role-play" drills |
| 7 | Effective Rust (David Drysdale) | https://www.lurklurk.org/effective-rust | Item-style rules turn directly into standing dev rules; complements F4a/K2b | Types express behaviour (newtypes, enums over bools), errors (one type per crate, `thiserror` style), `Drop`/RAII, minimise `unsafe`, public API stability (semver, `#[non_exhaustive]`), clippy/CI tooling items |
| 8 | The Rustonomicon | https://doc.rust-lang.org/nomicon | Rust/WASM plugin boundary + any `unsafe` in kernel/FFI | Soundness vs safety, `unsafe` contracts, aliasing, panics across FFI, `Send/Sync`, leak/poison; rule: every `unsafe` block carries a SAFETY comment and a Miri/test |
| 9 | The Fuzzing Book | https://www.fuzzingbook.org | Policy engine, YAML loader, expression language and import parsers are classic fuzz targets | Grammar-based fuzzing, mutation fuzzing, coverage-guided search, property/oracle thinking, input minimisation (delta debugging) |
| 10 | OAuth: The Big Picture (Apigee) | https://pages.apigee.com/oauth-big-picture-ebook.html | OAuth/OIDC is the declared gap | Flows by client type (auth code + PKCE for UI/CLI, client credentials for agents/MCP), scopes vs Sotun policies, token lifetime/refresh/revocation, where the token meets the single authz path |
| 11 | Web API Design: The Missing Link (Apigee) | https://pages.apigee.com/rs/apigee/images/api-design-ebook-2012-03.pdf | REST + OpenAPI 3.1 contract is the product surface | Nouns not verbs, consistent errors, pagination/filtering/partial response, versioning strategy, idempotency; one contract style generated from the kernel capability |
| 12 | Distributed Systems for Fun and Profit | https://book.mixu.net/distsys/single-page.html | Preview mode = SQLite + local-first sync; realtime events, jobs | Time/order, CRDT vs last-write-wins, replication and conflict rules, "what does the system promise on partition"; write the sync contract as testable invariants |
| 13 | Producing Open Source Software (Karl Fogel) | https://producingoss.com | Tiny community, no deployments: adoption is the weak spot | First impressions (README, quickstart, "hello app" in 10 min), contribution-friendly issue labels, decision-making and governance docs, release/security-report process, handling the first 10 contributors |
| 14 | Software Technical Writing: A Guidebook (J. Gallagher) | https://jamesg.blog/book.pdf | Docs are the adoption surface and the AI-agent surface | Docs types (tutorial, how-to, reference, explanation), audience-first structure, examples that run, docs tested in CI; pair with Producing OSS for the docs site |

Skipped on purpose (fit weaker than fame): Rust Book (basics), Rust Design Patterns (overlaps F4a), Architecture Patterns with Python (language mismatch), Software Architecture Patterns (shallow), AOSA volumes (read only for case studies if time), Cathedral and Bazaar (covered by POSS).

## 2. Changes to Sotun flow and dev method

Order = impact on production readiness and adoption. Phase IDs Q1..Q10 fit next to F4a/F4b/K2a/K2b. Suggested slot: Q1 right after K2a; Q2, Q3 before any "1.0" claim; Q4-Q6 can run in parallel with F-phases; Q8-Q10 after Q1-Q3.

#### Q1: threat model + security hardening + audit prep (books 1, 2, 3)
- **Do:** (1) `docs/security/THREAT-MODEL.md`: assets, trust boundaries, per door (REST, MCP, CLI) + plugin sandbox + tenant boundary; STRIDE table. (2) Map every OWASP WSTG authn/authz/session/input/business-logic test ID to a Sotun test or a written "N/A + reason" in `docs/security/WSTG-MAP.md`. (3) Add negative tests: cross-tenant read/write via each door, IDOR on every capability, field-policy bypass via reports/import/export/realtime. (4) `cargo audit` + `cargo deny` (licences, advisories) in CI; secrets scan. (5) `SECURITY.md` (report address, 90-day disclosure, supported versions). (6) Audit pack: architecture one-pager, data-flow diagram, list of `unsafe`, dependency list, so an outside reviewer can start in a day.
- **Done when:** the 4 docs exist; every WSTG row has a test path or N/A reason; CI fails on advisory or licence violation.
- **Check:** `cargo test security::` green with >= 1 cross-tenant negative test per capability (script counts capabilities vs tests, must be 100%); `cargo audit` and `cargo deny check` exit 0; WSTG-MAP has 0 empty rows.

#### Q2: backup/restore + upgrade + disaster drill (books 4, 5, 6)
- **Do:** (1) Per-tenant logical backup (schema dump) + cluster PITR (base backup + WAL) documented and scripted: `sotun backup`, `sotun restore --tenant X --to <time>`. (2) Restore drill on an empty DB, automated in CI weekly: seed 3 tenants, back up, destroy, restore, compare row counts + checksums + audit-trail hash chain. (3) Upgrade drill: migrate version N-1 -> N with live traffic script, plus rollback path (down migrations or forward-fix rule). (4) Offboarding: delete/export one tenant with proof. (5) `docs/ops/RUNBOOK.md` with RPO/RTO targets.
- **Done when:** a fresh machine can restore from backup using only the runbook; drill script is green 3 weeks in a row.
- **Check:** drill script prints PASS with restored checksums equal; measured RTO <= target in RUNBOOK; `sotun restore` of one tenant leaves other tenants byte-identical.

#### Q3: SLOs, observability, load + soak (books 6, 4, K2a overlap)
- **Do:** (1) Define SLIs per door: availability, latency p50/p95/p99, error rate, job lag, realtime delivery lag; SLO table in `docs/ops/SLO.md` with error-budget policy. (2) Golden-signal metrics + correlation id (K2a item 4 provides it; Q3 adds dashboards/alert rules as files in repo). (3) Per-tenant metrics and limits (noisy-neighbour). (4) Soak test: 24 h mixed load on 1000 tenants (schema count stress) watching catalog size, vacuum, connection pool, RAM drift.
- **Done when:** SLO.md + alert rules committed; soak run report committed with numbers.
- **Check:** soak exit PASS: no RAM growth > 10% after warm-up, p99 within SLO, 0 cross-tenant leaks, vacuum lag bounded; metrics endpoint exposes all SLIs (script greps names).

#### Q4: property + fuzz tests on kernel and policy engine (books 9, 7, 3)
- **Do:** (1) `proptest` properties: authz is monotonic (removing a grant never widens access), deny beats allow, row policy filter == policy evaluated per row, state machine cannot reach undeclared state, computed fields deterministic, migration up->down->up idempotent. (2) `cargo-fuzz` targets: YAML definition loader, expression/computed-field parser, policy parser, import (CSV/XLSX/JSON), REST body decoder, MCP message decoder. (3) Differential test: SQL-pushed row policy vs in-memory evaluator on random data must match. (4) Seed corpus + minimised crash cases checked in; fuzz runs nightly 10 min per target.
- **Done when:** 6 fuzz targets and >= 12 properties exist; no open crash.
- **Check:** `cargo test` (proptest 1000 cases) green; `cargo fuzz run <t> -- -max_total_time=60` exits 0 for all targets; differential test 100k cases 0 mismatches.

#### Q5: benchmark harness with independent method (books 6, 5; pairs with F4b)
- **Do:** (1) `bench/` workspace: scripted scenarios (CRUD, list with row policy, report, import 100k rows, MCP tool call, realtime fan-out) run against a pinned PostgreSQL version via container. (2) Fixed hardware note + warm-up + 3 runs + median/p99; results JSON in repo; regression gate (> 10% slower fails nightly). (3) Comparison scenarios against a plain hand-written Axum+sqlx baseline and, if licence/time allow, one other engine, with exact versions and the script so anyone can rerun ("independent" = reproducible by others). (4) Publish `docs/benchmarks.md` with methodology first, numbers second.
- **Done when:** one command reproduces the table on a clean machine.
- **Check:** `bench/run.sh --check` PASS against stored baseline within 10%; doc lists hardware, versions, commands.

#### Q6: API and MCP contract versioning (books 11, 7, K2a overlap)
- **Do:** (1) Write `docs/api/CONTRACT-RULES.md`: additive-only within a major, deprecation window (>= 2 minor releases), error envelope, pagination/filter/idempotency-key conventions, tolerant reader on both sides. (2) Snapshot the generated OpenAPI 3.1 and the MCP tool list as golden files; CI runs an OpenAPI diff (breaking-change detector, e.g. `oasdiff`) and fails on breaking change without a major bump. (3) `cargo-semver-checks` on every published crate. (4) Same capability => same name/params across REST, MCP, CLI: a test enumerates capabilities and compares three surfaces.
- **Done when:** a deliberately breaking change in a test branch fails CI.
- **Check:** golden diff job exit 0 on main, exit != 0 on the breaking sample; 3-door parity test green (0 capabilities missing in any door).

#### Q7: OAuth 2.1 / OIDC design + implementation (books 10, 1, 3)
- **Do:** (1) ADR first: Sotun as resource server (validate JWT/JWKS, introspection) and optional authorization server later; flows: auth code + PKCE (UI, CLI device flow), client credentials (agents/MCP, aligned with MCP authorization spec), refresh rotation, revocation. (2) Scopes map to capabilities, never a second permission system: token -> principal -> the single authz path. (3) Tenant resolution from issuer/claim; JWKS cache with rotation; clock skew rules. (4) Interop tests against 2 free IdPs (Keycloak container, one hosted free tier). (5) Negative tests: alg=none, wrong aud/iss, expired, replayed refresh, cross-tenant token.
- **Done when:** login via Keycloak works in UI, CLI and MCP; all negative tests reject.
- **Check:** integration suite PASS in CI container; ADR approved; grep proves no auth code path bypasses the kernel authz function.

#### Q8: local-first sync contract tests (book 12, 4)
- **Do:** write the sync invariants (convergence, no lost acknowledged write, conflict rule per field type, tombstones, clock handling) in `docs/sync/CONTRACT.md`; model-check/simulate with randomised partition/duplicate/reorder (property tests with a fake network). Mark preview status honestly until it passes.
- **Done when:** 10k simulated scenarios converge.
- **Check:** sim run 10k seeds, 0 divergence; failing seed is replayable by number.

#### Q9: unsafe + plugin boundary review (book 8, 7)
- **Do:** inventory every `unsafe`, FFI and WASM host function; each gets a SAFETY comment, a test, and runs under Miri where possible; `#![forbid(unsafe_code)]` in all crates that do not need it; host functions validated against tenant/permission, fuel/memory/time limits tested with hostile plugin samples (infinite loop, huge alloc, panic).
- **Done when:** unsafe list is in the audit pack; hostile samples are contained.
- **Check:** `cargo geiger`/grep count of unsafe documented 100%; Miri job green; hostile plugin tests PASS and kernel keeps serving (ties to K3/K4).

#### Q10: docs, onboarding, community (books 13, 14)
- **Do:** (1) README rewrite: one-paragraph positioning, 10-minute quickstart ("YAML folder -> running app -> call it from REST, MCP, CLI"), tested in CI. (2) Docs set by type (tutorial, how-to, reference generated from definitions, explanation of tenancy/authz). Doc snippets compiled/run in CI. (3) `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `GOVERNANCE.md`, issue/PR templates, `good first issue` list (>= 15), roadmap public. (4) 3 reference apps (Sarbast-style accounting slice, CRM, helpdesk) as real deployments and case studies; "production checklist" page linking Q1-Q3. (5) Release notes + changelog discipline, monthly release cadence, public security advisories.
- **Done when:** a stranger follows the quickstart without help; 3 reference apps live.
- **Check:** CI job runs the quickstart from scratch in <= 10 min PASS; link checker 0 broken; time-to-first-PR measured with one outside tester.

### Priority and order
1. Q1, Q2, Q3 (production readiness, unblock any "production" claim)
2. Q4, Q6 (cheap, prevent regressions; run alongside F4a/F4b)
3. Q5 (benchmarks, after F4b so numbers are post-optimisation)
4. Q7 (OAuth/OIDC), Q10 (adoption) in parallel
5. Q8, Q9 (preview sync + plugin sandbox hardening, align with K3/K4)

Gate for each phase: workspace `cargo test` + `cargo clippy -- -D warnings` + portal `./check.sh` green, plus the phase check above; METRICS.md updated when numbers change.

