//! Brute-force and CPU protection for the public auth routes.
//!
//! - [`Limiter`]: sliding-window counter per key (in memory, per process). [`Limiter::check_and_record`]
//!   tests and counts under one lock, so parallel requests cannot overshoot the limit.
//! - Login reserves a slot before the password is verified ([`login_begin`]) and gives it back on
//!   success, so a user who types the right password is never locked out by their own successes.
//!   The 10-minute block is per (account, client address): an attacker failing from one address
//!   cannot lock the real owner out from another. A looser per-account cap still stops a
//!   distributed guess.
//! - [`argon_permit`]: caps concurrent Argon2 work. Argon2id costs ~19 MiB and tens of ms of CPU
//!   per call; without a cap a burst of signups or logins can exhaust RAM or starve the runtime.
//! - [`ClientIp`]: peer address, or, only when `SOTUN_TRUST_PROXY` is set, the RIGHTMOST valid
//!   `X-Forwarded-For` entry (the hop the trusted proxy appended; everything left of it is
//!   client-supplied and spoofable).

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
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
        self.hit(&mut g, key, now);
    }

    fn hit(&self, g: &mut HashMap<String, VecDeque<Instant>>, key: &str, now: Instant) {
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

    /// Test and count in one step under one lock: `Ok` and the hit is recorded, or
    /// `Err(seconds until a slot frees up)` and nothing is recorded. Concurrent callers cannot
    /// overshoot the limit (a separate `check` then `record` can).
    pub fn check_and_record(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut g = self.lock();
        if let Some(q) = g.get_mut(key) {
            Self::prune(q, now, self.window);
            if q.len() >= self.max {
                let wait = q
                    .front()
                    .map(|t| self.window.saturating_sub(now.duration_since(*t)).as_secs() + 1)
                    .unwrap_or(1);
                return Err(wait);
            }
        }
        self.hit(&mut g, key, now);
        Ok(())
    }

    /// Give back the newest hit of `key` (a reserved slot that was not used up).
    pub fn release(&self, key: &str) {
        let mut g = self.lock();
        if let Some(q) = g.get_mut(key) {
            q.pop_back();
            if q.is_empty() {
                g.remove(key);
            }
        }
    }

    /// Forget `key` (after a successful login).
    pub fn clear(&self, key: &str) {
        self.lock().remove(key);
    }
}

fn too_many(retry: u64) -> Error {
    Error::too_many_requests(retry)
}

static LOGIN_ACCT: OnceLock<Limiter> = OnceLock::new();
static LOGIN_EMAIL: OnceLock<Limiter> = OnceLock::new();
static LOGIN_IP: OnceLock<Limiter> = OnceLock::new();
static CODE_IP: OnceLock<Limiter> = OnceLock::new();
static SIGNUP_IP: OnceLock<Limiter> = OnceLock::new();
static ANON_WRITE: OnceLock<Limiter> = OnceLock::new();

/// 10 failed logins per (account, client address) per 10 minutes: the block an attacker earns
/// applies to the attacker's address only.
fn login_acct() -> &'static Limiter {
    LOGIN_ACCT.get_or_init(|| Limiter::new(10, Duration::from_secs(600)))
}
/// 100 failed logins per account per 10 minutes from all addresses together: a distributed guess
/// is still stopped, but one address cannot lock the owner out at 10.
fn login_email() -> &'static Limiter {
    LOGIN_EMAIL.get_or_init(|| Limiter::new(100, Duration::from_secs(600)))
}
/// 30 failed logins per client address per 10 minutes.
fn login_ip() -> &'static Limiter {
    LOGIN_IP.get_or_init(|| Limiter::new(30, Duration::from_secs(600)))
}
/// 20 code requests per client address per hour (each one sends an email).
fn code_ip() -> &'static Limiter {
    CODE_IP.get_or_init(|| Limiter::new(20, Duration::from_secs(3600)))
}
/// Count an email-code request; refuse past the hourly cap.
pub fn code_guard(ip: Option<&str>) -> Result<(), Error> {
    let key = ip.map(ip_key);
    code_ip()
        .check_and_record(key.as_deref().unwrap_or(UNKNOWN_KEY))
        .map_err(too_many)
}
/// 10 sign-ups per client address per hour.
fn signup_ip() -> &'static Limiter {
    SIGNUP_IP.get_or_init(|| Limiter::new(10, Duration::from_secs(3600)))
}

