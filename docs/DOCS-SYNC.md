# DOCS-SYNC: changes waiting to go into the docs site

The public docs at https://sotun.bineret.com are written from this repo. Every change that a
Sotun user or an AI agent would notice must be logged here, so the docs stay current.
The `sotun-docs` MCP (`sotun_changes` tool) reads this file plus the git log since the last
sync; after the docs are updated, `mark_synced` moves entries to "Synced".

## What needs an entry
New or changed capability, CLI command or flag, config key, env var, HTTP/MCP endpoint,
public crate API, migration that changes behaviour, a breaking change, a feature moving
roadmap -> preview -> built, or a removed feature. Internal refactors and tests do not.

## Entry format (one bullet, newest first, under Pending)
`- YYYY-MM-DD | <area> | <built|preview|roadmap|breaking|removed> | what changed, for users | docs page(s) to touch (slug or "new: <slug>") | files/commits`

## Pending
- 2026-12-29 | sqldump | built | New library crate sotun-sqldump: streaming reader for MySQL/MariaDB and SQLite dump files (data only, never executed); no capability, CLI or API yet
- 2026-12-16 | kernel | preview | K3 supervisor: a module that dies is restarted per its manifest `restart` policy (always / on-failure / never, backoff, max restarts per window, then state `failed`); `health` probes `module.health` and the watchdog kills a hung module; a restart waits for its dependencies; `Loader::signal`, `revive`, `shutdown` (reverse dependency order). `Loader::new` now returns `Arc<Loader>`.
- 2026-12-21 | llm | built | S1: new crate sotun-llm. llm/<task>.yaml = capability <app>.llm.<task>; providers (Groq, OpenRouter, Ollama, generic) from env, schema check + 1 repair, next provider, then fallback_output (HTTP 200, source flag); cache, usage rows (no text), 30-day sent log, kill switch, daily cap, number-match guard, sensitive-field check (sotun-llm check). Smoke: tools/smoke/llm.sh.
- 2026-12-16 | fusion | built | F5: `sotun fusion map <repo>` places entities on a domain vocabulary (accounting, gold, trading; English + Persian synonyms) with confidence; `sotun fusion vocab list|approve|reject` grows the packs; fusion.db migration 2 (`proposal`) | new: fusion-vocabulary | crates/sotun-fusion/src/vocab.rs, docs/fusion/VOCAB.md
- 2026-12-16 | engineering | built | K2b: `scripts/check-all.sh`, definition of done in framework rules, CRAFT.md (size/build metrics) | engineering pages
- 2026-12-16 F4b: `pattern_match` now allocation-free (same behaviour, 1.6x faster); new `docs/engineering/ALGORITHMS.md` and `cargo bench -p sotun-authz` (std-only bench). Docs site: mention under performance notes.
- 2026-12-15 | mobile, push, wp | roadmap | New skeleton crates sotun-mobile, sotun-push, sotun-wp (branch feat/wpyar), empty for now; they will carry the WPyar mobile engine parts | new: sotun-mobile, sotun-push, sotun-wp | feat/wpyar
- 2026-12-15 | kernel | preview | Module calls now run under a per-module bulkhead, circuit breaker and jittered retries for idempotent capabilities; `ctx.correlation_id` is passed to modules; `Loader::health()` reports readiness | new: kernel-resilience (or section in kernel README) + engineering/SERVICES | crates/sotun-supervisor/src/resilience.rs, docs/engineering/SERVICES.md

## Synced
- 2026-12-14 | status, security, landing | built | Fresh verification on the integrated tree (release build, 588 Rust tests, serve e2e 32/32, web 34 tests, browser 8/8); SEC-1..14 security review recorded as fixed and merged 2026-12-08 (4 parts skipped on purpose); positioning line "The infrastructure for building AI-native business applications" | roadmap, security (en+fa), landing (en+fa), llms.txt, ai.json | docs/STATUS.md | synced 2026-12-14 @ 8ab6a72
