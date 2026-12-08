//! Postgres side of the change log: the recorder the store calls inside every write
//! transaction, and the queries behind pull, push and the conflict list.
//!
//! All tables live in schema `sotun` with row level security on `tenant_id = sotun.tid()`, so a
//! caller can only ever see or touch its own tenant's rows (`sotun_db::begin` sets it).
//!
//! Ordering. Every write takes a row lock on the tenant's `sync_state` row right before it
//! commits, hands out the next `seq` and moves the server HLC. That makes `seq` gapless and in
//! commit order, so a reader that has seen `seq = n` has seen everything up to `n` and a
//! cursor can never skip a change. The price is that writes of one tenant commit one after the
//! other for the few microseconds the lock is held.

use std::collections::HashMap;

use serde_json::{Map, Value};
use sotun_db::Tx;
use sotun_types::{Error, Result, WriteStamp};
use sqlx::Row;
use uuid::Uuid;

use crate::hlc::{Hlc, SERVER_NODE};
use crate::types::{
    Change, ChangeOp, Conflict, ConflictReason, ConflictRow, MAX_DRIFT_MS, OpStatus,
};

/// What `record` stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub seq: i64,
    pub hlc: String,
}

struct State {
    seq: i64,
    clock: Hlc,
    now_ms: u64,
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn state_of(row: &sqlx::postgres::PgRow) -> Result<State> {
    let wall: i64 = row.try_get("hlc_wall")?;
    let counter: i32 = row.try_get("hlc_counter")?;
    Ok(State {
        seq: row.try_get("seq")?,
        clock: Hlc::new(
            to_u64(wall),
            u16::try_from(counter).unwrap_or(u16::MAX),
            SERVER_NODE,
        ),
        now_ms: to_u64(row.try_get("now_ms")?),
    })
}

const STATE_SQL: &str = "select seq, hlc_wall, hlc_counter,
       (extract(epoch from clock_timestamp()) * 1000)::bigint as now_ms
  from sotun.sync_state where tenant_id = sotun.tid()";

/// Lock (or create) the tenant's state row.
async fn lock_state(tx: &mut Tx) -> Result<State> {
    let locked = format!("{STATE_SQL} for update");
    for _ in 0..2 {
        if let Some(r) = sqlx::query(sqlx::AssertSqlSafe(locked.as_str()))
            .fetch_optional(tx.conn())
            .await?
        {
            return state_of(&r);
        }
        sqlx::query(
            "insert into sotun.sync_state (tenant_id) values (sotun.tid()) on conflict do nothing",
        )
        .execute(tx.conn())
        .await?;
    }
    Err(Error::internal().detail("the sync state row of the tenant could not be created"))
}

fn skew(h: &Hlc, now_ms: u64) -> Error {
    Error::bad_request("sync.clock_skew").detail(format!(
        "the clock `{h}` is more than a day ahead of the server ({now_ms} ms); fix the device clock"
    ))
}

/// Record one committed write. Call it inside the write's transaction, after the data change and
/// right before `commit`.
///
/// - Takes the next `seq` and moves the server HLC (`tick` for a server write, `observe` for a
///   client write so that later server writes order after it).
/// - Appends the log entry, and moves the per-field clocks.
/// - With a `stamp` (a push from a client): the entry carries the client's HLC and the stamp's
///   operation id is stored so a repeat is recognised. If a field already has a newer clock the
///   write is refused with `sync.stale` (409) so the caller can re-evaluate the rule and retry.
pub async fn record(
    tx: &mut Tx,
    app: &str,
    model: &str,
    id: Uuid,
    op: ChangeOp,
    fields: &[String],
    stamp: Option<&WriteStamp>,
) -> Result<Recorded> {
    let st = lock_state(tx).await?;
    let mut clock = st.clock.clone();
    let hlc = match stamp {
        Some(s) => {
            let remote = Hlc::parse(&s.hlc)
                .map_err(|e| Error::bad_request("sync.invalid_hlc").detail(e.to_string()))?;
            if remote.too_far_ahead(st.now_ms, MAX_DRIFT_MS) {
                return Err(skew(&remote, st.now_ms));
            }
            clock.observe(&remote, st.now_ms);
            remote.encode()
        }
        None => clock.tick(st.now_ms).encode(),
    };
    let seq = st.seq + 1;
    // one statement: move the workspace sequence and append the change
    sqlx::query(
        "with state as (
           update sotun.sync_state set seq = $1, hlc_wall = $9, hlc_counter = $10
            where tenant_id = sotun.tid()
         )
         insert into sotun.sync_changes
           (tenant_id, seq, app, model, record_id, op, fields, hlc, user_id, op_id)
         values (sotun.tid(), $1, $2, $3, $4, $5, $6, $7, sotun.uid(), $8)",
    )
    .bind(seq)
    .bind(app)
    .bind(model)
    .bind(id)
    .bind(op.as_str())
    .bind(fields)
    .bind(&hlc)
    .bind(stamp.map(|s| s.op_id.as_str()))
    .bind(i64::try_from(clock.wall).unwrap_or(i64::MAX))
    .bind(i32::from(clock.counter))
    .execute(tx.conn())
    .await?;

