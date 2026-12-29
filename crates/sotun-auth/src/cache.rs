//! Short-lived cache of credential and workspace lookups (D-PERF-4).
//!
//! Every authenticated request used to spend a round trip on the credential (session or API
//! token, plus the user) and a transaction on the workspace membership. Both answers change
//! rarely, so they are cached per database for a few seconds, under strict rules:
//!
//! - Only positive answers are cached; a miss always asks the database.
//! - The cache of a database is live only while a `LISTEN sotun_auth_cache` connection to that
//!   database is up. Triggers (migration `0090`) `NOTIFY` that channel whenever a session, API
//!   token, user, workspace or membership changes, whoever writes it (this process, another
//!   instance, raw SQL). A notification empties the cache. If the listener connection drops, the
//!   cache is switched off and emptied until a new listener is connected again.
//! - Writes made by this process also empty the cache synchronously ([`invalidate`]), so the
//!   next request of the same process never sees the old answer.
//! - A generation counter stops a lookup that started before an invalidation from storing its
//!   (possibly old) answer after it.
//! - A credential's own expiry is checked on every hit; entries also expire after a TTL
//!   (`SOTUN_AUTH_CACHE_TTL_MS`, default 30 000; `0` turns the cache off).
//!
//! The cost of the cache is a revocation made by *another* connection taking effect when its
//! notification arrives (normally well under a millisecond after the commit) instead of at the
//! commit itself; the bookkeeping columns `last_seen_at` / `last_used_at` are refreshed on a miss.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sqlx::PgPool;
use sqlx::postgres::{PgListener, PgPoolOptions};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::service::User;

/// Channel the `0090_auth_cache_notify` triggers notify.
pub const CHANNEL: &str = "sotun_auth_cache";
const DEFAULT_TTL_MS: u64 = 30_000;
/// A map is emptied when it grows past this many entries (a bound, not an LRU).
const MAX_ENTRIES: usize = 50_000;

/// A cached credential: the user and the credential's pin and expiry.
#[derive(Clone)]
pub(crate) struct CredEntry {
    pub user: User,
    pub token_tenant: Option<Uuid>,
    pub expires_at: Option<OffsetDateTime>,
    pub read_only: bool,
}

/// A cached membership: tenant id, slug, name and the member's roles.
pub type TenantEntry = (Uuid, String, String, Vec<String>);

type CredKey = (bool, [u8; 32]);
type TenantKey = (Uuid, String);

/// The cache of one database.
pub struct DbCache {
    generation: AtomicU64,
    enabled: AtomicBool,
    running: AtomicBool,
    ttl: Duration,
    creds: Mutex<HashMap<CredKey, (Instant, CredEntry)>>,
    tenants: Mutex<HashMap<TenantKey, (Instant, TenantEntry)>>,
}

impl DbCache {
    fn new(ttl: Duration) -> Self {
        Self {
            generation: AtomicU64::new(0),
            enabled: AtomicBool::new(false),
            running: AtomicBool::new(false),
            ttl,
            creds: Mutex::new(HashMap::new()),
            tenants: Mutex::new(HashMap::new()),
        }
    }

    /// Generation to pass to the `put_*` call that follows a database lookup.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Empty both maps; lookups that started before this call will not store their answer.
    pub fn invalidate(&self) {
        // Bump first, under the map locks, so a concurrent put either lands before the clear
        // or sees the new generation.
        let mut c = self.creds.lock().unwrap_or_else(|e| e.into_inner());
        let mut t = self.tenants.lock().unwrap_or_else(|e| e.into_inner());
        self.generation.fetch_add(1, Ordering::SeqCst);
        c.clear();
        t.clear();
    }

    fn set_enabled(&self, on: bool) {
        if on {
            // Empty first: notifications may have been missed while no listener was up.
            self.invalidate();
            self.enabled.store(true, Ordering::SeqCst);
        } else {
            self.enabled.store(false, Ordering::SeqCst);
            self.invalidate();
        }
    }

