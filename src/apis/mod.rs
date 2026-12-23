pub mod ads;
pub mod aixiv;
pub mod arxiv;
pub mod crossref;
pub mod datacite;
pub mod discovery;
pub mod doaj;
pub mod elicit;
pub mod europepmc;
pub mod hexagon;
pub mod inspire;
pub mod openaire;
pub mod openalex;
pub mod passages;
pub mod semantic_scholar;
pub mod unpaywall;
pub mod vixra;

use async_trait::async_trait;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperResult {
    pub id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub abstract_text: Option<String>,
    pub year: Option<u32>,
    pub source: String,
    pub doi: Option<String>,
    pub arxiv_id: Option<String>,
    pub url: String,
    pub pdf_url: Option<String>,
    pub citation_count: Option<u32>,
    pub published_at: Option<String>,
    pub ranking_date: Option<String>,
}

/// Citation or reference records, plus the upstream's count of the whole list when it reports one.
#[derive(Debug, Default, Serialize)]
pub struct Relations {
    pub total: Option<u64>,
    pub results: Vec<PaperResult>,
}

/// Fetches pages of `size` records until `limit` records, a short page, or `window` (the
/// furthest offset + count the upstream serves). `fetch(offset, n)` returns the page's
/// records, how many the upstream sent, and its total. A failed page fails the whole list.
pub async fn page_through<F, Fut>(
    limit: u32,
    size: u32,
    window: u32,
    mut fetch: F,
) -> Result<Relations, SourceError>
where
    F: FnMut(u32, u32) -> Fut,
    Fut: std::future::Future<Output = Result<(Vec<PaperResult>, usize, Option<u64>), SourceError>>,
{
    let size = limit.clamp(1, size);
    let mut out = Relations::default();
    let mut offset = 0;
    while out.results.len() < limit as usize && offset < window {
        let n = size.min(window - offset);
        let (page, sent, total) = fetch(offset, n).await?;
        out.total = total.or(out.total);
        out.results.extend(page);
        if sent < n as usize {
            break;
        }
        offset += n;
    }
    out.results.truncate(limit as usize);
    Ok(out)
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchSort {
    #[default]
    Relevance,
    DateDesc,
    DateAsc,
    Hybrid,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    pub sort: SearchSort,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
}

#[derive(Debug, Error)]
pub enum SourceError {
    #[error("HTTP request failed: {0}")]
    Http(reqwest::Error),
    #[error("Parse error: {0}")]
    Parse(String),
    #[error("API error: {0}")]
    Api(String),
    #[error("Missing API key: {0}")]
    MissingKey(String),
}

impl From<reqwest::Error> for SourceError {
    /// Drops the request URL, which can carry credentials such as OpenAlex's api_key.
    fn from(e: reqwest::Error) -> Self {
        SourceError::Http(e.without_url())
    }
}

#[async_trait]
pub trait PaperSource: Send + Sync {
    fn name(&self) -> &str;
    async fn search(
        &self,
        query: &str,
        max_results: u32,
        options: &SearchOptions,
    ) -> Result<Vec<PaperResult>, SourceError>;
    async fn get_paper(&self, id: &str) -> Result<Option<PaperResult>, SourceError>;
    /// Up to `limit` works citing `id`. `also_cites` and `search` narrow them server-side;
    /// only OpenAlex supports them, so callers route those requests there.
    async fn get_citations(
        &self,
        _id: &str,
        _limit: u32,
        _also_cites: &[String],
        _search: Option<&str>,
    ) -> Result<Relations, SourceError> {
        Ok(Relations::default())
    }
    async fn get_references(&self, _id: &str, _limit: u32) -> Result<Relations, SourceError> {
        Ok(Relations::default())
    }
}

pub fn normalize_date_string(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(value) {
        return Some(date.date_naive().format("%Y-%m-%d").to_string());
    }

    for fmt in [
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(date) = NaiveDate::parse_from_str(value, fmt) {
            return Some(date.format("%Y-%m-%d").to_string());
        }
        if let Ok(datetime) = chrono::NaiveDateTime::parse_from_str(value, fmt) {
            return Some(datetime.date().format("%Y-%m-%d").to_string());
        }
    }

    if value.len() == 7 {
        if let Ok(date) = NaiveDate::parse_from_str(&format!("{value}-01"), "%Y-%m-%d") {
            return Some(date.format("%Y-%m-%d").to_string());
        }
    }

    if value.len() == 4 && value.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(year) = value.parse::<i32>() {
            return NaiveDate::from_ymd_opt(year, 1, 1).map(|d| d.format("%Y-%m-%d").to_string());
        }
    }

    None
}

