//! Tenant isolation: tenant A must not read or write tenant B through REST, MCP or raw SQL as the
//! runtime role. These are the tests that matter most.
mod common;

use axum::http::{Method, StatusCode};
use common::{Harness, uniq};
use serde_json::{Value, json};
use sqlx::Row;

/// Test-only dynamic SQL (identifiers come from our own `names::q`).
macro_rules! sql {
    ($($t:tt)*) => {
        sqlx::AssertSqlSafe(format!($($t)*))
    };
}

async fn two(h: &Harness) -> (common::Actor, common::Actor, Value, Value) {
    let a = h.actor("isoa").await;
    let b = h.actor("isob").await;
    let ca = h.customer(&a, "alice-co").await;
    let cb = h.customer(&b, "bob-co").await;
    (a, b, ca, cb)
}

#[tokio::test]
async fn rest_lists_and_reads_only_the_callers_workspace() {
    let Some(h) = harness!() else { return };
    let (a, b, ca, cb) = two(&h).await;
    let (_, list) = h.get(&a, &Harness::url(&a, "shop/customer")).await;
    let ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![ca["id"].as_str().unwrap()]);
    // B's record id used inside A's workspace does not exist there
    let (s, _) = h
        .get(
            &a,
            &Harness::url(&a, &format!("shop/customer/{}", cb["id"].as_str().unwrap())),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // and A's token cannot even enter B's workspace
    for path in ["shop/customer", "meta"] {
        let (s, v) = h.get(&a, &Harness::url(&b, path)).await;
        assert!(
            s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
            "{path}: {s} {v}"
        );
    }
    let (s, _) = h
        .get(
            &a,
            &Harness::url(&b, &format!("shop/customer/{}", cb["id"].as_str().unwrap())),
        )
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
}

#[tokio::test]
async fn rest_writes_cannot_cross_into_another_workspace() {
    let Some(h) = harness!() else { return };
    let (a, b, _, cb) = two(&h).await;
    let bid = cb["id"].as_str().unwrap();
    // update / delete B's record through A's own workspace path: not found
    let (s, _) = h
        .patch(&a, "customer", bid, 1, json!({ "name": "pwned" }))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = h
        .send(
            Method::DELETE,
            &Harness::url(&a, &format!("shop/customer/{bid}")),
            Some(&a.token),
            &[("if-match", "\"1\"")],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // update / create through B's workspace path with A's token: refused
    let (s, _, _) = h
        .send(
            Method::PATCH,
            &Harness::url(&b, &format!("shop/customer/{bid}")),
            Some(&a.token),
            &[("if-match", "\"1\"")],
            Some(json!({ "name": "pwned" })),
        )
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    let (s, _, _) = h
        .send(
            Method::POST,
            &Harness::url(&b, "shop/customer"),
            Some(&a.token),
            &[],
            Some(json!({ "name": "planted" })),
        )
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    let (s, _, _) = h
        .send(
            Method::POST,
            &Harness::url(&b, "cap/shop.customer.create"),
            Some(&a.token),
            &[],
            Some(json!({ "name": "planted" })),
        )
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    // B's data is untouched
    let (_, now) = h
        .get(&b, &Harness::url(&b, &format!("shop/customer/{bid}")))
        .await;
    assert_eq!(now["name"], "bob-co");
    assert_eq!(now["version"], 1);
    let (_, list) = h.get(&b, &Harness::url(&b, "shop/customer")).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_reference_to_another_workspaces_record_is_refused() {
    let Some(h) = harness!() else { return };
    let (a, _b, _, cb) = two(&h).await;
    let (s, v) = h
        .create(
            &a,
            "order",
            json!({ "number": format!("X-{}", uniq()), "customer": cb["id"] }),
        )
        .await;
    assert!(
        s.is_client_error(),
        "an order in A must not point at B's customer: {s} {v}"
    );
}

#[tokio::test]
async fn a_token_pinned_to_one_workspace_cannot_be_used_for_another() {
    let Some(h) = harness!() else { return };
    // the same user owns two workspaces, the token is pinned to the first
    let a = h.actor("pin").await;
    let slug2 = format!("pin2-{}", uniq());
    let t2 = sotun_tenancy::service::create_tenant(&h.pool, a.user_id, &slug2, "second", 0)
        .await
        .unwrap();
    let second = common::Actor {
        tenant_id: t2.id,
        slug: slug2,
        ..a.clone()
    };
    let (s, v) = h.get(&a, &Harness::url(&second, "shop/customer")).await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND || s == StatusCode::UNAUTHORIZED,
        "{s} {v}"
    );
}

#[tokio::test]
async fn mcp_is_scoped_to_the_callers_workspace() {
    let Some(h) = harness!() else { return };
    let (a, b, ca, cb) = two(&h).await;
    let call = |name: &str, args: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let (s, r) = h
        .mcp(&a.slug, &a.token, call("shop__customer__list", json!({})))
        .await;
    assert_eq!(s, StatusCode::OK);
    let text = r.unwrap().to_string();
    assert!(text.contains(ca["id"].as_str().unwrap()), "{text}");
    assert!(
        !text.contains(cb["id"].as_str().unwrap()),
        "B's record leaked through MCP: {text}"
    );
    // B's record by id through A's workspace: an error result, not the record
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            call("shop__customer__get", json!({ "id": cb["id"] })),
        )
        .await;
    let r = r.unwrap();
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(!r.to_string().contains("bob-co"), "{r}");
    // A's token against B's MCP endpoint is refused
    let (s, r) = h
        .mcp(&b.slug, &a.token, call("shop__customer__list", json!({})))
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND || s == StatusCode::UNAUTHORIZED,
        "{s} {r:?}"
    );
    assert!(!format!("{r:?}").contains("bob-co"));
    // writes through MCP stay in the caller's workspace
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            call(
                "shop__customer__create",
                json!({ "fields": { "name": "mcp-made" } }),
            ),
        )
        .await;
    let r = r.unwrap();
    assert_ne!(r["result"]["isError"], true, "{r}");
    let (_, list) = h.get(&b, &Harness::url(&b, "shop/customer")).await;
    assert!(!list.to_string().contains("mcp-made"));
}

