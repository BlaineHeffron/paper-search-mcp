use super::{
    normalize_date_string, page_through, PaperResult, PaperSource, Relations, SearchOptions,
    SourceError,
};
use async_trait::async_trait;
use serde::Deserialize;

const BASE_URL: &str = "https://api.semanticscholar.org/graph/v1";
/// Largest page the citations and references endpoints serve.
const PAGE_MAX: u32 = 1000;
/// Those endpoints require offset + limit < 10000.
const WINDOW: u32 = 9999;

pub struct SemanticScholarClient {
    client: reqwest::Client,
    api_key: Option<String>,
    base: String,
}

impl SemanticScholarClient {
    pub fn new(api_key: Option<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .user_agent("paper-search-mcp/0.1")
                .build()
                .unwrap(),
            api_key,
            base: BASE_URL.to_string(),
        }
    }

    /// Pages `/paper/{id}/{kind}` until `limit` edges or the list ends; the total is the
    /// paper's citationCount or referenceCount, as the edge endpoints report none.
    async fn edges(
        &self,
        id: &str,
        kind: &str,
        limit: u32,
        page_max: u32,
    ) -> Result<Relations, SourceError> {
        let paper_id = id.strip_prefix("s2:").unwrap_or(id);
        let (edge, count) = match kind {
            "citations" => ("citingPaper", "citationCount"),
            _ => ("citedPaper", "referenceCount"),
        };
        let url = format!("{}/paper/{}/{}", self.base, paper_id, kind);
        let fields = format!("{}.{}", edge, FIELDS);
        let mut out = page_through(limit, page_max, WINDOW, |offset, n| {
            let req = self.add_auth(self.client.get(&url).query(&[
                ("fields", fields.clone()),
                ("offset", offset.to_string()),
                ("limit", n.to_string()),
            ]));
            async move {
                let resp: S2CitationResponse = req.send().await?.error_for_status()?.json().await?;
                let data = resp.data.unwrap_or_default();
                let papers = data
                    .iter()
                    .filter_map(|e| {
                        let p: S2Paper = serde_json::from_value(e.paper.get(edge)?.clone()).ok()?;
                        Some(s2_to_paper(&p))
                    })
                    .collect();
                Ok((papers, data.len(), None))
            }
        })
        .await?;
        out.total = match self
            .add_auth(self.client.get(format!("{}/paper/{}", self.base, paper_id)))
            .query(&[("fields", count)])
            .send()
            .await
        {
            Ok(r) => r
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v[count].as_u64()),
            Err(_) => None,
        };
        Ok(out)
    }

    pub async fn passages(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, SourceError> {
        let request = super::discovery_client()?
            .get(format!("{}/snippet/search", self.base))
            .query(&[
                ("query", query),
                ("limit", &limit.to_string()),
                (
                    "fields",
                    "snippet.text,snippet.snippetKind,snippet.section,snippet.snippetOffset",
                ),
            ]);
        let body = super::discovery_json(self.add_auth(request), self.api_key.as_deref()).await?;
        let hits = body["data"]
            .as_array()
            .ok_or_else(|| SourceError::Parse("Missing Semantic Scholar snippets".into()))?;
        hits.iter().take(limit).map(|hit| {
            let snippet = &hit["snippet"];
            super::passages::check_hit(&hit["paper"]["corpusId"], &snippet["text"])?;
            Ok(serde_json::json!({"paper":hit["paper"], "text":snippet["text"], "score":hit["score"],
                "section":snippet["section"], "offset":snippet["snippetOffset"], "kind":snippet["snippetKind"]}))
        }).collect()
    }

    fn add_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(key) => req.header("x-api-key", key),
            None => req,
        }
    }
}

#[derive(Deserialize)]
struct S2SearchResponse {
    data: Option<Vec<S2Paper>>,
}

#[derive(Deserialize)]
struct S2CitationResponse {
    data: Option<Vec<S2CitationEdge>>,
}

#[derive(Deserialize)]
struct S2CitationEdge {
    #[serde(alias = "citingPaper", alias = "citedPaper")]
    #[serde(flatten)]
    paper: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct S2Paper {
    paper_id: Option<String>,
    title: Option<String>,
    authors: Option<Vec<S2Author>>,
    #[serde(rename = "abstract")]
    abstract_text: Option<String>,
    year: Option<u32>,
    publication_date: Option<String>,
    external_ids: Option<S2ExternalIds>,
    citation_count: Option<u32>,
    url: Option<String>,
    open_access_pdf: Option<S2Pdf>,
}

#[derive(Deserialize)]
struct S2Author {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct S2ExternalIds {
    #[serde(rename = "DOI")]
    doi: Option<String>,
    #[serde(rename = "ArXiv")]
    arxiv: Option<String>,
}

#[derive(Deserialize)]
struct S2Pdf {
    url: Option<String>,
}

fn s2_to_paper(p: &S2Paper) -> PaperResult {
    PaperResult {
        id: format!("s2:{}", p.paper_id.as_deref().unwrap_or("")),
        title: p.title.clone().unwrap_or_default(),
        authors: p
            .authors
            .as_ref()
            .map(|a| a.iter().filter_map(|a| a.name.clone()).collect())
            .unwrap_or_default(),
        abstract_text: p.abstract_text.clone(),
        year: p.year,
        source: "semantic_scholar".to_string(),
        doi: p.external_ids.as_ref().and_then(|e| e.doi.clone()),
        arxiv_id: p.external_ids.as_ref().and_then(|e| e.arxiv.clone()),
        url: p.url.clone().unwrap_or_default(),
        pdf_url: p.open_access_pdf.as_ref().and_then(|pdf| pdf.url.clone()),
        citation_count: p.citation_count,
        published_at: p
            .publication_date
            .as_deref()
            .and_then(normalize_date_string),
        ranking_date: p
            .publication_date
            .as_deref()
            .and_then(normalize_date_string),
    }
}

const FIELDS: &str =
    "title,authors,abstract,year,publicationDate,externalIds,citationCount,url,openAccessPdf";

#[async_trait]
impl PaperSource for SemanticScholarClient {
    fn name(&self) -> &str {
        "semantic_scholar"
    }

