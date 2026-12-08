//! Wire types of the sync protocol. Backend neutral: the Postgres recorder (`pg`) and a future
//! SQLite recorder both produce and consume these, and a client SDK can mirror them.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Most changes one pull returns, and the default.
pub const MAX_PULL_LIMIT: u32 = 200;
pub const DEFAULT_PULL_LIMIT: u32 = 100;
/// Most operations one push accepts.
pub const MAX_PUSH_OPS: usize = 200;
/// Longest client operation id.
pub const MAX_OP_ID_LEN: usize = 128;
/// A client clock further ahead of the server clock than this is refused (one day).
pub const MAX_DRIFT_MS: u64 = 86_400_000;
/// Pseudo field whose clock orders delete and restore against each other.
pub const ARCHIVED_FIELD: &str = "_archived";

/// What a change did to a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOp {
    Create,
    Update,
    Delete,
    Restore,
}

impl ChangeOp {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeOp::Create => "create",
            ChangeOp::Update => "update",
            ChangeOp::Delete => "delete",
            ChangeOp::Restore => "restore",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "create" => ChangeOp::Create,
            "update" => ChangeOp::Update,
            "delete" => ChangeOp::Delete,
            "restore" => ChangeOp::Restore,
            _ => return None,
        })
    }

    /// The clock keys a change of this kind moves: the written fields, or the archive flag.
    pub fn clock_keys(self, fields: &[String]) -> Vec<String> {
        match self {
            ChangeOp::Create | ChangeOp::Update => fields.to_vec(),
            ChangeOp::Delete | ChangeOp::Restore => vec![ARCHIVED_FIELD.to_string()],
        }
    }
}

/// A message in both shipped languages (the same shape as `I18n` in definitions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Msg {
    pub en: String,
    pub fa: String,
}

/// One entry of the per-tenant change log as a client sees it.
///
/// `record` is the record's current state (as the caller may read it), not a snapshot taken at
/// `seq`; several entries of one record in a page carry the same state. `record` is `null` for a
/// hard delete and for a record the caller may not read. `clocks` are the per-field HLCs of that
/// state, so a client with pending local edits can run the same last-writer-wins rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub seq: i64,
    pub app: String,
    pub model: String,
    pub id: Uuid,
    pub op: ChangeOp,
    pub fields: Vec<String>,
    pub hlc: String,
    pub at: String,
    pub record: Option<Value>,
    pub clocks: Map<String, Value>,
}

/// Answer of a pull.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullPage {
    pub changes: Vec<Change>,
    /// Pass this as `since` next time. It can be ahead of the last returned change: entries the
    /// caller may not read are skipped but still consumed.
    pub cursor: i64,
    /// The newest sequence number of the tenant at the time of the call.
    pub head: i64,
    pub has_more: bool,
    /// The server clock after the call. A client folds it into its own with `Hlc::observe`.
    pub hlc: String,
}

/// One client operation of a push.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushOp {
    /// Client-chosen id, unique per operation, makes the push safe to repeat.
    pub op_id: String,
    pub app: String,
    pub model: String,
    pub id: Uuid,
    pub op: ChangeOp,
    /// When the client made the change (its HLC).
    pub hlc: String,
    /// The written fields (`create`, `update`). Ignored for `delete` and `restore`.
    #[serde(default)]
    pub fields: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushRequest {
    pub ops: Vec<PushOp>,
}

/// Why a field of an operation was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictReason {
    /// A newer write (higher HLC) to the same field already exists.
    LwwLost,
    /// The record was deleted for good.
    RecordDeleted,
    /// The record is archived (deleted, restorable).
    RecordArchived,
}

impl ConflictReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ConflictReason::LwwLost => "lww_lost",
            ConflictReason::RecordDeleted => "record_deleted",
            ConflictReason::RecordArchived => "record_archived",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "lww_lost" => ConflictReason::LwwLost,
            "record_deleted" => ConflictReason::RecordDeleted,
            "record_archived" => ConflictReason::RecordArchived,
            _ => return None,
        })
    }

    pub fn message(self, field: &str) -> Msg {
        let f = if field == ARCHIVED_FIELD {
            "the deleted state"
        } else {
            field
        };
        match self {
            ConflictReason::LwwLost => Msg {
                en: format!("Not applied: `{f}` was changed more recently by someone else."),
                fa: format!("اعمال نشد: «{f}» را کس دیگری جدیدتر تغییر داده است."),
            },
            ConflictReason::RecordDeleted => Msg {
                en: format!(
                    "Not applied: the record no longer exists, so `{f}` has nowhere to go."
                ),
                fa: format!("اعمال نشد: رکورد دیگر وجود ندارد و «{f}» جایی برای ثبت ندارد."),
            },
            ConflictReason::RecordArchived => Msg {
                en: format!(
                    "Not applied: the record is archived; restore it before changing `{f}`."
                ),
                fa: format!(
                    "اعمال نشد: رکورد بایگانی شده است؛ پیش از تغییر «{f}» آن را بازیابی کنید."
                ),
            },
        }
    }
}

