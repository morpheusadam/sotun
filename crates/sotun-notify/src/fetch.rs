//! `get_json`: one outbound HTTPS GET that returns parsed JSON (price feeds, rate feeds).
//!
//! Safe defaults: https only, 10 s timeout, no redirects, answer capped in size.
use std::time::Duration;
use serde_json::Value;
use sotun_types::{Error, Result};

/// GET `url` and parse the body as JSON. `max_bytes` caps the answer.
pub async fn get_json(url: &str, max_bytes: usize) -> Result<Value> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| Error::bad_request("fetch.url").detail("not a valid URL"))?;
    if parsed.scheme() != "https" {
        return Err(Error::bad_request("fetch.url").detail("only https URLs are allowed"));
    }
    crate::tls::ensure_crypto_provider();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("sotun-fetch/1")
        .build()
        .map_err(|_| Error::internal().detail("cannot build the HTTP client"))?;
    let resp = client
        .get(parsed)
        .send()
        .await
        .map_err(|_| Error::bad_request("fetch.unreachable").detail("the feed could not be reached"))?;
    if !resp.status().is_success() {
        return Err(Error::bad_request("fetch.status").detail(format!("feed answered {}", resp.status())));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|_| Error::bad_request("fetch.unreachable").detail("the feed answer was cut off"))?;
    if bytes.len() > max_bytes {
        return Err(Error::bad_request("fetch.too_big").detail("the feed answer is too large"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| Error::bad_request("fetch.format").detail("the feed did not answer JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refuses_plain_http_and_bad_urls() {
        assert!(get_json("http://example.com/x", 1000).await.is_err());
        assert!(get_json("not a url", 1000).await.is_err());
    }
}
