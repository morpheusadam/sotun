//! Brute-force and CPU protection for the public auth routes.
//!
//! - [`Limiter`]: sliding-window counter per key (in memory, per process). Login counts only
//!   failures, so a user who types the right password is never locked out by their own successes.
//! - [`argon_permit`]: caps concurrent Argon2 work. Argon2id costs ~19 MiB and tens of ms of CPU
//!   per call; without a cap a burst of signups or logins can exhaust RAM or starve the runtime.
//! - [`ClientIp`]: peer address, or the first `X-Forwarded-For` entry only when
//!   `SOTUN_TRUST_PROXY` is set (otherwise the header is attacker-controlled).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRef, FromRequestParts};
use axum::http::request::Parts;
use sotun_core::Config;
use sotun_types::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Sliding-window limiter keyed by string.
pub struct Limiter {
    max: usize,
    window: Duration,
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
}

/// Keys kept before a sweep drops the expired ones (bounds memory under a key-flooding attack).
const SWEEP_AT: usize = 20_000;

impl Limiter {
    pub fn new(max: usize, window: Duration) -> Self {
        Limiter {
            max,
            window,
            hits: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, VecDeque<Instant>>> {
        self.hits.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn prune(q: &mut VecDeque<Instant>, now: Instant, window: Duration) {
        while q.front().is_some_and(|t| now.duration_since(*t) >= window) {
            q.pop_front();
        }
    }

    /// `Ok` when under the limit; otherwise `Err(seconds until a slot frees up)`.
    pub fn check(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut g = self.lock();
        let Some(q) = g.get_mut(key) else {
            return Ok(());
        };
        Self::prune(q, now, self.window);
        if q.len() < self.max {
            return Ok(());
        }
        let wait = q
            .front()
            .map(|t| self.window.saturating_sub(now.duration_since(*t)).as_secs() + 1)
            .unwrap_or(1);
        Err(wait)
    }

    /// Count one hit for `key`.
    pub fn record(&self, key: &str) {
        let now = Instant::now();
        let mut g = self.lock();
        if g.len() >= SWEEP_AT {
            let w = self.window;
            g.retain(|_, q| {
                Self::prune(q, now, w);
                !q.is_empty()
            });
        }
        let q = g.entry(key.to_string()).or_default();
        Self::prune(q, now, self.window);
        q.push_back(now);
    }

    /// Forget `key` (after a successful login).
    pub fn clear(&self, key: &str) {
        self.lock().remove(key);
    }
}

fn too_many(retry: u64) -> Error {
    Error::too_many_requests(retry)
}

static LOGIN_EMAIL: OnceLock<Limiter> = OnceLock::new();
static LOGIN_IP: OnceLock<Limiter> = OnceLock::new();
static SIGNUP_IP: OnceLock<Limiter> = OnceLock::new();

/// 10 failed logins per account per 10 minutes.
fn login_email() -> &'static Limiter {
    LOGIN_EMAIL.get_or_init(|| Limiter::new(10, Duration::from_secs(600)))
}
/// 30 failed logins per client address per 10 minutes.
fn login_ip() -> &'static Limiter {
    LOGIN_IP.get_or_init(|| Limiter::new(30, Duration::from_secs(600)))
}
/// 10 sign-ups per client address per hour.
fn signup_ip() -> &'static Limiter {
    SIGNUP_IP.get_or_init(|| Limiter::new(10, Duration::from_secs(3600)))
}

/// Before a login attempt: refuse when this account or this address already failed too often.
pub fn login_guard(email: &str, ip: Option<&str>) -> Result<(), Error> {
    login_email().check(email).map_err(too_many)?;
    if let Some(ip) = ip {
        login_ip().check(ip).map_err(too_many)?;
    }
    Ok(())
}

pub fn login_failed(email: &str, ip: Option<&str>) {
    login_email().record(email);
    if let Some(ip) = ip {
        login_ip().record(ip);
    }
}

pub fn login_ok(email: &str) {
    login_email().clear(email);
}

/// Count a sign-up attempt; refuse past the hourly cap. Unknown address (tests, local tools): no limit.
pub fn signup_guard(ip: Option<&str>) -> Result<(), Error> {
    let Some(ip) = ip else { return Ok(()) };
    signup_ip().check(ip).map_err(too_many)?;
    signup_ip().record(ip);
    Ok(())
}

static ARGON: OnceLock<std::sync::Arc<Semaphore>> = OnceLock::new();

/// Wait (at most 5 s) for one of the Argon2 slots; `429` when the server is saturated.
pub async fn argon_permit() -> Result<OwnedSemaphorePermit, Error> {
    let sem = ARGON
        .get_or_init(|| {
            let n = std::thread::available_parallelism().map_or(2, |n| n.get());
            std::sync::Arc::new(Semaphore::new(n.clamp(2, 8)))
        })
        .clone();
    match tokio::time::timeout(Duration::from_secs(5), sem.acquire_owned()).await {
        Ok(Ok(p)) => Ok(p),
        _ => Err(too_many(5)),
    }
}

/// The caller's address as the server should see it.
#[derive(Debug, Clone, Default)]
pub struct ClientIp(pub Option<String>);

impl<S> FromRequestParts<S> for ClientIp
where
    S: Send + Sync,
    Config: FromRef<S>,
{
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let cfg = Config::from_ref(state);
        if cfg.trust_proxy
            && let Some(ip) = parts
                .headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(',').next())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && s.len() <= 64)
        {
            return Ok(ClientIp(Some(ip.to_string())));
        }
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip().to_string());
        Ok(ClientIp(peer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_blocked_after_the_limit_and_cleared_on_success() {
        let l = Limiter::new(3, std::time::Duration::from_secs(60));
        for _ in 0..3 {
            assert!(l.check("a").is_ok());
            l.record("a");
        }
        assert!(l.check("a").is_err(), "fourth attempt must be refused");
        assert!(l.check("b").is_ok(), "other keys are independent");
        l.clear("a");
        assert!(l.check("a").is_ok());
    }
}
