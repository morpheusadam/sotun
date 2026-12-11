//! The SQLite edition of the record store. No external database: every test opens its own
//! in-memory database or a temp file. The scenarios mirror what the Postgres store promises
//! (same record shape, same error codes), plus what is special here: the tenant column that
//! replaces row-level security, exact decimal order, and table-rebuild migrations.
mod common;

use serde_json::{Value, json};
use sotun_model::{Bucket, MeasureOp};
use sotun_store::{
    Access, AggregateSpec, GroupSpec, MeasureSpec, ModelRef, Query, Record, RecordStore,
    SqliteStore,
};
use sotun_types::{Door, Principal};
use uuid::Uuid;

fn rec(v: Value) -> Record {
    v.as_object().expect("object").clone()
}

fn who(tenant: Uuid) -> Principal {
    Principal {
        user_id: Some(Uuid::now_v7()),
        tenant_id: Some(tenant),
        roles: vec!["owner".into()],
        operator: false,
        ..Default::default()
    }
}

fn acc() -> Access {
    Access::new(Door::Internal)
}

/// The engine writes stored computed fields (`total`, `due_on`) and workflow state itself; the
/// store only keeps what it is handed, like the Postgres store.
fn engine() -> Access {
    Access {
        engine_fields: vec!["total".into(), "due_on".into(), "status".into()],
        ..acc()
    }
}

fn customer() -> ModelRef {
    ModelRef::new("shop", "customer")
}
fn order() -> ModelRef {
    ModelRef::new("shop", "order")
}
fn tag() -> ModelRef {
    ModelRef::new("shop", "tag")
}

async fn mem() -> SqliteStore {
    SqliteStore::open("sqlite::memory:", vec![common::shop()])
        .await
        .expect("open memory db")
}

fn s<'a>(r: &'a Record, k: &str) -> &'a str {
    r.get(k)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{k} missing in {r:?}"))
}

fn id_of(r: &Record) -> Uuid {
    s(r, "id").parse().unwrap()
}

fn version(r: &Record) -> i64 {
    r["version"].as_i64().unwrap()
}

async fn new_customer(st: &SqliteStore, p: &Principal, name: &str) -> Record {
    st.create(p, &customer(), &rec(json!({ "name": name })), &acc())
        .await
        .unwrap()
}

async fn new_order(
    st: &SqliteStore,
    p: &Principal,
    number: &str,
    cust: &Record,
    extra: Value,
) -> Record {
    let mut v = rec(json!({ "number": number, "customer": s(cust, "id") }));
    v.extend(rec(extra));
    st.create(p, &order(), &v, &acc()).await.unwrap()
}

#[test]
fn url_detection() {
    assert!(SqliteStore::is_sqlite_url("sqlite://data/app.db"));
    assert!(SqliteStore::is_sqlite_url("sqlite::memory:"));
    assert!(SqliteStore::is_sqlite_url("sqlite:app.db"));
    assert!(!SqliteStore::is_sqlite_url("postgres://u@h/db"));
}

#[tokio::test]
async fn open_rejects_an_empty_path() {
    let e = SqliteStore::open("sqlite://", vec![common::shop()])
        .await
        .err()
        .expect("must fail");
    assert_eq!(e.status, 400, "{e:?}");
}