    let mut keys = op.clock_keys(fields);
    keys.sort();
    keys.dedup();
    // A stamped write must win every key in `guard` (the fields the engine judged by LWW);
    // other keys (stored computed fields) only move forward.
    let (guarded, rest): (Vec<String>, Vec<String>) = match stamp {
        Some(s) => keys.into_iter().partition(|k| s.guard.contains(k)),
        None => (vec![], keys),
    };
    bump_clocks(tx, app, model, id, &hlc, &rest).await?;
    if bump_clocks(tx, app, model, id, &hlc, &guarded).await? < guarded.len() as u64 {
        return Err(Error::conflict("sync.stale").detail(
            "a newer change to the same field was committed first; the operation is evaluated again",
        ));
    }

    if let Some(s) = stamp {
        sqlx::query(
            "insert into sotun.sync_ops
               (tenant_id, op_id, seq, app, model, record_id, op, hlc, user_id, status)
             values (sotun.tid(), $1, $2, $3, $4, $5, $6, $7, coalesce(sotun.uid(), '00000000-0000-0000-0000-000000000000'::uuid), 'applied')",
        )
        .bind(&s.op_id)
        .bind(seq)
        .bind(app)
        .bind(model)
        .bind(id)
        .bind(op.as_str())
        .bind(&hlc)
        .execute(tx.conn())
        .await?;
        insert_conflicts(tx, &s.op_id, app, model, id, &s.lost, &hlc).await?;
    }
    Ok(Recorded { seq, hlc })
}

/// Move the clocks of `keys` forward to `hlc`; returns how many moved (a key whose clock is
/// already newer or equal stays).
async fn bump_clocks(
    tx: &mut Tx,
    app: &str,
    model: &str,
    id: Uuid,
    hlc: &str,
    keys: &[String],
) -> Result<u64> {
    if keys.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query(
        "insert into sotun.sync_clocks as c (tenant_id, app, model, record_id, field, hlc)
         select sotun.tid(), $1, $2, $3, k, $4 from unnest($5::text[]) as k
         on conflict (tenant_id, app, model, record_id, field)
           do update set hlc = excluded.hlc where c.hlc < excluded.hlc",
    )
    .bind(app)
    .bind(model)
    .bind(id)
    .bind(hlc)
    .bind(keys)
    .execute(tx.conn())
    .await?
    .rows_affected())
}

async fn insert_conflicts(
    tx: &mut Tx,
    op_id: &str,
    app: &str,
    model: &str,
    id: Uuid,
    lost: &[sotun_types::LostField],
    loser_hlc: &str,
) -> Result<()> {
    for l in lost {
        sqlx::query(
            "insert into sotun.sync_conflicts
               (tenant_id, op_id, app, model, record_id, field, reason, winner_hlc, loser_hlc, value, user_id)
             values (sotun.tid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, sotun.uid())",
        )
        .bind(op_id)
        .bind(app)
        .bind(model)
        .bind(id)
        .bind(&l.field)
        .bind(&l.reason)
        .bind(l.winner_hlc.as_deref())
        .bind(loser_hlc)
        .bind(l.value.clone())
        .execute(tx.conn())
        .await?;
    }
    Ok(())
}

