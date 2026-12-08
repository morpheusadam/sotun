//! # sotun-sync
//!
//! Local-first sync, the storage side. A client keeps a copy of the data, edits it offline and
//! later exchanges changes with the server:
//!
//! - **pull** the change log after a cursor (`seq`), and
//! - **push** its own edits as operations, each with a client-chosen id and a hybrid logical
//!   clock ([`Hlc`]).
//!
//! This crate holds what does not depend on the HTTP door or the engine:
//!
//! | module | what |
//! |--------|------|
//! | [`hlc`] | the hybrid logical clock; its text form sorts like the clock |
//! | [`types`] | wire types of pull, push, conflicts |
//! | [`pg`] | the Postgres recorder (called by the store inside every write transaction) and the queries behind pull, push dedup and the conflict list |
//!
//! Rules (see `docs/sync.md`):
//!
//! 1. Every committed write of a record (create, update, delete, restore; from any door) appends
//!    one change-log entry in the **same transaction**, so log and data never disagree.
//! 2. `seq` is gapless per tenant and in commit order, so a cursor never skips a change.
//! 3. Conflicts are decided per field: the write with the larger HLC wins. The loser is kept in
//!    the conflict table with the value it tried to write, so nothing disappears silently.
//! 4. A push operation is applied at most once per `op_id` (the id is stored in the same
//!    transaction as the write).

pub mod hlc;
pub mod pg;
pub mod types;

pub use hlc::{Hlc, HlcError, SERVER_NODE};
pub use types::*;
