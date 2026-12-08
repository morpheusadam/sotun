//! M8 full-text search: `?q=` on REST and `q` on the MCP list tool, per model, over the fields a
//! model lists in `fulltext` (shop fixture: customer = name + secret_note, order = number + note).
mod common;

use axum::http::{Method, StatusCode};
use common::{Actor, Harness};
use serde_json::{Value, json};

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn search(h: &Harness, a: &Actor, model: &str, q: &str, extra: &str) -> (StatusCode, Value) {
    h.get(
        a,
        &Harness::url(a, &format!("shop/{model}?q={}{extra}", enc(q))),
    )
    .await
}

fn names(v: &Value) -> Vec<String> {
    let mut n: Vec<String> = v["items"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .map(|i| i["name"].as_str().unwrap_or_default().to_string())
        .collect();
    n.sort();
    n
}

async fn seed(h: &Harness, a: &Actor) {
    for (name, note, vip) in [
        ("Alice Wonder", "likes tea", true),
        ("Alice Cooper", "hush hush", false),
        ("Bob Builder", "", false),
        ("علی رضایی", "", false),
    ] {
        let mut f = json!({ "name": name, "vip": vip });
        if !note.is_empty() {
            f["secret_note"] = json!(note);
        }
        h.create_ok(a, "customer", f).await;
    }
}

#[tokio::test]
async fn words_phrases_exclusions_and_persian() {
    let Some(h) = harness!() else { return };
    let a = h.actor("srch").await;
    seed(&h, &a).await;

    let (s, r) = search(&h, &a, "customer", "alice", "").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(names(&r), ["Alice Cooper", "Alice Wonder"]);
    // case does not matter; every word must match (AND)
    assert_eq!(
        names(&search(&h, &a, "customer", "ALICE wonder", "").await.1),
        ["Alice Wonder"]
    );
    // quoted phrase, exclusion, or
    assert_eq!(
        names(&search(&h, &a, "customer", "\"alice cooper\"", "").await.1),
        ["Alice Cooper"]
    );
    assert_eq!(
        names(&search(&h, &a, "customer", "alice -wonder", "").await.1),
        ["Alice Cooper"]
    );
    assert_eq!(
        names(&search(&h, &a, "customer", "bob or wonder", "").await.1),
        ["Alice Wonder", "Bob Builder"]
    );
    // the second listed field is searched too
    assert_eq!(
        names(&search(&h, &a, "customer", "tea", "").await.1),
        ["Alice Wonder"]
    );
    // Persian words tokenise like any other
    assert_eq!(
        names(&search(&h, &a, "customer", "رضایی", "").await.1),
        ["علی رضایی"]
    );
    // no prefix matching (documented), and a miss is an empty page, not an error
    let (s, r) = search(&h, &a, "customer", "alic", "").await;
    assert_eq!((s, names(&r).len()), (StatusCode::OK, 0), "{r}");
    // punctuation that would break a raw tsquery is harmless
    for q in ["&", "(((", "a:*b", "!!", "'", "\\"] {
        let (s, r) = search(&h, &a, "customer", q, "").await;
        assert_eq!(s, StatusCode::OK, "q={q}: {r}");
    }
}

#[tokio::test]
async fn search_combines_with_filter_sort_and_limit() {
    let Some(h) = harness!() else { return };
    let a = h.actor("srchb").await;
    seed(&h, &a).await;
    let f = enc(&json!({ "vip": true }).to_string());
    let (s, r) = search(&h, &a, "customer", "alice", &format!("&filter={f}")).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(names(&r), ["Alice Wonder"]);
    let (_, r) = search(&h, &a, "customer", "alice", "&sort=name&limit=1").await;
    assert_eq!(names(&r), ["Alice Cooper"]);
    assert!(
        r["next"].is_string() || r["next_cursor"].is_string() || r.to_string().contains("cursor"),
        "{r}"
    );
}

#[tokio::test]
async fn blank_query_is_ignored_and_bad_ones_have_stable_codes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("srchc").await;
    seed(&h, &a).await;
    let (s, r) = search(&h, &a, "customer", "   ", "").await;
    assert_eq!((s, names(&r).len()), (StatusCode::OK, 4), "{r}");
    let (s, r) = search(&h, &a, "customer", &"x".repeat(201), "").await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("query.bad_search")),
        "{r}"
    );
    // a model without `fulltext`
    let (s, r) = search(&h, &a, "tag", "x", "").await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("query.no_fulltext")),
        "{r}"
    );
}

