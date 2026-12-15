//! # sotun-mobile
//!
//! Tauri 2 mobile template: Liquid Glass UI kit, secure store, offline cache, fa/en RTL, Jalali dates.
//!
//! Status: UI kit styling layer (WPyar item 3): design tokens + component CSS as embedded assets and
//! typed class builders. Framework-free on purpose: any UI layer (Leptos, plain HTML) can use it.
#![forbid(unsafe_code)]

pub mod classes;
pub mod theme;

/// Crate name, used by hosts to report which engine parts are linked in.
pub const CRATE: &str = "sotun-mobile";

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_stable() {
        assert_eq!(super::CRATE, "sotun-mobile");
    }
}
