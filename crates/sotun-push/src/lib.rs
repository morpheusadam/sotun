//! # sotun-push
//!
//! Push delivery (FCM HTTP v1, UnifiedPush, APNs) and device registry.
//!
//! Status: skeleton (WPyar item 1c). Public API lands in later chunks.

#![forbid(unsafe_code)]

/// Crate name, used by hosts to report which engine parts are linked in.
pub const CRATE: &str = "sotun-push";

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_stable() {
        assert_eq!(super::CRATE, "sotun-push");
    }
}