#[tokio::test]
async fn crud_roundtrip_with_computed_fields() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Ada").await;
    assert_eq!(s(&c, "name"), "Ada");
    assert_eq!(version(&c), 1);
    assert_eq!(s(&c, "tenant_id"), p.tenant_id.unwrap().to_string());
    assert_eq!(c["vip"], json!(false));

    let o = st
        .create(
            &p,
            &order(),
            &rec(json!({
                "number": "A-1", "customer": s(&c, "id"), "subtotal": "100.00", "tax_rate": "20",
                "placed_on": "2026-01-10", "total": "120.00", "due_on": "2026-02-09"
            })),
            &engine(),
        )
        .await
        .unwrap();
    assert_eq!(s(&o, "total"), "120.00");
    assert_eq!(s(&o, "due_on"), "2026-02-09");
    assert!(
        !o.contains_key("label"),
        "virtual computed fields are the engine's job"
    );
    assert_eq!(s(&o, "status"), "draft");

    // Without the engine's say-so a caller cannot write a computed field.
    let e = st
        .update(
            &p,
            &order(),
            id_of(&o),
            version(&o),
            &rec(json!({ "total": "1.00" })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert!(e.status == 403 || e.status == 422, "{e:?}");

    let got = st.get(&p, &order(), id_of(&o), &acc()).await.unwrap();
    assert_eq!(got, o);

    let o2 = st
        .update(
            &p,
            &order(),
            id_of(&o),
            version(&o),
            &rec(json!({ "subtotal": "10.10", "total": "12.12" })),
            &engine(),
        )
        .await
        .unwrap();
    assert_eq!(version(&o2), 2);
    assert_eq!(s(&o2, "total"), "12.12");

    // The stale version is refused.
    let e = st
        .update(
            &p,
            &order(),
            id_of(&o),
            version(&o),
            &rec(json!({ "note": "x" })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.code.as_str()),
        (412, "record.version_conflict")
    );

    // An empty patch is not a write.
    let e = st
        .update(
            &p,
            &order(),
            id_of(&o),
            version(&o2),
            &rec(json!({})),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "validation.empty");

    let e = st
        .get(&p, &order(), Uuid::now_v7(), &acc())
        .await
        .unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (404, "record.not_found"));
}

#[tokio::test]
async fn archive_and_restore() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Bo").await;
    let gone = st
        .delete(&p, &customer(), id_of(&c), version(&c), &acc())
        .await
        .unwrap();
    assert_eq!(s(&gone, "id"), s(&c, "id"));

    let listed = st
        .list(&p, &customer(), &Query::default(), &acc())
        .await
        .unwrap();
    assert!(listed.items.is_empty(), "archived rows are hidden");
    let all = st
        .list(
            &p,
            &customer(),
            &Query {
                include_archived: true,
                ..Default::default()
            },
            &acc(),
        )
        .await
        .unwrap();
    assert_eq!(all.items.len(), 1);
    assert!(all.items[0]["archived_at"].is_string());

    let e = st
        .update(
            &p,
            &customer(),
            id_of(&c),
            2,
            &rec(json!({ "name": "x" })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (409, "record.archived"));

    let back = st
        .restore(&p, &customer(), id_of(&c), &acc())
        .await
        .unwrap();
    assert!(back["archived_at"].is_null());
    let e = st
        .restore(&p, &customer(), id_of(&c), &acc())
        .await
        .unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (409, "record.not_archived"));
}

#[tokio::test]
async fn model_without_archive_is_deleted_for_good() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let t = st
        .create(&p, &tag(), &rec(json!({ "name": "red" })), &acc())
        .await
        .unwrap();
    st.delete(&p, &tag(), id_of(&t), version(&t), &acc())
        .await
        .unwrap();
    let e = st.get(&p, &tag(), id_of(&t), &acc()).await.unwrap_err();
    assert_eq!(e.code, "record.not_found");
    let e = st.restore(&p, &tag(), id_of(&t), &acc()).await.unwrap_err();
    assert_eq!(e.code, "model.not_archivable");
}

#[tokio::test]
async fn unique_values_name_the_field() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Cy").await;
    new_order(&st, &p, "U-1", &c, json!({})).await;
    let e = st
        .create(
            &p,
            &order(),
            &rec(json!({ "number": "U-1", "customer": s(&c, "id") })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (409, "conflict.duplicate"));
    let named = format!("{e:?}");
    assert!(named.contains("number"), "the field is named: {named}");
    assert!(
        !named.contains("tenant_id"),
        "the tenant column is not: {named}"
    );

    // Another tenant may reuse the value.
    let other = who(Uuid::now_v7());
    let c2 = new_customer(&st, &other, "Di").await;
    new_order(&st, &other, "U-1", &c2, json!({})).await;
}

