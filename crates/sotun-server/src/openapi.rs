//! OpenAPI 3.1 document, generated from the capability registry (nothing is written by hand per
//! feature). Served at `GET /api/openapi.json`; `sotun gen openapi` writes the same document.
//!
//! What it describes:
//! - every capability exposed on the HTTP door as `POST /api/v1/cap/{id}` (global) or
//!   `POST /api/v1/t/{slug}/cap/{id}` (tenant-scoped), with the descriptor's input and output
//!   JSON Schema, tier, idempotency and the problem+json errors;
//! - the REST routes of every model (`rest.rs`): list/create/get/update/delete/restore, with
//!   the field schemas, `If-Match`, `ETag` and the list query parameters;
//! - the fixed platform routes (auth, API tokens, workspaces, members, notifications, events);
//! - security schemes: API token / session as `Authorization: Bearer`, or the session cookie
//!   (writes with the cookie need the `X-Sotun` header, the CSRF rule).

use serde_json::{Map, Value, json};
use sotun_kernel::{CapKind, CapabilityDescriptor, Kernel};
use sotun_mcp::AppCatalog;
use sotun_types::Door;

const PROBLEM: &str = "#/components/schemas/Problem";

fn problem_response(desc: &str) -> Value {
    json!({ "description": desc, "content": { "application/problem+json": { "schema": { "$ref": PROBLEM } } } })
}

fn error_responses(tenant: bool, write: bool) -> Value {
    let mut r = Map::new();
    r.insert(
        "400".into(),
        problem_response("Malformed request (bad JSON, bad query parameter)."),
    );
    r.insert(
        "401".into(),
        problem_response("No or invalid credential (`auth.unauthorized`)."),
    );
    r.insert("403".into(), problem_response("Authenticated but not allowed (policy, role, door, token pinned to another workspace)."));
    if tenant {
        r.insert(
            "404".into(),
            problem_response("Workspace or record not found (non-members get 404, never 403)."),
        );
    }
    if write {
        r.insert(
            "409".into(),
            problem_response("Conflict: duplicate value or stale `version`."),
        );
        r.insert("422".into(), problem_response("Validation failed: `errors[]` lists the JSON pointer `path`, `code`, `message` and `hint` of every field."));
    }
    r.insert(
        "default".into(),
        problem_response("Any other failure, same problem+json shape."),
    );
    Value::Object(r)
}

fn security(optional: bool) -> Value {
    let mut s = vec![json!({ "bearerAuth": [] }), json!({ "cookieAuth": [] })];
    if optional {
        s.insert(0, json!({}));
    }
    json!(s)
}

fn slug_param() -> Value {
    json!({ "name": "slug", "in": "path", "required": true, "description": "Workspace slug.", "schema": { "type": "string", "pattern": "^[a-z0-9-]{2,48}$" } })
}

fn idem_param() -> Value {
    json!({ "name": "Idempotency-Key", "in": "header", "required": false, "description": "Makes a retry of this command safe: the same key returns the first result.", "schema": { "type": "string", "maxLength": 200 } })
}

/// A schema without the draft marker (OpenAPI 3.1 sets the dialect itself).
fn clean(mut s: Value) -> Value {
    if let Some(o) = s.as_object_mut() {
        o.remove("$schema");
        o.remove("$id");
    }
    s
}

fn schema_or_object(s: &Value) -> Value {
    if s.is_object() && !s.as_object().is_some_and(|o| o.is_empty()) {
        clean(s.clone())
    } else {
        json!({ "type": "object" })
    }
}

