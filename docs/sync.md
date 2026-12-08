# Local-first sync

Sotun keeps an append-only, per-tenant **change log** of every committed write and offers three REST
endpoints on top of it: pull the changes since a cursor, push a batch of client operations, and read
the conflicts that push recorded. A client (a phone, a desktop app, a browser with an offline store)
can work without a connection, keep its edits as operations, and replay them later. The server decides
every clash with one fixed rule, **last writer wins per field, ordered by a hybrid logical clock**, and
never loses a rejected value silently.

This page is the protocol. The reasons behind it are the `D-M8-sync-*` rows of
[DECISIONS.md](DECISIONS.md); a Persian version is [fa/sync.md](fa/sync.md).

## What is built, what is not

| Built | Not built yet |
|---|---|
| Change log written inside the same transaction as the data (create, update, delete, restore) | SQLite recorder (the log is Postgres only, behind the `sotun-sync` crate) |
| Hybrid logical clock (HLC), text form that sorts correctly | Log compaction / retention |
| `GET _sync/changes`, `POST _sync/push`, `GET _sync/conflicts` | Client SDK (the web client does not sync yet) |
| Idempotent push by client operation id | Records that existed before the migration are not in the log (no backfill) |
| Last-writer-wins per field, delete/restore ordering, recorded conflicts | Per-model conflict rules in the definition (everything is LWW) |
| Field masks and read scope on pull, permissions on push | Retracting a record from a client when it leaves that user's read scope |

## Which models sync

Sync is opt-in per model: `sync: true` (default `false`, D-SYNC-OPT). Only those models are written
to the change log, served by pull and accepted by push (`sync.model_not_synced` otherwise). Writes
of the other models never take the workspace `sync_state` lock, so they commit in parallel. Turning
`sync` on later does not backfill records written before.

## The clock

An HLC is `(wall milliseconds, counter, node)`. It follows real time but never goes back, and the
counter breaks ties inside one millisecond, so the order agrees with causality.

Text form: `{wall:012x}-{counter:04x}-{node}`, for example `0195f3a1b2c3-002a-phone1`. The widths are
fixed and the hex is lower case, so **comparing two HLC strings as plain text is the same as comparing
the clocks**. Postgres orders and compares them as `text`; a client can keep them in any store.

- The node is 1-64 characters from `A-Za-z0-9_.-` (a device id). The server's own writes use node `srv`.
- A client ticks its clock on every local edit (`wall = max(wall, now)`, else `counter + 1`) and
  folds in every `hlc` the server returns (`observe`), so a later local edit is always ordered after
  what it has seen.
- A client clock more than **one day ahead** of the server clock is refused (`sync.clock_skew`),
  because one runaway device would otherwise win every field forever.

## Pull

```
GET /api/v1/t/{slug}/_sync/changes?since=<cursor>&limit=<1..200>
```

`since` defaults to 0 (the whole log), `limit` to 100. Unknown parameters are a 400.

```json
{
  "changes": [
    { "seq": 41, "app": "shop", "model": "customer", "id": "…uuid…", "op": "update",
      "fields": ["name"], "hlc": "0195f3a1b2c3-0000-srv", "at": "2026-12-08T10:00:00Z",
      "record": { "id": "…", "name": "Ada L.", "version": 3 },
      "clocks": { "name": "0195f3a1b2c3-0000-srv", "email": "0195f3a1aaaa-0000-phone1" } }
  ],
  "cursor": 41, "head": 57, "has_more": true, "hlc": "0195f3a1c000-0003-srv"
}
```

- `seq` is gapless and increasing per tenant. Store `cursor` and send it as `since` next time.
- `record` is the record's **current** state as this caller may read it (read capability, row scope,
  field masks), not a snapshot taken at `seq`. Several entries of one record in a page carry the same
  state. `clocks` are the per-field HLCs of that state, so a client with pending local edits can run
  the same rule.
- Entries the caller may not read (no read capability, outside their row scope) are skipped but
  still consumed: `cursor` can be ahead of the last returned `seq`, so a client never gets stuck.
- A record that no longer exists appears only as a `delete` entry with `record: null` (its earlier
  entries are not worth sending). An archived (soft-deleted) record still carries its state.
- `head` is the tenant's newest `seq`; `hlc` is the server clock to `observe`.

## Push

```
POST /api/v1/t/{slug}/_sync/push        { "ops": [ … ] }      (1 to 200 operations)
```

```json
{ "op_id": "dev1-000124", "app": "shop", "model": "customer", "id": "…uuid…",
  "op": "update", "hlc": "0195f3a1b2c3-0007-dev1", "fields": { "name": "Ada L." } }
```

- `op_id` (1-128 printable characters, no spaces) is chosen by the client and makes the push safe to
  repeat. `op` is `create`, `update`, `delete` or `restore`; `fields` is used by `create` and `update`
  only. A `create` carries the record id, so offline-created records have stable ids.
- Each operation is replayed through the normal model capability
  (`{app}.{model}.create|update|delete|restore`) as the caller. So validation, permissions, field
  masks, computed fields, audit, events and the optimistic-concurrency version all apply exactly as for
  REST. The sync capabilities `sotun.sync.pull|push|conflicts` are open to every signed-in member; the
  real checks are the model capabilities underneath.
- One operation never fails the batch. The answer has one result per operation, in order:

