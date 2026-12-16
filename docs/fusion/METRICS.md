# Fusion metrics

| Date | Phase / repo | Main task | Minutes | Note |
|---|---|---|---|---|
| 2026-12-10 | F1 | study, design, 16 sample clones | 8 | docs only |
| 2026-12-10 | F2 | crate, capability map schema, fusion.db, CLI init/analyze stub | 9 | 6 tests |
| 2026-12-12 | F3 | analyzers (python, js/ts, php, sql, manifests), 13 fixtures, 16 samples | 55 | 21 tests; ccxt 8-13 s, rest <3 s |
| 2026-12-12 | F4 | detect + runner (uv/pnpm sandbox, prlimit/timeout/unshare), CLI detect/prepare/run | 50 | 10 tests; TradingAgents prepare 56 s + help 0.8 s; hordak prepare 41 s + manage.py check 1.4 s |
| 2026-12-16 | F4b | algorithms pass: authz pattern_match 1.6x, kernel dep HashSet, ALGORITHMS.md, bench | 25 | tests+clippy green |
| 2026-12-16 | F5 | vocabulary packs (29 concepts, EN+FA), mapper, vocab approve/reject, migration 2 (proposal) | 30 | 7 new tests; hordak map 0.42 s = 75%, django-accounting 0.79 s = 70% |
