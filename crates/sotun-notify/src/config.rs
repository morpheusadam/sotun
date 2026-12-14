//! Outbound channels beyond the log: email (SMTP) and webhook. Both are off until configured:
//! with nothing set, `email` and `webhook` notification rules fail in the job queue with
//! "no notifier is registered" and nothing leaves the server.
//!
//! | variable | meaning |
//! |---|---|
//! | `SOTUN_SMTP_URL` | `smtps://user:pass@host:465` (implicit TLS) or `smtp://host:587?tls=required` |
//! | `SOTUN_SMTP_FROM` | sender, `Name <addr@example.com>` or a bare address; required with the URL |
//! | `SOTUN_WEBHOOK_URL` | `https://...` (plain `http` only for localhost); one JSON POST per notification |
//! | `SOTUN_WEBHOOK_SECRET` | HMAC-SHA256 key (16+ characters); required with the URL |
//! | `SOTUN_TELEGRAM_BOT_TOKEN` | bot token from @BotFather; turns the channel on |
//! | `SOTUN_TELEGRAM_CHAT_ID` | optional shared chat, used only while there is one workspace (each workspace sets its own) |
//! | `SOTUN_TELEGRAM_API_BASE` | optional, default `https://api.telegram.org` (https; http only for localhost) |

use std::sync::Arc;

use sotun_types::{Error, Result};
use sqlx::PgPool;

use crate::Notifier;
use crate::email::{EmailNotifier, SmtpTransport};
use crate::telegram::TelegramNotifier;
use crate::webhook::WebhookNotifier;

pub struct SmtpConfig {
    pub url: String,
    pub from: String,
}

pub struct WebhookConfig {
    pub url: reqwest::Url,
    pub secret: String,
}

pub struct TelegramConfig {
    pub api_base: String,
    pub token: String,
    pub chat_id: Option<String>,
}

/// Which optional channels are on. No `Debug`: the URLs and the secret must never be logged.
#[derive(Default)]
pub struct ChannelsConfig {
    pub smtp: Option<SmtpConfig>,
    pub webhook: Option<WebhookConfig>,
    pub telegram: Option<TelegramConfig>,
    /// Push provider from SOTUN_PUSH (local or fcm), see crate::push.
    pub push: Option<Arc<dyn crate::push::PushProvider>>,
}

fn bad(msg: impl Into<String>) -> Error {
    Error::internal().detail(msg)
}

/// `smtp://user:pass@host` without `?tls=required` would send the password in clear text: refuse
/// it unless the server is on this machine. (`smtps://` is implicit TLS and always fine.)
fn check_smtp_credentials(url: &str) -> Result<()> {
    if !url.starts_with("smtp://") {
        return Ok(());
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| bad("SOTUN_SMTP_URL is not a valid URL"))?;
    let has_credentials = !parsed.username().is_empty() || parsed.password().is_some();
    let local = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let tls_required = parsed
        .query_pairs()
        .any(|(k, v)| k == "tls" && v == "required");
    if has_credentials && !local && !tls_required {
        return Err(bad(
            "SOTUN_SMTP_URL has credentials over plain smtp://: use smtps://, or add ?tls=required",
        ));
    }
    Ok(())
}

