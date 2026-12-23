pub mod ads;
pub mod aixiv;
pub mod arxiv;
pub mod crossref;
pub mod datacite;
pub mod doaj;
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

/// Serves recorded responses on loopback: each request goes to the first route whose
/// substring appears in its request line; unmatched requests get a 404. Returns the base
/// URL and the request lines received.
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
            let line = String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .unwrap_or("")
                .to_string();
            let body = routes.iter().find(|(m, _)| line.contains(m)).map(|r| r.1);
            log.lock().unwrap().push(line);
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