/// One capability as a POST operation.
fn cap_operation(c: &CapabilityDescriptor) -> Value {
    let mut desc = if c.description.is_empty() {
        c.title.clone()
    } else {
        c.description.clone()
    };
    desc.push_str(&format!(
        "\n\nCapability `{}` (kind {}, tier {}{}). The same capability is the MCP tool `{}`.",
        c.id,
        if c.kind == CapKind::Query {
            "query"
        } else {
            "command"
        },
        serde_json::to_value(c.tier)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        if c.idempotent { ", idempotent" } else { "" },
        sotun_mcp::tool_name(&c.id),
    ));
    let mut params = vec![];
    if c.tenant_scoped {
        params.push(slug_param());
    }
    if c.kind == CapKind::Command {
        params.push(idem_param());
    }
    let ok = if c.output_schema.is_null() {
        json!({ "description": "The capability's result.", "content": { "application/json": { "schema": {} } } })
    } else {
        json!({ "description": "The capability's result.", "content": { "application/json": { "schema": schema_or_object(&c.output_schema) } } })
    };
    json!({
        "operationId": c.id,
        "summary": c.title,
        "description": desc,
        "tags": [c.owner],
        "parameters": params,
        "requestBody": { "required": false, "content": { "application/json": { "schema": schema_or_object(&c.input_schema) } } },
        "responses": merge(json!({ "200": ok }), error_responses(c.tenant_scoped, c.kind == CapKind::Command)),
        "security": security(!c.tenant_scoped && c.id.starts_with("sotun.system.")),
        "x-sotun-capability": c.id,
        "x-sotun-tier": c.tier,
        "x-sotun-kind": c.kind,
        "x-sotun-idempotent": c.idempotent,
        "x-sotun-mcp-tool": sotun_mcp::tool_name(&c.id),
    })
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(x), Some(y)) = (a.as_object_mut(), b.as_object()) {
        for (k, v) in y {
            x.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    a
}

/// `properties.<name>` of an input schema (the REST body of create/update is its `fields`).
fn prop(c: Option<&CapabilityDescriptor>, name: &str) -> Value {
    c.and_then(|c| c.input_schema.get("properties"))
        .and_then(|p| p.get(name))
        .cloned()
        .map(clean)
        .unwrap_or_else(|| json!({ "type": "object" }))
}

fn out(c: Option<&CapabilityDescriptor>) -> Value {
    c.map(|c| schema_or_object(&c.output_schema))
        .unwrap_or_else(|| json!({ "type": "object" }))
}

fn record_headers() -> Value {
    json!({ "ETag": { "description": "`\"<version>\"` of the record: send it back in `If-Match` to update or delete.", "schema": { "type": "string" } } })
}

fn if_match() -> Value {
    json!({ "name": "If-Match", "in": "header", "required": true, "description": "The `version` you read, e.g. `\"3\"`. A stale version fails with 409 `conflict.stale_version`. DELETE also accepts `?version=3`.", "schema": { "type": "string" } })
}

fn id_param() -> Value {
    json!({ "name": "id", "in": "path", "required": true, "description": "Record id (UUID).", "schema": { "type": "string", "format": "uuid" } })
}

/// REST paths of one model (mirrors `rest.rs`).
fn model_paths(
    paths: &mut Map<String, Value>,
    kernel: &Kernel,
    app: &str,
    model: &str,
    title: &str,
) {
    let get = |verb: &str| {
        kernel
            .capabilities_snapshot(Door::Http)
            .into_iter()
            .find(|c| c.id == format!("{app}.{model}.{verb}"))
    };
    let (list, getc, create, update, delete, restore) = (
        get("list"),
        get("get"),
        get("create"),
        get("update"),
        get("delete"),
        get("restore"),
    );
    if list.is_none() && create.is_none() {
        return;
    }
    let base = format!("/api/v1/t/{{slug}}/{app}/{model}");
    let tag = json!([format!("{app}.{model}")]);
    let sec = security(false);
    let list_params = {
        let mut p = vec![slug_param()];
        for (n, d, s) in [
            (
                "filter",
                "JSON filter, e.g. `{\"status\":\"open\"}` or `{\"$and\":[...]}`. See the filter language in the agent guide.",
                json!({ "type": "string", "contentMediaType": "application/json" }),
            ),
            (
                "sort",
                "Comma separated field keys, `-` = descending: `-created_at,name`.",
                json!({ "type": "string" }),
            ),
            (
                "limit",
                "Page size (default and maximum set by the server).",
                json!({ "type": "integer", "minimum": 1 }),
            ),
            (
                "cursor",
                "`next_cursor` of the previous page.",
                json!({ "type": "string" }),
            ),
            (
                "q",
                "Full-text search over the model's `fulltext` fields (web-search syntax: words ANDed, \"quoted phrase\", `or`, `-exclude`), combined with `filter`.",
                json!({ "type": "string", "maxLength": 200 }),
            ),
            (
                "include_archived",
                "Also return archived (soft-deleted) records.",
                json!({ "type": "boolean" }),
            ),
            (
                "fields",
                "Comma separated field keys to return.",
                json!({ "type": "string" }),
            ),
        ] {
            p.push(json!({ "name": n, "in": "query", "required": false, "description": d, "schema": s }));
        }
        p
    };
    let mut collection = Map::new();
    if list.is_some() {
        collection.insert("get".into(), json!({
            "operationId": format!("{app}.{model}.list.rest"), "summary": format!("List {title}"), "tags": tag, "parameters": list_params,
            "responses": merge(json!({ "200": { "description": "`{ items, next_cursor }`", "content": { "application/json": { "schema": out(list.as_ref()) } } } }), error_responses(true, false)),
            "security": sec, "x-sotun-capability": format!("{app}.{model}.list"),
        }));
    }
    if create.is_some() {
        collection.insert("post".into(), json!({
            "operationId": format!("{app}.{model}.create.rest"), "summary": format!("Create {title}"), "tags": tag, "parameters": [slug_param(), idem_param()],
            "requestBody": { "required": true, "description": "The field values as one JSON object.", "content": { "application/json": { "schema": prop(create.as_ref(), "fields") } } },
            "responses": merge(json!({ "201": { "description": "The created record.", "headers": record_headers(), "content": { "application/json": { "schema": out(create.as_ref()) } } } }), error_responses(true, true)),
            "security": sec, "x-sotun-capability": format!("{app}.{model}.create"),
        }));
    }
    paths.insert(base.clone(), Value::Object(collection));
    let mut item = Map::new();
    if getc.is_some() {
        item.insert("get".into(), json!({
            "operationId": format!("{app}.{model}.get.rest"), "summary": format!("Get {title}"), "tags": tag, "parameters": [slug_param(), id_param()],
            "responses": merge(json!({ "200": { "description": "The record.", "headers": record_headers(), "content": { "application/json": { "schema": out(getc.as_ref()) } } } }), error_responses(true, false)),
            "security": sec, "x-sotun-capability": format!("{app}.{model}.get"),
        }));
    }
    if update.is_some() {
        item.insert("patch".into(), json!({
            "operationId": format!("{app}.{model}.update.rest"), "summary": format!("Update {title}"), "tags": tag, "parameters": [slug_param(), id_param(), if_match(), idem_param()],
            "requestBody": { "required": true, "description": "Only the fields to change, as one JSON object.", "content": { "application/json": { "schema": prop(update.as_ref(), "fields") } } },
            "responses": merge(json!({ "200": { "description": "The updated record.", "headers": record_headers(), "content": { "application/json": { "schema": out(update.as_ref()) } } } }), error_responses(true, true)),
            "security": sec, "x-sotun-capability": format!("{app}.{model}.update"),
        }));
    }
    if delete.is_some() {
        item.insert("delete".into(), json!({
            "operationId": format!("{app}.{model}.delete.rest"), "summary": format!("Delete {title}"), "description": "Archives the record (soft delete) unless the model has `archive: false`.", "tags": tag,
            "parameters": [slug_param(), id_param(), json!({ "name": "If-Match", "in": "header", "required": false, "description": "The `version` you read (or use `?version=`).", "schema": { "type": "string" } }), json!({ "name": "version", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 1 } }), idem_param()],
            "responses": merge(json!({ "200": { "description": "The delete result.", "content": { "application/json": { "schema": out(delete.as_ref()) } } } }), error_responses(true, true)),
            "security": sec, "x-sotun-capability": format!("{app}.{model}.delete"),
        }));
    }
    if !item.is_empty() {
        paths.insert(format!("{base}/{{id}}"), Value::Object(item));
    }
    if restore.is_some() {
        paths.insert(format!("{base}/{{id}}/restore"), json!({ "post": {
            "operationId": format!("{app}.{model}.restore.rest"), "summary": format!("Restore {title}"), "tags": tag, "parameters": [slug_param(), id_param(), idem_param()],
            "responses": merge(json!({ "200": { "description": "The restored record.", "headers": record_headers(), "content": { "application/json": { "schema": out(restore.as_ref()) } } } }), error_responses(true, true)),
            "security": sec, "x-sotun-capability": format!("{app}.{model}.restore"),
        } }));
    }
}

