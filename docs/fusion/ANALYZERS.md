# Fusion analyzers (F3)

Code: `crates/sotun-fusion/src/analyze/`. Reads files only (tree-sitter, error tolerant); never runs repository code.
Each language is a plugin behind the `Analyzer` trait (`language`, `extensions`, `analyze`). Files are split over up to 8 threads; lists are sorted and de-duplicated, so the map is stable.

| Plugin | Reads | Facts |
|---|---|---|
| python | `.py` | Django / SQLAlchemy / Pydantic models + FK relations; FastAPI / Flask routes (methods, path params, auth); Django `urls.py`; argparse, click, typer commands |
| js / ts | `.js .mjs .cjs .jsx .ts .tsx` | Express routes (http clients such as `client.get` are ignored); commander commands (source order); TypeORM `@Entity` columns + relations |
| php | `.php` | Eloquent `$fillable`/`$casts`/belongsTo...; `Route::get/post/...`, `resource`, `apiResource`; `Schema::create` migrations |
| sql | `.sql .prisma` | `CREATE TABLE` columns, `REFERENCES`; Prisma models + `@relation` |
| manifests | `.env.example`, `requirements*.txt`, `pyproject.toml`, `package.json`, `composer.json` | config keys (secret values never stored), dependencies, stack hints |

Skipped: `.git node_modules venv env vendor dist build target tests test __tests__`, symlinks, files over 400 KB, `*.min.js`.
Known limits: no cross-file resolution (a route's handler is a name), Django migrations and Eloquent `hasMany` (inverse side) are not read, JS classes without decorators are not entities, UI screens come later (F5/F7).

## Sample run (release build, 2026-12-12, `sotun fusion analyze`)
| Repo | Files | Entities | Relations | Endpoints | Commands | Config | Seconds |
|---|---|---|---|---|---|---|---|
tests passed 21 failed 0
    Finished `release` profile [optimized] target(s) in 4m 30s
| KianmehrGold | 159 | 1 | 0 | 45 | 0 | 0 | 0.1 |
| Lean | 540 | 0 | 0 | 0 | 0 | 0 | 0.3 |
| OctoBot | 2741 | 190 | 0 | 183 | 16 | 59 | 1.6 |
| OpenAlice | 3096 | 0 | 0 | 310 | 41 | 1 | 2.7 |
| QuantDinger | 1381 | 152 | 140 | 467 | 28 | 845 | 2.7 |
| Superalgos | 862 | 0 | 0 | 2 | 18 | 0 | 1.1 |
| TradingAgents | 174 | 0 | 0 | 0 | 0 | 0 | 0.2 |
| ccxt | 3182 | 0 | 0 | 0 | 11 | 1 | 12.6 |
| django-accounting | 90 | 10 | 9 | 52 | 0 | 0 | 0.1 |
| django-hordak | 110 | 8 | 11 | 16 | 3 | 0 | 0.1 |
| express-typescript-boilerplate | 61 | 2 | 1 | 0 | 1 | 37 | 0.0 |
| freqtrade | 343 | 79 | 2 | 87 | 38 | 0 | 0.3 |
| hummingbot | 967 | 125 | 2 | 0 | 30 | 0 | 0.9 |
| jesse | 1136 | 105 | 0 | 181 | 6 | 0 | 1.4 |
| nautilus_trader | 243 | 46 | 48 | 0 | 25 | 1 | 0.2 |
| nofx | 207 | 0 | 0 | 0 | 2 | 19 | 0.2 |

Target <5 s per repo: met for 15 of 16 samples. `ccxt` (3182 large generated exchange files) takes 8-13 s.