#[tokio::test]
async fn tenants_are_isolated() {
    let st = mem().await;
    let (a, b) = (who(Uuid::now_v7()), who(Uuid::now_v7()));
    let ca = new_customer(&st, &a, "Only A").await;
    new_customer(&st, &b, "Only B").await;

    let la = st
        .list(&a, &customer(), &Query::default(), &acc())
        .await
        .unwrap();
    let lb = st
        .list(&b, &customer(), &Query::default(), &acc())
        .await
        .unwrap();
    assert_eq!(la.items.len(), 1);
    assert_eq!(lb.items.len(), 1);
    assert_eq!(s(&lb.items[0], "name"), "Only B");

    // B can neither read, change, delete nor restore A's row.
    let e = st
        .get(&b, &customer(), id_of(&ca), &acc())
        .await
        .unwrap_err();
    assert_eq!(e.code, "record.not_found");
    let e = st
        .update(
            &b,
            &customer(),
            id_of(&ca),
            1,
            &rec(json!({ "name": "x" })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "record.not_found");
    let e = st
        .delete(&b, &customer(), id_of(&ca), 1, &acc())
        .await
        .unwrap_err();
    assert_eq!(e.code, "record.not_found");

    // A reference to another tenant's row is refused like a missing one.
    let e = st
        .create(
            &b,
            &order(),
            &rec(json!({ "number": "X-1", "customer": s(&ca, "id") })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (409, "conflict.reference"));

    // A principal without a tenant gets nothing.
    let e = st
        .list(
            &Principal::anonymous(),
            &customer(),
            &Query::default(),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "tenant.required");

    let mut seen = st.tenants().await.unwrap();
    seen.sort();
    let mut want = vec![a.tenant_id.unwrap(), b.tenant_id.unwrap()];
    want.sort();
    assert_eq!(seen, want);
}

#[tokio::test]
async fn decimals_sort_and_compare_exactly() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Eve").await;
    // As text "9.99" > "100.00" and "1000.00" < "20.50": a numeric order must not do that.
    for (n, v) in [
        ("D-1", "9.99"),
        ("D-2", "100.00"),
        ("D-3", "20.50"),
        ("D-4", "1000.00"),
        ("D-5", "0.10"),
    ] {
        new_order(&st, &p, n, &c, json!({ "subtotal": v })).await;
    }
    let q = Query {
        sort: vec!["subtotal".into()],
        ..Default::default()
    };
    let asc = st.list(&p, &order(), &q, &acc()).await.unwrap();
    let got: Vec<&str> = asc.items.iter().map(|r| s(r, "subtotal")).collect();
    assert_eq!(got, ["0.10", "9.99", "20.50", "100.00", "1000.00"]);

    let q = Query {
        filter: Some(
            sotun_model::Filter::from_value(&json!({ "subtotal": { "gt": "20.5" } })).unwrap(),
        ),
        sort: vec!["-subtotal".into()],
        ..Default::default()
    };
    let r = st.list(&p, &order(), &q, &acc()).await.unwrap();
    let got: Vec<&str> = r.items.iter().map(|r| s(r, "number")).collect();
    assert_eq!(got, ["D-4", "D-2"]);
}

#[tokio::test]
async fn cursor_paging_with_nulls_visits_every_row_once() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Fay").await;
    // Two rows share a date and two have none: the cursor has to break ties and handle nulls.
    for (n, d) in [
        ("P-1", Some("2026-03-01")),
        ("P-2", Some("2026-03-01")),
        ("P-3", None),
        ("P-4", Some("2026-01-15")),
        ("P-5", None),
    ] {
        let extra = match d {
            Some(d) => json!({ "placed_on": d }),
            None => json!({}),
        };
        new_order(&st, &p, n, &c, extra).await;
    }
    for sort in [vec!["placed_on"], vec!["-placed_on"]] {
        let mut seen = vec![];
        let mut cursor = None;
        loop {
            let q = Query {
                sort: sort.iter().map(|x| x.to_string()).collect(),
                limit: Some(2),
                cursor: cursor.clone(),
                ..Default::default()
            };
            let page = st.list(&p, &order(), &q, &acc()).await.unwrap();
            seen.extend(page.items.iter().map(|r| s(r, "number").to_string()));
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
            assert!(seen.len() <= 5, "paging must end");
        }
        let mut sorted = seen.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 5, "{sort:?}: every row once, got {seen:?}");
    }

    // A cursor from another sort is refused.
    let q = Query {
        sort: vec!["number".into()],
        limit: Some(1),
        ..Default::default()
    };
    let first = st.list(&p, &order(), &q, &acc()).await.unwrap();
    let q2 = Query {
        sort: vec!["-number".into()],
        limit: Some(1),
        cursor: first.next_cursor,
        ..Default::default()
    };
    let e = st.list(&p, &order(), &q2, &acc()).await.unwrap_err();
    assert_eq!(e.status, 400, "{e:?}");
}

