# Framework rules

- **Layers**: see architecture.md. No upward deps; doors never depend on each other.
- **Capabilities**: id `<owner>.<aggregate>.<verb>`, owner = plugin manifest id (the `Registrar`
  rejects others). Queries are idempotent and safe; commands carry a `Tier` (Draft, Post, Admin).
  Every capability has a JSON Schema `input_schema` and a `description` agents can read.
- **Plugins**: implement `Plugin { manifest(), build(&self, &mut Registrar) -> Result<()> }`.
  Register capabilities, event handlers (`on_event(name, pattern, h)`), extension points
  (`extension_point(point, ExtensionMode::Add|Exclusive)`) and contributions (`extend`).
- **Errors**: `sotun_types::Error`; HTTP status + stable `code`; field errors carry `path`, `code`,
  `message`, `hint`. Validation returns *all* errors, never the first only.
- **SQL**: runtime queries only; every tenant read/write inside `sotun_db::begin`; write an
  audit row (`sotun_db::audit`) for every command in the same transaction.
- **Events**: `kernel.emit(&ctx, Event::new(kind, tenant_id, payload))` after commit; kind is
  `<owner>.<aggregate>.<past_verb>` (e.g. `crm.lead.created`). Realtime streams them per tenant.
- **Idempotency**: commands read `ctx.idempotency_key` (HTTP header `Idempotency-Key`).
- **i18n**: user text in definitions is `I18n` (plain string or `{en, fa}`); the web app is RTL aware.
- **No tests during the build phase** (owner's instruction); tests come in M7.

## Definition of done (K2b, from The Clean Coder and 45 Habits)
A change is done only when all of this is true; say so in the commit message.
- `scripts/check-all.sh` is green (no unused deps, fmt, clippy `-D warnings`, tests, bench smoke).
- New behaviour has a test that fails without it; a bug fix starts with a failing test.
- One error type per crate (`thiserror`) with context; no `unwrap` outside tests and `main`.
- No dead code or unused dependency left behind (`cargo machete`); repeat logic is moved to one place (DRY).
- User-visible change: entry under `## Pending` in `docs/DOCS-SYNC.md`; decision in `docs/DECISIONS.md`.
- Commits are small and named `<phase>: <what>`; never commit a red tree; never `--no-verify`.
- Code you cannot test or measure is not finished: write the test or the benchmark, then ship.