/// Longest valid email address (RFC 5321 path limit).
const EMAIL_MAX: usize = 254;
/// Bucket for anything that cannot be an email (too long, empty): bounds key memory.
const INVALID_KEY: &str = "invalid";
/// Bucket for requests whose client address is unknown.
const UNKNOWN_KEY: &str = "unknown";

/// The limiter key of an email: trimmed, lower-cased, at most 254 bytes (else the shared
/// `invalid` bucket), so `A@X.com ` and `a@x.com` count together and a 10 KB value costs nothing.
pub fn email_key(raw: &str) -> String {
    let e = raw.trim();
    if e.is_empty() || e.len() > EMAIL_MAX {
        return INVALID_KEY.to_string();
    }
    let e = e.to_lowercase();
    if e.len() > EMAIL_MAX {
        return INVALID_KEY.to_string();
    }
    e
}

/// The limiter key of a client address (SEC-8): an IPv4-mapped IPv6 address is its IPv4, any other
/// IPv6 address is cut to its /64 (one subscriber owns a whole /64, so a limit on the full address
/// could be dodged by rotating the low 64 bits), and anything that is not an address shares the
/// `unknown` bucket.
pub fn ip_key(raw: &str) -> String {
    match raw.trim().parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => a.to_string(),
        Ok(IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = a.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
        Err(_) => UNKNOWN_KEY.to_string(),
    }
}

/// One reserved login attempt. The slot is counted when [`login_begin`] returns and stays counted
/// unless the attempt succeeds ([`LoginAttempt::success`]) or ends for a reason that is not a
/// wrong password ([`LoginAttempt::release`]). Dropping it counts as a failure.
#[must_use = "report the outcome with success() or release(); dropping counts as a failed login"]
pub struct LoginAttempt {
    email: String,
    acct: String,
    ip: Option<String>,
}

/// Before the password is verified: reserve a slot against the (account, address) block, the
/// per-address cap and the per-account cap, atomically per limiter. `429` when any is full.
pub fn login_begin(email: &str, ip: Option<&str>) -> Result<LoginAttempt, Error> {
    let email = email_key(email);
    let ip = ip.map(ip_key);
    let ip = ip.as_deref();
    let acct = format!("{email}\n{}", ip.unwrap_or(UNKNOWN_KEY));
    login_acct().check_and_record(&acct).map_err(too_many)?;
    if let Some(ip) = ip
        && let Err(w) = login_ip().check_and_record(ip)
    {
        login_acct().release(&acct);
        return Err(too_many(w));
    }
    if let Err(w) = login_email().check_and_record(&email) {
        if let Some(ip) = ip {
            login_ip().release(ip);
        }
        login_acct().release(&acct);
        return Err(too_many(w));
    }
    Ok(LoginAttempt {
        email,
        acct,
        ip: ip.map(str::to_string),
    })
}

impl LoginAttempt {
    fn give_back(&self) {
        if let Some(ip) = &self.ip {
            login_ip().release(ip);
        }
        login_email().release(&self.email);
    }

    /// The password was right: forget this (account, address) and do not count the attempt.
    pub fn success(self) {
        login_acct().clear(&self.acct);
        self.give_back();
    }

    /// The attempt ended without a verdict on the password (server error): do not count it.
    pub fn release(self) {
        login_acct().release(&self.acct);
        self.give_back();
    }
}

/// Like [`login_begin`], plus the persistent lockout (D-LOCKOUT, DP App G9): refuse while the
/// database holds a lock for this (account, address), and write one when the in-memory limiter blocks.
pub async fn login_begin_shared(
    pool: &sqlx::PgPool,
    email: &str,
    ip: Option<&str>,
) -> Result<LoginAttempt, Error> {
    let acct = format!(
        "{}\n{}",
        email_key(email),
        ip.map(ip_key).as_deref().unwrap_or(UNKNOWN_KEY)
    );
    crate::lockout::check(pool, &acct).await?;
    match login_begin(email, ip) {
        Ok(a) => Ok(a),
        Err(e) => {
            crate::lockout::lock(pool, &acct).await;
            Err(e)
        }
    }
}