/// Remember an operation that changed nothing because every field lost (status `superseded`),
/// with its conflicts, so a repeat of the push gets the same answer. Not a change: no `seq`.
#[allow(clippy::too_many_arguments)]
pub async fn record_superseded(
    tx: &mut Tx,
    op_id: &str,
    app: &str,
    model: &str,
    id: Uuid,
    op: ChangeOp,
    hlc: &str,
    lost: &[sotun_types::LostField],
) -> Result<()> {
    let remote = Hlc::parse(hlc)
        .map_err(|e| Error::bad_request("sync.invalid_hlc").detail(e.to_string()))?;
    let st = lock_state(tx).await?;
    if remote.too_far_ahead(st.now_ms, MAX_DRIFT_MS) {
        return Err(skew(&remote, st.now_ms));
    }
    let mut clock = st.clock;
    clock.observe(&remote, st.now_ms);
    sqlx::query(
        "update sotun.sync_state set hlc_wall = $1, hlc_counter = $2 where tenant_id = sotun.tid()",
    )
    .bind(i64::try_from(clock.wall).unwrap_or(i64::MAX))
    .bind(i32::from(clock.counter))
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "insert into sotun.sync_ops
           (tenant_id, op_id, seq, app, model, record_id, op, hlc, user_id, status)
         values (sotun.tid(), $1, null, $2, $3, $4, $5, $6, coalesce(sotun.uid(), '00000000-0000-0000-0000-000000000000'::uuid), 'superseded')",
    )
    .bind(op_id)
    .bind(app)
    .bind(model)
    .bind(id)
    .bind(op.as_str())
    .bind(hlc)
    .execute(tx.conn())
    .await?;
    insert_conflicts(tx, op_id, app, model, id, lost, hlc).await
}

/// `(head, server clock)` of the tenant. A tenant that never wrote has head 0.
pub async fn head(tx: &mut Tx) -> Result<(i64, String)> {
    Ok(
        match sqlx::query(STATE_SQL).fetch_optional(tx.conn()).await? {
            Some(r) => {
                let s = state_of(&r)?;
                (s.seq, s.clock.encode())
            }
            None => (0, Hlc::new(0, 0, SERVER_NODE).encode()),
        },
    )
}

fn change_of(r: &sqlx::postgres::PgRow) -> Result<Change> {
    let op: String = r.try_get("op")?;
    Ok(Change {
        seq: r.try_get("seq")?,
        app: r.try_get("app")?,
        model: r.try_get("model")?,
        id: r.try_get("record_id")?,
        op: ChangeOp::parse(&op)
            .ok_or_else(|| Error::internal().detail(format!("unknown change op `{op}`")))?,
        fields: r.try_get("fields")?,
        hlc: r.try_get("hlc")?,
        at: r.try_get("at")?,
        record: None,
        clocks: Map::new(),
    })
}

const AT_SQL: &str = "to_char(\"at\" at time zone 'utc', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')";

