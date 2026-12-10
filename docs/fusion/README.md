# Sotun Fusion

Integrates foreign repositories into Sotun and gets faster with each one.

- [DESIGN.md](DESIGN.md): pipeline, capability map, `fusion.db`, recipes.
- [SAMPLES.md](SAMPLES.md): sample repositories and their licences.
- [METRICS.md](METRICS.md): time of every phase and integration.
- Capability map schema: `schemas/fusion-capability-map.schema.json` (types in `crates/sotun-fusion/src/map.rs`).

`sotun fusion init` creates `fusion.db`; `sotun fusion analyze <path>` records a repository (a stub until the analyzers exist). `--db` or `SOTUN_FUSION_DB` picks the file.
