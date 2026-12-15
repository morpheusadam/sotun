//! Typed builders for component class strings (`wy-*`).

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ButtonKind {
    #[default]
    Primary,
    Glass,
    Tinted,
    Plain,
    Danger,
    Call,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ButtonSize {
    #[default]
    Normal,
    Small,
}

/// Class string for a button.
pub fn button(kind: ButtonKind, size: ButtonSize, block: bool) -> String {
    let k = match kind {
        ButtonKind::Primary => "primary",
        ButtonKind::Glass => "glass",
        ButtonKind::Tinted => "tinted",
        ButtonKind::Plain => "plain",
        ButtonKind::Danger => "danger",
        ButtonKind::Call => "call",
    };
    let mut s = format!("wy-btn wy-btn--{k}");
    if size == ButtonSize::Small {
        s.push_str(" wy-btn--sm");
    }
    if block {
        s.push_str(" wy-btn--block");
    }
    s
}

/// Class string for a form field wrapper.
pub fn field(error: bool) -> &'static str {
    if error {
        "wy-field wy-field--error"
    } else {
        "wy-field"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn button_classes() {
        assert_eq!(
            button(ButtonKind::Primary, ButtonSize::Normal, false),
            "wy-btn wy-btn--primary"
        );
        assert_eq!(
            button(ButtonKind::Danger, ButtonSize::Small, true),
            "wy-btn wy-btn--danger wy-btn--sm wy-btn--block"
        );
    }
    #[test]
    fn field_classes() {
        assert_eq!(field(true), "wy-field wy-field--error");
        assert_eq!(field(false), "wy-field");
    }
}