#[tokio::test]
async fn filters_and_scope() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Gus").await;
    new_order(&st, &p, "F-1", &c, json!({ "note": "Rush job" })).await;
    new_order(&st, &p, "F-2", &c, json!({ "note": "later" })).await;
    new_order(&st, &p, "G-3", &c, json!({})).await;
    let f = |v: Value| Query {
        filter: Some(sotun_model::Filter::from_value(&v).unwrap()),
        ..Default::default()
    };
    let n = |page: sotun_store::Page| page.items.len();
    assert_eq!(
        n(st.list(
            &p,
            &order(),
            &f(json!({ "number": { "ilike": "f-%" } })),
            &acc()
        )
        .await
        .unwrap()),
        2
    );
    assert_eq!(
        n(st.list(&p, &order(), &f(json!({ "note": null })), &acc())
            .await
            .unwrap()),
        1
    );
    assert_eq!(
        n(st.list(
            &p,
            &order(),
            &f(json!({ "note": { "ilike": "%RUSH%" } })),
            &acc()
        )
        .await
        .unwrap()),
        1
    );
    assert_eq!(
        n(st.list(
            &p,
            &order(),
            &f(json!({ "or": [{ "number": "F-1" }, { "number": "G-3" }] })),
            &acc()
        )
        .await
        .unwrap()),
        2
    );
    assert_eq!(
        n(st.list(
            &p,
            &order(),
            &f(json!({ "number": { "in": ["F-1", "nope"] } })),
            &acc()
        )
        .await
        .unwrap()),
        1
    );

    // A row scope from the policies is ANDed in: one row is visible, and only that one.
    let scoped = Access {
        scope: Some(sotun_model::Filter::from_value(&json!({ "number": "F-2" })).unwrap()),
        ..acc()
    };
    let l = st
        .list(&p, &order(), &Query::default(), &scoped)
        .await
        .unwrap();
    assert_eq!(l.items.len(), 1);
    let hidden = id_of(
        &st.list(&p, &order(), &f(json!({ "number": "F-1" })), &acc())
            .await
            .unwrap()
            .items[0],
    );
    let e = st.get(&p, &order(), hidden, &scoped).await.unwrap_err();
    assert_eq!(e.code, "record.not_found");

    // An unknown field is a clean 4xx, never SQL.
    let e = st
        .list(&p, &order(), &f(json!({ "numbr": "F-1" })), &acc())
        .await
        .unwrap_err();
    assert!(e.status == 400 || e.status == 422, "{e:?}");
}

#[tokio::test]
async fn field_allow_lists_and_hidden_secrets() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = st
        .create(
            &p,
            &customer(),
            &rec(json!({ "name": "Hal", "secret_note": "s3" })),
            &acc(),
        )
        .await
        .unwrap();
    let narrow = Access {
        read: Some(vec!["name".into()]),
        write: Some(vec!["name".into()]),
        ..acc()
    };
    let got = st.get(&p, &customer(), id_of(&c), &narrow).await.unwrap();
    assert!(got.contains_key("name"));
    assert!(!got.contains_key("secret_note"), "{got:?}");
    let e = st
        .update(
            &p,
            &customer(),
            id_of(&c),
            1,
            &rec(json!({ "secret_note": "x" })),
            &narrow,
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 403, "{e:?}");
}

