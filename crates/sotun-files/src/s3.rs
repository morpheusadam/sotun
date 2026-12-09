//! Minimal S3-compatible client: PUT / GET / DELETE object over path-style URLs, signed with
//! AWS Signature Version 4. Works with AWS S3, MinIO, Garage, Cloudflare R2 and others.
//! Whole objects only (the size limit keeps bodies small), no multipart.

use futures_util::future::BoxFuture;
use futures_util::stream::{self, StreamExt as _};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use sotun_types::{Error, Result};

use crate::config::S3Config;
use crate::store::{ByteStream, FileStore, storage_failed};

type HmacSha256 = Hmac<Sha256>;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <HmacSha256 as KeyInit>::new_from_slice(key).expect("hmac accepts any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

/// RFC 3986 percent-encoding as SigV4 wants it: unreserved bytes stay, `/` stays when `keep_slash`.
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub struct SignInput<'a> {
    pub method: &'a str,
    /// Already encoded, e.g. `/bucket/key`.
    pub canonical_uri: &'a str,
    pub query: &'a str,
    /// Lowercase names, sorted, trimmed values; must include `host` and `x-amz-date`.
    pub headers: &'a [(&'a str, String)],
    pub payload_hash: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    pub access_key: &'a str,
    pub secret_key: &'a str,
    /// `YYYYMMDDTHHMMSSZ`
    pub amz_date: &'a str,
}

/// Returns `(signature_hex, authorization_header_value)`.
pub fn sign(i: &SignInput) -> (String, String) {
    let date = &i.amz_date[..8];
    let canonical_headers: String = i
        .headers
        .iter()
        .map(|(k, v)| format!("{k}:{v}\n"))
        .collect();
    let signed_headers = i
        .headers
        .iter()
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        i.method, i.canonical_uri, i.query, canonical_headers, signed_headers, i.payload_hash
    );
    let scope = format!("{date}/{}/{}/aws4_request", i.region, i.service);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{scope}\n{}",
        i.amz_date,
        sha256_hex(canonical.as_bytes())
    );
    let k = hmac(format!("AWS4{}", i.secret_key).as_bytes(), date.as_bytes());
    let k = hmac(&k, i.region.as_bytes());
    let k = hmac(&k, i.service.as_bytes());
    let k = hmac(&k, b"aws4_request");
    let signature = hex(&hmac(&k, to_sign.as_bytes()));
    let auth = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        i.access_key
    );
    (signature, auth)
}

