//! A definition error as terminal text: the code, the detail and every field error with its path
//! and fix hint, in the dev loop's language.

use sotun_types::Error;

use crate::diff;
use crate::hub::DevEvent;
use crate::msg::{Lang, Msg, text};

/// The terminal lines for one reload outcome (first line is the headline).
pub fn event_lines(lang: Lang, ev: &DevEvent) -> Vec<String> {
    match ev {
        DevEvent::Reloaded {
            seq,
            changes,
            warnings,
        } => {
            let mut out = vec![text(
                lang,
                &Msg::Reloaded {
                    seq: *seq,
                    summary: diff::summary(changes),
                },
            )];
            out.extend(
                warnings
                    .iter()
                    .map(|w| text(lang, &Msg::Warning { text: w.clone() })),
            );
            out
        }
        DevEvent::Unchanged { seq } => vec![text(lang, &Msg::Unchanged { seq: *seq })],
        DevEvent::Failed { seq, error: e } => vec![
            text(lang, &Msg::ReloadFailed { seq: *seq }),
            error(lang, e),
            text(lang, &Msg::KeepingPrevious),
        ],
    }
}

pub fn error(lang: Lang, e: &Error) -> String {
    let mut out = format!("{}", e);
    if !e.errors.is_empty() {
        out.push_str(&match lang {
            Lang::En => format!("\n{} problem(s):", e.errors.len()),
            Lang::Fa => format!("\n{} مشکل:", e.errors.len()),
        });
        let fix = match lang {
            Lang::En => "fix",
            Lang::Fa => "راه‌حل",
        };
        for f in &e.errors {
            out.push_str(&format!(
                "\n  {}  [{}]\n      {}",
                f.path, f.code, f.message
            ));
            if let Some(h) = &f.hint {
                out.push_str(&format!("\n      {fix}: {h}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sotun_types::FieldError;

    fn sample() -> Error {
        Error::validation(vec![
            FieldError::new(
                "/models/lead/fields/name/type",
                "definition.unknown_type",
                "unknown type `strng`",
            )
            .hint("did you mean `string`?"),
            FieldError::new(
                "/models/lead",
                "definition.no_fields",
                "a model needs fields",
            ),
        ])
    }

    #[test]
    fn lists_every_problem_with_path_code_and_hint() {
        let s = error(Lang::En, &sample());
        assert!(s.contains("422 validation.failed"), "{s}");
        assert!(s.contains("2 problem(s):"), "{s}");
        assert!(
            s.contains("/models/lead/fields/name/type  [definition.unknown_type]"),
            "{s}"
        );
        assert!(s.contains("fix: did you mean `string`?"), "{s}");
        assert!(s.contains("a model needs fields"), "{s}");
    }

    #[test]
    fn persian_headings_keep_the_machine_parts() {
        let s = error(Lang::Fa, &sample());
        assert!(
            s.contains("2 مشکل:") && s.contains("راه‌حل: did you mean"),
            "{s}"
        );
        assert!(s.contains("[definition.unknown_type]"), "{s}");
    }

    #[test]
    fn failed_reload_prints_headline_problems_and_the_safe_state() {
        let lines = event_lines(
            Lang::En,
            &DevEvent::Failed {
                seq: 3,
                error: sample(),
            },
        );
        assert_eq!(lines[0], "reload #3 failed");
        assert!(lines[1].contains("definition.unknown_type"));
        assert!(lines[2].contains("still serving the previous definitions"));
    }

    #[test]
    fn reloaded_lists_warnings_after_the_headline() {
        let lines = event_lines(
            Lang::En,
            &DevEvent::Reloaded {
                seq: 1,
                changes: vec![],
                warnings: vec!["a column was not dropped".into()],
            },
        );
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("reload #1 applied"));
        assert_eq!(lines[1], "warning: a column was not dropped");
        let fa = event_lines(Lang::Fa, &DevEvent::Unchanged { seq: 2 });
        assert!(
            fa[0].contains("#2") && fa[0] != "definitions are as before (#2), nothing to apply"
        );
    }

    #[test]
    fn plain_error_is_one_line() {
        let s = error(
            Lang::En,
            &Error::bad_request("dev.no_apps").detail("nothing here"),
        );
        assert_eq!(s, "400 dev.no_apps: nothing here");
    }
}