#[tokio::test]
async fn reports_group_and_total_exactly() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Ivy").await;
    let mk =
        |n: &'static str, sub: &'static str, tax: Option<&'static str>, total: &'static str| {
            let mut v =
                json!({ "number": n, "customer": s(&c, "id"), "subtotal": sub, "total": total });
            if let Some(t) = tax {
                v["tax_rate"] = json!(t);
            }
            rec(v)
        };
    let o1 = st
        .create(&p, &order(), &mk("R-1", "0.10", None, "0.10"), &engine())
        .await
        .unwrap();
    st.create(&p, &order(), &mk("R-2", "0.20", None, "0.20"), &engine())
        .await
        .unwrap();
    st.create(
        &p,
        &order(),
        &mk("R-3", "100.05", Some("10"), "110.06"),
        &engine(),
    )
    .await
    .unwrap();
    // Move one to another status through the engine-owned field.
    st.update(
        &p,
        &order(),
        id_of(&o1),
        1,
        &rec(json!({ "status": "placed" })),
        &engine(),
    )
    .await
    .unwrap();
    let spec = AggregateSpec {
        group_by: vec![GroupSpec {
            field: "status".into(),
            bucket: None,
            name: "status".into(),
        }],
        measures: vec![
            MeasureSpec {
                name: "orders".into(),
                op: MeasureOp::Count,
                field: None,
            },
            MeasureSpec {
                name: "value".into(),
                op: MeasureOp::Sum,
                field: Some("total".into()),
            },
            MeasureSpec {
                name: "biggest".into(),
                op: MeasureOp::Max,
                field: Some("total".into()),
            },
            MeasureSpec {
                name: "mean".into(),
                op: MeasureOp::Avg,
                field: Some("subtotal".into()),
            },
        ],
        sort: vec!["status".into()],
        limit: 100,
        totals: true,
        ..Default::default()
    };
    let r = st.aggregate(&p, &order(), &spec, &acc()).await.unwrap();
    assert_eq!(r.rows.len(), 2);
    assert_eq!(s(&r.rows[0], "status"), "draft");
    assert_eq!(r.rows[0]["orders"], json!(2));
    // 0.20 + 110.06 (100.05 * 1.10 rounded) with no float drift.
    assert_eq!(s(&r.rows[0], "value"), "110.26");
    assert_eq!(s(&r.rows[0], "biggest"), "110.06");
    assert_eq!(s(&r.rows[1], "status"), "placed");
    let t = r.totals.expect("totals");
    assert_eq!(t["orders"], json!(3));
    assert_eq!(s(&t, "value"), "110.36");

    // Unknown columns and bad groupings are refused with the report codes.
    let mut bad = spec.clone();
    bad.group_by[0].field = "nope".into();
    let e = st.aggregate(&p, &order(), &bad, &acc()).await.unwrap_err();
    assert_eq!(e.code, "report.unknown_field");
    let mut bad = spec.clone();
    bad.group_by[0].bucket = Some(Bucket::Month);
    let e = st.aggregate(&p, &order(), &bad, &acc()).await.unwrap_err();
    assert_eq!(e.code, "report.bad_bucket");

    // Another tenant sees nothing of it.
    let other = who(Uuid::now_v7());
    let r = st.aggregate(&other, &order(), &spec, &acc()).await.unwrap();
    assert!(r.rows.is_empty());
}

#[tokio::test]
async fn audit_rows_are_written_with_the_change() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Jo").await;
    st.update(
        &p,
        &customer(),
        id_of(&c),
        1,
        &rec(json!({ "name": "Joe" })),
        &acc(),
    )
    .await
    .unwrap();
    // A refused write leaves no row behind.
    let _ = st
        .update(
            &p,
            &customer(),
            id_of(&c),
            1,
            &rec(json!({ "name": "stale" })),
            &acc(),
        )
        .await
        .unwrap_err();
    let n: i64 = sqlx_count(&st, "select count(*) from sotun_audit").await;
    assert_eq!(n, 2, "create + update");
}

async fn sqlx_count(st: &SqliteStore, sql: &'static str) -> i64 {
    use sqlx::Row;
    sqlx::query(sql)
        .fetch_one(st.pool())
        .await
        .unwrap()
        .get::<i64, _>(0)
}

fn temp_db(name: &str) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("sotun-sqlite-{name}-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("app.db");
    let url = format!("sqlite://{}", file.display());
    (dir, url)
}