fn op(
    summary: &str,
    tag: &str,
    body: Option<Value>,
    ok: &str,
    tenant: bool,
    optional_auth: bool,
) -> Value {
    let mut o = json!({
        "summary": summary, "tags": [tag],
        "parameters": if tenant { json!([slug_param()]) } else { json!([]) },
        "responses": merge(json!({ "200": { "description": ok, "content": { "application/json": { "schema": { "type": "object" } } } } }), error_responses(tenant, body.is_some())),
        "security": if optional_auth { json!([]) } else { security(false) },
    });
    if let Some(b) = body {
        o["requestBody"] =
            json!({ "required": true, "content": { "application/json": { "schema": b } } });
    }
    o
}

fn platform_paths(paths: &mut Map<String, Value>) {
    let s = |props: Value, req: &[&str]| json!({ "type": "object", "properties": props, "required": req, "additionalProperties": false });
    let mut put = |p: &str, item: Value| {
        paths.insert(p.to_string(), item);
    };
    put(
        "/healthz",
        json!({ "get": op("Liveness + database ping", "platform", None, "`{ ok, version }`", false, true) }),
    );
    put(
        "/api/v1/capabilities",
        json!({ "get": op("Capabilities exposed on the HTTP door", "platform", None, "`{ items, apps }`", false, true) }),
    );
    put(
        "/api/openapi.json",
        json!({ "get": op("This document", "platform", None, "OpenAPI 3.1 JSON", false, true) }),
    );
    put(
        "/api/v1/auth/signup",
        json!({ "post": op("Create an account", "auth", Some(s(json!({ "email": { "type": "string", "format": "email" }, "password": { "type": "string", "minLength": 10 }, "display_name": { "type": "string" } }), &["email", "password"])), "The new user", false, true) }),
    );
    put(
        "/api/v1/auth/login",
        json!({ "post": op("Sign in (sets the session cookie, returns the session token)", "auth", Some(s(json!({ "email": { "type": "string" }, "password": { "type": "string" }, "totp": { "type": ["string", "null"], "description": "Second step (app code or recovery code). Without it an account that has one answers 401 `auth.totp_required`." } }), &["email", "password"])), "`{ user, token }`", false, true) }),
    );
    put(
        "/api/v1/auth/logout",
        json!({ "post": op("End the session", "auth", None, "`{ ok }`", false, false) }),
    );
    put(
        "/api/v1/auth/password",
        json!({ "post": op("Change the own password (login session only; ends the other sessions)", "auth", Some(s(json!({ "current_password": { "type": "string" }, "new_password": { "type": "string", "minLength": 10 } }), &["current_password", "new_password"])), "`{ ok }`", false, false) }),
    );
    let pw =
        json!({ "type": "string", "description": "Left out by an account that has no password." });
    let code = json!({ "type": "string" });
    put(
        "/api/v1/auth/totp",
        json!({ "get": op("Is the second sign-in step on (login session only)", "auth", None, "`{ enabled, recovery_left }`", false, false) }),
    );
    put(
        "/api/v1/auth/totp/setup",
        json!({ "post": op("Start the second sign-in step: a new secret for an authenticator app", "auth", Some(s(json!({ "current_password": pw }), &[])), "`{ secret, otpauth_url }`", false, false) }),
    );
    put(
        "/api/v1/auth/totp/enable",
        json!({ "post": op("Turn the second step on with a code of the app; the recovery codes are shown once", "auth", Some(s(json!({ "code": code }), &["code"])), "`{ recovery_codes }`", false, false) }),
    );
    put(
        "/api/v1/auth/totp/disable",
        json!({ "post": op("Turn the second step off (password and a code)", "auth", Some(s(json!({ "current_password": pw, "code": code }), &["code"])), "`{ ok }`", false, false) }),
    );
    put(
        "/api/v1/auth/me",
        json!({ "get": op("The signed-in user and their workspaces", "auth", None, "User", false, false) }),
    );
    put(
        "/api/v1/auth/tokens",
        json!({
            "get": op("List your API tokens (never the secret)", "auth", None, "`{ items: [{ id, name, prefix, tenant_id, created_at, last_used_at, expires_at }] }`", false, false),
            "post": op("Create an API token (shown once). Needs a login session, not another token.", "auth", Some(s(json!({ "name": { "type": "string" }, "tenant_id": { "type": ["string", "null"], "format": "uuid", "description": "Pin the token to one workspace." }, "expires_in_days": { "type": ["integer", "null"], "minimum": 1, "maximum": 365, "default": 90, "description": "Days until the token expires; 90 when left out." } }), &["name"])), "`{ id, token, ... }`", false, false),
        }),
    );
    put(
        "/api/v1/auth/tokens/{id}",
        json!({ "delete": { "summary": "Revoke an API token", "tags": ["auth"], "parameters": [id_param()],
        "responses": merge(json!({ "200": { "description": "`{ ok }`", "content": { "application/json": { "schema": { "type": "object" } } } } }), error_responses(false, true)), "security": security(false) } }),
    );
    put(
        "/api/v1/tenants",
        json!({
            "get": op("Your workspaces", "tenancy", None, "`{ items }`", false, false),
            "post": op("Create a workspace (you become owner)", "tenancy", Some(s(json!({ "slug": { "type": "string" }, "name": { "type": "string" } }), &["slug", "name"])), "The workspace", false, false),
        }),
    );
    put(
        "/api/v1/t/{slug}",
        json!({ "get": op("Workspace details and your roles", "tenancy", None, "Workspace", true, false) }),
    );
    put(
        "/api/v1/t/{slug}/meta",
        json!({ "get": op("App, model, view and workflow definitions in the shape the web UI kit reads", "platform", None, "`{ apps: [{ app, version, title, models, views, workflows? }] }`", true, false) }),
    );
    put(
        "/api/v1/t/{slug}/members",
        json!({ "get": op("Members of the workspace", "tenancy", None, "`{ items }`", true, false) }),
    );
    put(
        "/api/v1/t/{slug}/members/{user_id}",
        json!({
            "patch": { "summary": "Set a member's roles (admin)", "tags": ["tenancy"], "parameters": [slug_param(), json!({ "name": "user_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } })],
                "requestBody": { "required": true, "content": { "application/json": { "schema": s(json!({ "roles": { "type": "array", "items": { "type": "string" } } }), &["roles"]) } } },
                "responses": merge(json!({ "200": { "description": "`{ ok }`", "content": { "application/json": { "schema": { "type": "object" } } } } }), error_responses(true, true)), "security": security(false) },
            "delete": { "summary": "Remove a member (admin)", "tags": ["tenancy"], "parameters": [slug_param(), json!({ "name": "user_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } })],
                "responses": merge(json!({ "200": { "description": "`{ ok }`", "content": { "application/json": { "schema": { "type": "object" } } } } }), error_responses(true, true)), "security": security(false) },
        }),
    );
    put(
        "/api/v1/t/{slug}/invites",
        json!({ "post": op("Invite a person by email (admin)", "tenancy", Some(s(json!({ "email": { "type": "string", "format": "email" }, "roles": { "type": "array", "items": { "type": "string" }, "default": ["member"] } }), &["email"])), "The invite", true, false) }),
    );
    put(
        "/api/v1/invites/accept",
        json!({ "post": op("Accept an invite", "tenancy", Some(s(json!({ "token": { "type": "string" } }), &["token"])), "`{ tenant }`", false, false) }),
    );
    put(
        "/api/v1/t/{slug}/notifications",
        json!({ "get": op("Your notifications in this workspace", "notify", None, "`{ items }`", true, false) }),
    );
    put(
        "/api/v1/t/{slug}/notifications/{id}/read",
        json!({ "post": { "summary": "Mark a notification read", "tags": ["notify"], "parameters": [slug_param(), id_param()],
        "responses": merge(json!({ "200": { "description": "`{ ok }`", "content": { "application/json": { "schema": { "type": "object" } } } } }), error_responses(true, true)), "security": security(false) } }),
    );
    put(
        "/api/v1/t/{slug}/events",
        json!({ "get": { "summary": "Server-sent events of the workspace (realtime)", "tags": ["realtime"], "parameters": [slug_param()],
        "responses": merge(json!({ "200": { "description": "`text/event-stream`", "content": { "text/event-stream": { "schema": { "type": "string" } } } } }), error_responses(true, false)), "security": security(false) } }),
    );
    put(
        "/mcp",
        json!({ "post": { "summary": "MCP (Model Context Protocol), Streamable HTTP, workspace from the token pin (else use `/mcp/{slug}`)", "tags": ["mcp"], "parameters": [],
        "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "description": "A JSON-RPC 2.0 message or batch." } } } },
        "responses": { "200": { "description": "JSON-RPC response", "content": { "application/json": { "schema": { "type": "object" } } } }, "202": { "description": "Accepted (notification)" }, "401": problem_response("No or invalid credential."), "405": problem_response("Only POST is supported.") },
        "security": security(false) } }),
    );
    put(
        "/mcp/{slug}",
        json!({ "post": { "summary": "MCP for one workspace", "tags": ["mcp"], "parameters": [slug_param()],
        "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "description": "A JSON-RPC 2.0 message or batch." } } } },
        "responses": { "200": { "description": "JSON-RPC response", "content": { "application/json": { "schema": { "type": "object" } } } }, "202": { "description": "Accepted (notification)" }, "401": problem_response("No or invalid credential."), "404": problem_response("Workspace not found or not a member.") },
        "security": security(false) } }),
    );
}

/// The whole document. `server_url` becomes `servers[0]` when given.
pub fn build(kernel: &Kernel, server_url: Option<&str>) -> Value {
    let mut paths = Map::new();
    platform_paths(&mut paths);
    for (p, m, id) in [
        ("/api/v1/auth/signup", "post", "signup"),
        ("/api/v1/auth/login", "post", "login"),
        ("/api/v1/auth/logout", "post", "logout"),
        ("/api/v1/auth/me", "get", "me"),
        ("/api/v1/auth/password", "post", "changePassword"),
        ("/api/v1/tenants", "get", "listTenants"),
        ("/api/v1/tenants", "post", "createTenant"),
        ("/api/v1/t/{slug}/meta", "get", "getMeta"),
        ("/api/v1/t/{slug}/notifications", "get", "listNotifications"),
        ("/api/v1/t/{slug}/members", "get", "listMembers"),
    ] {
        if let Some(op) = paths.get_mut(p).and_then(|i| i.get_mut(m)) {
            op["operationId"] = json!(id);
        }
    }

    let mut caps = kernel.capabilities_snapshot(Door::Http);
    caps.sort_by(|a, b| a.id.cmp(&b.id));
    let mut tags: std::collections::BTreeSet<String> =
        ["platform", "auth", "tenancy", "notify", "realtime", "mcp"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    for c in &caps {
        tags.insert(c.owner.clone());
        let path = if c.tenant_scoped {
            format!("/api/v1/t/{{slug}}/cap/{}", c.id)
        } else {
            format!("/api/v1/cap/{}", c.id)
        };
        paths.insert(path, json!({ "post": cap_operation(c) }));
    }

    if let Ok(AppCatalog(apps)) = kernel.resource::<AppCatalog>().map(|a| (*a).clone()) {
        for app in &apps {
            for (key, model) in &app.models {
                let title = model.title.get("en").to_string();
                model_paths(&mut paths, kernel, &app.app, key, &title);
                tags.insert(format!("{}.{}", app.app, key));
            }
        }
    }

    let mut doc = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Sotun API",
            "version": env!("CARGO_PKG_VERSION"),
            "summary": "Generated from the capability registry and the app definitions.",
            "description": "Every operation is a kernel capability: the same capability is available as an MCP tool, a CLI command and a REST route, with one authorization path. Errors are `application/problem+json` with a stable `code` and per-field `errors[]` (JSON pointer `path`, `code`, `message`, `hint`).\n\nAuthentication: `Authorization: Bearer <API token or session token>`; browsers use the `sotun_session` cookie and must send the header `X-Sotun: 1` on writes (CSRF rule).",
            "license": { "name": "see repository" },
        },
        "tags": tags.iter().map(|t| json!({ "name": t })).collect::<Vec<_>>(),
        "paths": Value::Object(paths),
        "components": {
            "securitySchemes": {
                "bearerAuth": { "type": "http", "scheme": "bearer", "description": "API token (`stn_...`, created with `sotun token create`) or a session token from login." },
                "cookieAuth": { "type": "apiKey", "in": "cookie", "name": sotun_auth::SESSION_COOKIE, "description": "Browser session. Writes also need the header `X-Sotun: 1`." },
            },
            "schemas": {
                "Problem": {
                    "type": "object",
                    "description": "RFC 9457 problem details with Sotun extensions.",
                    "properties": {
                        "type": { "type": "string", "examples": ["urn:sotun:problem:validation.failed"] },
                        "status": { "type": "integer" },
                        "code": { "type": "string", "description": "Stable machine code, safe to branch on." },
                        "detail": { "type": "string" },
                        "errors": { "type": "array", "items": { "$ref": "#/components/schemas/FieldError" } },
                        "retry_after_secs": { "type": "integer" },
                    },
                    "required": ["status", "code"],
                },
                "FieldError": {
                    "type": "object",
                    "properties": { "path": { "type": "string", "description": "JSON pointer into the request body, e.g. `/fields/name`." }, "code": { "type": "string" }, "message": { "type": "string" }, "hint": { "type": "string" } },
                    "required": ["path", "code", "message"],
                },
            },
        },
        "security": [{ "bearerAuth": [] }, { "cookieAuth": [] }],
    });
    kotlin_friendly_ids(&mut doc);
    if let Some(u) = server_url {
        doc["servers"] = json!([{ "url": u.trim_end_matches('/') }]);
    }
    doc
}

/// lowerCamelCase an operation id so typed-client generators (Kotlin, Swift, TS) get valid, readable
/// method names: `dp.van.list.rest` becomes `dpVanListRest`. The original id stays in
/// `x-sotun-operation-id`; collisions get a numeric suffix so ids stay unique (D-OAS-IDS, DP App G6).
fn camel_id(raw: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if out.is_empty() {
                out.push(ch.to_ascii_lowercase());
            } else if up {
                out.push(ch.to_ascii_uppercase());
            } else {
                out.push(ch);
            }
            up = false;
        } else {
            up = true;
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert_str(0, "op");
    }
    out
}

fn kotlin_friendly_ids(doc: &mut Value) {
    let mut seen = std::collections::HashSet::new();
    let Some(paths) = doc.get_mut("paths").and_then(Value::as_object_mut) else {
        return;
    };
    for item in paths.values_mut() {
        let Some(item) = item.as_object_mut() else {
            continue;
        };
        for op in item.values_mut() {
            let Some(raw) = op
                .get("operationId")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            let base = camel_id(&raw);
            let mut id = base.clone();
            let mut n = 2;
            while !seen.insert(id.clone()) {
                id = format!("{base}{n}");
                n += 1;
            }
            op["x-sotun-operation-id"] = json!(raw);
            op["operationId"] = json!(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::camel_id;
    #[test]
    fn ids_are_camel_case() {
        assert_eq!(camel_id("dp.van.list.rest"), "dpVanListRest");
        assert_eq!(camel_id("listTenants"), "listTenants");
        assert_eq!(
            camel_id("sotun.system.health-check"),
            "sotunSystemHealthCheck"
        );
        assert_eq!(camel_id("9x"), "op9x");
    }
}