fn amz_now() -> String {
    let t = time::OffsetDateTime::now_utc();
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// Upper bound for one object read into memory (uploads are capped far lower by the service).
const MAX_OBJECT_BYTES: u64 = 256 * 1024 * 1024;

pub struct S3Store {
    cfg: S3Config,
    client: reqwest::Client,
    host: String,
}

impl S3Store {
    pub fn new(cfg: S3Config) -> Result<Self> {
        crate::tls::ensure_crypto_provider();
        let mut cfg = cfg;
        let url = reqwest::Url::parse(&cfg.endpoint).map_err(|e| {
            Error::internal().detail(format!("SOTUN_FILES_S3_ENDPOINT is not a URL: {e}"))
        })?;
        // The signature covers `/bucket/key` only, so an endpoint with its own path (or query,
        // or credentials) would be signed for a different URI than the one requested.
        if !matches!(url.scheme(), "http" | "https")
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::internal().detail(
                "SOTUN_FILES_S3_ENDPOINT must be a bare http(s)://host[:port] URL (no path, query or credentials)",
            ));
        }
        cfg.endpoint = cfg.endpoint.trim_end_matches('/').to_string();
        let host = match (url.host_str(), url.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => return Err(Error::internal().detail("SOTUN_FILES_S3_ENDPOINT has no host")),
        };
        // Never follow redirects: a hostile or misconfigured endpoint must not bounce signed
        // requests (or the stored bytes) to another host.
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| storage_failed("http client", e))?;
        Ok(Self { cfg, client, host })
    }

    async fn call(
        &self,
        method: reqwest::Method,
        key: &str,
        body: Vec<u8>,
        content_type: Option<&str>,
    ) -> Result<reqwest::Response> {
        let path = self.object_path(key)?;
        let payload_hash = sha256_hex(&body);
        let rb = self.signed(method, &path, payload_hash);
        let rb = match content_type {
            Some(ct) => rb.header("content-type", ct),
            None => rb,
        };
        rb.body(body)
            .send()
            .await
            .map_err(|e| storage_failed("s3 request", e))
    }

    fn object_path(&self, key: &str) -> Result<String> {
        if !crate::store::valid_key(key) {
            return Err(Error::bad_request("file.bad_key").detail("invalid storage key"));
        }
        Ok(format!(
            "/{}/{}{}",
            uri_encode(&self.cfg.bucket, false),
            uri_encode(&self.cfg.prefix, true),
            uri_encode(key, true)
        ))
    }

    /// A request signed over host, date and payload hash (other headers need no signature).
    fn signed(
        &self,
        method: reqwest::Method,
        path: &str,
        payload_hash: String,
    ) -> reqwest::RequestBuilder {
        let amz_date = amz_now();
        let headers = [
            ("host", self.host.clone()),
            ("x-amz-content-sha256", payload_hash.clone()),
            ("x-amz-date", amz_date.clone()),
        ];
        let (_, auth) = sign(&SignInput {
            method: method.as_str(),
            canonical_uri: path,
            query: "",
            headers: &headers,
            payload_hash: &payload_hash,
            region: &self.cfg.region,
            service: "s3",
            access_key: &self.cfg.access_key,
            secret_key: &self.cfg.secret_key,
            amz_date: &amz_date,
        });
        self.client
            .request(method, format!("{}{}", self.cfg.endpoint, path))
            .header("x-amz-content-sha256", payload_hash)
            .header("x-amz-date", amz_date)
            .header("authorization", auth)
    }
}