/// Entries with `seq > since`, oldest first (without records and clocks).
pub async fn changes_since(tx: &mut Tx, since: i64, limit: i64) -> Result<Vec<Change>> {
    let sql = format!(
        "select seq, app, model, record_id, op, fields, hlc, {AT_SQL} as at
           from sotun.sync_changes where tenant_id = sotun.tid() and seq > $1
          order by seq limit $2"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(since)
        .bind(limit)
        .fetch_all(tx.conn())
        .await?;
    rows.iter().map(change_of).collect()
}

/// Per-field clocks of some records of one model: `id -> {field: hlc}`.
pub async fn clocks_of(
    tx: &mut Tx,
    app: &str,
    model: &str,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Map<String, Value>>> {
    let rows = sqlx::query(
        "select record_id, field, hlc from sotun.sync_clocks
          where tenant_id = sotun.tid() and app = $1 and model = $2 and record_id = any($3)",
    )
    .bind(app)
    .bind(model)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    let mut out: HashMap<Uuid, Map<String, Value>> = HashMap::new();
    for r in rows {
        let id: Uuid = r.try_get("record_id")?;
        let field: String = r.try_get("field")?;
        let hlc: String = r.try_get("hlc")?;
        out.entry(id).or_default().insert(field, Value::String(hlc));
    }
    Ok(out)
}

/// The clocks of some fields of one record: `field -> hlc` (fields never written are absent).
pub async fn field_clocks(
    tx: &mut Tx,
    app: &str,
    model: &str,
    id: Uuid,
    fields: &[String],
) -> Result<HashMap<String, String>> {
    let rows = sqlx::query(
        "select field, hlc from sotun.sync_clocks
          where tenant_id = sotun.tid() and app = $1 and model = $2 and record_id = $3
            and field = any($4)",
    )
    .bind(app)
    .bind(model)
    .bind(id)
    .bind(fields)
    .fetch_all(tx.conn())
    .await?;
    rows.iter()
        .map(|r| Ok((r.try_get("field")?, r.try_get("hlc")?)))
        .collect()
}

/// What is remembered of an earlier operation.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownOp {
    pub status: OpStatus,
    pub seq: Option<i64>,
    /// Fields the operation wrote.
    pub applied: Vec<String>,
    pub conflicts: Vec<Conflict>,
}

/// Operation ids are scoped to the calling user: another member's id never matches.
pub async fn find_op(tx: &mut Tx, op_id: &str) -> Result<Option<KnownOp>> {
    let Some(r) = sqlx::query(
        "select o.status, o.seq, o.op, c.fields
           from sotun.sync_ops o
           left join sotun.sync_changes c on c.tenant_id = o.tenant_id and c.seq = o.seq
          where o.tenant_id = sotun.tid() and o.op_id = $1
            and o.user_id = coalesce(sotun.uid(), '00000000-0000-0000-0000-000000000000'::uuid)",
    )
    .bind(op_id)
    .fetch_optional(tx.conn())
    .await?
    else {
        return Ok(None);
    };
    let status: String = r.try_get("status")?;
    let fields: Option<Vec<String>> = r.try_get("fields")?;
    let op: String = r.try_get("op")?;
    let mut applied = fields.unwrap_or_default();
    if matches!(op.as_str(), "delete" | "restore") {
        applied = vec![crate::types::ARCHIVED_FIELD.to_string()];
    }
    Ok(Some(KnownOp {
        status: if status == "superseded" {
            OpStatus::Superseded
        } else {
            OpStatus::Applied
        },
        seq: r.try_get("seq")?,
        applied,
        conflicts: conflicts_of_op(tx, op_id).await?,
    }))
}

fn conflict_of(r: &sqlx::postgres::PgRow) -> Result<Conflict> {
    let reason: String = r.try_get("reason")?;
    let reason = ConflictReason::parse(&reason)
        .ok_or_else(|| Error::internal().detail(format!("unknown conflict reason `{reason}`")))?;
    let field: String = r.try_get("field")?;
    let value: Option<Value> = r.try_get("value")?;
    let loser: String = r.try_get("loser_hlc")?;
    Ok(Conflict::new(
        &field,
        reason,
        r.try_get("winner_hlc")?,
        &loser,
        value,
    ))
}

pub async fn conflicts_of_op(tx: &mut Tx, op_id: &str) -> Result<Vec<Conflict>> {
    let rows = sqlx::query(
        "select field, reason, winner_hlc, loser_hlc, value from sotun.sync_conflicts
          where tenant_id = sotun.tid() and op_id = $1 and user_id is not distinct from sotun.uid()
          order by id",
    )
    .bind(op_id)
    .fetch_all(tx.conn())
    .await?;
    rows.iter().map(conflict_of).collect()
}

/// Stored conflicts with `id > after`, oldest first; `only_user` limits them to one user's own.
pub async fn list_conflicts(
    tx: &mut Tx,
    after: i64,
    limit: i64,
    only_user: Option<Uuid>,
) -> Result<Vec<ConflictRow>> {
    let sql = format!(
        "select id, op_id, app, model, record_id, field, reason, winner_hlc, loser_hlc, value,
                {AT_SQL} as at
           from sotun.sync_conflicts where tenant_id = sotun.tid() and id > $1 and ($3::uuid is null or user_id = $3)
          order by id limit $2"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(after)
        .bind(limit)
        .bind(only_user)
        .fetch_all(tx.conn())
        .await?;
    rows.iter()
        .map(|r| {
            Ok(ConflictRow {
                id: r.try_get("id")?,
                op_id: r.try_get("op_id")?,
                app: r.try_get("app")?,
                model: r.try_get("model")?,
                record_id: r.try_get("record_id")?,
                conflict: conflict_of(r)?,
                at: r.try_get("at")?,
            })
        })
        .collect()
}
