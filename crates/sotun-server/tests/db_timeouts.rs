//! SEC-7: every pool made by `sotun_db::connect` carries the session timeouts, not only the
//! store's own transactions (a stuck query from any caller must not hold a connection forever).
use sqlx::Row;

/// A DB test that cannot reach its database fails instead of skipping when the run asked for the
/// database (`SOTUN_REQUIRE_DB=1`, set by `tools/test_db.sh`) or runs in CI (TES-1).
fn db_required() -> bool {
    std::env::var("SOTUN_REQUIRE_DB").is_ok_and(|v| v == "1") || std::env::var_os("CI").is_some()
}

fn skip(msg: &str) {
    assert!(
        !db_required(),
        "database required (SOTUN_REQUIRE_DB=1 or CI) but {msg}"
    );
    eprintln!("SKIPPED db_timeouts: {msg}");
}

fn url() -> Option<String> {
    let u = std::env::var("SOTUN_TEST_DATABASE_URL").ok();
    if u.is_none() {
        skip("SOTUN_TEST_DATABASE_URL is not set");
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
        skip("SOTUN_TEST_OWNER_DATABASE_URL is not set");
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

/// SEC-7: a migration may wait longer than the pool's short `lock_timeout` (another instance
/// holding its table or the migrator's advisory lock); `migrate_with` must widen it, then put it back.
#[tokio::test]
async fn migrate_waits_for_a_lock_longer_than_the_pool_lock_timeout() {
    let Ok(owner) = std::env::var("SOTUN_TEST_OWNER_DATABASE_URL") else {
        skip("SOTUN_TEST_OWNER_DATABASE_URL is not set");
        return;
    };
    const VERSION: i64 = 9_000_000_001;
    let t = sotun_db::DbTimeouts {
        lock: "300ms".into(),
        ..Default::default()
    };
    let pool = sotun_db::connect_with(&owner, 1, &t).await.unwrap();
    let other = sotun_db::connect(&owner, 2).await.unwrap();
    sqlx::query("create table if not exists sotun_lock_probe (id int)")
        .execute(&other)
        .await
        .unwrap();
    let dir = std::env::temp_dir().join(format!("sotun-migrate-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{VERSION}_lock_probe.sql")),
        "lock table sotun_lock_probe in access exclusive mode;",
    )
    .unwrap();
    let mut m = sqlx::migrate::Migrator::new(dir.as_path()).await.unwrap();
    m.set_ignore_missing(true);
    // its own history table: tests run in parallel processes (nextest), and a stray version in
    // `_sqlx_migrations` would break the real migrator of a test starting meanwhile
    m.dangerous_set_table_name("_sqlx_migrations_lock_probe");

    // another session holds the table for 1.2 s: longer than the 300 ms pool timeout
    let holder = {
        let other = other.clone();
        tokio::spawn(async move {
            let mut tx = other.begin().await.unwrap();
            sqlx::query("lock table sotun_lock_probe in access exclusive mode")
                .execute(&mut *tx)
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            tx.commit().await.unwrap();
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let res = sotun_db::migrate_with(&pool, &m).await;
    holder.await.unwrap();
    // leave the shared test database as found
    sqlx::query("drop table if exists _sqlx_migrations_lock_probe")
        .execute(&other)
        .await
        .unwrap();
    sqlx::query("drop table if exists sotun_lock_probe")
        .execute(&other)
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    res.expect("the migration must wait for the lock, not give up after the pool's 300ms");
    assert_eq!(show(&pool, "lock_timeout").await, "300ms", "restored");
}