#[tokio::test]
async fn data_survives_a_reopen_and_the_plan_is_then_empty() {
    let (dir, url) = temp_db("reopen");
    let p = who(Uuid::now_v7());
    let id;
    {
        let st = SqliteStore::open(&url, vec![common::shop()]).await.unwrap();
        id = id_of(&new_customer(&st, &p, "Kai").await);
        st.close().await;
    }
    let st = SqliteStore::open(&url, vec![common::shop()]).await.unwrap();
    assert_eq!(st.migrate(false).await.unwrap(), 0, "nothing left to do");
    assert!(st.plan().await.unwrap().is_empty());
    let got = st.get(&p, &customer(), id, &acc()).await.unwrap();
    assert_eq!(s(&got, "name"), "Kai");
    st.close().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn migrations_add_rename_and_drop_columns_keeping_data() {
    let (dir, url) = temp_db("migrate");
    let p = who(Uuid::now_v7());
    let id;
    {
        let st = SqliteStore::open(&url, vec![common::shop()]).await.unwrap();
        let c = new_customer(&st, &p, "Lou").await;
        let o = new_order(
            &st,
            &p,
            "M-1",
            &c,
            json!({ "note": "keep me", "subtotal": "5.00" }),
        )
        .await;
        id = id_of(&o);
        st.close().await;
    }

    // v2: `note` becomes `memo` (renamed_from), a new field `priority` appears.
    let mut v2 = common::shop();
    {
        let m = v2.models.get_mut("order").unwrap();
        let mut f = m.fields.shift_remove("note").unwrap();
        f.renamed_from = Some("note".into());
        m.fields.insert("memo".into(), f);
        let mut prio = m.fields.get("number").unwrap().clone();
        prio.unique = false;
        prio.required = false;
        m.fields.insert("priority".into(), prio);
    }
    let st = SqliteStore::open(&url, vec![v2.clone()]).await.unwrap();
    let plan = st.plan().await.unwrap();
    assert!(!plan.is_empty());
    assert!(
        plan.steps
            .iter()
            .all(|s| s.kind != sotun_store::StepKind::Destructive),
        "a rename and an added column are not destructive: {:?}",
        plan.steps.iter().map(|s| &s.summary).collect::<Vec<_>>()
    );
    st.migrate(false).await.unwrap();
    let o = st.get(&p, &order(), id, &acc()).await.unwrap();
    assert_eq!(s(&o, "memo"), "keep me");
    assert_eq!(s(&o, "subtotal"), "5.00");
    assert!(o["priority"].is_null());
    assert!(!o.contains_key("note"));
    // The rebuilt table still enforces uniqueness and keeps its rows reachable by tenant.
    let c = new_customer(&st, &p, "Mo").await;
    let e = st
        .create(
            &p,
            &order(),
            &rec(json!({ "number": "M-1", "customer": s(&c, "id") })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "conflict.duplicate");
    st.close().await;

    // v3: `priority` is gone. Dropping is destructive, so it needs the flag.
    let mut v3 = v2.clone();
    v3.models
        .get_mut("order")
        .unwrap()
        .fields
        .shift_remove("priority");
    let st = SqliteStore::open(&url, vec![v3]).await.unwrap();
    let plan = st.plan().await.unwrap();
    assert!(
        plan.steps
            .iter()
            .any(|s| s.kind == sotun_store::StepKind::Destructive)
    );
    st.migrate(false).await.unwrap();
    assert!(
        !st.plan().await.unwrap().is_empty(),
        "still pending without the flag"
    );
    st.migrate(true).await.unwrap();
    assert!(st.plan().await.unwrap().is_empty());
    let o = st.get(&p, &order(), id, &acc()).await.unwrap();
    assert!(!o.contains_key("priority"));
    assert_eq!(s(&o, "memo"), "keep me");
    st.close().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn concurrent_writers_do_not_lose_updates() {
    let (dir, url) = temp_db("race");
    let st = std::sync::Arc::new(SqliteStore::open(&url, vec![common::shop()]).await.unwrap());
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Ned").await;
    let mut tasks = vec![];
    for i in 0..16 {
        let (st, p, cid) = (st.clone(), p.clone(), s(&c, "id").to_string());
        tasks.push(tokio::spawn(async move {
            st.create(
                &p,
                &order(),
                &rec(json!({ "number": format!("C-{i}"), "customer": cid })),
                &acc(),
            )
            .await
        }));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    let l = st
        .list(
            &p,
            &order(),
            &Query {
                limit: Some(200),
                ..Default::default()
            },
            &acc(),
        )
        .await
        .unwrap();
    assert_eq!(l.items.len(), 16);

    // Two updates on the same version: exactly one wins, the other gets 412.
    let o = l.items[0].clone();
    let (pa, pb) = (rec(json!({ "note": "a" })), rec(json!({ "note": "b" })));
    let (ord, acc1, acc2) = (order(), acc(), acc());
    let (a, b) = tokio::join!(
        st.update(&p, &ord, id_of(&o), version(&o), &pa, &acc1),
        st.update(&p, &ord, id_of(&o), version(&o), &pb, &acc2),
    );
    let ok = [a.is_ok(), b.is_ok()].iter().filter(|x| **x).count();
    assert_eq!(ok, 1, "{a:?} / {b:?}");
    st.close().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_report_over_the_row_cap_is_refused_and_a_filter_narrows_it() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let tenant = p.tenant_id.unwrap();
    new_customer(&st, &p, "seed").await;
    // 250 001 more rows in one statement: every column but id and name copies the seed row.
    use sqlx::Row;
    let cols: Vec<String> = sqlx::query("select name from pragma_table_info('shop_customer')")
        .fetch_all(st.pool())
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<String, _>(0))
        .collect();
    let list = cols
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let vals = cols
        .iter()
        .map(|c| match c.as_str() {
            "id" => "printf('00000000-0000-7000-8000-%012x', i)".to_string(),
            "name" => "'bulk-' || i".to_string(),
            c => format!("(select \"{c}\" from shop_customer where name = 'seed')"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "insert into shop_customer ({list}) with recursive n(i) as          (select 1 union all select i + 1 from n where i < 250001) select {vals} from n"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(st.pool())
        .await
        .unwrap();
    let n: i64 = sqlx::query("select count(*) from shop_customer where tenant_id = ?1")
        .bind(tenant.to_string())
        .fetch_one(st.pool())
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 250_002);

    let spec = AggregateSpec {
        measures: vec![MeasureSpec {
            name: "n".into(),
            op: MeasureOp::Count,
            field: None,
        }],
        limit: 10,
        ..Default::default()
    };
    let e = st
        .aggregate(&p, &customer(), &spec, &acc())
        .await
        .unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (422, "report.too_large"));

    let mut narrow = spec.clone();
    narrow.filter = Some(sotun_model::Filter::from_value(&json!({ "name": "seed" })).unwrap());
    let r = st
        .aggregate(&p, &customer(), &narrow, &acc())
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0]["n"], json!(1));
}

#[tokio::test]
async fn an_oversized_filter_answers_422_not_a_database_error() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    new_customer(&st, &p, "x").await;
    let many: Vec<Value> = (0..6_000)
        .map(|i| json!({ "name": format!("n{i}") }))
        .collect();
    let q = Query {
        filter: Some(sotun_model::Filter::from_value(&json!({ "or": many })).unwrap()),
        ..Default::default()
    };
    let e = st.list(&p, &customer(), &q, &acc()).await.unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (422, "filter.too_large"));
}

