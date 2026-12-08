//! reqwest is built with `rustls-no-provider` (no C toolchain needed); install the pure-Rust
//! `ring` provider once per process before the first client is created.

use std::sync::Once;

pub fn ensure_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Err means another provider was installed first; that one is fine too.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}
