//! The `telegram` channel: one Bot API `sendMessage` per notification to the workspace's chat.
//!
//! The chat is the workspace's own `sotun.notify_targets` row. The chat from the environment is only
//! a fallback while there is one workspace, so one team's messages never reach another team's chat.
//! A workspace without a chat is skipped.
//!
//! The bot token is part of the request URL, so it is never logged and errors carry no URL.
//! A non-2xx answer fails the job, which the queue retries (Telegram 429/5xx are retryable).

use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::json;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{Notification, Notifier};

/// Telegram refuses messages over 4096 characters.
const MAX_CHARS: usize = 4096;

pub struct TelegramNotifier {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    chat_id: Option<String>,
    targets: Option<PgPool>,
}

/// Title, then the body on the next line, cut to Telegram's limit on a character boundary.
pub fn render(n: &Notification) -> String {
    let text = if n.body.is_empty() {
        n.title.clone()
    } else {
        format!("{}\n{}", n.title, n.body)
    };
    text.chars().take(MAX_CHARS).collect()
}

impl TelegramNotifier {
    /// `api_base` is `https://api.telegram.org` unless a test or a self-hosted Bot API server overrides it.
    pub fn new(api_base: &str, token: &str, chat_id: impl Into<Option<String>>) -> Result<Self> {
        crate::tls::ensure_crypto_provider();
        let endpoint = reqwest::Url::parse(&format!(
            "{}/bot{}/sendMessage",
            api_base.trim_end_matches('/'),
            token
        ))
        .map_err(|_| Error::internal().detail("the Telegram API base or token is not valid"))?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("sotun-telegram/1")
            .build()
            .map_err(|_| Error::internal().detail("cannot build the Telegram HTTP client"))?;
        Ok(Self {
            client,
            endpoint,
            chat_id: chat_id.into(),
            targets: None,
        })
    }

    /// Read each workspace's own chat from the database.
    pub fn with_targets(mut self, pool: PgPool) -> Self {
        self.targets = Some(pool);
        self
    }

    async fn chat_for(&self, tenant: Uuid) -> Result<Option<String>> {
        let Some(pool) = &self.targets else {
            return Ok(self.chat_id.clone());
        };
        let mut tx = sotun_db::begin_scoped(pool, None, Some(tenant)).await?;
        let mut chat: Option<String> = sqlx::query_scalar(
            "select target from sotun.notify_targets where tenant_id = $1 and channel = 'telegram'",
        )
        .bind(tenant)
        .fetch_optional(tx.conn())
        .await?;
        if chat.is_none() && self.chat_id.is_some() {
            let alone: bool = sqlx::query_scalar("select n <= 1 from sotun.workspace_count")
                .fetch_one(tx.conn())
                .await?;
            if alone {
                chat = self.chat_id.clone();
            }
        }
        tx.commit().await?;
        Ok(chat)
    }
}

impl Notifier for TelegramNotifier {
    fn channel(&self) -> &'static str {
        "telegram"
    }

    fn send<'a>(&'a self, n: &'a Notification) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Some(chat) = self.chat_for(n.tenant_id).await? else {
                tracing::debug!("no telegram chat for this workspace");
                return Ok(());
            };
            let body = json!({
                "chat_id": chat,
                "text": render(n),
                "disable_web_page_preview": true,
            });
            let resp = self
                .client
                .post(self.endpoint.clone())
                .json(&body)
                .send()
                .await
                .map_err(|e| {
                    tracing::warn!(error = %e.without_url(), "telegram delivery failed");
                    Error::unavailable().detail("the Telegram API could not be reached")
                })?;
            if resp.status().is_success() {
                Ok(())
            } else {
                tracing::warn!(
                    status = resp.status().as_u16(),
                    "telegram refused the message"
                );
                Err(Error::unavailable().detail(format!(
                    "the Telegram API answered {}",
                    resp.status().as_u16()
                )))
            }
        })
    }
}
