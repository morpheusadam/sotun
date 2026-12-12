//! The `email` channel: one SMTP message per notification (blind copy when it fans out to a
//! whole tenant). The transport is a trait so tests (and other mail providers) plug in.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use lettre::message::Mailbox;
use lettre::transport::smtp::AsyncSmtpTransport;
use lettre::{AsyncTransport, Message, Tokio1Executor};
use sotun_types::{Error, Result};
use sqlx::PgPool;

use crate::{Notification, Notifier};

/// Recipients per message when a notification goes to the whole tenant.
const CHUNK: usize = 50;

/// One outgoing message, already resolved to addresses.
#[derive(Debug, Clone, PartialEq)]
pub struct Mail {
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
}

pub trait MailTransport: Send + Sync + 'static {
    fn send<'a>(&'a self, mail: &'a Mail) -> BoxFuture<'a, Result<()>>;
}

/// SMTP through lettre (rustls with the pure-Rust `ring` provider).
pub struct SmtpTransport {
    inner: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl SmtpTransport {
    pub fn new(url: &str, from: &str) -> Result<Self> {
        crate::tls::ensure_crypto_provider();
        let from = from
            .parse::<Mailbox>()
            .map_err(|_| Error::internal().detail("SOTUN_SMTP_FROM is not a valid mailbox"))?;
        let inner = AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
            .map_err(|_| Error::internal().detail("SOTUN_SMTP_URL is not a valid SMTP URL"))?
            .build();
        Ok(Self { inner, from })
    }
}

/// Drops addresses that cannot be mailed. One bad stored address must not fail the whole fan-out
/// (the job would retry for ever and nobody else would be notified).
fn mailable(to: Vec<String>) -> Vec<String> {
    to.into_iter()
        .filter(|a| {
            let ok = a.parse::<Mailbox>().is_ok();
            if !ok {
                tracing::warn!("email notification skipped a recipient with an invalid address");
            }
            ok
        })
        .collect()
}

fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

impl MailTransport for SmtpTransport {
    fn send<'a>(&'a self, mail: &'a Mail) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut b = Message::builder()
                .from(self.from.clone())
                .subject(one_line(&mail.subject));
            for addr in &mail.to {
                let mb: Mailbox = addr
                    .parse()
                    .map_err(|_| Error::internal().detail("a recipient address is invalid"))?;
                b = if mail.to.len() == 1 {
                    b.to(mb)
                } else {
                    b.bcc(mb)
                };
            }
            let msg = b
                .body(mail.body.clone())
                .map_err(|_| Error::internal().detail("the email could not be built"))?;
            self.inner.send(msg).await.map(|_| ()).map_err(|e| {
                // the SMTP error text can echo server banners; keep it in the log, not the job row
                tracing::warn!(error = %e, "smtp delivery failed");
                Error::unavailable().detail("the SMTP server refused or dropped the message")
            })
        })
    }
}

/// Sends a notification to the e-mail address of its user (or of every member of the tenant when
/// the notification has no user).
pub struct EmailNotifier {
    pool: PgPool,
    transport: Arc<dyn MailTransport>,
}

impl EmailNotifier {
    pub fn new(pool: PgPool, transport: Arc<dyn MailTransport>) -> Self {
        Self { pool, transport }
    }

    async fn recipients(&self, n: &Notification) -> Result<Vec<String>> {
        // A rule with a fixed address (`to: [info@example.com]`) carries it in the job data.
        if let Some(a) = n.data.get("address").and_then(|v| v.as_str()) {
            return Ok(vec![a.to_string()]);
        }
        let mut tx = sotun_db::begin_scoped(&self.pool, None, Some(n.tenant_id)).await?;
        let rows: Vec<(String,)> = sqlx::query_as(
            "select u.email from sotun.memberships m join sotun.users u on u.id = m.user_id
             where m.tenant_id = sotun.tid() and u.disabled_at is null and m.disabled_at is null
               and ($1::uuid is null or u.id = $1) order by u.email",
        )
        .bind(n.user_id)
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(rows.into_iter().map(|(e,)| e).collect())
    }
}

impl Notifier for EmailNotifier {
    fn channel(&self) -> &'static str {
        "email"
    }

    fn send<'a>(&'a self, n: &'a Notification) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let to = mailable(self.recipients(n).await?);
            if to.is_empty() {
                tracing::debug!(id = %n.id, "email notification has no recipient; skipped");
                return Ok(());
            }
            for group in to.chunks(CHUNK) {
                let mail = Mail {
                    to: group.to_vec(),
                    subject: n.title.clone(),
                    body: n.body.clone(),
                };
                self.transport.send(&mail).await?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_addresses_are_skipped_not_fatal() {
        let got = mailable(vec![
            "a@example.com".into(),
            "not an address".into(),
            "b@example.com\r\nBcc: evil@example.com".into(),
            "c@example.com".into(),
        ]);
        assert_eq!(got, vec!["a@example.com", "c@example.com"]);
    }
}
