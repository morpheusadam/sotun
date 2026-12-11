//! Needs a PostgreSQL database in `SOTUN_TEST_OWNER_DATABASE_URL`; skips without it.

use sqlx::Connection;

#[tokio::test]
async fn exports_every_table_with_exact_numbers() {
    let Ok(url) = std::env::var("SOTUN_TEST_OWNER_DATABASE_URL") else {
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

/// Cycles, self references, exact numbers, overrides and refusal of a foreign file.
#[tokio::test]
async fn restores_what_was_exported() {
    let Ok(url) = std::env::var("SOTUN_TEST_OWNER_DATABASE_URL") else {
        return;
    };
    let mut c = sqlx::PgConnection::connect(&url).await.expect("connect");
    let s = "sotun_restore_test";
    for sql in [
        "drop schema if exists sotun_restore_test cascade",
        "create schema sotun_restore_test",
        "create table sotun_restore_test.parent (id int primary key, up int, fav int, tenant text, amount numeric)",
        "create table sotun_restore_test.child (id int primary key, parent int not null references sotun_restore_test.parent (id) on delete restrict)",
        "alter table sotun_restore_test.parent add foreign key (up) references sotun_restore_test.parent (id) on delete restrict",
        "alter table sotun_restore_test.parent add foreign key (fav) references sotun_restore_test.child (id) on delete restrict",
        "insert into sotun_restore_test.parent values (2, null, null, 'a', 12345678901234567890.123), (1, 2, null, 'a', 1)",
        "insert into sotun_restore_test.child values (7, 1)",
        "update sotun_restore_test.parent set fav = 7 where id = 2",
    ] {
        sqlx::query(sql).execute(&mut c).await.expect(sql);
    }
    let backup = sotun_backup::export_schema(&mut c, s)
        .await
        .expect("export");
    for sql in [
        "update sotun_restore_test.parent set amount = 0",
        "insert into sotun_restore_test.child values (8, 2)",
    ] {
        sqlx::query(sql).execute(&mut c).await.expect(sql);
    }
    let over = serde_json::json!({ "tenant": "b" });
    let done = sotun_backup::import_schema(&mut c, s, &backup.ndjson, &over)
        .await
        .expect("restore");
    assert_eq!((done.tables, done.rows), (2, 3));
    let again = sotun_backup::export_schema(&mut c, s)
        .await
        .expect("export");
    let wanted = backup
        .ndjson
        .replace("\"tenant\": \"a\"", "\"tenant\": \"b\"");
    assert_eq!(sorted(&again.ndjson), sorted(&wanted));

    for bad in [
        "nonsense",
        "{\"format\":\"sotun-backup/1\",\"tables\":[\"x\"]}\n{\"table\":\"x\",\"row\":{}}\n",
    ] {
        let err = sotun_backup::import_schema(&mut c, s, bad, &over).await;
        assert!(
            matches!(err, Err(sotun_backup::RestoreError::Invalid(_))),
            "{bad}"
        );
    }
    sqlx::query("drop schema sotun_restore_test cascade")
        .execute(&mut c)
        .await
        .expect("drop");
}

fn sorted(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    lines
}
