//! The second sign-in step through the real router.
mod common;

use axum::http::{Method, StatusCode};
use common::{PASSWORD, uniq};
use serde_json::{Value, json};
use sotun_auth::{service, totp};

fn unbase32(s: &str) -> Vec<u8> {
    let (mut acc, mut bits, mut out) = (0u32, 0, Vec::new());
    for c in s.bytes() {
        let v = if c.is_ascii_uppercase() {
            c - b'A'
        } else {
            c - b'2' + 26
        };
        acc = acc << 5 | u32::from(v);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

#[tokio::test]
async fn the_second_step_is_asked_at_sign_in_and_each_code_works_once() {
    let Some(h) = harness!() else { return };
    let email = format!("totp-{}@example.com", uniq());
    let user = service::signup(&h.pool, &email, PASSWORD, "t")
        .await
        .expect("signup");
    let mine = service::open_session(&h.pool, user.id, None, None)
        .await
        .expect("session");
    let post =
        |path: &'static str, body: Value| h.send(Method::POST, path, Some(&mine), &[], Some(body));
    let login = |code: Option<String>| {
        h.send(
            Method::POST,
            "/api/v1/auth/login",
            None,
            &[],
            Some(json!({ "email": email, "password": PASSWORD, "totp": code })),
        )
    };
    let setup = "/api/v1/auth/totp/setup";

    let (s, _, v) = post(setup, json!({ "current_password": "wrong" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let (s, _, v) = post(setup, json!({ "current_password": PASSWORD })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let secret = unbase32(v["secret"].as_str().expect("secret"));
    assert!(
        v["otpauth_url"]
            .as_str()
            .expect("link")
            .starts_with("otpauth://totp/")
    );
    let (s, _, v) = login(None).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "an unfinished setup asks for nothing: {v}"
    );

    // the step before, the current one and the next are all accepted, so three codes are at hand
    let now = time::OffsetDateTime::now_utc().unix_timestamp() / 30;
    let code = |step: i64| totp::code_at(&secret, step);
    let (s, _, v) = post("/api/v1/auth/totp/enable", json!({ "code": code(now) })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let recovery = v["recovery_codes"].as_array().expect("codes").clone();
    assert_eq!(recovery.len(), 8);

    let (s, _, v) = login(None).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::UNAUTHORIZED, &json!(totp::REQUIRED_CODE))
    );
    let (s, _, v) = login(Some(code(now))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "used at setup already");
    assert_eq!(v["code"], json!(totp::WRONG_CODE));
    let (s, _, v) = login(Some(code(now + 1))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        service::login(&h.pool, &email, PASSWORD, None, None)
            .await
            .is_err(),
        "no door opens without the code"
    );

    let spare = recovery[0].as_str().expect("code").to_lowercase();
    let (s, _, v) = login(Some(spare.clone())).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _, _) = login(Some(spare)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "a recovery code works once");
    let (_, _, v) = h
        .send(Method::GET, "/api/v1/auth/totp", Some(&mine), &[], None)
        .await;
    assert_eq!(v, json!({ "enabled": true, "recovery_left": 7 }));

    let (s, _, v) = post(setup, json!({ "current_password": PASSWORD })).await;
    assert_eq!(
        s,
        StatusCode::CONFLICT,
        "a live secret is never replaced: {v}"
    );
    let off = "/api/v1/auth/totp/disable";
    let (s, _, _) = post(off, json!({ "current_password": PASSWORD, "code": "000" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let body = json!({ "current_password": PASSWORD, "code": recovery[1] });
    let (s, _, v) = post(off, body).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _, v) = login(None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn wrong_codes_pause_the_second_step() {
    let Some(h) = harness!() else { return };
    let email = format!("totp-{}@example.com", uniq());
    let user = service::signup(&h.pool, &email, PASSWORD, "t")
        .await
        .expect("signup");
    let (key, _) = totp::setup(&h.pool, user.id, &email, "Sotun")
        .await
        .expect("setup");
    let secret = unbase32(&key);
    let now = time::OffsetDateTime::now_utc().unix_timestamp() / 30;
    totp::enable(&h.pool, user.id, &totp::code_at(&secret, now))
        .await
        .expect("enable");
    for _ in 0..10 {
        let e = totp::second_factor(&h.pool, user.id, Some("nope"))
            .await
            .expect_err("wrong");
        assert_eq!(e.code, totp::WRONG_CODE);
    }
    let good = totp::code_at(&secret, now + 1);
    let e = totp::second_factor(&h.pool, user.id, Some(&good))
        .await
        .expect_err("paused");
    assert_eq!(e.status, 429);
    sqlx::query("update sotun.user_totp set last_fail_at = now() - interval '16 minutes' where user_id = $1")
        .bind(user.id)
        .execute(&h.pool)
        .await
        .expect("time passes");
    totp::second_factor(&h.pool, user.id, Some(&good))
        .await
        .expect("after the pause");
}
