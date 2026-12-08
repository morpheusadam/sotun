# Hooks and extending Sotun

YAML covers most of an app. When it does not, you extend Sotun with a sandboxed **WASM plugin**
(`plugins.md`) or **in Rust**, by writing a plugin that is compiled into the binary. This page says what is possible today and what is not.

## What exists today

| Need | How |
|---|---|
| Calculated field | `compute:` expression in the model (no code). See `definition-reference.md`. |
| React to a change | A `notifications/*.yaml` rule on an event, or a Rust event handler (below). |
| Rule before a state change | Workflow `guard`, `require`, `roles`. |
| Run something on a schedule | `jobs/*.yaml` that calls any capability. |
| Logic before or after a write or a transition, in any language | A **WASM plugin** (`plugins/*.yaml` + a `.wasm`/`.wat` module). Sandboxed, no rebuild. See `plugins.md`. |
| A new action (any logic) | A Rust plugin that registers a **capability**. It then appears on REST, MCP and CLI. |
| Custom permission logic | A Rust `Authorizer` (or policies in YAML). |
| A new notification channel | A Rust `Notifier` (email, SMS, Telegram, ...). |

## What does not exist yet

There is **no YAML or JavaScript scripting layer**. App code that runs inside the server is either a
sandboxed **WASM plugin** (`plugins.md`: before/after hooks on writes and workflow transitions, no
rebuild) or a Rust plugin compiled into the binary (below). WASM plugins cannot register new
capabilities, notifiers or authorizers; those stay Rust. The other supported ways to add behaviour
without code are: workflow guards and `set`, computed fields, notification rules, scheduled jobs, and
calling Sotun from an outside program through REST, MCP or the CLI (an n8n flow or a small script
subscribing to `/events` works well).

## Writing a plugin

A plugin implements `sotun_kernel::Plugin`. Its `manifest().id` is the **owner prefix** of everything
it registers: capabilities must be named `<owner>.<aggregate>.<verb>`, and the registrar rejects any
other owner. A plugin may depend only on the platform and on plugins listed in `depends_on`; plugins
never import each other.

```rust
use sotun_kernel::{CapabilityDescriptor, Manifest, Plugin, Registrar, Tier, handler};
use sotun_types::Result;
use serde_json::json;

pub struct Shelf;

impl Plugin for Shelf {
    fn manifest(&self) -> Manifest {
        Manifest { id: "shelf".into(), version: "0.1.0".into(), title: "Shelf tools".into(), depends_on: vec![] }
    }

    fn build(&self, r: &mut Registrar) -> Result<()> {
        // A command: changes data, so it has a tier (Draft, Post or Admin).
        r.capability(
            CapabilityDescriptor::command(
                "shelf.book.tidy", "Tidy the shelf", Tier::Draft,
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            )
            .describe("Re-sort the shelf. Safe to repeat.")
            .idempotent(),
            handler(|ctx, _input| async move {
                // ctx.principal is who is calling; ctx.resource::<PgPool>() is the pool.
                // Open a scoped transaction with sotun_db::begin(&pool, &ctx.principal).
                Ok(json!({ "ok": true }))
            }),
        );
        Ok(())
    }
}
```

Register it where the server is assembled (`sotun-server`, `KernelBuilder::plugin(...)`). Rules:

- No I/O in `build`. Do the work inside handlers.
- Every database read and write for tenant data goes through `sotun_db::begin`, which sets the user and
  workspace for row level security. Never use the owner connection for requests.
- The kernel runs the authorizer before your handler, so a capability is protected by policies like any other.
- Give every capability a JSON Schema and a one-line `describe`: that is what an AI agent reads.
- Queries (`CapabilityDescriptor::query`) must be safe to repeat; commands carry a tier.

## Reacting to events

```rust
r.on_event("shelf-audit", "library.book.lost.v1", event_handler(|ctx, ev| async move {
    // ev.kind, ev.tenant_id, ev.payload ({app, model, id, version})
}));
```

The pattern is `*` (every event) or a prefix: `library.book.` matches every event of the model, a full kind such as `library.book.lost.v1` matches that event. Events are emitted **after commit**, so a
handler never sees data that was rolled back. Handlers get an internal context; failures are logged
and do not undo the original change.

## Extension points

A plugin can open a named point that others fill: `r.extension_point("name", ExtensionMode::Add)` or
`Exclusive`, then `r.extend::<T>("name", "key", value)`. The consumer reads the contributions with
`kernel.extensions().get::<T>("name")`. Filling a point nobody declared, or filling the same key
twice on an `Exclusive` point, is an error reported when the kernel is built.

## Authorizer

`Authorizer::authorize(&self, ctx, cap) -> Result<()>` decides whether a principal may run a capability.
The default is the YAML `PolicySet` from `sotun-authz`. Replace or wrap it with
`KernelBuilder::authorizer(...)` if you need rules YAML cannot state. `AllowAll` exists for tests only.

## Notifier

`Notifier { fn channel(&self) -> &'static str; fn send(&self, &Notification) -> BoxFuture<Result<()>> }`. A
notification rule with `channel: email` is queued as a `notify.deliver` job (retried with backoff) and
delivered by the notifier whose `channel()` is `email`. The server ships `inbox` (in-app), a log notifier and two optional channels that are
OFF until configured: `email` (SMTP: `SOTUN_SMTP_URL` and `SOTUN_SMTP_FROM`, both required) and `webhook`
(`SOTUN_WEBHOOK_URL`, https or loopback http, and `SOTUN_WEBHOOK_SECRET`, 16+ characters). The webhook body is signed:
`x-sotun-signature: sha256=<hex HMAC-SHA256 of "{x-sotun-timestamp}.{body}">`. Email goes to the named member, or to every
member of the workspace when the rule names none (Bcc). SMS, Telegram and push are not built.

## Stability

These APIs are young. Names and signatures can change between milestones; `DECISIONS.md` records why.
Keep a plugin small and wrap platform calls in one module so a change touches one file.