#[tokio::test]
async fn a_dropped_first_call_does_not_leave_the_store_half_migrated() {
    let (dir, url) = temp_db("cancel");
    let st = SqliteStore::open(&url, vec![common::shop()]).await.unwrap();
    let p = who(Uuid::now_v7());
    // Cancel the very first call (it carries the migration) at a few points.
    for ms in [0u64, 1, 3] {
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(ms),
            st.list(&p, &customer(), &Query::default(), &acc()),
        )
        .await;
    }
    new_customer(&st, &p, "after").await;
    let fk: i64 = sqlx::query_scalar("pragma foreign_keys")
        .fetch_one(st.pool())
        .await
        .unwrap();
    assert_eq!(fk, 1);
    let page = st
        .list(&p, &customer(), &Query::default(), &acc())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    st.close().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_ungrouped_report_is_one_row() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let spec = AggregateSpec {
        measures: vec![MeasureSpec {
            name: "n".into(),
            op: MeasureOp::Count,
            field: None,
        }],
        limit: 10,
        totals: true,
        ..Default::default()
    };
    let empty = st.aggregate(&p, &customer(), &spec, &acc()).await.unwrap();
    assert_eq!(empty.rows.len(), 1);
    assert_eq!(empty.rows[0]["n"], json!(0));
    new_customer(&st, &p, "a").await;
    new_customer(&st, &p, "b").await;
    let r = st.aggregate(&p, &customer(), &spec, &acc()).await.unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0]["n"], json!(2));
    assert_eq!(r.totals.unwrap()["n"], json!(2));
}

