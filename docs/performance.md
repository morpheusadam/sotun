# Performance and limits

Numbers below are a quick sanity check, not a benchmark. Treat them as an order of magnitude for a
small box, and measure on your own hardware before you size anything.

## How it was measured

- Release build (`cargo build --release`, thin LTO, 13 MB binary).
- One 4-core laptop CPU (i7-8650U) running **everything**: the Sotun server, PostgreSQL 18 and the
  load tool. A real deployment with a separate load generator will do better.
- Tool: ApacheBench (`ab`), the only free load tool on the host. It does not pipeline and it
  sends one fixed request, so it is a rough tool.
- Data: the reference CRM app, a workspace with 10,000+ companies, DB pool of 20.
- Server RSS after the runs: about 51 MB.

## Results

| Test | Concurrency | Requests / s | Latency | Failed |
|---|---|---|---|---|
| `GET /healthz` (20,000 requests) | 64 | 21,580 | p50 3 ms, p99 7 ms | 0 |
| `GET .../crm/company?limit=50` (2,000) | 1 | 89 | mean 11 ms, p50 9 ms, p95 23 ms | 0 |
| `GET .../crm/company?limit=50` (10,000) | 16 | 616 | p50 20 ms, p95 68 ms, p99 104 ms | 0 |
| `GET .../crm/company?limit=50` (10,000) | 64 | 471 | p50 106 ms, p95 323 ms, p99 475 ms | 0 |
| `POST /api/v1/t/{slug}/cap/crm.company.list` | 16 | 194 | p50 61 ms, p95 224 ms | 0 |
| `POST /api/v1/t/{slug}/cap/crm.report.pipeline` (3,000) | 8 | 458 | p50 10 ms, p95 59 ms | 0 |
| Writes, `crm.company.create` (1,000, 8 threads) | 8 | 442 | p50 15 ms, p95 38 ms | 0 |
| Bulk import, 500 rows per call | 1 | about 300 rows / s | | 0 |

Reading the table:

- A list of 50 rows costs about 10 ms of work, mostly SQL plus JSON building. Past 16 concurrent
  requests the box is saturated (the load tool and Postgres share the same four cores), so latency
  grows while throughput stays flat. That is expected, not a leak.
- The capability door (`POST .../cap/crm.company.list`) was slower than the REST list route in this
  run. The cause was not investigated. If you need the fastest list path, use the REST route.
- Each write is its own transaction with audit and an event, which is why writes are slower
  than reads. Import is slower per row than single creates because each row also commits alone, by
  design (see `definition-reference.md`, Import and export).

## Per-request cost (2026-12-09, D-PERF-1..6)

Measured with Sarbast on the same 4-core host (release build, private PostgreSQL 18 with
`pg_stat_statements`, `sotun-apps/perf/bench_runtime.py`), before and after the Phase 0 changes:

| Request | SQL statements before → after | p50 before → after | Throughput c=16 before → after |
|---|---|---|---|
| CRUD get (one record) | 12 → 4 | 2.2 ms → 0.7 ms | 2,842 → 9,153 rps |
| CRUD list (50 rows) | 12 → 4 | 3.3 ms → 1.7 ms | 1,496 → 2,486 rps |
| `auth/me` | 2 → 0 | 0.8 ms → 0.1 ms | |
| Capability call (`ping`) | 7 → 0 | 1.3 ms → 0.2 ms | |

Where the statements went:

- **Transaction start** is one round trip: `BEGIN; SELECT set_config(...)` with the RLS GUCs and the
  statement timeout in the same simple query (D-PERF-1).
- **Credential and workspace checks** are cached per database (D-PERF-4). Only positive answers
  are cached. The cache is live only while a `LISTEN sotun_auth_cache` connection is up, and
  triggers (migration `0090`) notify it whenever a session, API token, user, workspace or
  membership changes, whoever changed it. If that connection drops, the cache switches itself off
  until it is back. A credential's expiry is checked on every hit, and entries expire after
  `SOTUN_AUTH_CACHE_TTL_MS`. The one cost: a revocation made by another server instance (or by
  raw SQL) takes effect when its notification arrives, normally well under a millisecond after the
  commit, instead of at the commit itself. `last_seen_at` / `last_used_at` are refreshed on a
  cache miss, so they can lag by up to the TTL.

### Unit of work (2026-12-09, D-UOW-1)

Sarbast `journal.post` (two-line entry), same host and script:

| | Phase 0 | Unit of work |
|---|---|---|
| p50 / statements | 42.6 ms / 139 | 13.7 ms / 96 |
| commits per post | 5 | 1 |
| posts per second, c=1 / c=4 / c=8 | 22.5 / 30.9 / 53.3 | 69.8 / 65.7 / 52.7 |

The p50 target of 12 ms is not met yet. Concurrency does not scale because every write takes the
workspace `sync_state` row and now holds it until the commit; opt-in sync (next step) removes it.


### Opt-in sync (2026-12-09, D-SYNC-OPT)

Same bench; Sarbast declares no synced model, so no write takes `sync_state`.

| | Unit of work | Opt-in sync |
|---|---|---|
| p50 / statements | 13.7 ms / 96 | 10.0-10.7 ms / 48 |
| posts per second, c=1 / c=4 / c=8 | 69.8 / 65.7 / 52.7 | 85-89 / 82-87 / 74-79 |