    async fn search(
        &self,
        query: &str,
        max_results: u32,
        _options: &SearchOptions,
    ) -> Result<Vec<PaperResult>, SourceError> {
        let url = format!("{}/paper/search", self.base);
        let limit = max_results.min(100).to_string();
        let resp: S2SearchResponse = self
            .add_auth(self.client.get(&url).query(&[
                ("query", query),
                ("limit", limit.as_str()),
                ("fields", FIELDS),
            ]))
            .send()
            .await?
            .json()
            .await?;
        Ok(resp
            .data
            .unwrap_or_default()
            .iter()
            .map(s2_to_paper)
            .collect())
    }

    async fn get_paper(&self, id: &str) -> Result<Option<PaperResult>, SourceError> {
        let paper_id = id.strip_prefix("s2:").unwrap_or(id);
        let url = format!("{}/paper/{}", self.base, paper_id);
        let resp = self
            .add_auth(self.client.get(&url).query(&[("fields", FIELDS)]))
            .send()
            .await?;
        if resp.status() == 404 {
            return Ok(None);
        }
        let paper: S2Paper = resp.json().await?;
        Ok(Some(s2_to_paper(&paper)))
    }

    async fn get_citations(
        &self,
        id: &str,
        limit: u32,
        _also_cites: &[String],
        _search: Option<&str>,
    ) -> Result<Relations, SourceError> {
        self.edges(id, "citations", limit, PAGE_MAX).await
    }

    async fn get_references(&self, id: &str, limit: u32) -> Result<Relations, SourceError> {
        self.edges(id, "references", limit, PAGE_MAX).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn passages_keep_paper_and_locator_together() {
        let (base, _) = super::super::fixture_server(vec![
            ("/snippet/search?query=a+b&limit=1", r#"{"data":[{"paper":{"corpusId":"42"},"snippet":{"text":"hello","snippetOffset":{"start":2,"end":7}}}]}"#),
            ("query=missing", r#"{"data":[{"snippet":{"text":"unattributed"}}]}"#),
            ("query=empty", r#"{"data":[]}"#),
            ("query=moved", "HTTP/1.1 302 Found\r\nlocation: /snippet/search?query=empty\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
        ]).await;
        let client = SemanticScholarClient {
            base,
            ..SemanticScholarClient::new(Some("k".into()))
        };
        let hits = client.passages("a b", 1).await.unwrap();
        assert_eq!(hits[0]["paper"]["corpusId"], "42");
        assert_eq!(hits[0]["offset"]["start"], 2);
        assert_eq!(hits[0]["text"], "hello");
        assert!(client.passages("missing", 1).await.is_err());
        assert!(client.passages("empty", 1).await.unwrap().is_empty());
        assert!(client.passages("unknown", 1).await.is_err());
        let moved = client.passages("moved", 1).await.unwrap_err().to_string();
        assert!(moved.contains("redirect not followed"), "{moved}");
    }

    #[tokio::test]
    async fn citations_page_until_limit_and_report_total() {
        let (base, seen) = super::super::fixture_server(vec![
            (
                "offset=0&limit=2",
                include_str!("../../tests/fixtures/s2_citations_offset0.json"),
            ),
            (
                "offset=2&limit=2",
                include_str!("../../tests/fixtures/s2_citations_offset2_limit2.json"),
            ),
            (
                "fields=citationCount",
                include_str!("../../tests/fixtures/s2_citation_count.json"),
            ),
        ])
        .await;
        let client = SemanticScholarClient {
            client: reqwest::Client::new(),
            api_key: None,
            base,
        };
        let r = client
            .edges("doi:10.1016/j.jphotobiol.2014.02.009", "citations", 3, 2)
            .await
            .unwrap();
        let ids: Vec<_> = r.results.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "s2:e5a5ca244c93d842ca19d3ff5f1fa247eaa711a5",
                "s2:bfb5e19f4bca6398d20d51213e7c35d4f364c6bc",
                "s2:457c74c386ee1a0a68c4e67cf9d9c0d4ae1d4be7"
            ]
        );
        assert_eq!(r.total, Some(257));
        assert_eq!(
            seen.lock().unwrap().len(),
            3,
            "two pages and the count, nothing more"
        );
    }

    #[tokio::test]
    async fn failed_page_is_an_error_not_the_end_of_the_list() {
        // Page 2 is unrouted, so the fixture server answers it with a 404.
        let (base, _) = super::super::fixture_server(vec![(
            "offset=0&limit=2",
            include_str!("../../tests/fixtures/s2_citations_offset0.json"),
        )])
        .await;
        let client = SemanticScholarClient {
            client: reqwest::Client::new(),
            api_key: None,
            base,
        };
        assert!(client
            .edges("doi:10.1016/j.jphotobiol.2014.02.009", "citations", 3, 2)
            .await
            .is_err());
    }
}
