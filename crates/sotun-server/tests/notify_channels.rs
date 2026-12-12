//! M8 notification channels: the optional `email` (SMTP) and `webhook` channels. The mail transport
//! is a recording stub (recipient lookup runs against the real database, under RLS); the webhook
//! goes to a throwaway local axum receiver that checks the HMAC signature.
mod common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use futures_util_shim::BoxFuture;
use serde_json::{Value, json};
use sotun_notify::email::{EmailNotifier, Mail, MailTransport};
use sotun_notify::telegram::TelegramNotifier;
use sotun_notify::webhook::{WebhookNotifier, signature};
use sotun_notify::{Notification, Notifier};
use time::OffsetDateTime;
use uuid::Uuid;

mod futures_util_shim {
    pub use std::future::Future;
    pub use std::pin::Pin;
    pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
}

#[derive(Default)]
struct Recorder(Mutex<Vec<Mail>>);

impl MailTransport for Recorder {
    fn send<'a>(&'a self, mail: &'a Mail) -> BoxFuture<'a, sotun_types::Result<()>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(mail.clone());
            Ok(())
        })
    }
}

fn note(tenant: Uuid, user: Option<Uuid>, channel: &str) -> Notification {
    Notification {
        id: Uuid::new_v4(),
        tenant_id: tenant,
        user_id: user,
        channel: channel.into(),
        title: "Deal won\r\nBcc: evil@example.com".into(),
        body: "Acme signed.".into(),
        data: json!({"deal": "acme"}),
        read_at: None,
        created_at: OffsetDateTime::now_utc(),
    }
}

#[tokio::test]
async fn email_goes_to_the_named_member_only() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("mailown").await;
    let other = h.member(&owner, "mailmem", &["member"]).await;
    let rec = Arc::new(Recorder::default());
    let n = EmailNotifier::new(h.pool.clone(), rec.clone());
    assert_eq!(n.channel(), "email");

    n.send(&note(owner.tenant_id, Some(other.user_id), "email"))
        .await
        .unwrap();
    let sent = rec.0.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, vec![other.email.clone()]);
    assert_eq!(sent[0].body, "Acme signed.");
}

#[tokio::test]
async fn email_with_a_fixed_address_goes_only_to_that_address() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("mailfix").await;
    let _member = h.member(&owner, "mailfixm", &["member"]).await;
    let rec = Arc::new(Recorder::default());
    let n = EmailNotifier::new(h.pool.clone(), rec.clone());
    let mut msg = note(owner.tenant_id, None, "email");
    msg.data = json!({"address": "info@example.com"});
    n.send(&msg).await.unwrap();
    let sent = rec.0.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, vec!["info@example.com".to_string()]);
}

#[tokio::test]
async fn email_without_a_user_goes_to_every_member_of_that_tenant_only() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("mailall").await;
    let member = h.member(&owner, "mailall2", &["member"]).await;
    let stranger = h.actor("mailstr").await;
    let rec = Arc::new(Recorder::default());
    let n = EmailNotifier::new(h.pool.clone(), rec.clone());

    n.send(&note(owner.tenant_id, None, "email")).await.unwrap();
    let sent = rec.0.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "one blind-copied message");
    let mut got = sent[0].to.clone();
    got.sort();
    let mut want = vec![owner.email.clone(), member.email.clone()];
    want.sort();
    assert_eq!(got, want);
    assert!(!sent[0].to.contains(&stranger.email));
}

#[tokio::test]
async fn email_to_a_user_of_another_tenant_sends_nothing() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mailxa").await;
    let b = h.actor("mailxb").await;
    let rec = Arc::new(Recorder::default());
    let n = EmailNotifier::new(h.pool.clone(), rec.clone());
    // user b is not a member of tenant a: no recipient, no error, nothing leaves
    n.send(&note(a.tenant_id, Some(b.user_id), "email"))
        .await
        .unwrap();
    assert!(rec.0.lock().unwrap().is_empty());
}

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<(HeaderMap, String)>>>);

