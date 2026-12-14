//! M8 files battery over REST and MCP: upload, download, list, delete, the size and type limits,
//! tenant isolation, default-deny for plain members and the audit trail.
mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{Actor, Harness};
use serde_json::{Value, json};
use sotun_files::{FileService, FilesConfig};
use sotun_kernel::{Ctx, Door};
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

fn rpc(id: i64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// A request with a raw (non JSON) body.
async fn raw(
    h: &Harness,
    method: Method,
    path: &str,
    token: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"));
    if let Some(ct) = content_type {
        b = b.header(header::CONTENT_TYPE, ct);
    }
    let resp = h
        .app
        .clone()
        .oneshot(b.body(Body::from(body)).unwrap())
        .await
        .expect("infallible");
    let (parts, body) = resp.into_parts();
    let bytes = axum::body::to_bytes(body, 32 * 1024 * 1024).await.unwrap();
    (parts.status, parts.headers, bytes.to_vec())
}

async fn upload(h: &Harness, a: &Actor, name: &str, ct: &str, bytes: &[u8]) -> (StatusCode, Value) {
    let (s, _, body) = raw(
        h,
        Method::POST,
        &Harness::url(a, &format!("files?name={name}")),
        &a.token,
        Some(ct),
        bytes.to_vec(),
    )
    .await;
    (s, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn audit_count(h: &Harness, a: &Actor, action: &str) -> usize {
    let (s, v) = h
        .call(
            a,
            "sotun.audit.list",
            json!({ "action": action, "limit": 50 }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["items"].as_array().map(Vec::len).unwrap_or(0)
}

#[tokio::test]
async fn upload_download_list_delete_round_trip() {
    let Some(h) = harness!() else { return };
    let a = h.actor("filea").await;
    let (s, meta) = upload(&h, &a, "report.pdf", "application/pdf", b"%PDF-1.4 hello").await;
    assert_eq!(s, StatusCode::CREATED, "{meta}");
    assert_eq!(meta["name"], "report.pdf");
    assert_eq!(meta["content_type"], "application/pdf");
    assert_eq!(meta["size"], 14);
    assert_eq!(meta["sha256"].as_str().unwrap().len(), 64);
    let id = meta["id"].as_str().unwrap().to_string();

    // bytes come back exactly, as a download that the browser must not render
    let (s, headers, bytes) = raw(
        &h,
        Method::GET,
        &Harness::url(&a, &format!("files/{id}")),
        &a.token,
        None,
        vec![],
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(bytes, b"%PDF-1.4 hello");
    assert_eq!(headers["content-type"], "application/pdf");
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(headers["x-content-type-options"], "nosniff");

    let (s, list) = h.get(&a, &Harness::url(&a, "files")).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["id"] == id.as_str())
    );

    let (s, _, v) = h
        .send(
            Method::DELETE,
            &Harness::url(&a, &format!("files/{id}")),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _, _) = raw(
        &h,
        Method::GET,
        &Harness::url(&a, &format!("files/{id}")),
        &a.token,
        None,
        vec![],
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    assert!(audit_count(&h, &a, "files.file.upload").await >= 1);
    assert!(audit_count(&h, &a, "files.file.delete").await >= 1);
}

#[tokio::test]
async fn images_are_attachments_unless_asked_inline_and_names_are_cleaned() {
    let Some(h) = harness!() else { return };
    let a = h.actor("fileb").await;
    let (s, meta) = upload(&h, &a, "..%2F..%2Fetc%2Fshot.png", "image/png", PNG).await;
    assert_eq!(s, StatusCode::CREATED, "{meta}");
    let name = meta["name"].as_str().unwrap();
    assert!(!name.contains('/') && !name.contains(".."), "{name}");
    let id = meta["id"].as_str().unwrap();
    let get = |q: &str| {
        let path = Harness::url(&a, &format!("files/{id}{q}"));
        let (h, a) = (&h, &a);
        async move { raw(h, Method::GET, &path, &a.token, None, vec![]).await }
    };
    let (_, hd, _) = get("").await;
    assert!(
        hd["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    let (_, hd, _) = get("?inline=1").await;
    assert!(
        hd["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("inline;")
    );
    // a non-image is never inline, even when asked
    let (_, meta) = upload(&h, &a, "n.txt", "text/plain", b"hi").await;
    let (_, hd, _) = raw(
        &h,
        Method::GET,
        &Harness::url(
            &a,
            &format!("files/{}?inline=1", meta["id"].as_str().unwrap()),
        ),
        &a.token,
        None,
        vec![],
    )
    .await;
    assert!(
        hd["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
}

#[tokio::test]
async fn size_and_type_limits_have_stable_codes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("filec").await;
    let (s, v) = upload(&h, &a, "a.exe", "application/x-msdownload", b"MZ....").await;
    assert_eq!(
        (s, v["code"].as_str()),
        (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Some("file.type_not_allowed")
        ),
        "{v}"
    );
    // declared PNG that is not one
    let (s, v) = upload(&h, &a, "a.png", "image/png", b"this is text").await;
    assert_eq!(
        (s, v["code"].as_str()),
        (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Some("file.type_mismatch")
        ),
        "{v}"
    );
    let (s, v) = upload(&h, &a, "empty.txt", "text/plain", b"").await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("file.empty")),
        "{v}"
    );
    // one byte over the default 10 MiB limit
    let big = vec![b'a'; 10 * 1024 * 1024 + 1];
    let (s, v) = upload(&h, &a, "big.txt", "text/plain", &big).await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, Some("file.too_large")),
        "{v}"
    );
}

#[tokio::test]
async fn another_workspace_cannot_read_list_or_delete_the_file() {
    let Some(h) = harness!() else { return };
    let a = h.actor("fileiso-a").await;
    let b = h.actor("fileiso-b").await;
    let (_, meta) = upload(&h, &a, "secret.txt", "text/plain", b"top secret").await;
    let id = meta["id"].as_str().unwrap().to_string();

    // b asks for a's file through b's own workspace: not found
    let (s, _, _) = raw(
        &h,
        Method::GET,
        &Harness::url(&b, &format!("files/{id}")),
        &b.token,
        None,
        vec![],
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = h
        .send(
            Method::DELETE,
            &Harness::url(&b, &format!("files/{id}")),
            Some(&b.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, list) = h.get(&b, &Harness::url(&b, "files")).await;
    assert!(!list.to_string().contains(&id), "{list}");
    // b's token against a's workspace is refused outright
    let (s, _, _) = raw(
        &h,
        Method::GET,
        &Harness::url(&a, &format!("files/{id}")),
        &b.token,
        None,
        vec![],
    )
    .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND || s == StatusCode::UNAUTHORIZED,
        "{s}"
    );
    // and a still has it
    let (s, _, bytes) = raw(
        &h,
        Method::GET,
        &Harness::url(&a, &format!("files/{id}")),
        &a.token,
        None,
        vec![],
    )
    .await;
    assert_eq!((s, bytes.as_slice()), (StatusCode::OK, &b"top secret"[..]));
}

#[tokio::test]
async fn a_plain_member_is_denied_by_default() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("filem").await;
    let m = h.member(&owner, "filemm", &["member"]).await;
    let (_, meta) = upload(&h, &owner, "x.txt", "text/plain", b"x").await;
    let (s, v) = upload(&h, &m, "y.txt", "text/plain", b"y").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let (s, _) = h.get(&m, &Harness::url(&m, "files")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = raw(
        &h,
        Method::GET,
        &Harness::url(&m, &format!("files/{}", meta["id"].as_str().unwrap())),
        &m.token,
        None,
        vec![],
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mcp_uploads_and_lists_but_never_streams_bytes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("filemcp").await;
    let (_, r) = h
        .mcp(&a.slug, &a.token, rpc(1, "tools/list", json!({})))
        .await;
    let names = r.unwrap()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(
        names.contains(&"files__file__upload".to_string()),
        "{names:?}"
    );
    assert!(names.contains(&"files__file__list".to_string()));
    assert!(
        !names.contains(&"files__file__download".to_string()),
        "download stays off MCP"
    );

    let call = |id, name: &str, args: Value| {
        rpc(id, "tools/call", json!({ "name": name, "arguments": args }))
    };
    // "hello" in base64
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            call(
                2,
                "files__file__upload",
                json!({"name": "n.txt", "content_type": "text/plain", "data_base64": "aGVsbG8="}),
            ),
        )
        .await;
    let r = r.unwrap();
    assert_ne!(r["result"]["isError"], true, "{r}");
    assert!(r.to_string().contains("n.txt"));
    let (_, r) = h
        .mcp(&a.slug, &a.token, call(3, "files__file__list", json!({})))
        .await;
    assert!(r.unwrap().to_string().contains("n.txt"));
    // a type mismatch surfaces as a tool error with the stable code
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            call(
                4,
                "files__file__upload",
                json!({"name": "p.png", "content_type": "image/png", "data_base64": "aGVsbG8="}),
            ),
        )
        .await;
    let r = r.unwrap();
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r.to_string().contains("file.type_mismatch"), "{r}");
}

/// A `file` field stores what the server knows about the upload, never what the client claims.
#[tokio::test]
async fn file_field_is_resolved_against_the_workspace_files() {
    let Some(h) = harness!() else { return };
    let a = h.actor("ffielda").await;
    let b = h.actor("ffieldb").await;
    let (s, mine) = upload(&h, &a, "mine.pdf", "application/pdf", b"%PDF-1.4 mine").await;
    assert_eq!(s, StatusCode::CREATED, "{mine}");
    let (s, other) = upload(&h, &b, "theirs.pdf", "application/pdf", b"%PDF-1.4 theirs").await;
    assert_eq!(s, StatusCode::CREATED, "{other}");

    // a forged object: only the id is trusted, the rest is rebuilt from the files table
    let forged = json!({
        "id": mine["id"], "name": "evil.exe", "content_type": "application/x-msdownload",
        "size": 1, "sha256": "0", "extra": "x"
    });
    let doc = h
        .create_ok(
            &a,
            "document",
            json!({ "title": "d1", "attachment": forged }),
        )
        .await;
    assert_eq!(doc["attachment"]["id"], mine["id"], "{doc}");
    assert_eq!(doc["attachment"]["name"], "mine.pdf", "{doc}");
    assert_eq!(
        doc["attachment"]["content_type"], "application/pdf",
        "{doc}"
    );
    assert_eq!(doc["attachment"]["size"], mine["size"], "{doc}");
    assert_eq!(doc["attachment"]["sha256"], mine["sha256"], "{doc}");
    assert!(doc["attachment"].get("extra").is_none(), "{doc}");

    // bad values are validation errors with a path, never a stored value
    let missing = "00000000-0000-7000-8000-000000000000";
    for bad in [
        json!({ "id": missing }),
        json!({ "id": other["id"] }), // another workspace's file is just not found
        json!({ "id": "not-a-uuid" }),
        json!({ "name": "no id" }),
        json!("a string"),
        json!(42),
    ] {
        let (s, v) = h
            .create(
                &a,
                "document",
                json!({ "title": "bad", "attachment": bad.clone() }),
            )
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {v}");
        assert!(v.to_string().contains("/fields/attachment"), "{bad}: {v}");
    }

    // update: a patch is resolved the same way, and null clears the field
    let id = doc["id"].as_str().unwrap();
    let version = doc["version"].as_i64().unwrap();
    let (s, v) = h
        .patch(
            &a,
            "document",
            id,
            version,
            json!({ "attachment": { "id": other["id"] } }),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let (s, v) = h
        .patch(&a, "document", id, version, json!({ "attachment": null }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["attachment"].is_null(), "{v}");
}

/// Enum fields can be part of a model's `fulltext` (the index casts them to text).
#[tokio::test]
async fn enum_fulltext_field_is_searchable() {
    let Some(h) = harness!() else { return };
    let a = h.actor("fenum").await;
    h.create_ok(
        &a,
        "document",
        json!({ "title": "alpha", "kind": "contract" }),
    )
    .await;
    h.create_ok(
        &a,
        "document",
        json!({ "title": "beta", "kind": "invoice" }),
    )
    .await;
    let (s, v) = h
        .get(&a, &Harness::url(&a, "shop/document?q=contract"))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let titles: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["title"].as_str())
        .collect();
    assert_eq!(titles, vec!["alpha"], "{v}");
}

#[tokio::test]
async fn media_streams_with_ranges_and_has_its_own_limit() {
    let Some(h) = harness!() else { return };
    let a = h.actor("media").await;
    // bigger than the 10 MiB limit of other types
    let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
    wav.extend((0..12 * 1024 * 1024usize).map(|i| (i % 251) as u8));
    let (s, meta) = upload(&h, &a, "voice.wav", "audio/wav", &wav).await;
    assert_eq!(s, StatusCode::CREATED, "{meta}");
    assert_eq!(meta["size"], wav.len());
    let id = meta["id"].as_str().unwrap().to_string();
    let url = Harness::url(&a, &format!("files/{id}?inline"));

    let (s, headers, bytes) = raw(&h, Method::GET, &url, &a.token, None, vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(bytes == wav, "whole file");
    assert_eq!(headers["accept-ranges"], "bytes");
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("inline;")
    );

    let get = |range: &'static str| {
        let req = Request::builder()
            .uri(&url)
            .header("authorization", format!("Bearer {}", a.token))
            .header(header::RANGE, range)
            .body(Body::empty())
            .unwrap();
        let app = h.app.clone();
        async move {
            let (parts, body) = app.oneshot(req).await.expect("infallible").into_parts();
            let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
            (parts.status, parts.headers, bytes.to_vec())
        }
    };
    let (s, headers, bytes) = get("bytes=100000-100009").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(bytes, &wav[100000..100010]);
    assert_eq!(headers["content-length"], "10");
    assert_eq!(
        headers["content-range"],
        format!("bytes 100000-100009/{}", wav.len()).as_str()
    );
    let (s, _, _) = get("bytes=99999999-").await;
    assert_eq!(s, StatusCode::RANGE_NOT_SATISFIABLE);

    // the JSON door does not carry large media
    let (s, v) = h.call(&a, "files.file.download", json!({ "id": id })).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    // a made-up ticket stores nothing
    let (s, v) = h
        .call(
            &a,
            "files.file.upload",
            json!({ "name": "x", "content_type": "audio/wav", "upload_ticket": id }),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
}

#[tokio::test]
async fn signed_links_work_without_login_and_die_with_the_membership() {
    let Some(h) = harness!() else { return };
    let a = h.actor("filel").await;
    let other = h.actor("filem").await;
    let m = h.member(&a, "filen", &["member"]).await;
    let (_, meta) = upload(&h, &a, "clip.txt", "text/plain", b"secret bytes").await;
    let id = meta["id"].as_str().unwrap().to_string();
    let path = Harness::url(&a, &format!("files/{id}/link"));

    // no login: no file and no link
    let open = |uri: String| {
        let h = &h;
        async move {
            let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
            let resp = h.app.clone().oneshot(req).await.expect("infallible");
            let status = resp.status();
            let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            (status, body.to_vec())
        }
    };
    let (s, _) = open(Harness::url(&a, &format!("files/{id}"))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // a plain member has no file rights, another workspace does not see the file
    let (s, _, _) = raw(&h, Method::POST, &path, &m.token, None, vec![]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let theirs = Harness::url(&other, &format!("files/{id}/link"));
    let (s, _, _) = raw(&h, Method::POST, &theirs, &other.token, None, vec![]).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // an admin issues a link, then loses the workspace
    let b = h.member(&a, "fileo", &["admin"]).await;
    let (s, _, body) = raw(&h, Method::POST, &path, &b.token, None, vec![]).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let v: Value = serde_json::from_slice(&body).unwrap();
    let url = v["url"].as_str().unwrap().to_string();
    let (s, bytes) = open(url.clone()).await;
    assert_eq!(
        (s, bytes.as_slice()),
        (StatusCode::OK, &b"secret bytes"[..])
    );
    let (s, _) = open(format!("{url}x")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let off = json!({ "user_id": b.user_id, "active": false });
    let (s, v) = h.call(&a, "sotun.member.set_active", off).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _) = open(url).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_file_field_is_attached_read_back_and_discarded() {
    let Some(h) = harness!() else { return };
    let a = h.actor("fileattach").await;
    let files = FileService::from_config(FilesConfig::from_env(&h.cfg.data_dir).unwrap()).unwrap();
    let principal = sotun_types::Principal {
        user_id: Some(a.user_id),
        tenant_id: Some(a.tenant_id),
        roles: vec!["owner".into()],
        ..Default::default()
    };
    let ctx = Ctx::new(&h.state.kernel, principal, Door::Internal);

    let input = json!({ "name": "p.png", "content_type": "image/png", "data_base64": "iVBORw0KGgoAAAANSUhEUg==" });
    let field = files.attach(&h.pool, &ctx, &input).await.unwrap();
    let url = files
        .data_url(&h.pool, &ctx, &field)
        .await
        .unwrap()
        .unwrap();
    assert!(
        url.starts_with("data:image/png;base64,iVBORw0KGgo"),
        "{url}"
    );

    let bad = json!({ "name": "p.png", "content_type": "image/png", "data_base64": "!!" });
    assert_eq!(
        files.attach(&h.pool, &ctx, &bad).await.unwrap_err().status,
        422
    );
    assert!(
        files
            .data_url(&h.pool, &ctx, &Value::Null)
            .await
            .unwrap()
            .is_none()
    );

    files.discard(&h.pool, &ctx, &field).await.unwrap();
    assert!(
        files
            .data_url(&h.pool, &ctx, &field)
            .await
            .unwrap()
            .is_none()
    );
    // discarding twice is fine
    files.discard(&h.pool, &ctx, &field).await.unwrap();
}

/// A real PNG of the given size.
fn real_png(w: u32, h: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(w, h)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}
#[tokio::test]
async fn thumbnails_are_scaled_jpegs_with_their_own_etag() {
    let Some(h) = harness!() else { return };
    let a = h.actor("filethumb").await;
    let (s, meta) = upload(&h, &a, "big.png", "image/png", &real_png(640, 320)).await;
    assert_eq!(s, StatusCode::CREATED, "{meta}");
    let id = meta["id"].as_str().unwrap();
    let get = |q: &str| {
        let path = Harness::url(&a, &format!("files/{id}{q}"));
        let (h, a) = (&h, &a);
        async move { raw(h, Method::GET, &path, &a.token, None, vec![]).await }
    };
    let (s, hd, body) = get("?thumb=100").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(hd["content-type"], "image/jpeg");
    let img = image::load_from_memory(&body).unwrap();
    assert_eq!((img.width(), img.height()), (100, 50));
    let etag = hd["etag"].to_str().unwrap().to_string();
    assert!(etag.ends_with("-t100\""), "{etag}");
    // same version again: 304
    let path = Harness::url(&a, &format!("files/{id}?thumb=100"));
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {}", a.token))
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
    // junk value: stable error code, no bytes
    let (s, _, _) = get("?thumb=abc").await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    // the original is untouched
    let (_, hd, body) = get("").await;
    assert_eq!(hd["content-type"], "image/png");
    assert_eq!(body, real_png(640, 320));
    // a stranger still cannot get a thumbnail of it
    let b = h.actor("filethumb2").await;
    let (s, _, _) = raw(
        &h,
        Method::GET,
        &Harness::url(&b, &format!("files/{id}?thumb=100")),
        &b.token,
        None,
        vec![],
    )
    .await;
    assert_ne!(s, StatusCode::OK);
}

/// DP App item 14a: an app policy may let non-admins upload, but only small photos and a quota.
#[tokio::test]
async fn app_granted_upload_is_limited_to_photos_and_a_quota() {
    let root = std::env::temp_dir().join(format!("sotun-fu-{}", uuid::Uuid::new_v4().simple()));
    let dir = root.join("shopx");
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(
        dir.join("app.yaml"),
        "app: shopx
version: 0.1.0
title: shopx
",
    )
    .unwrap();
    std::fs::write(
        dir.join("models/item.yaml"),
        "title: Item
title_plural: Items
display: name
fields:
  name: { type: string }
",
    )
    .unwrap();
    std::fs::write(
        dir.join("policies.yaml"),
        "permit:
  - roles: [member]
    capabilities: [\"files.file.upload\"]
",
    )
    .unwrap();
    let Some(h) = Harness::with_apps(root).await else {
        return;
    };
    let a = h.actor("fileq").await;
    let m = h.member(&a, "fileqm", &["member"]).await;
    // a granted member may upload a photo ...
    let (s, meta) = upload(&h, &m, "p.png", "image/png", PNG).await;
    assert_eq!(s, StatusCode::CREATED, "{meta}");
    // ... but not a document, and not a download or a list
    let (s, v) = upload(&h, &m, "r.pdf", "application/pdf", b"%PDF-1.4 hello").await;
    assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{v}");
    let (s, _, _) = raw(
        &h,
        Method::GET,
        &Harness::url(&m, "files"),
        &m.token,
        None,
        vec![],
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // the admin is not limited by the photo rule
    let (s, v) = upload(&h, &a, "r.pdf", "application/pdf", b"%PDF-1.4 hello").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    // the per-user daily quota (30) stops the 31st photo
    for i in 0..29 {
        let (s, v) = upload(&h, &m, "p.png", "image/png", PNG).await;
        assert_eq!(s, StatusCode::CREATED, "photo {i}: {v}");
    }
    let (s, v) = upload(&h, &m, "p.png", "image/png", PNG).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
}