impl LoginAttempt {
    /// The (account, address) key shared with the persistent lockout.
    pub fn key(&self) -> &str {
        &self.acct
    }
}

/// Anonymous writes per client address per hour (default 30, `SOTUN_ANON_WRITES_PER_HOUR`
/// overrides; read once). Protects public doors such as a guest booking form from floods.
fn anon_write() -> &'static Limiter {
    ANON_WRITE.get_or_init(|| {
        let n = std::env::var("SOTUN_ANON_WRITES_PER_HOUR")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(30);
        Limiter::new(n, Duration::from_secs(3600))
    })
}

/// Count one credential-less write (D-ANON-LIMIT, DP App G14); `429` past the hourly cap.
/// Unknown address shares one `unknown` bucket.
pub fn anon_write_guard(ip: Option<&str>) -> Result<(), Error> {
    let key = ip.map(ip_key);
    anon_write()
        .check_and_record(key.as_deref().unwrap_or(UNKNOWN_KEY))
        .map_err(too_many)
}

/// Count a sign-up attempt; refuse past the hourly cap. An unknown address (no `ConnectInfo`)
/// shares one `unknown` bucket instead of escaping the limit.
pub fn signup_guard(ip: Option<&str>) -> Result<(), Error> {
    let key = ip.map(ip_key);
    signup_ip()
        .check_and_record(key.as_deref().unwrap_or(UNKNOWN_KEY))
        .map_err(too_many)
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

/// The address to rate-limit on. With `trust_proxy` the rightmost non-empty `X-Forwarded-For`
/// entry (appended by our own proxy) when it parses as an IP; otherwise, or when it is garbage,
/// the peer address. `xff` holds every `X-Forwarded-For` header value, in order.
fn pick_client_ip(trust_proxy: bool, xff: &[&str], peer: Option<IpAddr>) -> Option<String> {
    if trust_proxy {
        let last = xff
            .iter()
            .rev()
            .flat_map(|v| v.rsplit(','))
            .map(str::trim)
            .find(|s| !s.is_empty());
        if let Some(Ok(ip)) = last.map(str::parse::<IpAddr>) {
            return Some(ip.to_string());
        }
    }
    peer.map(|p| p.to_string())
}

impl<S> FromRequestParts<S> for ClientIp
where
    S: Send + Sync,
    Config: FromRef<S>,
{
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let cfg = Config::from_ref(state);
        let xff: Vec<&str> = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        Ok(ClientIp(pick_client_ip(cfg.trust_proxy, &xff, peer)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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

    #[test]
    fn parallel_check_and_record_admits_exactly_the_limit() {
        let l = Arc::new(Limiter::new(3, Duration::from_secs(60)));
        let handles: Vec<_> = (0..32)
            .map(|_| {
                let l = l.clone();
                std::thread::spawn(move || l.check_and_record("k").is_ok())
            })
            .collect();
        let admitted = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|ok| *ok)
            .count();
        assert_eq!(admitted, 3, "32 parallel callers on a limit of 3");
    }

    #[test]
    fn a_refused_check_and_record_does_not_count() {
        let l = Limiter::new(1, Duration::from_secs(60));
        assert!(l.check_and_record("k").is_ok());
        assert!(l.check_and_record("k").is_err());
        l.release("k");
        assert!(l.check_and_record("k").is_ok(), "release frees the slot");
    }

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    #[test]
    fn the_rightmost_forwarded_entry_is_the_client_when_the_proxy_is_trusted() {
        // the client sent `6.6.6.6`; our proxy appended the address it saw
        assert_eq!(
            pick_client_ip(true, &["6.6.6.6, 203.0.113.9"], ip("10.0.0.1")),
            Some("203.0.113.9".into())
        );
        // trailing comma / blanks are skipped, a later header line wins
        assert_eq!(
            pick_client_ip(true, &["1.1.1.1", "2.2.2.2, 203.0.113.9, "], ip("10.0.0.1")),
            Some("203.0.113.9".into())
        );
        // rotating the spoofed left part never changes the key
        let a = pick_client_ip(true, &["1.1.1.1, 203.0.113.9"], ip("10.0.0.1"));
        let b = pick_client_ip(true, &["9.9.9.9, 203.0.113.9"], ip("10.0.0.1"));
        assert_eq!(a, b);
    }

    #[test]
    fn a_garbage_forwarded_value_falls_back_to_the_peer() {
        for bad in ["not-an-ip", "1.1.1.1, <script>", "1.2.3.4:5678", "", " , "] {
            assert_eq!(
                pick_client_ip(true, &[bad], ip("10.0.0.1")),
                Some("10.0.0.1".into()),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_header_is_ignored_unless_the_proxy_is_trusted() {
        assert_eq!(
            pick_client_ip(false, &["1.1.1.1"], ip("10.0.0.1")),
            Some("10.0.0.1".into())
        );
        assert_eq!(pick_client_ip(false, &["1.1.1.1"], None), None);
    }

    #[test]
    fn email_keys_are_normalised_and_capped() {
        assert_eq!(email_key("A@X.com "), email_key("a@x.com"));
        assert_eq!(email_key("  Bob@Example.COM"), "bob@example.com");
        let big = format!("{}@x.com", "a".repeat(10_240));
        assert_eq!(email_key(&big), INVALID_KEY);
        assert_eq!(email_key("   "), INVALID_KEY);
    }

    #[test]
    fn failures_from_the_attacker_address_do_not_block_the_owner_elsewhere() {
        let email = "victim-unit@example.com";
        for _ in 0..10 {
            // wrong password: the attempt is dropped = counted
            drop(login_begin(email, Some("198.51.100.1")).expect("under the cap"));
        }
        assert!(
            login_begin(" VICTIM-unit@Example.com", Some("198.51.100.1")).is_err(),
            "the attacker address is blocked after 10 failures (case and spaces do not help)"
        );
        let ok = login_begin(email, Some("203.0.113.77")).expect("the owner's own address is free");
        ok.success();
        assert!(login_begin(email, Some("198.51.100.1")).is_err());
    }

    #[test]
    fn ipv6_addresses_share_a_limiter_key_per_64_and_mapped_v4_is_plain_v4() {
        assert_eq!(
            ip_key("2001:db8:1:2:aaaa:bbbb:cccc:dddd"),
            ip_key("2001:db8:1:2::1")
        );
        assert_ne!(ip_key("2001:db8:1:2::1"), ip_key("2001:db8:1:3::1"));
        assert_eq!(ip_key("::ffff:203.0.113.9"), "203.0.113.9");
        assert_eq!(ip_key("203.0.113.9"), "203.0.113.9");
        assert_eq!(ip_key("not-an-ip"), UNKNOWN_KEY);
    }

    #[test]
    fn rotating_the_low_ipv6_bits_does_not_dodge_the_account_block() {
        let email = "victim-v6@example.com";
        for i in 0..10 {
            drop(login_begin(email, Some(&format!("2001:db8:aa:bb::{i:x}"))).expect("under cap"));
        }
        assert!(
            login_begin(email, Some("2001:db8:aa:bb:dead:beef:0:1")).is_err(),
            "the same /64 is one client"
        );
        assert!(login_begin(email, Some("2001:db8:aa:cc::1")).is_ok());
    }

    #[test]
    fn a_distributed_guess_hits_the_per_account_cap() {
        let email = "victim-dist@example.com";
        let mut admitted = 0;
        for i in 0..150 {
            // one failure per address: no single (account, address) block applies
            match login_begin(email, Some(&format!("10.{}.{}.1", i / 200, i % 200))) {
                Ok(a) => {
                    admitted += 1;
                    drop(a);
                }
                Err(_) => break,
            }
        }
        assert_eq!(admitted, 100, "100 failures per account from any addresses");
    }

    #[test]
    fn a_successful_login_does_not_use_up_slots() {
        let email = "fine-unit@example.com";
        for _ in 0..50 {
            login_begin(email, Some("203.0.113.5"))
                .expect("never blocked")
                .success();
        }
    }

    #[test]
    fn a_signup_with_no_known_address_is_still_limited() {
        let mut admitted = 0;
        for _ in 0..30 {
            if signup_guard(None).is_ok() {
                admitted += 1;
            }
        }
        assert_eq!(
            admitted, 10,
            "the shared `unknown` bucket allows 10 per hour"
        );
    }
}
