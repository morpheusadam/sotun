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

## Settings that matter

| Setting | Default | What it does |
|---|---|---|
| `SOTUN_DB_POOL_MAX` | 20 | Maximum connections the server opens to PostgreSQL. |
| `SOTUN_REQUEST_TIMEOUT_SECS` | 60 | A request that takes longer is answered with `408`. |
| `SOTUN_BODY_LIMIT_BYTES` | 8388608 (8 MiB) | Largest request body. A bigger one is refused with `400 request.invalid_json` (not 413: the shared JSON extractor reports every body failure the same way). |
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
