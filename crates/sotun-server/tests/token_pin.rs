//! A pinned API token stays inside its workspace and never carries operator power (SEC-2),
//! `Tier::Admin` is enforced by the kernel (SEC-5b), invites are bound to the invitee's email
//! (SEC-12) and `last_used_at` is not written on every request (SEC-13b).
mod common;
use axum::http::{Method, StatusCode};
use common::{Actor, Harness, PASSWORD};
use serde_json::{Value, json};
use uuid::Uuid;

/// A user with no workspace of their own yet: (id, email).
async fn new_user(h: &Harness, tag: &str) -> (Uuid, String) {
    let n = Uuid::new_v4().simple().to_string();
    let email = format!("{tag}-{}@example.com", &n[..12]);
    let u = sotun_auth::service::signup(&h.pool, &email, PASSWORD, tag)
        .await
        .expect("signup");
    (u.id, email)
}

fn owner_principal(a: &Actor) -> sotun_types::Principal {
    sotun_types::Principal {
        user_id: Some(a.user_id),
        tenant_id: Some(a.tenant_id),
        roles: vec!["owner".into()],
        operator: false,
        ..Default::default()
    }
}

/// Make an existing user a member of `owner`'s workspace through a real invite.
async fn join(h: &Harness, owner: &Actor, user_id: Uuid, email: &str, roles: &[&str]) {
    let (_, clear) = sotun_tenancy::service::invite(
        &h.pool,
        &owner_principal(owner),
        email,
        roles.iter().map(|r| r.to_string()).collect(),
    )
    .await
    .expect("invite");
    sotun_tenancy::service::accept_invite(&h.pool, user_id, &clear)
        .await
        .expect("accept");
}

async fn unpinned_token(h: &Harness, user_id: Uuid) -> String {
    sotun_auth::service::create_api_token(&h.pool, user_id, "unpinned", None, Some(1))
        .await
        .expect("token")
        .1
}

async fn session(h: &Harness, user_id: Uuid) -> String {
    sotun_auth::service::open_session(&h.pool, user_id, None, None)
        .await
        .expect("session")
}

async fn post(h: &Harness, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let (s, _, v) = h
        .send(Method::POST, path, Some(token), &[], Some(body))
        .await;
    (s, v)
}

#[tokio::test]
async fn a_pinned_token_cannot_create_list_or_accept_across_workspaces() {
    let Some(h) = harness!() else { return };
    let a = h.actor("pina").await; // its token is pinned to its own workspace

    let slug = format!("pin-{}", common::uniq());
    let (s, v) = post(
        &h,
        "/api/v1/tenants",
        &a.token,
        json!({ "slug": slug, "name": "x" }),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "auth.token_pinned", "{v}");

    let (s, v) = h.get(&a, "/api/v1/tenants").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "auth.token_pinned", "{v}");

    // an invite to another workspace cannot be accepted with a pinned token either
    let owner = h.actor("pinb").await;
    let (_, clear) = sotun_tenancy::service::invite(
        &h.pool,
        &owner_principal(&owner),
        &a.email,
        vec!["member".into()],
    )
    .await
    .expect("invite");
    let (s, v) = post(
        &h,
        "/api/v1/invites/accept",
        &a.token,
        json!({ "token": clear }),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "auth.token_pinned", "{v}");

    // the same invite is still valid for an unpinned token and a session
    let free = unpinned_token(&h, a.user_id).await;
    let (s, _, v) = h
        .send(Method::GET, "/api/v1/tenants", Some(&free), &[], None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = post(
        &h,
        "/api/v1/invites/accept",
        &free,
        json!({ "token": clear }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sess = session(&h, a.user_id).await;
    let (s, _, v) = h
        .send(Method::GET, "/api/v1/tenants", Some(&sess), &[], None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().map(Vec::len), Some(2), "{v}");
}

#[tokio::test]
async fn a_pinned_token_is_refused_in_another_workspace_over_mcp_and_http() {
    let Some(h) = harness!() else { return };
    let a = h.actor("pmca").await;
    let b = h.actor("pmcb").await;
    // make A a member of B's workspace so only the pin stands in the way
    join(&h, &b, a.user_id, &a.email, &["member"]).await;
    let (s, r) = h
        .mcp(
            &b.slug,
            &a.token,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "sotun__me__whoami", "arguments": {} } }),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{r:?}");
    let (s, _, v) = h
        .send(
            Method::POST,
            &format!("/api/v1/t/{}/cap/sotun.me.whoami", b.slug),
            Some(&a.token),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
}

#[tokio::test]
async fn an_operators_api_token_is_not_an_operator() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("opo").await;
    let (op_id, op_email) = new_user(&h, "opu").await;
    sotun_auth::service::set_operator(&h.pool, &op_email, true)
        .await
        .expect("operator");
    join(&h, &owner, op_id, &op_email, &["member"]).await;
    let token = unpinned_token(&h, op_id).await;
    let sess = session(&h, op_id).await;
    let url = format!("/api/v1/t/{}/cap/shop.customer.delete", owner.slug);
    let input = json!({ "id": Uuid::new_v4(), "version": 1 });

    // the session is an operator: policy is bypassed (the record does not exist: not a 403)
    let (s, v) = post(&h, &url, &sess, input.clone()).await;
    assert_ne!(s, StatusCode::FORBIDDEN, "operator session: {v}");
    // the API token of the same operator is an ordinary member and the policy applies
    let (s, v) = post(&h, &url, &token, input).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "operator token: {v}");
    assert_eq!(v["code"], "authz.denied", "{v}");

    // the quota exemption is for sessions only
    let mut state = h.state.clone();
    state.cfg.max_tenants_per_user = 1;
    let h2 = Harness {
        app: sotun_server::router(state.clone()),
        state,
        pool: h.pool.clone(),
        owner: h.owner.clone(),
        cfg: h.cfg.clone(),
    };
    let mk = |tag: &str| json!({ "slug": format!("{tag}-{}", common::uniq()), "name": "q" });
    let (s, v) = post(&h2, "/api/v1/tenants", &token, mk("opq1")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "first workspace is within the quota: {v}"
    );
    let (s, v) = post(&h2, "/api/v1/tenants", &token, mk("opq2")).await;
    assert_ne!(s, StatusCode::OK, "operator token is not quota exempt: {v}");
    let (s, v) = post(&h2, "/api/v1/tenants", &sess, mk("opq3")).await;
    assert_eq!(s, StatusCode::OK, "operator session stays exempt: {v}");
}

