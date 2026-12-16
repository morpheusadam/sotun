# Engineering metrics (Sotun engine)

Machine: Fedora, 4 cores, 15 GB. Measured with cargo on the workspace.

## F4a baseline (2026-12-16, before refactors)
| Metric | Value |
|---|---|
| Rust lines (crates/, src) | ~64k in 24 crates; largest: sotun-server 14.4k, sotun-store 12.1k, sotun-model 8.5k, sotun-engine 4.6k, sotun-fusion 3.9k |
| `cargo build --release -p sotun-cli` | 351 s (shared machine, load ~12) |
| Binary `target/release/sotun` | 45,446,808 bytes |
| Cold start (`sotun --version`) | 5 ms |
| RAM idle | not measured (the CLI has no resident process; server RSS is for F4b) |
| `cargo test --workspace --no-fail-fast` (warm) | 14 s, 603 tests passed, 0 failed |

## F4a after
| Metric | Value |
|---|---|
| Tests (workspace) | 603 passed; the one debug-timing failure (`a_start_function_is_metered_too`) fixed |
| Start / test time | no change (5 ms; tests 14 s warm, 65 s with clippy+compile) |
| Release build (incremental, same code ± hex) | 301 s; binary 45,446,296 bytes (-512 B); no regression |
| Workspace clippy `-D warnings` | 0 warnings |
| Portal `./check.sh` | 95/100 passed; 5 job-based e2e tests (aitext_ytcut, animate, autopipe, list, voice) timed out at 107-235 s under full parallel load on the 4-core shared box; each passes alone in 0.01 s. Not caused by F4a (hex helper only); load-sensitive, noted for F4b/K-phase |
