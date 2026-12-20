//! Per-principal, per-tool-class rate limits for `tools/call` (AI-Assistant-and-MCP spec section 8).
//!
//! A fixed one-minute window per `(principal, class)`, held in memory. No dependency: the counter
//! is a few lines and the clock is injectable so tests never sleep.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sotun_kernel::{CapabilityDescriptor, Tier};

/// What a tool call costs against: reads, draft writes, confirm, free-text parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RateClass {
    Read,
    Draft,
    Confirm,
    Parse,
}

impl RateClass {
    /// Class of a capability: id suffix `.confirm` / `.parse` first, then the tier.
    pub fn of(c: &CapabilityDescriptor) -> Self {
        if c.id.ends_with(".confirm") {
            Self::Confirm
        } else if c.id.ends_with(".parse") {
            Self::Parse
        } else if matches!(c.tier, Tier::Read) {
            Self::Read
        } else {
            Self::Draft
        }
    }
}

/// Calls allowed per window, per class.
#[derive(Debug, Clone, Copy)]
pub struct RateLimits {
    pub read: u32,
    pub draft: u32,
    pub confirm: u32,
    pub parse: u32,
    pub window: Duration,
}

impl Default for RateLimits {
    /// Read 120/min, Draft create 30/min, confirm 10/min, text parse 60/min.
    fn default() -> Self {
        Self {
            read: 120,
            draft: 30,
            confirm: 10,
            parse: 60,
            window: Duration::from_secs(60),
        }
    }
}

impl RateLimits {
    fn max(&self, c: RateClass) -> u32 {
        match c {
            RateClass::Read => self.read,
            RateClass::Draft => self.draft,
            RateClass::Confirm => self.confirm,
            RateClass::Parse => self.parse,
        }
    }
}

type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;
type Counters = Arc<Mutex<HashMap<(String, RateClass), (Duration, u32)>>>;

/// The shared counter. Cheap to clone.
#[derive(Clone)]
pub struct RateLimiter {
    limits: RateLimits,
    clock: Clock,
    state: Counters,
}

impl RateLimiter {
    pub fn new(limits: RateLimits) -> Self {
        let start = Instant::now();
        Self::with_clock(limits, Arc::new(move || start.elapsed()))
    }

    /// A limiter on a test clock (time since an arbitrary start).
    pub fn with_clock(limits: RateLimits, clock: Clock) -> Self {
        Self {
            limits,
            clock,
            state: Arc::default(),
        }
    }

    pub fn limits(&self) -> RateLimits {
        self.limits
    }

    /// Count one call. `Err(seconds)` = over the limit; retry after that many seconds.
    pub fn check(&self, key: &str, class: RateClass) -> Result<(), u64> {
        let max = self.limits.max(class);
        let now = (self.clock)();
        let window = self.limits.window;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.len() > 10_000 {
            st.retain(|_, (start, _)| now.saturating_sub(*start) < window);
        }
        let slot = st.entry((key.to_string(), class)).or_insert((now, 0));
        if now.saturating_sub(slot.0) >= window {
            *slot = (now, 0);
        }
        if slot.1 >= max {
            let left = window.saturating_sub(now.saturating_sub(slot.0));
            return Err(left.as_secs().max(1));
        }
        slot.1 += 1;
        Ok(())
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(RateLimits::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn clocked(limits: RateLimits) -> (RateLimiter, Arc<AtomicU64>) {
        let t = Arc::new(AtomicU64::new(0));
        let t2 = t.clone();
        (
            RateLimiter::with_clock(
                limits,
                Arc::new(move || Duration::from_secs(t2.load(Ordering::SeqCst))),
            ),
            t,
        )
    }

    #[test]
    fn confirm_class_allows_ten_then_blocks_then_resets() {
        let (l, t) = clocked(RateLimits::default());
        for _ in 0..10 {
            assert!(l.check("u1", RateClass::Confirm).is_ok());
        }
        let wait = l.check("u1", RateClass::Confirm).unwrap_err();
        assert!((1..=60).contains(&wait));
        // another principal and another class are unaffected
        assert!(l.check("u2", RateClass::Confirm).is_ok());
        assert!(l.check("u1", RateClass::Read).is_ok());
        t.store(61, Ordering::SeqCst);
        assert!(l.check("u1", RateClass::Confirm).is_ok());
    }

    #[test]
    fn defaults_match_the_spec() {
        let d = RateLimits::default();
        assert_eq!((d.read, d.draft, d.confirm, d.parse), (120, 30, 10, 60));
    }
}
