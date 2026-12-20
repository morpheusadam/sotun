//! A1 acceptance: protocol revisions, discover, annotations, grant-filtered list, structuredContent,
//! rate limits, truncation, extra resources and prompts.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use sotun_kernel::{
    AllowAll, CapKind, CapabilityDescriptor, Kernel, Manifest, Plugin, Registrar, Tier, handler,
};
use sotun_mcp::{
    Caller, ExtraPrompt, ExtraResource, McpExtras, McpServer, RATE_LIMITED, RateLimiter,
    RateLimits, SUPPORTED_PROTOCOLS,
};
use sotun_types::{Door, Principal, Result};
use uuid::Uuid;

struct Caps;
impl Plugin for Caps {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "t".into(),
            version: "0".into(),
            title: "test".into(),
            depends_on: vec![],
        }
    }
    fn build(&self, r: &mut Registrar) -> Result<()> {
        for (id, kind, tier) in [
            ("t.thing.list", CapKind::Query, Tier::Read),
            ("t.thing.big", CapKind::Query, Tier::Read),
            ("t.entry.draft", CapKind::Command, Tier::Draft),
            ("t.entry.confirm", CapKind::Command, Tier::Draft),
            ("t.thing.purge", CapKind::Command, Tier::Admin),
        ] {
            let big = id.ends_with(".big");
            r.capability(
                CapabilityDescriptor {
                    id: id.into(),
                    kind,
                    tier,
                    title: id.into(),
                    description: String::new(),
                    input_schema: json!({"type":"object"}),
                    output_schema: json!({"type":"object"}),
                    expose: vec![Door::Mcp],
                    idempotent: kind == CapKind::Query,
                    tenant_scoped: true,
                    owner: String::new(),
                },
                handler(move |_, v| async move {
                    if big {
                        Ok(json!({ "blob": "x".repeat(200_000) }))
                    } else {
                        Ok(v)
                    }
                }),
            );
        }
        Ok(())
    }
}

fn server(limiter: RateLimiter) -> McpServer {
    let extras = McpExtras {
        resources: vec![ExtraResource {
            uri: "t://guide".into(),
            name: "Guide".into(),
            description: "how".into(),
            mime: "text/markdown".into(),
            text: "# hi".into(),
        }],
        prompts: vec![ExtraPrompt {
            name: "enter".into(),
            description: "enter text".into(),
            arguments: vec![("text".into(), "the text".into(), true)],
            template: "Enter this: {text}".into(),
        }],
    };
    let k = Kernel::builder()
        .plugin(Caps)
        .authorizer(AllowAll)
        .resource(extras)
        .build()
        .unwrap();
    McpServer::with_limits(k, limiter)
}

fn caller(roles: &[&str]) -> Caller {
    Caller::new(Principal {
        user_id: Some(Uuid::new_v4()),
        tenant_id: Some(Uuid::new_v4()),
        roles: roles.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    })
}

async fn rpc(s: &McpServer, c: &Caller, method: &str, params: Value) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    s.handle_bytes(c, body.to_string().as_bytes())
        .await
        .expect("a response")
}

#[tokio::test]
async fn initialize_and_discover_speak_all_five_revisions() {
    let s = server(RateLimiter::default());
    let c = caller(&["member"]);
    assert_eq!(SUPPORTED_PROTOCOLS.len(), 5);
    for v in SUPPORTED_PROTOCOLS {
        let r = rpc(&s, &c, "initialize", json!({ "protocolVersion": v })).await;
        assert_eq!(r["result"]["protocolVersion"], v);
    }
    let r = rpc(
        &s,
        &c,
        "initialize",
        json!({ "protocolVersion": "1999-01-01" }),
    )
    .await;
    assert_eq!(r["result"]["protocolVersion"], "2026-07-28");
    assert!(r["result"]["capabilities"]["prompts"].is_object());
    let d = rpc(&s, &c, "server/discover", json!({})).await;
    let versions = d["result"]["supportedVersions"].as_array().unwrap();
    assert!(versions.contains(&json!("2026-07-28")) && versions.contains(&json!("2024-11-05")));
    assert_eq!(d["result"]["serverInfo"]["name"], "sotun");
}

#[tokio::test]
async fn annotations_come_from_tier_and_kind() {
    let s = server(RateLimiter::default());
    let r = rpc(&s, &caller(&["admin"]), "tools/list", json!({})).await;
    let tools = r["result"]["tools"].as_array().unwrap();
    let by = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap().clone();
    let read = by("t__thing__list");
    assert_eq!(read["annotations"]["readOnlyHint"], true);
    assert_eq!(read["annotations"]["destructiveHint"], false);
    let draft = by("t__entry__draft");
    assert_eq!(draft["annotations"]["readOnlyHint"], false);
    assert_eq!(draft["annotations"]["destructiveHint"], false);
    let admin = by("t__thing__purge");
    assert_eq!(admin["annotations"]["destructiveHint"], true);
    assert_eq!(r["result"]["cacheScope"], "principal");
    assert!(r["result"]["ttlMs"].is_number());
}

