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
