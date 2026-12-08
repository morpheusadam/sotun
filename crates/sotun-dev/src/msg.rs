//! Human messages of `sotun dev` in English and Persian (the CLI output; the engine's own error
//! messages stay English, they are written for agents). Codes of the errors this crate returns:
//!
//! | Code | When |
//! |---|---|
//! | `dev.refused_prod` | `SOTUN_ENV=prod`: the dev server has a known login and must never run there |
//! | `dev.bind_not_loopback` | the bind address is not `127.0.0.1` / `::1` |
//! | `dev.path_missing` | the given app path is not a folder |
//! | `dev.no_apps` | the folder has no `app.yaml` and no app sub-folder |
//! | `dev.watch_failed` | the file watcher could not start |
//! | `dev.seed_failed` | the dev user or workspace could not be created |
//! | `dev.remote_database` | the database URL is not on this machine (the dev seed must not touch a shared database; `SOTUN_DEV_ALLOW_REMOTE_DB=1` overrides) |

/// Output language of the dev loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Fa,
}

impl Lang {
    /// `fa`, `fa-IR`, `persian` mean Persian; anything else English.
    pub fn parse(s: &str) -> Self {
        let s = s.trim().to_lowercase();
        if s == "fa" || s.starts_with("fa-") || s.starts_with("fa_") || s == "persian" {
            Self::Fa
        } else {
            Self::En
        }
    }

    /// `SOTUN_LANG`, then `LANG`; English when neither says Persian.
    pub fn from_env() -> Self {
        ["SOTUN_LANG", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
            .map(|v| Self::parse(&v))
            .unwrap_or_default()
    }
}

/// One line the dev loop prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    Loaded {
        apps: usize,
    },
    Listening {
        url: String,
        web: String,
    },
    Login {
        email: String,
        password: String,
        workspace: String,
    },
    Watching {
        path: String,
    },
    Reloaded {
        seq: u64,
        summary: String,
    },
    Unchanged {
        seq: u64,
    },
    ReloadFailed {
        seq: u64,
    },
    KeepingPrevious,
    Warning {
        text: String,
    },
    /// The web UI folder has no `index.html` (the API still works).
    WebMissing {
        web: String,
    },
    Stopped,
}

/// The text of `m` in `lang`.
pub fn text(lang: Lang, m: &Msg) -> String {
    use Lang::{En, Fa};
    match (lang, m) {
        (En, Msg::Loaded { apps }) => format!("{apps} app(s) loaded"),
        (Fa, Msg::Loaded { apps }) => format!("{apps} برنامه بارگذاری شد"),
        (En, Msg::Listening { url, web }) => format!("listening on {url} (web UI from {web})"),
        (Fa, Msg::Listening { url, web }) => {
            format!("سرور روی {url} در حال اجراست (رابط وب از {web})")
        }
        (
            En,
            Msg::Login {
                email,
                password,
                workspace,
            },
        ) => {
            format!("dev login: {email} / {password}, workspace `{workspace}` (loopback only)")
        }
        (
            Fa,
            Msg::Login {
                email,
                password,
                workspace,
            },
        ) => format!(
            "ورود توسعه: {email} / {password}، فضای کار `{workspace}` (فقط روی همین دستگاه)"
        ),
        (En, Msg::Watching { path }) => format!("watching {path}"),
        (Fa, Msg::Watching { path }) => format!("در حال پایش {path}"),
        (En, Msg::Reloaded { seq, summary }) => format!("reload #{seq} applied: {summary}"),
        (Fa, Msg::Reloaded { seq, summary }) => format!("بارگذاری مجدد #{seq} اعمال شد: {summary}"),
        (En, Msg::Unchanged { seq }) => {
            format!("definitions are as before (#{seq}), nothing to apply")
        }
        (Fa, Msg::Unchanged { seq }) => {
            format!("تعریف‌ها مثل قبل است (#{seq})، چیزی برای اعمال نیست")
        }
        (En, Msg::ReloadFailed { seq }) => format!("reload #{seq} failed"),
        (Fa, Msg::ReloadFailed { seq }) => format!("بارگذاری مجدد #{seq} ناموفق بود"),
        (En, Msg::KeepingPrevious) => {
            "still serving the previous definitions; fix the files and save again".into()
        }
        (Fa, Msg::KeepingPrevious) => {
            "هنوز تعریف‌های قبلی در حال سرویس است؛ فایل‌ها را اصلاح و دوباره ذخیره کنید".into()
        }
        (En, Msg::Warning { text }) => format!("warning: {text}"),
        (Fa, Msg::Warning { text }) => format!("هشدار: {text}"),
        (En, Msg::WebMissing { web }) => format!(
            "no web UI build at {web} (index.html is missing): only the API is served; build it with `pnpm --dir web build` or pass --web"
        ),
        (Fa, Msg::WebMissing { web }) => format!(
            "ساخت رابط وب در {web} پیدا نشد (index.html نیست): فقط API سرویس می‌شود؛ با `pnpm --dir web build` بسازید یا --web بدهید"
        ),
        (En, Msg::Stopped) => "dev server stopped".into(),
        (Fa, Msg::Stopped) => "سرور توسعه متوقف شد".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_parse() {
        assert_eq!(Lang::parse("fa"), Lang::Fa);
        assert_eq!(Lang::parse(" FA-IR "), Lang::Fa);
        assert_eq!(Lang::parse("fa_IR.UTF-8"), Lang::Fa);
        assert_eq!(Lang::parse("persian"), Lang::Fa);
        assert_eq!(Lang::parse("en"), Lang::En);
        assert_eq!(Lang::parse("fr"), Lang::En);
        assert_eq!(Lang::parse(""), Lang::En);
    }

    #[test]
    fn every_message_has_both_languages() {
        let all = [
            Msg::Loaded { apps: 2 },
            Msg::Listening {
                url: "http://127.0.0.1:8700".into(),
                web: "web/dist".into(),
            },
            Msg::Login {
                email: "a@b".into(),
                password: "pw".into(),
                workspace: "dev".into(),
            },
            Msg::Watching {
                path: "apps/crm".into(),
            },
            Msg::Reloaded {
                seq: 3,
                summary: "crm: model `lead` changed".into(),
            },
            Msg::Unchanged { seq: 3 },
            Msg::ReloadFailed { seq: 4 },
            Msg::KeepingPrevious,
            Msg::Warning { text: "x".into() },
            Msg::WebMissing {
                web: "web/dist".into(),
            },
            Msg::Stopped,
        ];
        for m in &all {
            let en = text(Lang::En, m);
            let fa = text(Lang::Fa, m);
            assert!(!en.is_empty() && !fa.is_empty());
            assert_ne!(en, fa, "{m:?} is not translated");
        }
        assert!(text(Lang::En, &all[3]).contains("apps/crm"));
        assert!(text(Lang::Fa, &all[3]).contains("apps/crm"));
        assert!(text(Lang::Fa, &all[2]).contains("a@b"));
    }
}
