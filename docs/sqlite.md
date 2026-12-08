# SQLite storage

`sotun-store` ships two record stores behind the same `RecordStore` trait: `PgStore` (server edition, one schema per tenant, row-level security) and `SqliteStore` (one file, no server). Pick by URL: `sqlite://path/app.db`, `sqlite:app.db` or `sqlite::memory:`.

```rust
let store = SqliteStore::open("sqlite://data/app.db", apps).await?;
store.migrate(false).await?;          // optional: the first call of any method migrates too
let page = store.list(&principal, &ModelRef::new("shop", "order"), &Query::default(), &access).await?;
```

## What is the same

The record shape, error codes (`record.not_found`, `record.version_conflict`, `conflict.duplicate`, `conflict.reference`, `validation.failed`, `report.*`), optimistic versions, archive and restore, filters, cursors, row scope, field allow-lists, the audit log, the DDL planner and its `plan` / `migrate` flow (drops still need `allow_destructive`). The same shared test scenarios cover both.

## What is different

| Topic | PostgreSQL | SQLite |
|---|---|---|
| Tenants | schema per tenant + RLS | one file, `tenant_id` column, `tenant_id = ?` in every statement |
| Decimals, money | `numeric` | text with the exact collation `sx_dec` |
| Dates, instants, uuid, json | native types | text |
| Alter column | `alter table` | table rebuild in one transaction |
| Writers | many | one at a time (in-process gate + `begin immediate`), WAL for readers |
| Reports | SQL aggregate | grouped in Rust, whole filtered set in memory |
| Text search `ilike` | Unicode | ASCII only |
| Parent, roll-up, `inherit`, `editable_when`, `ref_where` | yes | yes, same answers; totals summed in Rust as exact decimals (D-M8-INT-2) |

## Single file or file per tenant

One file with a tenant column. A file per workspace is still possible: open one `SqliteStore` per workspace file. Do not share one file between untrusted parties and rely on the column alone for hard isolation; the column is enforced by the store, not by the database.

## Limits to know

- Several processes may share one file (busy timeout 10 s) but only one process gets the in-process gate.
- A memory database lives as long as the store and uses one connection.
- A report reads at most 250 000 records (it groups in memory); beyond that it answers `422 report.too_large`, narrow it with a filter. A filter may bind at most 5 000 values (`422 filter.too_large`).
- `sotun serve` and the CLI still talk to PostgreSQL for users, sessions, tokens, tenants and jobs; see D-M8-sqlite-8.
