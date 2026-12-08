//! Hybrid logical clock (HLC).
//!
//! A timestamp is `(wall milliseconds, counter, node)`. It follows real time but never goes back:
//! when two events share a millisecond, or a remote clock runs ahead, the counter breaks the tie.
//! That gives a total order that agrees with causality, which is what last-writer-wins needs.
//!
//! The text form is `{wall:012x}-{counter:04x}-{node}`. The fixed widths make plain string
//! comparison equal HLC comparison, so Postgres can order and compare it as `text` and a client
//! can keep it in any store.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Node id the server stamps its own writes with.
pub const SERVER_NODE: &str = "srv";

/// Longest accepted node id.
pub const MAX_NODE_LEN: usize = 64;

/// Largest wall value the text form can hold (12 hex digits).
pub const MAX_WALL: u64 = 0xffff_ffff_ffff;

/// Why a text is not an HLC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HlcError {
    /// Not `{12 hex}-{4 hex}-{node}`.
    Format,
    /// The node id is empty, too long or has characters outside `[A-Za-z0-9_.-]`.
    Node,
}

impl fmt::Display for HlcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HlcError::Format => f.write_str("an HLC looks like `0195f3a1b2c3-0000-device1`"),
            HlcError::Node => f.write_str(
                "the node part of an HLC is 1-64 characters from letters, digits, `_`, `.` and `-`",
            ),
        }
    }
}

impl std::error::Error for HlcError {}

/// One hybrid logical timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hlc {
    pub wall: u64,
    pub counter: u16,
    pub node: String,
}

impl Hlc {
    pub fn new(wall: u64, counter: u16, node: impl Into<String>) -> Self {
        Self {
            wall: wall.min(MAX_WALL),
            counter,
            node: node.into(),
        }
    }

    /// The very first value of a node (`now_ms`, counter 0).
    pub fn at(now_ms: u64, node: impl Into<String>) -> Self {
        Self::new(now_ms, 0, node)
    }

    /// Parse the text form. The node may itself contain `-`.
    pub fn parse(s: &str) -> Result<Self, HlcError> {
        let mut it = s.splitn(3, '-');
        let (Some(w), Some(c), Some(n)) = (it.next(), it.next(), it.next()) else {
            return Err(HlcError::Format);
        };
        if w.len() != 12 || c.len() != 4 {
            return Err(HlcError::Format);
        }
        let hex = |t: &str| t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !hex(w) || !hex(c) {
            return Err(HlcError::Format);
        }
        if n.is_empty()
            || n.len() > MAX_NODE_LEN
            || !n
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        {
            return Err(HlcError::Node);
        }
        Ok(Self {
            wall: u64::from_str_radix(w, 16).map_err(|_| HlcError::Format)?,
            counter: u16::from_str_radix(c, 16).map_err(|_| HlcError::Format)?,
            node: n.to_string(),
        })
    }

    /// The text form (see the module docs).
    pub fn encode(&self) -> String {
        format!("{:012x}-{:04x}-{}", self.wall, self.counter, self.node)
    }

    /// A local event (a write on this node). Returns the new timestamp, which is also kept.
    /// If the counter is exhausted within one millisecond the wall clock moves on by one.
    pub fn tick(&mut self, now_ms: u64) -> Hlc {
        let now = now_ms.min(MAX_WALL);
        if now > self.wall {
            self.wall = now;
            self.counter = 0;
        } else {
            self.bump();
        }
        self.clone()
    }

    /// Receiving a timestamp from another node: move past it so every later local event is
    /// ordered after it. Returns the new local timestamp.
    pub fn observe(&mut self, remote: &Hlc, now_ms: u64) -> Hlc {
        let now = now_ms.min(MAX_WALL);
        let wall = self.wall.max(remote.wall).max(now);
        let counter = if wall == self.wall && wall == remote.wall {
            Some(self.counter.max(remote.counter))
        } else if wall == self.wall {
            Some(self.counter)
        } else if wall == remote.wall {
            Some(remote.counter)
        } else {
            None
        };
        self.wall = wall;
        match counter {
            Some(c) => {
                self.counter = c;
                self.bump();
            }
            None => self.counter = 0,
        }
        self.clone()
    }

    fn bump(&mut self) {
        match self.counter.checked_add(1) {
            Some(c) => self.counter = c,
            None => {
                self.wall = (self.wall + 1).min(MAX_WALL);
                self.counter = 0;
            }
        }
    }

    /// Does this timestamp claim to be further ahead of `now_ms` than `max_drift_ms`?
    pub fn too_far_ahead(&self, now_ms: u64, max_drift_ms: u64) -> bool {
        self.wall > now_ms.saturating_add(max_drift_ms)
    }
}

impl Ord for Hlc {
    fn cmp(&self, other: &Self) -> Ordering {
        self.wall
            .cmp(&other.wall)
            .then(self.counter.cmp(&other.counter))
            .then_with(|| self.node.cmp(&other.node))
    }
}

