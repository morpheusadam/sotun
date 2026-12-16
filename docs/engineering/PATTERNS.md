# Design patterns in Sotun (Rust idioms, F4a)

Sources: GoF *Design Patterns*, *Head First Design Patterns*, *Zen of Design Patterns* (SOLID, Demeter). Written as Rust forms: traits, enums, generics, builders, newtypes, typestate. Never Java-style class trees.

Audit of 24 crates (~64k lines, 2026-12-16): no god crate; no non-test `unwrap` outside two header parses in `sotun-server/src/lib.rs`; `Arc<Mutex>` appears 8 times in total; `Box/Arc<dyn>` is used only at real extension seams (kernel handlers, notify channels, file stores, sandbox).

## Pattern -> where Sotun uses it -> Rust form -> rule for app authors
| Pattern | Where | Rust form | Rule |
|---|---|---|---|
| Strategy | `sotun-files` FileStore (disk, S3), `sotun-notify` channels, store backends (SQLite, Postgres) | trait + `Arc<dyn Trait>` at the seam only | Add a backend by implementing the trait; never `match` on a backend name in business code |
| Observer / Event bus | `sotun-kernel` events, `sotun-realtime` | `Arc<dyn Fn(Ctx, Event) -> BoxFuture>` handlers | Subscribe in `register`; handlers must be idempotent |
| Command | `sotun-jobs`, kernel `HandlerFn`, MCP tools | closure or enum of commands + serde | A job is data (name + JSON), never a captured closure that must survive a restart |
| Chain of Responsibility | server middleware stack (auth -> tenancy -> authz) | tower layers | One concern per layer; order is documented in `architecture.md` |
| Decorator | `sotun-supervisor` resilience (bulkhead, circuit breaker, retry) | wrapper struct generic over the inner service | Wrap, do not edit, the inner call |
| Builder | `Config::from_env`, `Limits` (wasm), model definitions | struct update syntax `..Default::default()` | Defaults must be safe; callers override only what they need |
| Typestate / Newtype | `sotun-types` ids, `Principal`, `Door` | newtype structs, enums | An id of one kind never fits another; parse at the edge, pass typed values inside |
| Facade | `sotun-engine` (model -> store -> hooks), `sotun-kernel::Kernel` | one pub struct, private modules | Apps talk to the facade, not to the crates behind it |
| Adapter | `sotun-io` importers/exporters, `sotun-fusion` analyzers per language | trait per format | One adapter per format; shared parsing helpers live in the crate, not copied |
| Template method | `sotun-fusion` analyzer pipeline, validation passes in `sotun-model` | trait with default methods, or a list of `fn` passes | Passes are pure functions over the model; order is the list order |
| Singleton | none on purpose | `OnceLock` only for compiled regex/tables | State lives in `Resources` (kernel type map), never in a global |
| Factory / Registry | `sotun-kernel` resources and extensions (`TypeId` map) | typed registry | Register once at boot; look up by type, not by string |
| Interpreter | `sotun-model::expr` | enum AST + `eval` | New operators are new enum variants with tests |
| State | job and sync status | enum + `match` (exhaustive) | No boolean flag pairs; add a variant and let the compiler list what to handle |

## SOLID in this engine
- **S**: one crate, one reason to change (`sotun-money` only money, `sotun-backup` only backups). Biggest files (`validate.rs` 1.9k lines, `store/sqlite/mod.rs` 1.6k) are cohesive by topic; split only when a second reason to change appears.
- **O**: extension through traits and registries (stores, channels, analyzers), not by editing `match` arms in core.
- **L**: every `FileStore` and store backend must be usable through the same trait without caller special cases.
- **I**: small traits (`FileStore` has a few methods); no "god trait".
- **D**: crates depend on `sotun-types`/`sotun-core` abstractions, not on each other's internals; doors depend on core, never the other way.
- **Demeter**: no `a.b().c().d()` chains across crate boundaries; expose a method on the facade instead.

## Patterns we refuse (over-engineering)
- Abstract factory / factory-of-factories, visitor over plain enums, deep inheritance imitations (`Base` + `Derived` trait chains).
- `Arc<Mutex<T>>` shared state when a channel or a per-request value works.
- `Box<dyn Trait>` where a generic or an enum has a closed set of variants (it costs a vtable call and blocks inlining).
- Builders for structs with fewer than 4 fields; `..Default::default()` is enough.
- Stringly-typed APIs: use an enum or newtype, and parse once at the edge.
- Cloning to please the borrow checker in hot paths; prefer `&str`, `Cow`, `Arc<str>`.

## Refactors applied in F4a
1. **Duplicated `hex()`** in `sotun-tenancy` and `sotun-files`: now one `sotun_core::secret::hex` (no per-byte `format!` allocation); `sotun_files::s3::hex` stays as a re-export (API compatible).
2. **Flaky wasm test** `a_start_function_is_metered_too`: failed in debug builds because the 250 ms wall clock fired before fuel ran out; the test now gives a 20 s timeout so fuel decides.

## Candidates left for later (not worth the risk now)
- `sotun-engine` has ~175 `.clone()` calls; F4b profiles the hot ones before touching them.
- No injectable `Clock`: `SystemTime::now` is read directly in ~20 places (auth codes, scheduler, backup). Introduce a `Clock` trait in `sotun-core` when a time-dependent test needs it.
- `sotun-store` sqlite and pg modules are two parallel ~1.5k-line files; a shared SQL-building layer would cut duplication but changes both backends, so it needs its own phase.