impl FileStore for S3Store {
    fn put(&self, key: String, bytes: Vec<u8>, content_type: String) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let r = self
                .call(reqwest::Method::PUT, &key, bytes, Some(&content_type))
                .await?;
            if r.status().is_success() {
                Ok(())
            } else {
                Err(storage_failed("s3 put", r.status()))
            }
        })
    }

    fn get(&self, key: String) -> BoxFuture<'_, Result<Vec<u8>>> {
        Box::pin(async move {
            let r = self
                .call(reqwest::Method::GET, &key, Vec::new(), None)
                .await?;
            match r.status().as_u16() {
                200..=299 => {
                    if r.content_length().is_some_and(|n| n > MAX_OBJECT_BYTES) {
                        return Err(storage_failed("s3 get", "object larger than the read cap"));
                    }
                    let mut r = r;
                    let mut out = Vec::new();
                    while let Some(chunk) = r
                        .chunk()
                        .await
                        .map_err(|e| storage_failed("s3 read body", e))?
                    {
                        if out.len() as u64 + chunk.len() as u64 > MAX_OBJECT_BYTES {
                            return Err(storage_failed(
                                "s3 get",
                                "object larger than the read cap",
                            ));
                        }
                        out.extend_from_slice(&chunk);
                    }
                    Ok(out)
                }
                404 => Err(Error::not_found("file.not_found")),
                s => Err(storage_failed("s3 get", s)),
            }
        })
    }

    fn staging_dir(&self) -> std::path::PathBuf {
        // ponytail: the system temp dir (RAM on some Linux); make it configurable if media
        // uploads to S3 get big.
        std::env::temp_dir().join("sotun-upload")
    }

    fn put_file<'a>(
        &'a self,
        key: String,
        from: &'a std::path::Path,
        sha256: String,
        content_type: String,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let path = self.object_path(&key)?;
            let file = tokio::fs::File::open(from)
                .await
                .map_err(|e| storage_failed("open staged", e))?;
            let size = file
                .metadata()
                .await
                .map_err(|e| storage_failed("stat staged", e))?
                .len();
            let r = self
                .signed(reqwest::Method::PUT, &path, sha256)
                .header("content-type", content_type)
                .header("content-length", size)
                // the client's total timeout is meant for small objects
                .timeout(std::time::Duration::from_secs(60 + size / (256 * 1024)))
                .body(reqwest::Body::from(file))
                .send()
                .await
                .map_err(|e| storage_failed("s3 request", e))?;
            if r.status().is_success() {
                Ok(())
            } else {
                Err(storage_failed("s3 put", r.status()))
            }
        })
    }

    fn read(&self, key: String, range: Option<(u64, u64)>) -> BoxFuture<'_, Result<ByteStream>> {
        Box::pin(async move {
            let path = self.object_path(&key)?;
            let mut rb = self.signed(reqwest::Method::GET, &path, sha256_hex(b""));
            if let Some((start, len)) = range {
                rb = rb.header("range", format!("bytes={start}-{}", start + len - 1));
            }
            let r = rb
                // covers the body too: a player may take a long time over one response
                .timeout(std::time::Duration::from_secs(3600))
                .send()
                .await
                .map_err(|e| storage_failed("s3 request", e))?;
            match (r.status().as_u16(), range.is_some()) {
                (200, false) | (206, true) => {}
                (404, _) => return Err(Error::not_found("file.not_found")),
                (s, _) => return Err(storage_failed("s3 get", s)),
            }
            Ok(stream::try_unfold(r, |mut r| async move {
                let chunk = r.chunk().await.map_err(std::io::Error::other)?;
                Ok(chunk.map(|c| (c.to_vec(), r)))
            })
            .boxed())
        })
    }

    fn delete(&self, key: String) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let r = self
                .call(reqwest::Method::DELETE, &key, Vec::new(), None)
                .await?;
            match r.status().as_u16() {
                200..=299 | 404 => Ok(()),
                s => Err(storage_failed("s3 delete", s)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;

    /// The worked example from the AWS SigV4 documentation (GET Object with a Range header).
    #[test]
    fn matches_the_aws_documented_example() {
        let empty = sha256_hex(b"");
        assert_eq!(
            empty,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let headers = [
            ("host", "examplebucket.s3.amazonaws.com".to_string()),
            ("range", "bytes=0-9".to_string()),
            ("x-amz-content-sha256", empty.clone()),
            ("x-amz-date", "20130524T000000Z".to_string()),
        ];
        let (sig, auth) = sign(&SignInput {
            method: "GET",
            canonical_uri: "/test.txt",
            query: "",
            headers: &headers,
            payload_hash: &empty,
            region: "us-east-1",
            service: "s3",
            access_key: "AKIAIOSFODNN7EXAMPLE",
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            amz_date: "20130524T000000Z",
        });
        assert_eq!(
            sig,
            "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
        assert!(auth.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature="
        ));
    }

    #[test]
    fn encodes_like_sigv4() {
        assert_eq!(uri_encode("a b/c~d", true), "a%20b/c~d");
        assert_eq!(uri_encode("a/b", false), "a%2Fb");
    }

    type Objects = Arc<Mutex<HashMap<String, (Vec<u8>, String)>>>;

    /// An in-process stand-in for S3: stores objects, insists on a SigV4-shaped signature and
    /// on a payload hash that matches the body.
    async fn mock(
        State(o): State<Objects>,
        method: axum::http::Method,
        Path(p): Path<String>,
        h: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, Vec<u8>) {
        let auth = h
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let want = h
            .get("x-amz-content-sha256")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !auth.starts_with("AWS4-HMAC-SHA256 Credential=AK/") || want != sha256_hex(&body) {
            return (StatusCode::FORBIDDEN, vec![]);
        }
        let ct = h
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut o = o.lock().unwrap();
        match method.as_str() {
            "PUT" => {
                o.insert(p, (body.to_vec(), ct));
                (StatusCode::OK, vec![])
            }
            "GET" => match o.get(&p) {
                Some((b, _)) => match h.get("range").and_then(|v| v.to_str().ok()) {
                    Some(r) => {
                        let (a, z) = r.trim_start_matches("bytes=").split_once('-').unwrap();
                        let (a, z): (usize, usize) = (a.parse().unwrap(), z.parse().unwrap());
                        (StatusCode::PARTIAL_CONTENT, b[a..=z].to_vec())
                    }
                    None => (StatusCode::OK, b.clone()),
                },
                None => (StatusCode::NOT_FOUND, vec![]),
            },
            "DELETE" => {
                o.remove(&p);
                (StatusCode::NO_CONTENT, vec![])
            }
            _ => (StatusCode::METHOD_NOT_ALLOWED, vec![]),
        }
    }

    #[test]
    fn endpoint_must_be_bare() {
        let mk = |e: &str| {
            S3Store::new(S3Config {
                endpoint: e.into(),
                bucket: "b".into(),
                region: "r".into(),
                access_key: "a".into(),
                secret_key: "s".into(),
                prefix: String::new(),
            })
        };
        assert!(mk("https://s3.example.com").is_ok());
        assert!(mk("https://s3.example.com/").is_ok());
        for bad in [
            "https://s3.example.com/minio",
            "https://s3.example.com/?x=1",
            "https://u:p@s3.example.com",
            "ftp://s3.example.com",
        ] {
            assert!(mk(bad).is_err(), "{bad} must be refused");
        }
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let app = Router::new().route(
            "/{*p}",
            get(|| async {
                (
                    axum::http::StatusCode::FOUND,
                    [("location", "http://127.0.0.1:1/evil")],
                )
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let s = S3Store::new(S3Config {
            endpoint: format!("http://{addr}"),
            bucket: "b".into(),
            region: "r".into(),
            access_key: "a".into(),
            secret_key: "s".into(),
            prefix: String::new(),
        })
        .unwrap();
        let e = s.get("t/2026/f".into()).await.unwrap_err();
        assert_eq!(e.code, "file.storage_failed");
    }

    #[tokio::test]
    async fn roundtrip_against_a_mock_s3() {
        let objects: Objects = Arc::default();
        let app = Router::new()
            .route("/{*p}", get(mock).put(mock).delete(mock))
            .with_state(objects.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

        let s = S3Store::new(S3Config {
            endpoint: format!("http://{addr}"),
            bucket: "bkt".into(),
            region: "us-east-1".into(),
            access_key: "AK".into(),
            secret_key: "SK".into(),
            prefix: "pre/".into(),
        })
        .unwrap();
        s.put("t/2026/f1".into(), b"data".to_vec(), "text/plain".into())
            .await
            .unwrap();
        assert!(objects.lock().unwrap().contains_key("bkt/pre/t/2026/f1"));
        assert_eq!(s.get("t/2026/f1".into()).await.unwrap(), b"data");
        // a staged file goes up as a stream, and a part of it comes back
        let staged = std::env::temp_dir().join(format!("sotun-s3-test-{}", std::process::id()));
        std::fs::write(&staged, b"0123456789").unwrap();
        let sha = sha256_hex(b"0123456789");
        s.put_file("t/2026/f2".into(), &staged, sha, "audio/wav".into())
            .await
            .unwrap();
        std::fs::remove_file(&staged).unwrap();
        let part: Vec<Vec<u8>> = s
            .read("t/2026/f2".into(), Some((2, 3)))
            .await
            .unwrap()
            .map(|c| c.unwrap())
            .collect()
            .await;
        assert_eq!(part.concat(), b"234");
        s.delete("t/2026/f1".into()).await.unwrap();
        let e = s.get("t/2026/f1".into()).await.unwrap_err();
        assert_eq!(e.code, "file.not_found");
        // wrong credentials style is refused by the mock, surfaced as a storage failure
        let bad = S3Store::new(S3Config {
            access_key: "ZZ".into(),
            endpoint: format!("http://{addr}"),
            bucket: "bkt".into(),
            region: "us-east-1".into(),
            secret_key: "SK".into(),
            prefix: String::new(),
        })
        .unwrap();
        let e = bad
            .put("a/b".into(), vec![1], "x/y".into())
            .await
            .unwrap_err();
        assert_eq!(e.code, "file.storage_failed");
    }
}