async fn receiver(status: StatusCode) -> (String, Seen) {
    let seen = Seen::default();
    let s2 = seen.clone();
    let app = Router::new().route(
        "/hook",
        post(move |headers: HeaderMap, body: Bytes| {
            let s = s2.clone();
            async move {
                s.0.lock()
                    .unwrap()
                    .push((headers, String::from_utf8_lossy(&body).to_string()));
                status
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}/hook"), seen)
}

#[tokio::test]
async fn webhook_posts_signed_json() {
    let (url, seen) = receiver(StatusCode::OK).await;
    let secret = "0123456789abcdef-secret";
    let n = WebhookNotifier::new(url.parse().unwrap(), secret.into()).unwrap();
    assert_eq!(n.channel(), "webhook");
    let t = Uuid::new_v4();
    n.send(&note(t, None, "webhook")).await.unwrap();

    let got = seen.0.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    let (headers, body) = &got[0];
    let ts: i64 = headers["x-sotun-timestamp"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        headers["x-sotun-signature"].to_str().unwrap(),
        signature(secret.as_bytes(), ts, body),
        "receiver can recompute the HMAC from timestamp + raw body"
    );
    assert_ne!(
        headers["x-sotun-signature"].to_str().unwrap(),
        signature(b"another-secret-entirely", ts, body)
    );
    let v: Value = serde_json::from_str(body).unwrap();
    assert_eq!(v["tenant_id"], json!(t));
    assert_eq!(v["body"], "Acme signed.");
    assert_eq!(v["data"]["deal"], "acme");
}

#[tokio::test]
async fn webhook_non_2xx_fails_so_the_job_retries() {
    let (url, _seen) = receiver(StatusCode::INTERNAL_SERVER_ERROR).await;
    let n = WebhookNotifier::new(url.parse().unwrap(), "0123456789abcdef-secret".into()).unwrap();
    let err = n
        .send(&note(Uuid::new_v4(), None, "webhook"))
        .await
        .unwrap_err();
    assert_eq!(err.status, 503);
    // an unreachable endpoint fails the same way
    let dead = WebhookNotifier::new(
        "http://127.0.0.1:1/hook".parse().unwrap(),
        "0123456789abcdef-secret".into(),
    )
    .unwrap();
    assert!(
        dead.send(&note(Uuid::new_v4(), None, "webhook"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn telegram_posts_send_message_and_failures_retry() {
    let seen = Seen::default();
    let s2 = seen.clone();
    let app = Router::new().route(
        "/bottok:en/sendMessage",
        post(move |headers: HeaderMap, body: Bytes| {
            let s = s2.clone();
            async move {
                s.0.lock()
                    .unwrap()
                    .push((headers, String::from_utf8_lossy(&body).to_string()));
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let n = TelegramNotifier::new(&base, "tok:en", "-100123".to_string()).unwrap();
    assert_eq!(n.channel(), "telegram");
    n.send(&note(Uuid::new_v4(), None, "telegram"))
        .await
        .unwrap();
    let got = seen.0.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    let v: Value = serde_json::from_str(&got[0].1).unwrap();
    assert_eq!(v["chat_id"], "-100123");
    assert!(v["text"].as_str().unwrap().contains("Acme signed."));

    // a wrong token path (404) and an unreachable API both fail, so the job retries
    let wrong = TelegramNotifier::new(&base, "bad:tok", "1".to_string()).unwrap();
    let err = wrong
        .send(&note(Uuid::new_v4(), None, "telegram"))
        .await
        .unwrap_err();
    assert_eq!(err.status, 503);
    let dead = TelegramNotifier::new("http://127.0.0.1:1", "t:k", "1".to_string()).unwrap();
    assert!(
        dead.send(&note(Uuid::new_v4(), None, "telegram"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn each_workspace_gets_its_own_telegram_chat_and_never_another() {
    let Some(h) = harness!() else { return };
    let a = h.actor("tgteama").await;
    let b = h.actor("tgteamb").await;
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let into = seen.clone();
    let app = Router::new().route(
        "/{bot}/sendMessage",
        post(move |body: Bytes| {
            let into = into.clone();
            async move {
                let v: Value = serde_json::from_slice(&body).unwrap();
                into.lock()
                    .unwrap()
                    .push(v["chat_id"].as_str().unwrap().to_string());
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let n = TelegramNotifier::new(&base, "t:k", Some("-100shared".to_string()))
        .unwrap()
        .with_targets(h.pool.clone());

    let mut tx = sotun_db::begin_scoped(&h.pool, None, Some(a.tenant_id))
        .await
        .unwrap();
    sqlx::query("insert into sotun.notify_targets (tenant_id, channel, target) values ($1, 'telegram', '-100aaa')")
        .bind(a.tenant_id)
        .execute(tx.conn())
        .await
        .unwrap();
    tx.commit().await.unwrap();

    n.send(&note(a.tenant_id, None, "telegram")).await.unwrap();
    n.send(&note(b.tenant_id, None, "telegram")).await.unwrap();
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec!["-100aaa".to_string()],
        "the other workspace has no chat and must not use the shared one"
    );
}