impl ChannelsConfig {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let smtp = match (get("SOTUN_SMTP_URL"), get("SOTUN_SMTP_FROM")) {
            (None, None) => None,
            (Some(url), Some(from)) => {
                if !(url.starts_with("smtp://") || url.starts_with("smtps://")) {
                    return Err(bad("SOTUN_SMTP_URL must start with smtp:// or smtps://"));
                }
                check_smtp_credentials(&url)?;
                Some(SmtpConfig { url, from })
            }
            (Some(_), None) => return Err(bad("SOTUN_SMTP_FROM is required with SOTUN_SMTP_URL")),
            (None, Some(_)) => return Err(bad("SOTUN_SMTP_URL is required with SOTUN_SMTP_FROM")),
        };
        let webhook = match (get("SOTUN_WEBHOOK_URL"), get("SOTUN_WEBHOOK_SECRET")) {
            (None, None) => None,
            (Some(raw), Some(secret)) => {
                if secret.len() < 16 {
                    return Err(bad("SOTUN_WEBHOOK_SECRET must be at least 16 characters"));
                }
                let url = reqwest::Url::parse(&raw)
                    .map_err(|_| bad("SOTUN_WEBHOOK_URL is not a valid URL"))?;
                let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
                if !(url.scheme() == "https" || (url.scheme() == "http" && local)) {
                    return Err(bad(
                        "SOTUN_WEBHOOK_URL must be https (plain http is only allowed for localhost)",
                    ));
                }
                Some(WebhookConfig { url, secret })
            }
            (Some(_), None) => {
                return Err(bad(
                    "SOTUN_WEBHOOK_SECRET is required with SOTUN_WEBHOOK_URL",
                ));
            }
            (None, Some(_)) => {
                return Err(bad(
                    "SOTUN_WEBHOOK_URL is required with SOTUN_WEBHOOK_SECRET",
                ));
            }
        };
        let telegram = match (
            get("SOTUN_TELEGRAM_BOT_TOKEN"),
            get("SOTUN_TELEGRAM_CHAT_ID"),
        ) {
            (None, None) => None,
            (Some(token), chat_id) => {
                let api_base = get("SOTUN_TELEGRAM_API_BASE")
                    .unwrap_or_else(|| "https://api.telegram.org".to_string());
                let url = reqwest::Url::parse(&api_base)
                    .map_err(|_| bad("SOTUN_TELEGRAM_API_BASE is not a valid URL"))?;
                let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
                if !(url.scheme() == "https" || (url.scheme() == "http" && local)) {
                    return Err(bad(
                        "SOTUN_TELEGRAM_API_BASE must be https (plain http is only allowed for localhost)",
                    ));
                }
                if token.contains('/') || token.contains(char::is_whitespace) {
                    return Err(bad("SOTUN_TELEGRAM_BOT_TOKEN is not a valid bot token"));
                }
                Some(TelegramConfig {
                    api_base,
                    token,
                    chat_id,
                })
            }
            (None, Some(_)) => {
                return Err(bad(
                    "SOTUN_TELEGRAM_BOT_TOKEN is required with SOTUN_TELEGRAM_CHAT_ID",
                ));
            }
        };
        let push = crate::push::provider_from(get("SOTUN_PUSH").as_deref())?;
        Ok(Self {
            smtp,
            webhook,
            telegram,
            push,
        })
    }

    /// The configured channels as notifiers (empty when both are off).
    pub fn build(&self, pool: &PgPool) -> Result<Vec<Arc<dyn Notifier>>> {
        let mut out: Vec<Arc<dyn Notifier>> = vec![];
        if let Some(s) = &self.smtp {
            let transport = SmtpTransport::new(&s.url, &s.from)?;
            out.push(Arc::new(EmailNotifier::new(
                pool.clone(),
                Arc::new(transport),
            )));
        }
        if let Some(w) = &self.webhook {
            out.push(Arc::new(WebhookNotifier::new(
                w.url.clone(),
                w.secret.clone(),
            )?));
        }
        if let Some(t) = &self.telegram {
            out.push(Arc::new(
                TelegramNotifier::new(&t.api_base, &t.token, t.chat_id.clone())?
                    .with_targets(pool.clone()),
            ));
        }
        if let Some(p) = &self.push {
            out.push(Arc::new(crate::push::PushNotifier::new(
                pool.clone(),
                p.clone(),
            )));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(pairs: &[(&str, &str)]) -> Result<ChannelsConfig> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        ChannelsConfig::from_lookup(|k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
    }

    #[test]
    fn off_by_default() {
        let c = cfg(&[]).unwrap();
        assert!(c.smtp.is_none() && c.webhook.is_none() && c.telegram.is_none());
        // blank values count as unset
        assert!(cfg(&[("SOTUN_SMTP_URL", "  ")]).unwrap().smtp.is_none());
    }

    #[test]
    fn pairs_are_required_together() {
        assert!(cfg(&[("SOTUN_SMTP_URL", "smtp://h")]).is_err());
        assert!(cfg(&[("SOTUN_SMTP_FROM", "a@b.c")]).is_err());
        assert!(cfg(&[("SOTUN_WEBHOOK_URL", "https://h/x")]).is_err());
        assert!(cfg(&[("SOTUN_WEBHOOK_SECRET", "0123456789abcdef")]).is_err());
        let c = cfg(&[
            ("SOTUN_SMTP_URL", "smtp://h:25"),
            ("SOTUN_SMTP_FROM", "a@b.c"),
        ])
        .unwrap();
        assert!(c.smtp.is_some());
    }

    #[test]
    fn smtp_credentials_need_tls() {
        let smtp = |u: &str| cfg(&[("SOTUN_SMTP_URL", u), ("SOTUN_SMTP_FROM", "a@b.c")]);
        assert!(smtp("smtp://user:pw@mail.example.com:587").is_err());
        assert!(smtp("smtp://user@mail.example.com:587?tls=opportunistic").is_err());
        assert!(smtp("smtp://user:pw@mail.example.com:587?tls=required").is_ok());
        assert!(smtp("smtps://user:pw@mail.example.com:465").is_ok());
        assert!(smtp("smtp://mail.example.com:25").is_ok());
        assert!(smtp("smtp://user:pw@localhost:1025").is_ok());
    }

    #[test]
    fn webhook_rules() {
        let ok = |u: &str| {
            cfg(&[
                ("SOTUN_WEBHOOK_URL", u),
                ("SOTUN_WEBHOOK_SECRET", "0123456789abcdef"),
            ])
        };
        assert!(ok("https://example.com/hook").unwrap().webhook.is_some());
        assert!(ok("http://127.0.0.1:9000/hook").unwrap().webhook.is_some());
        assert!(ok("http://example.com/hook").is_err());
        assert!(ok("ftp://example.com/hook").is_err());
        assert!(ok("not a url").is_err());
        assert!(
            cfg(&[
                ("SOTUN_WEBHOOK_URL", "https://h/x"),
                ("SOTUN_WEBHOOK_SECRET", "short")
            ])
            .is_err()
        );
        assert!(cfg(&[("SOTUN_SMTP_URL", "imap://h"), ("SOTUN_SMTP_FROM", "a@b.c")]).is_err());
    }

    #[test]
    fn telegram_rules() {
        let ok = |t: &str, base: Option<&str>| {
            let mut v = vec![
                ("SOTUN_TELEGRAM_BOT_TOKEN", t),
                ("SOTUN_TELEGRAM_CHAT_ID", "-100123"),
            ];
            if let Some(b) = base {
                v.push(("SOTUN_TELEGRAM_API_BASE", b));
            }
            cfg(&v)
        };
        assert!(ok("123:abc", None).unwrap().telegram.is_some());
        assert!(
            ok("123:abc", Some("http://127.0.0.1:9/"))
                .unwrap()
                .telegram
                .is_some()
        );
        assert!(ok("123:abc", Some("http://example.com")).is_err());
        assert!(ok("12/3", None).is_err());
        assert!(
            cfg(&[("SOTUN_TELEGRAM_BOT_TOKEN", "1:a")])
                .unwrap()
                .telegram
                .is_some()
        );
        assert!(cfg(&[("SOTUN_TELEGRAM_CHAT_ID", "5")]).is_err());
    }
}