impl PartialOrd for Hlc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Hlc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.encode())
    }
}

impl Serialize for Hlc {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.encode())
    }
}

impl<'de> Deserialize<'de> for Hlc {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Hlc::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Is the text a valid HLC? (Cheap check for request validation.)
pub fn is_valid(s: &str) -> bool {
    Hlc::parse(s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trip() {
        let h = Hlc::new(0x0195_f3a1_b2c3, 0x2a, "dev-1.a_b");
        assert_eq!(h.encode(), "0195f3a1b2c3-002a-dev-1.a_b");
        assert_eq!(Hlc::parse(&h.encode()).unwrap(), h);
    }

    #[test]
    fn string_order_is_hlc_order() {
        let a = Hlc::new(5, 0, "z");
        let b = Hlc::new(5, 1, "a");
        let c = Hlc::new(6, 0, "a");
        let d = Hlc::new(0xffff_ffff_ffff, 0xffff, "a");
        let mut v = vec![d.clone(), c.clone(), a.clone(), b.clone()];
        v.sort();
        assert_eq!(v, vec![a.clone(), b.clone(), c.clone(), d.clone()]);
        let mut s: Vec<String> = [&d, &c, &a, &b].iter().map(|h| h.encode()).collect();
        s.sort();
        assert_eq!(
            s,
            [&a, &b, &c, &d]
                .iter()
                .map(|h| h.encode())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn node_breaks_a_full_tie() {
        assert!(Hlc::new(7, 3, "a") < Hlc::new(7, 3, "b"));
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            "abc",
            "0195f3a1b2c3-002a",
            "0195f3a1b2c-002a-n",
            "0195f3a1b2c3-02a-n",
            "0195F3A1B2C3-002a-n",
            "0195f3a1b2cx-002a-n",
        ] {
            assert_eq!(Hlc::parse(bad), Err(HlcError::Format), "{bad}");
        }
        for bad in [
            "0195f3a1b2c3-002a-",
            "0195f3a1b2c3-002a-has space",
            &format!("0195f3a1b2c3-002a-{}", "n".repeat(65)),
        ] {
            assert_eq!(Hlc::parse(bad), Err(HlcError::Node), "{bad}");
        }
    }

    #[test]
    fn tick_follows_the_clock_and_never_goes_back() {
        let mut h = Hlc::at(100, "n");
        assert_eq!(h.tick(105).encode(), Hlc::new(105, 0, "n").encode());
        // the wall clock stalls: the counter advances
        assert_eq!(h.tick(105), Hlc::new(105, 1, "n"));
        // the wall clock goes backwards: still moves forward
        assert_eq!(h.tick(90), Hlc::new(105, 2, "n"));
        assert_eq!(h.tick(106), Hlc::new(106, 0, "n"));
    }

    #[test]
    fn tick_survives_counter_overflow() {
        let mut h = Hlc::new(10, u16::MAX, "n");
        let next = h.tick(10);
        assert_eq!(next, Hlc::new(11, 0, "n"));
        assert!(next > Hlc::new(10, u16::MAX, "n"));
    }

    #[test]
    fn observe_moves_past_a_remote_that_is_ahead() {
        let mut local = Hlc::at(100, "a");
        let remote = Hlc::new(500, 7, "b");
        let after = local.observe(&remote, 101);
        assert_eq!(after, Hlc::new(500, 8, "a"));
        assert!(after > remote);
        // a later local event is still after the remote
        assert!(local.tick(102) > remote);
    }

    #[test]
    fn observe_with_equal_walls_takes_the_larger_counter() {
        let mut local = Hlc::new(100, 4, "a");
        let after = local.observe(&Hlc::new(100, 9, "b"), 100);
        assert_eq!(after, Hlc::new(100, 10, "a"));
    }

    #[test]
    fn observe_when_physical_time_wins_resets_the_counter() {
        let mut local = Hlc::new(100, 4, "a");
        let after = local.observe(&Hlc::new(90, 9, "b"), 200);
        assert_eq!(after, Hlc::new(200, 0, "a"));
    }

    #[test]
    fn drift_check() {
        let h = Hlc::new(1_000_000, 0, "n");
        assert!(h.too_far_ahead(0, 999_999));
        assert!(!h.too_far_ahead(0, 1_000_000));
    }

    #[test]
    fn serde_uses_the_text_form() {
        let h = Hlc::new(1, 2, "n");
        let v = serde_json::to_value(&h).unwrap();
        assert_eq!(v, serde_json::json!("000000000001-0002-n"));
        assert_eq!(serde_json::from_value::<Hlc>(v).unwrap(), h);
        assert!(serde_json::from_value::<Hlc>(serde_json::json!("nope")).is_err());
    }
}