#[tokio::test]
async fn tool_list_is_filtered_by_the_callers_grants() {
    let s = server(RateLimiter::default());
    let names = |r: &Value| -> Vec<String> {
        r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    let member = names(&rpc(&s, &caller(&["member"]), "tools/list", json!({})).await);
    assert!(member.contains(&"t__thing__list".to_string()));
    assert!(!member.contains(&"t__thing__purge".to_string()));
    let admin = names(&rpc(&s, &caller(&["admin"]), "tools/list", json!({})).await);
    assert!(admin.contains(&"t__thing__purge".to_string()));
}

#[tokio::test]
async fn call_returns_structured_content_and_truncates_huge_results() {
    let s = server(RateLimiter::default());
    let c = caller(&["member"]);
    let r = rpc(
        &s,
        &c,
        "tools/call",
        json!({ "name": "t__thing__list", "arguments": { "a": 1 } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false);
    assert_eq!(r["result"]["structuredContent"]["a"], 1);
    let big = rpc(&s, &c, "tools/call", json!({ "name": "t__thing__big" })).await;
    assert_eq!(big["result"]["_meta"]["truncated"], true);
    assert!(big["result"].get("structuredContent").is_none());
    let text = big["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 100_000);
}

#[tokio::test]
async fn rate_limit_blocks_the_eleventh_confirm_then_recovers() {
    let t = Arc::new(AtomicU64::new(0));
    let t2 = t.clone();
    let lim = RateLimiter::with_clock(
        RateLimits::default(),
        Arc::new(move || Duration::from_secs(t2.load(Ordering::SeqCst))),
    );
    let s = server(lim);
    let c = caller(&["member"]);
    for _ in 0..10 {
        let r = rpc(&s, &c, "tools/call", json!({ "name": "t__entry__confirm" })).await;
        assert!(r.get("error").is_none(), "{r}");
    }
    let r = rpc(&s, &c, "tools/call", json!({ "name": "t__entry__confirm" })).await;
    assert_eq!(r["error"]["code"], RATE_LIMITED);
    assert!(r["error"]["data"]["retry_after_secs"].as_u64().unwrap() >= 1);
    // reads are a separate class
    let r = rpc(&s, &c, "tools/call", json!({ "name": "t__thing__list" })).await;
    assert!(r.get("error").is_none());
    t.store(61, Ordering::SeqCst);
    let r = rpc(&s, &c, "tools/call", json!({ "name": "t__entry__confirm" })).await;
    assert!(r.get("error").is_none());
}

#[tokio::test]
async fn resources_and_prompt_are_present() {
    let s = server(RateLimiter::default());
    let c = caller(&["member"]);
    let l = rpc(&s, &c, "resources/list", json!({})).await;
    assert!(
        l["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["uri"] == "t://guide")
    );
    let r = rpc(&s, &c, "resources/read", json!({ "uri": "t://guide" })).await;
    assert_eq!(r["result"]["contents"][0]["text"], "# hi");
    let p = rpc(&s, &c, "prompts/list", json!({})).await;
    assert_eq!(p["result"]["prompts"][0]["name"], "enter");
    let g = rpc(
        &s,
        &c,
        "prompts/get",
        json!({ "name": "enter", "arguments": { "text": "pay 5" } }),
    )
    .await;
    assert_eq!(
        g["result"]["messages"][0]["content"]["text"],
        "Enter this: pay 5"
    );
    let bad = rpc(&s, &c, "prompts/get", json!({ "name": "enter" })).await;
    assert!(bad["error"].is_object());
}

#[tokio::test]
async fn max_tier_hides_and_refuses_post_and_admin_tools() {
    let s = server(RateLimiter::default()).with_max_tier(Tier::Draft);
    let admin = caller(&["admin"]);
    let r = rpc(&s, &admin, "tools/list", json!({})).await;
    let names: Vec<String> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"t__entry__draft".to_string()));
    assert!(!names.contains(&"t__thing__purge".to_string()));
    let call = rpc(
        &s,
        &admin,
        "tools/call",
        json!({"name":"t__thing__purge","arguments":{}}),
    )
    .await;
    assert!(
        call["error"].is_object(),
        "Admin tool must be refused: {call}"
    );
}
