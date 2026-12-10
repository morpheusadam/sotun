//! ABI `sotun:module/v1`: one JSON message shape for every sandbox tier (docs/kernel/SPEC.md 6).
//! Fields are only ever added and unknown fields are ignored.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The newest ABI major this host speaks.
pub const ABI_VERSION: u32 = 1;
/// Largest message in either direction.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub ctx: Value,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplyError {
    pub code: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ReplyError>,
}

/// One line on the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Message {
    Req(Request),
    Res(Reply),
    Ev {
        topic: String,
        #[serde(default)]
        payload: Value,
    },
    Log {
        level: String,
        msg: String,
    },
}