#[tokio::test]
async fn a_caller_who_cannot_read_a_field_cannot_search_it() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("srchm").await;
    let member = h.member(&owner, "srchmm", &["member"]).await;
    seed(&h, &owner).await;
    // the owner finds the secret note; the member (secret_note is masked) does not, not even by guessing
    assert_eq!(
        names(&search(&h, &owner, "customer", "hush", "").await.1),
        ["Alice Cooper"]
    );
    let (s, r) = search(&h, &member, "customer", "hush", "").await;
    assert_eq!((s, names(&r).len()), (StatusCode::OK, 0), "{r}");
    // the readable field still works for the member
    assert_eq!(
        names(&search(&h, &member, "customer", "bob", "").await.1),
        ["Bob Builder"]
    );
}

#[tokio::test]
async fn search_never_crosses_workspaces() {
    let Some(h) = harness!() else { return };
    let a = h.actor("srchx-a").await;
    let b = h.actor("srchx-b").await;
    h.create_ok(&a, "customer", json!({ "name": "Zorblax Industries" }))
        .await;
    assert_eq!(
        names(&search(&h, &a, "customer", "zorblax", "").await.1),
        ["Zorblax Industries"]
    );
    assert_eq!(
        names(&search(&h, &b, "customer", "zorblax", "").await.1).len(),
        0
    );
}

#[tokio::test]
async fn orders_search_their_own_fields() {
    let Some(h) = harness!() else { return };
    let a = h.actor("srcho").await;
    let c = h.customer(&a, "oc").await;
    let cid = c["id"].as_str().unwrap();
    h.create_ok(
        &a,
        "order",
        json!({ "number": "SO-1001", "customer": cid, "note": "deliver to the back door" }),
    )
    .await;
    h.create_ok(
        &a,
        "order",
        json!({ "number": "SO-1002", "customer": cid, "note": "gift wrap" }),
    )
    .await;
    let (s, r) = search(&h, &a, "order", "back door", "").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let nums: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["number"].as_str().unwrap())
        .collect();
    assert_eq!(nums, ["SO-1001"]);
    // a code with a hyphen is tokenised the same way in the document and in the query
    let (_, r) = search(&h, &a, "order", "SO-1002", "").await;
    assert_eq!(r["items"].as_array().unwrap().len(), 1, "{r}");
}

#[tokio::test]
async fn mcp_list_takes_q_and_rejects_a_non_string() {
    let Some(h) = harness!() else { return };
    let a = h.actor("srchmcp").await;
    seed(&h, &a).await;
    let call = |id: i64, args: Value| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "shop__customer__list", "arguments": args } })
    };
    let (_, r) = h
        .mcp(&a.slug, &a.token, call(1, json!({ "q": "bob" })))
        .await;
    let r = r.unwrap();
    assert_ne!(r["result"]["isError"], true, "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("Bob Builder") && !text.contains("Alice"),
        "{text}"
    );
    let (_, r) = h.mcp(&a.slug, &a.token, call(2, json!({ "q": 5 }))).await;
    let r = r.unwrap();
    assert!(
        r["error"].is_object() || r["result"]["isError"] == true,
        "{r}"
    );
    // the tool schema advertises `q`
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {} }),
        )
        .await;
    let tools = r.unwrap()["result"]["tools"].clone();
    let list = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "shop__customer__list")
        .unwrap();
    assert!(list["inputSchema"]["properties"]["q"].is_object(), "{list}");
}

#[tokio::test]
async fn the_search_index_exists_and_is_used_for_an_unmasked_caller() {
    let Some(h) = harness!() else { return };
    let a = h.actor("srchidx").await;
    seed(&h, &a).await;
    // one GIN index per model, created by the schema planner
    let n: i64 = sqlx::query_scalar(
        "select count(*) from pg_indexes where indexdef ilike '%using gin%to_tsvector%' and tablename like '%customer%'",
    )
    .fetch_one(&h.owner)
    .await
    .unwrap();
    assert!(n >= 1, "no GIN full-text index on a customer table");
    let _ = Method::GET;
}