```json
{ "results": [
    { "op_id": "dev1-000124", "status": "applied", "duplicate": false, "seq": 58,
      "applied": ["vip"],
      "conflicts": [ { "field": "name", "reason": "lww_lost",
          "winner_hlc": "0195f3a1b2c3-0009-srv", "loser_hlc": "0195f3a1b2c3-0007-dev1",
          "value": "Ada L.", "message": { "en": "Not applied: …", "fa": "اعمال نشد: …" } } ],
      "error": null } ],
  "head": 58, "hlc": "0195f3a1c000-0004-srv" }
```

| `status` | Meaning | Remembered? |
|---|---|---|
| `applied` | At least one field (or the delete/restore) was written. `conflicts` lists the rest. | yes |
| `superseded` | Nothing was written because a newer write won every field. `seq` is null. | yes |
| `rejected` | Invalid or not allowed; `error` is the API error (`sync.invalid_op_id`, `sync.invalid_hlc`, `sync.clock_skew`, `sync.unknown_model`, `sync.no_fields`, `validation.*`, `authz.denied`, `record.not_found`). | **no**: fix it and resend the same id |

Sending an `op_id` again returns the earlier outcome with `duplicate: true` and writes nothing, inside
one batch and across batches. The id is scoped to the tenant **and the user who sent it**: another member
sending the same `op_id` is a new operation (and never reads someone else's outcome or conflicts).

## The rules

1. **Per field, newest HLC wins.** Every written field has a clock (`sync_clocks`). An incoming field
   is applied only if its HLC is **greater** than the stored one; a tie loses. Fields lost are reported as
   `lww_lost` with the winner's HLC and the value the client tried to write.
2. **REST writes take part.** A write through the normal REST API is stamped with the server clock
   (node `srv`) and updates the same clocks, so an offline edit older than a REST edit loses to it.
3. **Delete and restore** are ordered by a pseudo field `_archived`. A delete or restore older than
   the stored `_archived` clock loses (`lww_lost`). Deleting what is already deleted, or restoring
   what is not deleted, is quietly done: `superseded` with no conflict.
4. **Delete beats update.** An update of an archived record is not applied (`record_archived`) even
   when the update is newer; restore first. An update of a record that is gone for good is
   `record_deleted`. A delete wins over concurrent edits unless a newer `_archived` clock exists.
5. **A create of an id that exists acts as an update.** Two devices that created the same record
   offline converge field by field.
6. **A push never overwrites a newer write that lands at the same moment.** The clock update is
   conditional inside the transaction; when it did not move, the operation is judged again (up to 6
   attempts), the same for an optimistic-concurrency (412) clash.

7. **Permissions are checked before judging.** The caller needs the capability of the verb that would
   run (`{app}.{model}.create|update|delete|restore`, with create-of-existing counted as update) even
   when every field would lose, so a caller who may not write leaves no stored conflict or `superseded`
   mark.
8. **The `sotun` app is reserved.** Pull and push never reach platform models (`me`, `sync`, `users`);
   such ops are `rejected` with `sync.unknown_model`.
9. **Pull lists only readable field names.** The `fields` of a change and its `clocks` are limited to
   what the caller may read, so a masked field's name and clock are not revealed.

Known limits: a `delete` change carries no record, so its id is listed even when the record is outside
the caller's row scope (an id only, no data); a conflict's `winner_hlc` for a field the caller cannot
read can still show when it was last edited.

## Conflicts

```
GET /api/v1/t/{slug}/_sync/conflicts?after=<id>&limit=<1..200>
→ { "items": [ { "id": 12, "op_id": "…", "app": "…", "model": "…", "record_id": "…",
                 "conflict": { …as above… }, "at": "…" } ], "next_after": 12, "has_more": false }
```

Tenant admins see every conflict; everyone else sees the ones their own pushes produced. The list is
the audit trail for "why did my edit disappear": the losing value is stored with it.

## Storage

Migration `0070_sync_change_log.sql`; all tables carry `tenant_id` and the usual row-level security.

| Table | Holds |
|---|---|
| `sync_state` | one row per tenant: last `seq`, server HLC. Locked per write, which makes `seq` gapless. |
| `sync_changes` | the log: `seq, app, model, record_id, op, fields, hlc, op_id, at` |
| `sync_clocks` | per record and field: the winning HLC |
| `sync_ops` | processed client operations (idempotency) with their outcome; key `(tenant_id, user_id, op_id)` |
| `sync_conflicts` | the lost fields, with the value |

Clock columns (`hlc`) use collation `"C"`, so SQL compares them byte by byte like the Rust `Hlc`
ordering, whatever the database locale.

Everything is written in the transaction of the data write, so the log can never disagree with the
data. The recorder lives in the `sotun-sync` crate (HLC and wire types are database-neutral; `pg` is
the Postgres recorder), which a SQLite backend will replace without touching the protocol.

## Client checklist

1. Keep a device id, an HLC, a `cursor` and a queue of operations with unique `op_id`s.
2. Tick the HLC on each local edit; store the edit as an operation and apply it locally.
3. `push` the queue (up to 200 per call); mark an operation done on `applied` or `superseded`; show
   `conflicts` to the user; fix and resend `rejected` ones; on a network error resend the same batch.
4. `pull` from the stored `cursor` until `has_more` is false; for each change, take `record` and apply
   per field only where the incoming `clocks[field]` is newer than the local one; keep pending local
   edits whose clock is newer. `observe` the returned `hlc`.