pub fn normalize_date_parts(parts: &[u32]) -> Option<String> {
    let year = *parts.first()? as i32;
    let month = parts.get(1).copied().unwrap_or(1);
    let day = parts.get(2).copied().unwrap_or(1);
    NaiveDate::from_ymd_opt(year, month, day).map(|d| d.format("%Y-%m-%d").to_string())
}

/// A DOI with a numeric registrant and a suffix without whitespace. A suffix with a "." or
/// ".." segment is refused, since URL builders drop those and would name another DOI.
pub fn is_doi(s: &str) -> bool {
    s.strip_prefix("10.")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(registrant, suffix)| {
            registrant.split('.').next().is_some_and(|r| r.len() >= 4)
                && registrant
                    .split('.')
                    .all(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
                && !suffix.is_empty()
                && !suffix.chars().any(|c| c.is_whitespace() || c.is_control())
                && !suffix.split('/').any(|s| matches!(s, "." | ".."))
        })
}

/// The resolver link of a DOI that passed `is_doi`.
pub fn doi_url(doi: &str) -> String {
    let mut url = reqwest::Url::parse("https://doi.org").unwrap();
    url.path_segments_mut().unwrap().extend(doi.split('/'));
    url.into()
}

/// Follows no redirect: a key in a custom header or a body would go to the new host.
pub fn discovery_client() -> Result<reqwest::Client, SourceError> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?)
}

/// The JSON of a successful response, or an error that names the cause. Error bodies are
/// not quoted, and `secret` is removed from a body that echoes it.
pub async fn discovery_json(
    request: reqwest::RequestBuilder,
    secret: Option<&str>,
) -> Result<serde_json::Value, SourceError> {
    let failed = |e: reqwest::Error| {
        if e.is_timeout() {
            SourceError::Api("timed out, no result".into())
        } else {
            e.into()
        }
    };
    let mut response = request.send().await.map_err(failed)?;
    let status = response.status();
    if !status.is_success() {
        let why = match status.as_u16() {
            300..=399 => "redirect not followed",
            401 => "credential missing or rejected",
            402 => "quota or credits exhausted",
            403 => "plan or key scope does not allow this",
            404 => "no record for this request",
            429 => "rate limited",
            _ => "request failed",
        };
        let wait = response
            .headers()
            .get("retry-after")
            .filter(|_| status.as_u16() == 429)
            .and_then(|h| h.to_str().ok()?.parse::<u64>().ok())
            .map(|s| format!(", retry after {s} s"))
            .unwrap_or_default();
        return Err(SourceError::Api(format!("{status}: {why}{wait}")));
    }
    let mut raw = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        raw.extend_from_slice(&chunk);
        if raw.len() > MAX_RESPONSE_BYTES {
            return Err(SourceError::Api("response is too large".into()));
        }
    }
    let mut body = serde_json::from_slice(&raw)
        .map_err(|_| SourceError::Parse("response is not JSON".into()))?;
    if let Some(secret) = secret {
        scrub(&mut body, secret);
    }
    Ok(body)
}

const MAX_RESPONSE_BYTES: usize = 32 << 20;

/// Removes `secret` from every decoded string and key, however the JSON escaped it.
pub fn scrub(value: &mut serde_json::Value, secret: &str) {
    use serde_json::Value;
    match value {
        Value::String(s) => *s = s.replace(secret, "[redacted]"),
        Value::Array(items) => items.iter_mut().for_each(|v| scrub(v, secret)),
        Value::Object(map) => {
            *map = std::mem::take(map)
                .into_iter()
                .map(|(k, mut v)| {
                    scrub(&mut v, secret);
                    (k.replace(secret, "[redacted]"), v)
                })
                .collect();
        }
        _ => {}
    }
}

