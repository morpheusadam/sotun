//! The `webhook` channel: one signed JSON POST per notification to a configured URL.
//!
//! Headers: `X-Sotun-Timestamp` (unix seconds), `X-Sotun-Signature: sha256=<hex>` where the HMAC-SHA256
//! (key = `SOTUN_WEBHOOK_SECRET`) covers `"<timestamp>.<raw body>"`. A receiver recomputes it and
//! rejects old timestamps. Any non-2xx answer fails the job, which the queue retries.

use std::time::Duration;

use futures_util::future::BoxFuture;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::json;
use sha2::Sha256;
use sotun_types::{Error, Result};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::{Notification, Notifier};

type HmacSha256 = Hmac<Sha256>;

pub struct WebhookNotifier {
    client: reqwest::Client,
    url: reqwest::Url,
    secret: Vec<u8>,
}

/// `sha256=<hex>` over `"<timestamp>.<body>"`.
pub fn signature(secret: &[u8], timestamp: i64, body: &str) -> String {
    let mut m =
        <HmacSha256 as KeyInit>::new_from_slice(secret).expect("hmac accepts any key length");
    m.update(format!("{timestamp}.{body}").as_bytes());
    let bytes = m.finalize().into_bytes();
    let mut s = String::from("sha256=");
    for b in bytes.iter() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

impl WebhookNotifier {
    pub fn new(url: reqwest::Url, secret: String) -> Result<Self> {
        crate::tls::ensure_crypto_provider();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            // a redirect would send the signed body to a host nobody configured
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("sotun-webhook/1")
            .build()
            .map_err(|_| Error::internal().detail("cannot build the webhook HTTP client"))?;
        Ok(Self {
            client,
            url,
            secret: secret.into_bytes(),
        })
    }
}

impl Notifier for WebhookNotifier {
    fn channel(&self) -> &'static str {
        "webhook"
    }

    fn send<'a>(&'a self, n: &'a Notification) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let body = json!({
                "id": n.id,
                "tenant_id": n.tenant_id,
                "user_id": n.user_id,
                "title": n.title,
                "body": n.body,
                "data": n.data,
                "created_at": n.created_at.format(&Rfc3339).unwrap_or_default(),
            })
            .to_string();
            let ts = OffsetDateTime::now_utc().unix_timestamp();
            let resp = self
                .client
                .post(self.url.clone())
                .header("content-type", "application/json")
                .header("x-sotun-timestamp", ts.to_string())
                .header("x-sotun-signature", signature(&self.secret, ts, &body))
                .body(body)
                .send()
                .await
                .map_err(|e| {
                    tracing::warn!(error = %e.without_url(), "webhook delivery failed");
                    Error::unavailable().detail("the webhook endpoint could not be reached")
                })?;
            if resp.status().is_success() {
                Ok(())
            } else {
                tracing::warn!(status = resp.status().as_u16(), "webhook endpoint refused");
                Err(Error::unavailable().detail(format!(
                    "the webhook endpoint answered {}",
                    resp.status().as_u16()
                )))
            }
        })
    }
}