#[tokio::test]
async fn unpinned_tokens_and_sessions_behave_as_before() {
    let Some(h) = harness!() else { return };
    let a = h.actor("unpa").await;
    let free = unpinned_token(&h, a.user_id).await;
    let sess = session(&h, a.user_id).await;
    for t in [&free, &sess] {
        let (s, _, v) = h
            .send(Method::GET, "/api/v1/tenants", Some(t), &[], None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (s, v) = post(
            &h,
            &format!("/api/v1/t/{}/cap/sotun.me.whoami", a.slug),
            t,
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (s, v) = post(&h, "/api/v1/cap/sotun.system.ping", t, json!({})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
}

#[tokio::test]
async fn the_audit_log_needs_a_workspace_admin_even_when_policy_would_allow() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("adma").await;
    let member = h.member(&owner, "admb", &["member"]).await;
    let (s, v) = h.call(&member, "sotun.audit.list", json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "authz.admin_required", "{v}");
    let (s, v) = h.call(&owner, "sotun.audit.list", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let admin = h.member(&owner, "admc", &["admin"]).await;
    let (s, v) = h.call(&admin, "sotun.audit.list", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn an_invite_can_only_be_accepted_by_the_invited_email() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("inva").await;
    let (a_id, a_email) = new_user(&h, "invb").await;
    let (b_id, _) = new_user(&h, "invc").await;
    let (_, clear) = sotun_tenancy::service::invite(
        &h.pool,
        &owner_principal(&owner),
        &format!("  {}  ", a_email.to_uppercase()),
        vec!["member".into()],
    )
    .await
    .expect("invite");

    let e = sotun_tenancy::service::accept_invite(&h.pool, b_id, &clear)
        .await
        .expect_err("someone else cannot take the invite");
    assert_eq!(e.status, 403);
    assert_eq!(e.code, "tenancy.invite_email_mismatch");
    let (n,): (i64,) = sqlx::query_as(
        "select count(*) from sotun.memberships where tenant_id = $1 and user_id = $2",
    )
    .bind(owner.tenant_id)
    .bind(b_id)
    .fetch_one(&h.owner)
    .await
    .unwrap();
    assert_eq!(n, 0, "the intruder did not become a member");

    // the invite was not consumed: the invitee (case-insensitive match) can still use it
    let t = sotun_tenancy::service::accept_invite(&h.pool, a_id, &clear)
        .await
        .expect("the invitee accepts");
    assert_eq!(t.id, owner.tenant_id);
}

#[tokio::test]
async fn last_used_at_is_written_at_most_every_five_minutes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("lua").await;
    let (_, token) = sotun_auth::service::create_api_token(&h.pool, a.user_id, "lu", None, Some(1))
        .await
        .expect("token");
    let read = || async {
        let (t,): (Option<f64>,) = sqlx::query_as(
            "select extract(epoch from last_used_at)::float8 from sotun.api_tokens where user_id = $1 and name = 'lu'",
        )
        .bind(a.user_id)
        .fetch_one(&h.owner)
        .await
        .unwrap();
        t
    };
    assert!(read().await.is_none(), "a new token was never used");
    sotun_auth::service::resolve_bearer(&h.pool, &token)
        .await
        .expect("first lookup");
    let first = read().await.expect("the first use is recorded");
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    let u = sotun_auth::service::resolve_bearer(&h.pool, &token)
        .await
        .expect("second lookup still authenticates");
    assert_eq!(u.user.id, a.user_id);
    assert_eq!(
        read().await,
        Some(first),
        "no second write within 5 minutes"
    );

    // after the window it is refreshed
    sqlx::query("update sotun.api_tokens set last_used_at = now() - interval '10 minutes' where user_id = $1 and name = 'lu'")
        .bind(a.user_id)
        .execute(&h.owner)
        .await
        .unwrap();
    let stale = read().await.unwrap();
    // The refresh happens on a lookup that reaches the database: a cached credential (D-PERF-4)
    // is served for at most the cache TTL, so empty the cache as its expiry would.
    sotun_auth::cache::invalidate(&h.pool);
    sotun_auth::service::resolve_bearer(&h.pool, &token)
        .await
        .expect("third lookup");
    assert!(read().await.unwrap() > stale, "a stale value is refreshed");
}

#[tokio::test]
async fn a_sessions_last_seen_is_written_at_most_every_five_minutes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("lsa").await;
    let sess = session(&h, a.user_id).await;
    let read = || async {
        let (t,): (f64,) = sqlx::query_as(
            "select extract(epoch from last_seen_at)::float8 from sotun.sessions where user_id = $1 order by created_at desc limit 1",
        )
        .bind(a.user_id)
        .fetch_one(&h.owner)
        .await
        .unwrap();
        t
    };
    sqlx::query(
        "update sotun.sessions set last_seen_at = now() - interval '10 minutes' where user_id = $1",
    )
    .bind(a.user_id)
    .execute(&h.owner)
    .await
    .unwrap();
    let stale = read().await;
    sotun_auth::service::resolve_bearer(&h.pool, &sess)
        .await
        .expect("first lookup");
    let first = read().await;
    assert!(first > stale, "a stale value is refreshed");
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    sotun_auth::service::resolve_bearer(&h.pool, &sess)
        .await
        .expect("second lookup still authenticates");
    assert_eq!(read().await, first, "no second write within 5 minutes");
}

// ---- kernel-level checks (no database): the pin and the admin tier hold whatever door built
// the principal ----

mod kernel_level {
    use serde_json::{Value, json};
    use sotun_kernel::{
        AllowAll, CapabilityDescriptor, CredentialKind, Ctx, Door, Kernel, Manifest, Plugin,
        Principal, Registrar, Tier, handler,
    };
    use uuid::Uuid;

    struct TestPlugin;
    impl Plugin for TestPlugin {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "sotun".into(),
                version: "0".into(),
                title: "test".into(),
                depends_on: vec![],
            }
        }
        fn build(&self, r: &mut Registrar) -> sotun_kernel::Result<()> {
            let ok = || handler(|_: Ctx, _: Value| async move { Ok(json!({ "ok": true })) });
            let schema = || json!({ "type": "object" });
            for id in ["sotun.system.ping", "sotun.me.whoami", "sotun.test.global"] {
                r.capability(
                    CapabilityDescriptor::query(id, "g", schema()).global(),
                    ok(),
                );
            }
            r.capability(
                CapabilityDescriptor::query("sotun.test.tenant", "t", schema()),
                ok(),
            );
            r.capability(
                CapabilityDescriptor::command("sotun.test.admin", "a", Tier::Admin, schema()),
                ok(),
            );
            Ok(())
        }
    }

    fn kernel() -> Kernel {
        Kernel::builder()
            .plugin(TestPlugin)
            .authorizer(AllowAll)
            .build()
            .expect("kernel")
    }

    fn token(pin: Option<Uuid>, tenant: Option<Uuid>, roles: &[&str]) -> Principal {
        Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: tenant,
            roles: roles.iter().map(|r| r.to_string()).collect(),
            pinned_tenant: pin,
            credential: CredentialKind::ApiToken,
            ..Default::default()
        }
    }

    async fn run(
        k: &Kernel,
        p: Principal,
        door: Door,
        id: &str,
    ) -> Result<Value, sotun_kernel::Error> {
        k.execute(Ctx::new(k, p, door), id, json!({})).await
    }

    #[tokio::test]
    async fn a_pinned_token_is_confined_to_its_workspace_in_every_door() {
        let k = kernel();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        for door in [Door::Http, Door::Mcp, Door::Cli] {
            // another workspace
            let e = run(
                &k,
                token(Some(a), Some(b), &["owner"]),
                door,
                "sotun.test.tenant",
            )
            .await
            .expect_err("tenant B");
            assert_eq!(
                (e.status, e.code.as_str()),
                (403, "auth.token_pinned"),
                "{door:?}"
            );
            // no workspace context at all (the `call_global` shape)
            let e = run(&k, token(Some(a), None, &[]), door, "sotun.test.tenant")
                .await
                .expect_err("no tenant");
            assert_eq!(e.code, "auth.token_pinned", "{door:?}");
            // its own workspace works
            run(
                &k,
                token(Some(a), Some(a), &["member"]),
                door,
                "sotun.test.tenant",
            )
            .await
            .expect("own workspace");
        }
    }

    #[tokio::test]
    async fn a_pinned_token_runs_only_the_harmless_global_capabilities() {
        let k = kernel();
        let a = Uuid::new_v4();
        let e = run(
            &k,
            token(Some(a), None, &[]),
            Door::Http,
            "sotun.test.global",
        )
        .await
        .expect_err("global capability");
        assert_eq!((e.status, e.code.as_str()), (403, "auth.token_pinned"));
        for id in ["sotun.system.ping", "sotun.me.whoami"] {
            run(&k, token(Some(a), None, &[]), Door::Http, id)
                .await
                .expect(id);
        }
        // an unpinned token and a system caller keep the global surface
        run(&k, token(None, None, &[]), Door::Http, "sotun.test.global")
            .await
            .expect("unpinned");
        run(&k, Principal::default(), Door::Cli, "sotun.test.global")
            .await
            .expect("system");
    }

    #[tokio::test]
    async fn admin_tier_needs_a_workspace_admin_whatever_the_policy_says() {
        let k = kernel(); // AllowAll stands for a policy that permits everything to everyone
        let t = Uuid::new_v4();
        let e = run(
            &k,
            token(None, Some(t), &["member"]),
            Door::Http,
            "sotun.test.admin",
        )
        .await
        .expect_err("member");
        assert_eq!((e.status, e.code.as_str()), (403, "authz.admin_required"));
        for roles in [["owner"], ["admin"]] {
            run(
                &k,
                token(None, Some(t), &roles),
                Door::Http,
                "sotun.test.admin",
            )
            .await
            .expect("owner/admin");
        }
        let op = Principal {
            operator: true,
            credential: CredentialKind::Session,
            tenant_id: Some(t),
            ..Default::default()
        };
        run(&k, op, Door::Http, "sotun.test.admin")
            .await
            .expect("operator session");
    }

    #[test]
    fn principal_defaults_are_the_system_credential() {
        let p = Principal::default();
        assert_eq!(p.credential, CredentialKind::System);
        assert!(p.pinned_tenant.is_none() && !p.is_session());
    }
}

#[tokio::test]
async fn whoami_reports_the_pin_and_the_credential_kind() {
    let Some(h) = harness!() else { return };
    let a = h.actor("who").await;
    let (_, op_email) = (a.user_id, a.email.clone());
    sotun_auth::service::set_operator(&h.pool, &op_email, true)
        .await
        .expect("operator");
    let sess = session(&h, a.user_id).await;
    let (s, v) = post(&h, "/api/v1/cap/sotun.me.whoami", &a.token, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned_tenant"], json!(a.tenant_id), "{v}");
    assert_eq!(v["credential"], "api_token", "{v}");
    assert_eq!(
        v["operator"], false,
        "a pinned operator token is not an operator: {v}"
    );
    let (s, v) = post(&h, "/api/v1/cap/sotun.me.whoami", &sess, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["credential"], "session", "{v}");
    assert_eq!(v["operator"], true, "{v}");
    assert!(v["pinned_tenant"].is_null(), "{v}");
}