#[tokio::test]
async fn the_runtime_role_sees_nothing_without_a_tenant_and_only_its_own_with_one() {
    let Some(h) = harness!() else { return };
    let (a, b, ca, cb) = two(&h).await;
    let table = format!(
        "{}.shop_customer",
        sotun_store::names::q(&sotun_store::names::schema_name(a.tenant_id))
    );
    let table_b = format!(
        "{}.shop_customer",
        sotun_store::names::q(&sotun_store::names::schema_name(b.tenant_id))
    );

    // 1. no tenant set: row level security hides every row (even from a plain select *)
    let n: i64 = sqlx::query_scalar(sql!("select count(*) from {table}"))
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "sotun_app with no tenant set must see no rows");

    // 2. tenant A set: A's rows only, and B's table is empty for A
    let mut tx = h.pool.begin().await.unwrap();
    sqlx::query("select set_config('sotun.tenant_id', $1, true)")
        .bind(a.tenant_id.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let ids: Vec<String> = sqlx::query(sql!("select id::text from {table}"))
        .fetch_all(&mut *tx)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(ids, vec![ca["id"].as_str().unwrap().to_string()]);
    let n: i64 = sqlx::query_scalar(sql!("select count(*) from {table_b}"))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(n, 0, "B's table, read with A's tenant set");
    // 3. cannot update or delete B's row by id
    let upd = sqlx::query(sql!(
        "update {table_b} set name = 'pwned' where id = $1::uuid"
    ))
    .bind(cb["id"].as_str().unwrap())
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(upd.rows_affected(), 0);
    let del = sqlx::query(sql!("delete from {table_b} where id = $1::uuid"))
        .bind(cb["id"].as_str().unwrap())
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(del.rows_affected(), 0);
    // 4. cannot insert a row that claims to belong to B
    let ins = sqlx::query(sql!(
        "insert into {table} (tenant_id, name) values ($1, 'planted')"
    ))
    .bind(b.tenant_id)
    .execute(&mut *tx)
    .await;
    assert!(
        ins.is_err(),
        "the with-check policy must refuse a row of another tenant"
    );
    tx.rollback().await.unwrap();

    // 5. the platform tables are isolated the same way
    let n: i64 = sqlx::query_scalar("select count(*) from sotun.memberships")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(
        n, 0,
        "memberships are invisible without a user or tenant scope"
    );
    let mut tx = h.pool.begin().await.unwrap();
    sqlx::query("select set_config('sotun.tenant_id', $1, true)")
        .bind(a.tenant_id.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let tids: Vec<uuid::Uuid> =
        sqlx::query_scalar("select distinct tenant_id from sotun.memberships")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert!(tids.iter().all(|t| *t == a.tenant_id), "{tids:?}");
    tx.rollback().await.unwrap();

    // B's data is intact
    let (_, now) = h
        .get(
            &b,
            &Harness::url(&b, &format!("shop/customer/{}", cb["id"].as_str().unwrap())),
        )
        .await;
    assert_eq!(now["name"], "bob-co");
}

#[tokio::test]
async fn the_runtime_role_cannot_change_the_schema_or_bypass_rls() {
    let Some(h) = harness!() else { return };
    let a = h.actor("ddl").await;
    h.customer(&a, "x").await;
    let schema = sotun_store::names::schema_name(a.tenant_id);
    let t = format!("{}.shop_customer", sotun_store::names::q(&schema));
    assert!(
        sqlx::query(sql!("drop table {t}"))
            .execute(&h.pool)
            .await
            .is_err(),
        "sotun_app must not drop tables"
    );
    assert!(
        sqlx::query(sql!("alter table {t} disable row level security"))
            .execute(&h.pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query(sql!("truncate {t}"))
            .execute(&h.pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("set role sotun_owner")
            .execute(&h.pool)
            .await
            .is_err(),
        "no role switch to the owner"
    );
    let sup: bool = sqlx::query_scalar(
        "select rolsuper or rolbypassrls from pg_roles where rolname = current_user",
    )
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(!sup, "the runtime role is neither superuser nor BYPASSRLS");
}