/// Serves recorded responses on loopback: each request goes to the first route whose
/// substring appears in the request; unmatched requests get a 404. A body starting with
/// "HTTP/" is sent as the whole response. Returns the base URL and the requests received.
#[cfg(test)]
pub(crate) async fn fixture_server(
    routes: Vec<(&'static str, &'static str)>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0; 16384];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = routes
                .iter()
                .find(|(m, _)| request.contains(m))
                .map(|r| r.1);
            log.lock().unwrap().push(request);
            if let Some(raw) = body.filter(|b| b.starts_with("HTTP/")) {
                let _ = sock.write_all(raw.as_bytes()).await;
                continue;
            }
            let (status, body) = body.map_or(("404 Not Found", "{}"), |b| ("200 OK", b));
            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    (base, seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doi_shape() {
        for good in [
            "10.1038/nature12373",
            "10.1000.10/a(b)<c>;2-#",
            "10.12345/é",
            "10.1234/a/b//c/",
            "10.1234/a..b/.c",
        ] {
            assert!(is_doi(good), "{good}");
        }
        for bad in [
            "",
            "10.1/x",
            "10.bad/x",
            "10.1234/",
            "10.1234/a b",
            "doi:10.1234/a",
            "10.1234/a/../b",
            "10.1234/./b",
            "10.1234/..",
        ] {
            assert!(!is_doi(bad), "{bad}");
        }
    }

    #[test]
    fn doi_links_name_the_same_doi() {
        for (doi, path) in [
            ("10.1234/a?b#c", "10.1234/a%3Fb%23c"),
            ("10.1234/a/b//c/", "10.1234/a/b//c/"),
            ("10.1234/a/%2e%2E/b", "10.1234/a/%252e%252E/b"),
            ("10.1234/a\\b", "10.1234/a%5Cb"),
        ] {
            assert!(is_doi(doi));
            assert_eq!(doi_url(doi), format!("https://doi.org/{path}"));
        }
    }

    #[tokio::test]
    async fn discovery_errors_name_the_cause_and_hide_the_body() {
        let (base, seen) = fixture_server(vec![
            ("/401", "HTTP/1.1 401 Unauthorized\r\ncontent-length: 7\r\nconnection: close\r\n\r\nsk-test"),
            ("/402", "HTTP/1.1 402 Payment Required\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            ("/403", "HTTP/1.1 403 Forbidden\r\nretry-after: 9\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            ("/429", "HTTP/1.1 429 Too Many Requests\r\nretry-after: 300\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            ("/slow", "HTTP/1.1 429 Too Many Requests\r\nratelimit-reset: 1798060000\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            ("/302", "HTTP/1.1 302 Found\r\nlocation: /echo\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            ("/html", "HTTP/1.1 200 OK\r\ncontent-length: 7\r\nconnection: close\r\n\r\nsk-test"),
            ("/echo", r#"{"you sent":["sk-\u0074est"],"sk-test":1}"#),
            ("/big", Box::leak(format!("[{}]", " ".repeat(MAX_RESPONSE_BYTES)).into_boxed_str())),
        ])
        .await;
        let http = discovery_client().unwrap();
        let get = |path: &str| {
            let request = http
                .get(format!("{base}{path}"))
                .header("x-api-key", "sk-test");
            discovery_json(request, Some("sk-test"))
        };
        for (path, expected) in [
            ("/401", "credential missing or rejected"),
            ("/402", "quota or credits exhausted"),
            ("/403", "plan or key scope"),
            ("/404", "no record"),
            ("/429", "rate limited, retry after 300 s"),
            ("/slow", "rate limited"),
            ("/302", "redirect not followed"),
            ("/html", "not JSON"),
            ("/big", "too large"),
        ] {
            let error = get(path).await.unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("sk-test"), "{error}");
            assert_eq!(error.contains("retry after"), path == "/429", "{error}");
        }
        assert_eq!(
            seen.lock().unwrap().len(),
            9,
            "the redirect was not followed"
        );
        assert_eq!(
            get("/echo").await.unwrap(),
            serde_json::json!({"you sent":["[redacted]"],"[redacted]":1})
        );
    }

    #[tokio::test]
    async fn discovery_timeout_is_reported() {
        // Accepts the connection in the backlog and never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let request = discovery_client()
            .unwrap()
            .get(format!("http://{}", listener.local_addr().unwrap()))
            .timeout(std::time::Duration::from_millis(50));
        let error = discovery_json(request, None).await.unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
    }

    #[tokio::test]
    async fn paging_stays_inside_the_upstream_window() {
        let mut calls = Vec::new();
        let r = page_through(10_000, 1000, 9999, |offset, n| {
            calls.push((offset, n));
            async move { Ok((vec![], n as usize, Some(20_515))) }
        })
        .await
        .unwrap();
        assert_eq!(calls.len(), 10);
        assert_eq!(calls.last(), Some(&(9000, 999)));
        assert_eq!(r.total, Some(20_515));
    }
}
