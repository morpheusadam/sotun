//! Design tokens and component CSS (prefix `wy-`), embedded so hosts need no asset pipeline.

/// CSS custom properties: palette, type scale, spacing, light/dark, RTL.
pub const TOKENS_CSS: &str = include_str!("../assets/tokens.css");
/// Component styles built on [`TOKENS_CSS`].
pub const COMPONENTS_CSS: &str = include_str!("../assets/components.css");

/// Colour scheme. `Auto` follows `prefers-color-scheme` (no attribute set).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Dark,
}

impl Theme {
    /// Value for `<html data-theme>`; `None` means remove the attribute.
    pub fn attr(self) -> Option<&'static str> {
        match self {
            Theme::Auto => None,
            Theme::Light => Some("light"),
            Theme::Dark => Some("dark"),
        }
    }
}

/// Interface language; decides text direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Fa,
    En,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::Fa => "fa",
            Lang::En => "en",
        }
    }
    /// Value for `<html dir>`.
    pub fn dir(self) -> &'static str {
        match self {
            Lang::Fa => "rtl",
            Lang::En => "ltr",
        }
    }
}

/// Both stylesheets joined, ready for one `<style>` element.
pub fn full_css() -> String {
    format!("{TOKENS_CSS}\n{COMPONENTS_CSS}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn css_has_tokens_and_components() {
        assert!(TOKENS_CSS.contains("--wy-brand"));
        assert!(COMPONENTS_CSS.contains(".wy-btn"));
        assert!(full_css().len() > 50_000);
    }
    #[test]
    fn theme_and_dir() {
        assert_eq!(Theme::Auto.attr(), None);
        assert_eq!(Theme::Dark.attr(), Some("dark"));
        assert_eq!(Lang::Fa.dir(), "rtl");
        assert_eq!(Lang::En.code(), "en");
    }
}