/// One field of one operation that lost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    pub field: String,
    pub reason: ConflictReason,
    /// The HLC that won (the one on record), when there is one.
    pub winner_hlc: Option<String>,
    /// The HLC of the operation that lost.
    pub loser_hlc: String,
    /// The value the client tried to write (so nothing is lost silently).
    pub value: Option<Value>,
    pub message: Msg,
}

impl Conflict {
    pub fn new(
        field: &str,
        reason: ConflictReason,
        winner_hlc: Option<String>,
        loser_hlc: &str,
        value: Option<Value>,
    ) -> Self {
        Self {
            field: field.to_string(),
            reason,
            winner_hlc,
            loser_hlc: loser_hlc.to_string(),
            value,
            message: reason.message(field),
        }
    }
}

/// Outcome of one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpStatus {
    /// At least part of the operation was applied (see `conflicts` for the rest).
    Applied,
    /// Nothing was applied because a newer write won every field.
    Superseded,
    /// The operation is invalid or not allowed; see `error`. Not remembered: fix and resend.
    Rejected,
}

impl OpStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            OpStatus::Applied => "applied",
            OpStatus::Superseded => "superseded",
            OpStatus::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpResult {
    pub op_id: String,
    pub status: OpStatus,
    /// True when this operation id was already processed; the earlier outcome is returned.
    pub duplicate: bool,
    /// Sequence number of the change-log entry the operation produced.
    pub seq: Option<i64>,
    /// Fields that were written.
    pub applied: Vec<String>,
    pub conflicts: Vec<Conflict>,
    /// The API error for a rejected operation.
    pub error: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushResponse {
    pub results: Vec<OpResult>,
    pub head: i64,
    pub hlc: String,
}

/// A stored conflict (`GET .../sync/conflicts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConflictRow {
    pub id: i64,
    pub op_id: String,
    pub app: String,
    pub model: String,
    pub record_id: Uuid,
    pub conflict: Conflict,
    pub at: String,
}

/// Is the id a usable operation id? 1-128 printable ASCII characters, no spaces.
pub fn valid_op_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_OP_ID_LEN && s.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_ids() {
        assert!(valid_op_id("dev1-0001"));
        assert!(valid_op_id(&"a".repeat(128)));
        assert!(!valid_op_id(""));
        assert!(!valid_op_id(&"a".repeat(129)));
        assert!(!valid_op_id("has space"));
        assert!(!valid_op_id("tab\t"));
    }

    #[test]
    fn clock_keys_follow_the_op() {
        let f = vec!["a".to_string(), "b".to_string()];
        assert_eq!(ChangeOp::Update.clock_keys(&f), f);
        assert_eq!(ChangeOp::Create.clock_keys(&f), f);
        assert_eq!(ChangeOp::Delete.clock_keys(&f), vec![ARCHIVED_FIELD]);
        assert_eq!(ChangeOp::Restore.clock_keys(&f), vec![ARCHIVED_FIELD]);
    }

    #[test]
    fn enums_use_snake_case_text() {
        assert_eq!(
            serde_json::to_value(ConflictReason::LwwLost).unwrap(),
            "lww_lost"
        );
        assert_eq!(
            serde_json::to_value(OpStatus::Superseded).unwrap(),
            "superseded"
        );
        assert_eq!(ChangeOp::parse("restore"), Some(ChangeOp::Restore));
        assert_eq!(ChangeOp::parse("x"), None);
        for r in [
            ConflictReason::LwwLost,
            ConflictReason::RecordDeleted,
            ConflictReason::RecordArchived,
        ] {
            assert_eq!(ConflictReason::parse(r.as_str()), Some(r));
        }
    }

    #[test]
    fn conflict_messages_are_bilingual() {
        let c = Conflict::new("name", ConflictReason::LwwLost, Some("w".into()), "l", None);
        assert!(c.message.en.contains("name"));
        assert!(c.message.fa.contains("name"));
        assert!(!c.message.fa.is_ascii());
    }
}
