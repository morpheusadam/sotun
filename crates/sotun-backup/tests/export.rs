//! Needs a PostgreSQL database in `SOTUN_TEST_DATABASE_URL`; skips without it.

use sqlx::Connection;

#[tokio::test]
async fn exports_every_table_with_exact_numbers() {
    let Ok(url) = std::env::var("SOTUN_TEST_DATABASE_URL") else {
        return;
    };
    let mut c = sqlx::PgConnection::connect(&url).await.expect("connect");
    for sql in [
        "drop schema if exists sotun_backup_test cascade",
        "create schema sotun_backup_test",
        "create table sotun_backup_test.b_item (name text, amount numeric)",
        "create table sotun_backup_test.a_empty (id int)",
        "insert into sotun_backup_test.b_item values ('x \"y\"', 12345678901234567890.123)",
    ] {
        sqlx::query(sql).execute(&mut c).await.expect(sql);
    }
    let b = sotun_backup::export_schema(&mut c, "sotun_backup_test")
        .await
        .expect("export");
    sqlx::query("drop schema sotun_backup_test cascade")
        .execute(&mut c)
        .await
        .expect("drop");
    assert_eq!((b.tables, b.rows), (2, 1));
    let mut lines = b.ndjson.lines();
    assert!(lines.next().is_some_and(|h| h.contains("sotun-backup/1")));
    let row = lines.next().expect("row");
    assert!(row.contains("12345678901234567890.123"), "{row}");
    serde_json::from_str::<serde_json::Value>(row).expect("valid json");
}
