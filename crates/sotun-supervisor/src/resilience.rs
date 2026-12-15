//! Resilience around one module's calls (K2a, after Newman's *Building Microservices*):
//! a timeout is the module's own `call_timeout_ms`; on top of it sit a bulkhead (a module cannot
//! eat every worker), a circuit breaker (a dead module fails fast instead of piling up waits) and
//! retries with jitter for idempotent capabilities only.

use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use sotun_kernel::{Error, Result};
use tokio::sync::Semaphore;

/// Tunables of a [`Guard`]. The defaults suit every module; they are not in the manifest yet.
#[derive(Debug, Clone, Copy)]
pub struct GuardConfig {
    /// Calls running at once; extra calls fail with 503 `module.busy`.
    pub max_in_flight: usize,
    /// Consecutive transport failures that open the breaker.
    pub failure_threshold: u32,
    /// How long an open breaker refuses calls before one probe is let through.
    pub cooldown: Duration,
    /// Extra attempts for idempotent capabilities after a transport failure.
    pub retries: u32,
    /// Base of the exponential back-off between attempts.
    pub backoff: Duration,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            max_in_flight: 32,
            failure_threshold: 5,
            cooldown: Duration::from_secs(10),
            retries: 2,
            backoff: Duration::from_millis(50),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Default)]
struct Breaker {
    failures: u32,
    opened_at: Option<Instant>,
    probing: bool,
}

/// Bulkhead + circuit breaker + retry for one module.
pub struct Guard {
    cfg: GuardConfig,
    permits: Semaphore,
    breaker: Mutex<Breaker>,
}

fn is_transport(e: &Error) -> bool {
    // A module's own `module.error` answer is a healthy module saying no; only a missing or
    // silent module counts against the breaker.
    e.code != "module.error"
        && (e.status >= 500 || e.code.contains("timeout") || e.code.contains("unavailable"))
}

fn jitter(max: Duration) -> Duration {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as u64;
    let h = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 33;
    Duration::from_nanos(h % (max.as_nanos() as u64).max(1))
}

impl Guard {
    pub fn new(cfg: GuardConfig) -> Self {
        Self {
            permits: Semaphore::new(cfg.max_in_flight),
            breaker: Mutex::default(),
            cfg,
        }
    }

    pub fn state(&self) -> BreakerState {
        let b = self.breaker.lock().unwrap_or_else(|e| e.into_inner());
        match b.opened_at {
            None => BreakerState::Closed,
            Some(t) if t.elapsed() >= self.cfg.cooldown => BreakerState::HalfOpen,
            Some(_) => BreakerState::Open,
        }
    }

    pub fn in_flight(&self) -> usize {
        self.cfg.max_in_flight - self.permits.available_permits()
    }

    /// Forget past failures (a reload brings fresh code).
    pub fn reset(&self) {
        *self.breaker.lock().unwrap_or_else(|e| e.into_inner()) = Breaker::default();
    }

    fn admit(&self) -> Result<()> {
        let mut b = self.breaker.lock().unwrap_or_else(|e| e.into_inner());
        match b.opened_at {
            None => Ok(()),
            Some(t) if t.elapsed() >= self.cfg.cooldown && !b.probing => {
                b.probing = true;
                Ok(())
            }
            Some(_) => {
                let mut e = Error::new(503, "module.unavailable")
                    .detail("the module keeps failing; calls are refused for a moment");
                e.retry_after_secs = Some(self.cfg.cooldown.as_secs().max(1));
                Err(e)
            }
        }
    }

    fn record(&self, ok: bool) {
        let mut b = self.breaker.lock().unwrap_or_else(|e| e.into_inner());
        if ok {
            *b = Breaker::default();
            return;
        }
        b.failures += 1;
        b.probing = false;
        if b.failures >= self.cfg.failure_threshold || b.opened_at.is_some() {
            b.opened_at = Some(Instant::now());
        }
    }

    /// Run `call` under the bulkhead and breaker. `idempotent` calls are retried on transport
    /// failures with exponential back-off and jitter.
    pub async fn run<T, F, Fut>(&self, idempotent: bool, mut call: F) -> Result<T>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let _permit = self.permits.try_acquire().map_err(|_| {
            Error::new(503, "module.busy").detail("too many calls in flight for this module")
        })?;
        let mut attempt = 0;
        loop {
            self.admit()?;
            match call().await {
                Ok(v) => {
                    self.record(true);
                    return Ok(v);
                }
                Err(e) if is_transport(&e) => {
                    self.record(false);
                    if !idempotent || attempt >= self.cfg.retries {
                        return Err(e);
                    }
                    let base = self.cfg.backoff * 2u32.pow(attempt);
                    attempt += 1;
                    tokio::time::sleep(base + jitter(base)).await;
                }
                Err(e) => {
                    // The module answered: it is alive.
                    self.record(true);
                    return Err(e);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn cfg() -> GuardConfig {
        GuardConfig {
            max_in_flight: 2,
            failure_threshold: 2,
            cooldown: Duration::from_millis(60),
            retries: 2,
            backoff: Duration::from_millis(1),
        }
    }

    fn down() -> Error {
        Error::new(503, "module.gone")
    }

    #[tokio::test]
    async fn idempotent_calls_retry_and_others_do_not() {
        let g = Guard::new(GuardConfig {
            failure_threshold: 99,
            ..cfg()
        });
        let n = AtomicU32::new(0);
        let r = g
            .run(true, || async {
                if n.fetch_add(1, Ordering::SeqCst) < 2 {
                    Err(down())
                } else {
                    Ok(7)
                }
            })
            .await;
        assert_eq!(r.unwrap(), 7);
        assert_eq!(n.load(Ordering::SeqCst), 3);
        let n = AtomicU32::new(0);
        let r: Result<u32> = g
            .run(false, || async {
                n.fetch_add(1, Ordering::SeqCst);
                Err(down())
            })
            .await;
        assert!(r.is_err());
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn breaker_opens_then_probes_and_closes() {
        let g = Guard::new(cfg());
        for _ in 0..2 {
            let _ = g.run(false, || async { Err::<(), _>(down()) }).await;
        }
        assert_eq!(g.state(), BreakerState::Open);
        let calls = AtomicU32::new(0);
        let r = g
            .run(false, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await;
        assert_eq!(r.unwrap_err().code, "module.unavailable");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "an open breaker never calls"
        );
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert_eq!(g.state(), BreakerState::HalfOpen);
        g.run(false, || async { Ok(()) }).await.unwrap();
        assert_eq!(g.state(), BreakerState::Closed);
    }

    #[tokio::test]
    async fn module_answers_do_not_trip_the_breaker() {
        let g = Guard::new(cfg());
        for _ in 0..10 {
            let _ = g
                .run(false, || async {
                    Err::<(), _>(Error::new(422, "module.error"))
                })
                .await;
        }
        assert_eq!(g.state(), BreakerState::Closed);
    }

    #[tokio::test]
    async fn bulkhead_refuses_the_extra_call() {
        let g = Arc::new(Guard::new(cfg()));
        let slow = |g: Arc<Guard>| async move {
            g.run(false, || async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok(())
            })
            .await
        };
        let a = tokio::spawn(slow(g.clone()));
        let b = tokio::spawn(slow(g.clone()));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(g.in_flight(), 2);
        let c = g.run(false, || async { Ok(()) }).await;
        assert_eq!(c.unwrap_err().code, "module.busy");
        a.await.unwrap().unwrap();
        b.await.unwrap().unwrap();
    }
}