    /// True while the listener is connected (only then are answers cached).
    pub fn is_live(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    fn live(&self) -> bool {
        self.is_live()
    }

    pub(crate) fn get_cred(&self, token: bool, hash: &[u8; 32]) -> Option<CredEntry> {
        if !self.live() {
            return None;
        }
        let map = self.creds.lock().unwrap_or_else(|e| e.into_inner());
        let (at, e) = map.get(&(token, *hash))?;
        if at.elapsed() >= self.ttl {
            return None;
        }
        if e.expires_at.is_some_and(|x| x <= OffsetDateTime::now_utc()) {
            return None;
        }
        Some(e.clone())
    }

    pub(crate) fn put_cred(&self, generation: u64, token: bool, hash: [u8; 32], e: CredEntry) {
        if !self.live() {
            return;
        }
        let mut map = self.creds.lock().unwrap_or_else(|e| e.into_inner());
        if self.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        if map.len() >= MAX_ENTRIES {
            map.clear();
        }
        map.insert((token, hash), (Instant::now(), e));
    }

    /// Cached membership of `user_id` in the workspace `slug`.
    pub fn get_tenant(&self, user_id: Uuid, slug: &str) -> Option<TenantEntry> {
        if !self.live() {
            return None;
        }
        let map = self.tenants.lock().unwrap_or_else(|e| e.into_inner());
        let (at, e) = map.get(&(user_id, slug.to_string()))?;
        (at.elapsed() < self.ttl).then(|| e.clone())
    }

    /// Store a membership found by a lookup that started at `generation`.
    pub fn put_tenant(&self, generation: u64, user_id: Uuid, slug: &str, e: TenantEntry) {
        if !self.live() {
            return;
        }
        let mut map = self.tenants.lock().unwrap_or_else(|e| e.into_inner());
        if self.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        if map.len() >= MAX_ENTRIES {
            map.clear();
        }
        map.insert((user_id, slug.to_string()), (Instant::now(), e));
    }
}

fn ttl() -> Duration {
    static TTL: OnceLock<u64> = OnceLock::new();
    Duration::from_millis(*TTL.get_or_init(|| {
        std::env::var("SOTUN_AUTH_CACHE_TTL_MS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(DEFAULT_TTL_MS)
    }))
}

fn registry() -> &'static Mutex<HashMap<String, Arc<DbCache>>> {
    static R: OnceLock<Mutex<HashMap<String, Arc<DbCache>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn db_key(pool: &PgPool) -> String {
    let o = pool.connect_options();
    format!(
        "{}:{}/{}",
        o.get_host(),
        o.get_port(),
        o.get_database().unwrap_or("")
    )
}

/// The cache of `pool`'s database, starting its listener when none runs. `None` when the cache
/// is turned off or there is no Tokio runtime to run the listener on.
pub fn for_pool(pool: &PgPool) -> Option<Arc<DbCache>> {
    let ttl = ttl();
    if ttl.is_zero() {
        return None;
    }
    let cache = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(db_key(pool))
        .or_insert_with(|| Arc::new(DbCache::new(ttl)))
        .clone();
    if !cache.running.swap(true, Ordering::SeqCst) {
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(listen(pool.clone(), cache.clone()));
            }
            Err(_) => {
                cache.running.store(false, Ordering::SeqCst);
                return None;
            }
        }
    }
    Some(cache)
}

/// Empty the cache of `pool`'s database. Call it after this process changes a session, API
/// token, user, workspace or membership (the triggers also cover it, a moment later).
pub fn invalidate(pool: &PgPool) {
    let c = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&db_key(pool))
        .cloned();
    if let Some(c) = c {
        c.invalidate();
    }
}

/// Switches the cache off when the listener task ends for any reason (error, runtime shutdown).
struct Running(Arc<DbCache>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.set_enabled(false);
        self.0.running.store(false, Ordering::SeqCst);
    }
}

async fn listen(pool: PgPool, cache: Arc<DbCache>) {
    let _guard = Running(cache.clone());
    // Its own one-connection pool: the listener never holds a slot of the application pool,
    // so closing that pool never waits for it.
    let opts = (*pool.connect_options()).clone();
    drop(pool);
    let mut backoff = Duration::from_millis(200);
    loop {
        let lp = PgPoolOptions::new()
            .max_connections(1)
            .max_lifetime(None)
            .idle_timeout(None)
            .connect_lazy_with(opts.clone());
        let connected = async {
            let mut l = PgListener::connect_with(&lp).await?;
            l.ignore_pool_close_event(true);
            l.eager_reconnect(false);
            l.listen(CHANNEL).await?;
            Ok::<_, sqlx::Error>(l)
        }
        .await;
        match connected {
            Ok(mut l) => {
                cache.set_enabled(true);
                backoff = Duration::from_millis(200);
                // Ok(None) or Err: the connection is gone, so the cache must go off.
                while let Ok(Some(_)) = l.try_recv().await {
                    cache.invalidate();
                }
                cache.set_enabled(false);
                tracing::warn!(
                    "auth cache listener lost its connection; cache off until it reconnects"
                );
            }
            Err(e) => {
                cache.set_enabled(false);
                tracing::debug!(error = %e, "auth cache listener could not connect");
            }
        }
        lp.close().await;
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(10));
    }
}
