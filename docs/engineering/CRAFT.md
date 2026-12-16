# Craft, linking and size (K2b)
Measured on Fedora, 4 cores, no sccache. Before = after for size/time (no profile change won).

| Item | Result |
|---|---|
| Release binary | 45.45 MB (thin LTO, strip, 4 CGUs) |
| Clean release build | 725 s |
| Incremental dev build | 8 s |
| Variant opt-level 2 + 16 CGUs | 48.59 MB, 765 s: bigger and slower, rejected |
| Linker | rustc already uses lld; mold crate yanked, no sudo to install the system one |
| Unused deps | 9 removed with `cargo machete`; `scripts/check-all.sh` keeps it at zero |

## Rules we keep
- `panic = "unwind"` stays: a panicking module must not kill the kernel (K2 catch_unwind, K3 supervisor).
- Features: apps link only what they use (`plugins`, `fusion`, `sqlite` are opt-in per crate); wasm is Pulley/Cranelift without WASI.
- Module loading cost: wasm = in-process instantiate (cheapest, sandboxed), process = spawn + IPC, podman = heaviest; choose the lightest tier that fits.

## Ideas borrowed (Seven Languages)
- Erlang "let it crash": modules fail fast, the supervisor restarts them with backoff (K3).
- Prolog-style rules: authz patterns are declarative (`owner.aggregate.verb` matching).
- Clojure immutability: module config is read-only after load; a change = reload with a new snapshot.

## Pragmatic / Clean Coder
DRY and orthogonality audit: one shared hex helper (F4a), one error type `sotun_types::Error` for HTTP-facing code. Definition of done lives in `docs/framework-rules.md`.