#[tokio::test]
async fn many_to_many_links_are_replaced_and_never_cross_tenants() {
    let (dir, _) = temp_db("m2m");
    std::fs::write(
        dir.join("app.yaml"),
        "app: lib\nversion: 0.1.0\ntitle: { en: Lib }\nmodels:\n  book:\n    title: { en: Book }\n    display: name\n    fields:\n      name: { type: string, required: true, max: 40 }\n  author:\n    title: { en: Author }\n    display: name\n    fields:\n      name: { type: string, required: true, max: 40 }\n      books: { type: many2many, to: book }\n",
    )
    .unwrap();
    let app = sotun_model::load_app(&dir).expect("load lib app");
    sotun_model::validate_app(&app, "lib").expect("lib app is valid");
    let st = SqliteStore::open("sqlite::memory:", vec![app])
        .await
        .unwrap();
    let (a, b) = (who(Uuid::now_v7()), who(Uuid::now_v7()));
    let (book, author) = (ModelRef::new("lib", "book"), ModelRef::new("lib", "author"));
    let mut mine = vec![];
    for n in ["b1", "b2", "b3"] {
        mine.push(
            s(
                &st.create(&a, &book, &rec(json!({ "name": n })), &acc())
                    .await
                    .unwrap(),
                "id",
            )
            .to_string(),
        );
    }
    let theirs = s(
        &st.create(&b, &book, &rec(json!({ "name": "x" })), &acc())
            .await
            .unwrap(),
        "id",
    )
    .to_string();

    let au = st
        .create(
            &a,
            &author,
            &rec(json!({ "name": "A", "books": [mine[0], mine[1], mine[0]] })),
            &acc(),
        )
        .await
        .unwrap();
    let ids = |r: &Record| {
        let mut v: Vec<String> = r["books"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    };
    let mut want = vec![mine[0].clone(), mine[1].clone()];
    want.sort();
    let got = st.get(&a, &author, id_of(&au), &acc()).await.unwrap();
    assert_eq!(ids(&got), want, "duplicates collapse");

    // Replacing the set drops the old links.
    let upd = st
        .update(
            &a,
            &author,
            id_of(&au),
            version(&au),
            &rec(json!({ "books": [mine[2]] })),
            &acc(),
        )
        .await
        .unwrap();
    assert_eq!(ids(&upd), vec![mine[2].clone()]);

    // Another tenant's book cannot be linked, on create or on update; nothing is written.
    let e = st
        .create(
            &a,
            &author,
            &rec(json!({ "name": "B", "books": [theirs] })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "conflict.reference");
    let e = st
        .update(
            &a,
            &author,
            id_of(&au),
            version(&upd),
            &rec(json!({ "books": [theirs] })),
            &acc(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "conflict.reference");
    let again = st.get(&a, &author, id_of(&au), &acc()).await.unwrap();
    assert_eq!(ids(&again), vec![mine[2].clone()]);
    let n = st
        .list(&a, &author, &Query::default(), &acc())
        .await
        .unwrap()
        .items
        .len();
    assert_eq!(n, 1, "the failed create left no author behind");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn increment_counts_once_per_caller() {
    let db = std::sync::Arc::new(mem().await);
    let p = who(Uuid::now_v7());
    let r = db
        .create(&p, &tag(), &rec(json!({ "name": "n" })), &acc())
        .await
        .expect("create");
    let id: Uuid = s(&r, "id").parse().expect("id");
    let calls: Vec<_> = (0..20)
        .map(|_| {
            let (db, p) = (db.clone(), p.clone());
            tokio::spawn(async move { db.increment(&p, &tag(), id, "uses", 1, &acc()).await })
        })
        .collect();
    let mut got = vec![];
    for c in calls {
        let r = c.await.expect("join").expect("increment");
        got.push(r["uses"].as_i64().expect("int"));
    }
    got.sort_unstable();
    assert_eq!(got, (1..=20).collect::<Vec<_>>());
    let e = db
        .increment(&p, &tag(), id, "name", 1, &acc())
        .await
        .expect_err("not an int");
    assert_eq!(e.status, 422, "{e:?}");
}

#[tokio::test]
async fn an_opted_in_model_keeps_old_and_new_values() {
    let mut app = common::shop();
    app.models.get_mut("customer").unwrap().audit_values = true;
    let st = SqliteStore::open("sqlite::memory:", vec![app])
        .await
        .expect("open memory db");
    let p = who(Uuid::now_v7());
    let c = new_customer(&st, &p, "Jo").await;
    st.update(
        &p,
        &customer(),
        id_of(&c),
        1,
        &rec(json!({ "name": "Joe" })),
        &acc(),
    )
    .await
    .unwrap();
    let n = sqlx_count(
        &st,
        r#"select count(*) from sotun_audit where json_extract(detail, "$.changes.name[0]") = "Jo"
           and json_extract(detail, "$.changes.name[1]") = "Joe""#,
    )
    .await;
    assert_eq!(n, 1);
}