The 12 ms p50 target is met. The 120 posts per s target at c=8 is not: sampling
`pg_stat_activity` under load shows the waits are now Sarbast's own `setup_number_series` row lock
(taken early in the post and held to the commit), which the engine counter primitive replaces.

### Counter (2026-12-09, D-COUNTER)

Sarbast `journal.post` now numbers the entry with `RecordStore::increment` as its last write
(before: version-checked update taken at the start of the post).

| | Opt-in sync | Counter |
|---|---|---|
| p50 / statements | 10.0-10.7 ms / 48 | 10.5-10.9 ms / 49 |
| posts per second, c=1 / c=4 / c=8 | 85-89 / 82-87 / 74-79 | 85-89 / 123-126 / 123-129 |

The 120 posts per s target at c=8 is met. What is left is the cost of gap-free numbers: posts of
one series queue on its row from the number to the commit (WAL flush included).

## Building and testing faster (D-PERF-2, D-PERF-5, D-PERF-6)

- `sotun-server` and `sotun-engine` compile wasmtime only with their `plugins` feature, so an app
  that ships no WASM plugin skips it. `sotun-cli` turns `plugins` on by default.
- `tools/check.sh` runs the tests with `cargo-nextest` in parallel (`cargo install cargo-nextest`;
  it falls back to `cargo test`). `SOTUN_TEST_THREADS` caps the parallelism.
- On a shared build host, turn on the shared compile cache per shell (opt-in, D-PERF-5):

  ```sh
  export RUSTC_WRAPPER="$HOME/.local/bin/sccache"   # cache in ~/.cache/sccache
  ```

  Measured on Sarbast (dev, `-j 4`): cold build 58.5 s; first build with an empty cache 66.1 s;
  a fresh target dir with a warm cache 26.3 s. It is not set in `~/.cargo/config.toml` because a
  global change alters the fingerprints of every existing target dir and forces a full rebuild.
  The `mold` linker saved only about 3 s and, being a `RUSTFLAGS` change, splits the cache key, so
  it is not recommended together with sccache. Keep one target dir per worktree.
- Test databases skip the WAL flush (`options=-c synchronous_commit=off` in `tools/test_db.sh`,
  D-PERF-6), and a new workspace's DDL goes to the server as one batch per app, inside the same
  transaction. Sarbast's warm gate went from 27.6 s to about 20 s on an idle host (25 s with other
  builds running); most of what is left is one fresh workspace per test, which is the isolation the
  tests rely on.

## Settings that matter

| Setting | Default | What it does |
|---|---|---|
| `SOTUN_DB_POOL_MAX` | 20 | Maximum connections the server opens to PostgreSQL. |
| `SOTUN_REQUEST_TIMEOUT_SECS` | 60 | A request that takes longer is answered with `408`. |
| `SOTUN_BODY_LIMIT_BYTES` | 8388608 (8 MiB) | Largest request body. A bigger one is refused with `400 request.invalid_json` (not 413: the shared JSON extractor reports every body failure the same way). |
| `SOTUN_LARGE_BODY_LIMIT_BYTES` | 67108864 (64 MiB) | Limit for the tenant capabilities an app lists in `Limits::large_body_capabilities` (a restore). |
| `SOTUN_AUTH_CACHE_TTL_MS` | 30000 | How long a cached credential or workspace answer may be reused (D-PERF-4). `0` turns the cache off. |
| DB acquire timeout | 5 s, fixed | Waiting for a free connection longer than this fails the request. |
| Statement timeout | 15 s, fixed | Applied to every transaction by the store. |

The two fixed values live in code (`sotun-db`, `sotun-store`) on purpose: a tenant-facing server
should never run an unbounded query.

## Tuning advice

1. **Pool size.** One connection serves one query at a time. A pool a little larger than the number
   of CPU cores on the *database* host is the usual sweet spot. Keep
   `SOTUN_DB_POOL_MAX` below PostgreSQL's `max_connections` minus the connections you use for
   migrations, `psql` and backups.
2. **Memory.** The server itself is small (about 50 MB resident here). Give the remaining memory to PostgreSQL
   (`shared_buffers`, `effective_cache_size`).
3. **Put a reverse proxy in front** for TLS, compression and slow-client protection. The server does
   not terminate TLS.
4. **Large lists.** Always page with `limit` and `cursor` (default 50, maximum 200). Export returns at most 20,000 rows.
5. **Reports** scan the filtered set. Add an `index: true` to the fields you filter and group on.
6. **Several server processes** are safe: scheduled jobs take an advisory lock per slot, so a slot
   runs once. Scale out the server behind the proxy and keep one PostgreSQL.

## Repeating the check

```bash
cargo build --release -p sotun-cli
sotun serve &                                   # with SOTUN_DATABASE_URL and SOTUN_OWNER_DATABASE_URL set
TOKEN=stn_...                                   # sotun token create --user you@x.com --tenant demo
ab -n 10000 -c 16 -H "Authorization: Bearer $TOKEN" \
   "http://127.0.0.1:8700/api/v1/t/demo/crm/company?limit=50"
```
