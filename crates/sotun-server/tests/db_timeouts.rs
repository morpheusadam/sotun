//! SEC-7: every pool made by `sotun_db::connect` carries the session timeouts, not only the
//! store's own transactions (a stuck query from any caller must not hold a connection forever).
use sqlx::Row;

fn url() -> Option<String> {
    let u = std::env::var("SOTUN_TEST_DATABASE_URL").ok();
    if u.is_none() {
        eprintln!("SKIPPED db_timeouts: SOTUN_TEST_DATABASE_URL is not set");
    }
    u
}

async fn show(pool: &sqlx::PgPool, name: &str) -> String {
    // `begin_scoped`, not the store's `begin`: nothing here sets a timeout on the transaction.
    let mut tx = sotun_db::begin_scoped(pool, None, None).await.unwrap();
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("show {name}")))
        .fetch_one(tx.conn())
        .await
        .unwrap();
    row.get::<String, _>(0)
}

#[tokio::test]
async fn connect_sets_session_timeouts() {
    let Some(url) = url() else { return };
    let pool = sotun_db::connect(&url, 2).await.unwrap();
    assert_eq!(show(&pool, "statement_timeout").await, "15s");
    assert_eq!(show(&pool, "lock_timeout").await, "5s");
    assert_eq!(
        show(&pool, "idle_in_transaction_session_timeout").await,
        "30s"
    );
}

#[tokio::test]
async fn a_slow_statement_is_cancelled_by_the_pool_timeout() {
    let Some(url) = url() else { return };
    let t = sotun_db::DbTimeouts {
        statement: "200ms".into(),
        ..Default::default()
    };
    let pool = sotun_db::connect_with(&url, 2, &t).await.unwrap();
    let err = sqlx::query("select pg_sleep(2)")
        .execute(&pool)
        .await
        .expect_err("pg_sleep(2) must be cancelled at 200ms");
    let code = err
        .as_database_error()
        .and_then(|e| e.code().map(|c| c.to_string()));
    assert_eq!(
        code.as_deref(),
        Some("57014"),
        "query_canceled expected: {err}"
    );
}

#[tokio::test]
async fn migrate_does_not_leak_its_zero_timeout_into_the_pool() {
    let Ok(owner) = std::env::var("SOTUN_TEST_OWNER_DATABASE_URL") else {
        eprintln!("SKIPPED db_timeouts: SOTUN_TEST_OWNER_DATABASE_URL is not set");
        return;
    };
    let t = sotun_db::DbTimeouts {
        statement: "200ms".into(),
        ..Default::default()
    };
    // one connection: the migration and the later `show` use the same session
    let pool = sotun_db::connect_with(&owner, 1, &t).await.unwrap();
    // an empty migrator: the shared test database may carry migrations of newer branches
    let mut m = sqlx::migrate::Migrator::DEFAULT;
    m.set_ignore_missing(true);
    sotun_db::migrate_with(&pool, &m).await.unwrap();
    assert_eq!(show(&pool, "statement_timeout").await, "200ms");
}
