# Kernel metrics

Kernel core = `crates/sotun-kernel/src` (all lines, `wc -l`).

| Phase | Date | Time | Kernel core lines | Note |
|---|---|---|---|---|
| K1 | 2026-12-10 | ~0.3 h | 881 | study + spec, no code change |
| K2 | 2026-12-10 | ~0.3 h | 1444 | manifest + loader; wasm and process runners |
| K2a | 2026-12-15 | ~0.4 h | 1444 | resilience guard + health live in `sotun-supervisor` (+~230 lines, kernel core unchanged) |
| K2b | 2026-12-16 | ~1.5 h | 1444 | craft/linking pass. Release `sotun` 45.45 MB, clean release build 725 s, incremental dev build 8 s (touch kernel lib). Tried `opt-level=2` + `codegen-units=16`: 48.59 MB, 765 s (worse), rejected. Profile already thin LTO + strip; rustc already links with lld (mold crate yanked). 9 unused deps removed (cargo machete). No 15% win available: reason in docs/engineering/CRAFT.md |
| K3 | 2026-12-16 | ~1 h | 1445 | supervisor in `sotun-supervisor` (+~240 lines init.rs, +~45 loader.rs); kernel core +1 line (state table). 5 new gate tests (restart per policy, never/clean stop, restart limit, watchdog, dependency order + shutdown), stable over 3 runs, 1.3 s |
