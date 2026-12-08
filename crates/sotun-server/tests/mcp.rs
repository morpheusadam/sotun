//! MCP protocol (2025-11-25) over the HTTP door: initialize, tools/list, tools/call, errors.
mod common;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

fn rpc(id: i64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

#[tokio::test]
async fn initialize_negotiates_the_protocol_version() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mcpi").await;
    let (s, r) = h.mcp(&a.slug, &a.token, rpc(1, "initialize", json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } }))).await;
    assert_eq!(s, StatusCode::OK);
    let r = r.unwrap();
    assert_eq!(r["jsonrpc"], "2.0");
    assert_eq!(r["id"], 1);
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(r["result"]["serverInfo"]["name"], "sotun");
    assert!(r["result"]["capabilities"]["tools"].is_object());
    assert!(
        r["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Money")
    );
    // an unknown version gets the latest we speak, not an error
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            rpc(2, "initialize", json!({ "protocolVersion": "1999-01-01" })),
        )
        .await;
    assert_eq!(r.unwrap()["result"]["protocolVersion"], "2025-11-25");
}

#[tokio::test]
async fn tools_list_names_every_capability_with_a_json_schema() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mcpl").await;
    let (_, r) = h
        .mcp(&a.slug, &a.token, rpc(1, "tools/list", json!({})))
        .await;
    let r = r.unwrap();
    let tools = r["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in [
        "shop__customer__create",
        "shop__customer__list",
        "shop__order__place",
        "shop__report__sales_by_status",
        "sotun__me__whoami",
    ] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    assert!(
        names.iter().all(|n| !n.contains('.')),
        "tool names carry no dots"
    );
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert!(t["description"].is_string());
    }
}

#[tokio::test]
async fn tools_call_runs_a_capability_and_reports_failures_as_tool_errors() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mcpc").await;
    let call = |id: i64, name: &str, args: Value| {
        rpc(id, "tools/call", json!({ "name": name, "arguments": args }))
    };
    let (_, r) = h
        .mcp(&a.slug, &a.token, call(1, "sotun__me__whoami", json!({})))
        .await;
    let r = r.unwrap();
    assert_ne!(r["result"]["isError"], true, "{r}");
    assert!(r.to_string().contains(&a.user_id.to_string()), "{r}");

    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            call(
                2,
                "shop__customer__create",
                json!({ "fields": { "name": "via mcp", "email": "mcp@example.com" } }),
            ),
        )
        .await;
    let r = r.unwrap();
    assert_ne!(r["result"]["isError"], true, "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    let rec: Value = serde_json::from_str(text).expect("the content is the JSON result");
    assert_eq!(rec["name"], "via mcp");
    assert!(
        r["result"]["structuredContent"].is_object() || r["result"]["structuredContent"].is_null()
    );

    // a validation failure is a tool result with isError and a problem JSON an agent can act on
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            call(
                3,
                "shop__customer__create",
                json!({ "fields": { "email": "bad" } }),
            ),
        )
        .await;
    let r = r.unwrap();
    assert_eq!(r["result"]["isError"], true, "{r}");
    let problem: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap())
        .expect("problem json");
    assert!(
        problem["errors"].as_array().is_some_and(|e| !e.is_empty()),
        "{problem}"
    );

    // an unknown tool is a protocol error
    let (_, r) = h
        .mcp(&a.slug, &a.token, call(4, "nope__nothing", json!({})))
        .await;
    let r = r.unwrap();
    assert!(
        r["error"]["code"].as_i64().is_some() || r["result"]["isError"] == true,
        "{r}"
    );
}

#[tokio::test]
async fn protocol_errors_use_the_json_rpc_codes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mcpe").await;
    // unknown method
    let (_, r) = h
        .mcp(&a.slug, &a.token, rpc(1, "nothing/here", json!({})))
        .await;
    assert_eq!(r.unwrap()["error"]["code"], -32601);
    // params must be an object
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": [1] }),
        )
        .await;
    assert_eq!(r.unwrap()["error"]["code"], -32602);
    // bad cursor
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            rpc(3, "tools/list", json!({ "cursor": "zzz" })),
        )
        .await;
    assert_eq!(r.unwrap()["error"]["code"], -32602);
    // not an object / no method / empty batch
    let (_, r) = h.mcp(&a.slug, &a.token, json!(5)).await;
    assert_eq!(r.unwrap()["error"]["code"], -32600);
    let (_, r) = h
        .mcp(&a.slug, &a.token, json!({ "jsonrpc": "2.0", "id": 4 }))
        .await;
    assert_eq!(r.unwrap()["error"]["code"], -32600);
    let (_, r) = h.mcp(&a.slug, &a.token, json!([])).await;
    assert_eq!(r.unwrap()["error"]["code"], -32600);
    // malformed JSON
    let resp = h
        .send_raw(&format!("/mcp/{}", a.slug), &a.token, "{not json")
        .await;
    assert_eq!(resp["error"]["code"], -32700);
}

#[tokio::test]
async fn notifications_get_no_body_batches_answer_in_order_and_ping_works() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mcpn").await;
    let (s, r) = h
        .mcp(
            &a.slug,
            &a.token,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert!(r.is_none());
    let (_, r) = h.mcp(&a.slug, &a.token, rpc(1, "ping", json!({}))).await;
    assert_eq!(r.unwrap()["result"], json!({}));
    let (_, r) = h
        .mcp(&a.slug, &a.token, json!([rpc(1, "ping", json!({})), { "jsonrpc": "2.0", "method": "notifications/initialized" }, rpc(2, "nothing/here", json!({}))]))
        .await;
    let arr = r.unwrap();
    let arr = arr.as_array().expect("batch answer");
    assert_eq!(arr.len(), 2, "the notification gets no entry: {arr:?}");
    assert_eq!(arr[0]["id"], 1);
    assert_eq!(arr[1]["error"]["code"], -32601);
}

#[tokio::test]
async fn resources_expose_the_app_definitions() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mcpr").await;
    let (_, r) = h
        .mcp(&a.slug, &a.token, rpc(1, "resources/list", json!({})))
        .await;
    let r = r.unwrap();
    let uris: Vec<&str> = r["result"]["resources"]
        .as_array()
        .expect("resources")
        .iter()
        .map(|x| x["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&"sotun://apps"), "{uris:?}");
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            rpc(2, "resources/read", json!({ "uri": "sotun://apps" })),
        )
        .await;
    let r = r.unwrap();
    assert!(
        r["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("shop"),
        "{r}"
    );
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            rpc(3, "resources/read", json!({ "uri": "sotun://nothing" })),
        )
        .await;
    assert!(r.unwrap()["error"].is_object());
}

#[tokio::test]
async fn the_transport_rules_hold() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mcpt").await;
    // no token: 401
    let (s, _, _) = h
        .send(
            Method::POST,
            &format!("/mcp/{}", a.slug),
            None,
            &[],
            Some(rpc(1, "ping", json!({}))),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // GET / DELETE are not allowed (no server stream, no sessions)
    let (s, _, _) = h
        .send(
            Method::GET,
            &format!("/mcp/{}", a.slug),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    let (s, _, _) = h
        .send(
            Method::DELETE,
            &format!("/mcp/{}", a.slug),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    // a foreign Origin is refused (DNS rebinding)
    let (s, _, _) = h
        .send(
            Method::POST,
            &format!("/mcp/{}", a.slug),
            Some(&a.token),
            &[("origin", "http://evil.example"), ("host", "localhost")],
            Some(rpc(1, "ping", json!({}))),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}
