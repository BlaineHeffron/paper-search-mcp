use super::{
    normalize_date_string, page_through, PaperResult, PaperSource, Relations, SearchOptions,
    SearchSort, SourceError,
};
use async_trait::async_trait;
use serde::Deserialize;

const BASE_URL: &str = "https://api.openalex.org";
/// Largest per_page OpenAlex serves.
const PAGE_MAX: u32 = 200;

pub struct OpenAlexClient {
    client: reqwest::Client,
    api_key: Option<String>,
    base: String,
}

impl OpenAlexClient {
    pub fn new(email: Option<String>, api_key: Option<String>) -> Self {
        let ua = match email {
            Some(ref e) => format!("paper-search-mcp/0.1 (mailto:{})", e),
            None => "paper-search-mcp/0.1".to_string(),
        };
        Self {
            client: reqwest::Client::builder().user_agent(ua).build().unwrap(),
            api_key,
            base: BASE_URL.to_string(),
        }
    }

    /// The OpenAlex work ID for `openalex:W…`, a bare W ID, or any ID /works accepts (doi:, pmid:).
    async fn work_id(&self, id: &str) -> Result<String, SourceError> {
        let id = id.strip_prefix("openalex:").unwrap_or(id);
        let id = id.strip_prefix("https://openalex.org/").unwrap_or(id);
        if id.starts_with('W') {
            return Ok(id.to_string());
        }
        let resp = self
            .auth(self.client.get(format!("{}/works/{}", self.base, id)))
            .query(&[("select", "id")])
            .send()
            .await?;
        if resp.status() == 404 {
            return Err(SourceError::Api(format!("{} not found in OpenAlex", id)));
        }
        let w: OAWork = resp.error_for_status()?.json().await?;
        let w = w.id.unwrap_or_default();
        Ok(w.trim_start_matches("https://openalex.org/").to_string())
    }

    /// Pages /works under `filter` (and `search`) until `limit` works or the list ends.
    async fn works(
        &self,
        filter: &str,
        search: Option<&str>,
        limit: u32,
        page_max: u32,
    ) -> Result<Relations, SourceError> {
        page_through(limit, page_max, u32::MAX, |offset, n| {
            let mut req = self.client.get(format!("{}/works", self.base)).query(&[
                ("filter", filter),
                ("per_page", n.to_string().as_str()),
                ("page", (offset / n + 1).to_string().as_str()),
                (
                    "select",
                    "id,title,authorships,publication_year,doi,open_access,cited_by_count",
                ),
            ]);
            if let Some(q) = search {
                req = req.query(&[("search", q)]);
            }
            let req = self.auth(req);
            async move {
                let resp: OAResponse = req.send().await?.error_for_status()?.json().await?;
                let papers = resp.results.iter().map(oa_to_paper).collect();
                Ok((papers, resp.results.len(), resp.meta.map(|m| m.count)))
            }
        })
        .await
    }

    /// Append the OpenAlex Premium api_key query param when configured.
    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.api_key {
            Some(ref k) => req.query(&[("api_key", k.as_str())]),
            None => req,
        }
    }
}

#[derive(Deserialize)]
struct OAResponse {
    meta: Option<OAMeta>,
    results: Vec<OAWork>,
}

#[derive(Deserialize)]
struct OAMeta {
    count: u64,
}

#[derive(Deserialize)]
struct OAWork {
    id: Option<String>,
    title: Option<String>,
    authorships: Option<Vec<OAAuthorship>>,
    publication_year: Option<u32>,
    publication_date: Option<String>,
    doi: Option<String>,
    open_access: Option<OAOpenAccess>,
    cited_by_count: Option<u32>,
}

#[derive(Deserialize)]
struct OAAuthorship {
    author: OAAuthor,
}
#[derive(Deserialize)]
struct OAAuthor {
    display_name: Option<String>,
}
#[derive(Deserialize)]
struct OAOpenAccess {
    oa_url: Option<String>,
}

fn oa_to_paper(w: &OAWork) -> PaperResult {
    let doi = w.doi.as_ref().map(|d| d.replace("https://doi.org/", ""));
    PaperResult {
        id: format!("openalex:{}", w.id.as_deref().unwrap_or("")),
        title: w.title.clone().unwrap_or_default(),
        authors: w
            .authorships
            .as_ref()
            .map(|a| {
                a.iter()
                    .filter_map(|a| a.author.display_name.clone())
                    .collect()
            })
            .unwrap_or_default(),
        abstract_text: None, // OpenAlex doesn't return abstracts in search by default
        year: w.publication_year,
        source: "openalex".to_string(),
        doi,
        arxiv_id: None,
        url: w.id.clone().unwrap_or_default(),
        pdf_url: w.open_access.as_ref().and_then(|oa| oa.oa_url.clone()),
        citation_count: w.cited_by_count,
        published_at: w
            .publication_date
            .as_deref()
            .and_then(normalize_date_string),
        ranking_date: w
            .publication_date
            .as_deref()
            .and_then(normalize_date_string),
    }
}

#[async_trait]
impl PaperSource for OpenAlexClient {
    fn name(&self) -> &str {
        "openalex"
    }

    async fn search(
        &self,
        query: &str,
        max_results: u32,
        options: &SearchOptions,
    ) -> Result<Vec<PaperResult>, SourceError> {
        let per_page = max_results.min(200).to_string();
        let mut request = self.client.get(format!("{}/works", self.base)).query(&[
            ("search", query),
            ("per_page", per_page.as_str()),
            (
                "select",
                "id,title,authorships,publication_year,publication_date,doi,open_access,cited_by_count",
            ),
        ]);

        let mut filters = Vec::new();
        if let Some(from) = options.date_from {
            filters.push(format!("from_publication_date:{}", from.format("%Y-%m-%d")));
        }
        if let Some(to) = options.date_to {
            filters.push(format!("to_publication_date:{}", to.format("%Y-%m-%d")));
        }
        if !filters.is_empty() {
            request = request.query(&[("filter", filters.join(","))]);
        }

        match options.sort {
            SearchSort::DateDesc => {
                request = request.query(&[("sort", "publication_date:desc,relevance_score:desc")]);
            }
            SearchSort::DateAsc => {
                request = request.query(&[("sort", "publication_date:asc,relevance_score:desc")]);
            }
            SearchSort::Hybrid => {
                request = request.query(&[("sort", "publication_date:desc,relevance_score:desc")]);
            }
            SearchSort::Relevance => {}
        }

        let resp: OAResponse = self.auth(request).send().await?.json().await?;
        Ok(resp.results.iter().map(oa_to_paper).collect())
    }

    async fn get_paper(&self, id: &str) -> Result<Option<PaperResult>, SourceError> {
        let oa_id = id.strip_prefix("openalex:").unwrap_or(id);
        let resp = self
            .auth(self.client.get(&format!("{}/works/{}", self.base, oa_id)))
            .send()
            .await?;
        if resp.status() == 404 {
            return Ok(None);
        }
        let w: OAWork = resp.json().await?;
        Ok(Some(oa_to_paper(&w)))
    }

    async fn get_citations(
        &self,
        id: &str,
        limit: u32,
        also_cites: &[String],
        search: Option<&str>,
    ) -> Result<Relations, SourceError> {
        let mut filters = Vec::new();
        for id in std::iter::once(id).chain(also_cites.iter().map(String::as_str)) {
            filters.push(format!("cites:{}", self.work_id(id).await?));
        }
        self.works(&filters.join(","), search, limit, PAGE_MAX)
            .await
    }

    async fn get_references(&self, id: &str, limit: u32) -> Result<Relations, SourceError> {
        let filter = format!("cited_by:{}", self.work_id(id).await?);
        self.works(&filter, None, limit, PAGE_MAX).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESOLVE_009: (&str, &str) = (
        "/works/doi:10.1016/j.jphotobiol.2014.02.009?select=id ",
        include_str!("../../tests/fixtures/openalex_resolve_009.json"),
    );

    fn client(base: String) -> OpenAlexClient {
        OpenAlexClient {
            client: reqwest::Client::new(),
            api_key: None,
            base,
        }
    }

    #[tokio::test]
    async fn citations_page_until_limit_and_report_total() {
        let (base, seen) = super::super::fixture_server(vec![
            RESOLVE_009,
            (
                "&page=1&",
                include_str!("../../tests/fixtures/openalex_cites_page1.json"),
            ),
            (
                "&page=2&",
                include_str!("../../tests/fixtures/openalex_cites_page2.json"),
            ),
        ])
        .await;
        let client = client(base);
        let w = client
            .work_id("doi:10.1016/j.jphotobiol.2014.02.009")
            .await
            .unwrap();
        assert_eq!(w, "W1995699286");
        let r = client
            .works(&format!("cites:{w}"), None, 3, 2)
            .await
            .unwrap();
        let ids: Vec<_> = r.results.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "openalex:https://openalex.org/W2755455639",
                "openalex:https://openalex.org/W4394950159",
                "openalex:https://openalex.org/W4391831883"
            ]
        );
        assert_eq!(r.total, Some(325));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[1].contains("filter=cites%3AW1995699286&per_page=2&page=1&"));
    }

    #[tokio::test]
    async fn errors_do_not_carry_the_api_key() {
        let (base, _) = super::super::fixture_server(vec![]).await;
        let client = OpenAlexClient {
            client: reqwest::Client::new(),
            api_key: Some("SECRET-KEY".to_string()),
            base,
        };
        let err = client
            .works("cites:W1", None, 25, PAGE_MAX)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
        assert!(!err.to_string().contains("SECRET-KEY"), "{err}");
    }

    #[tokio::test]
    async fn cites_all_with_search_filters_server_side() {
        let (base, seen) = super::super::fixture_server(vec![
            RESOLVE_009,
            (
                "/works/doi:10.1016/j.jphotobiol.2014.02.008?select=id ",
                include_str!("../../tests/fixtures/openalex_resolve_008.json"),
            ),
            (
                "search=yeast",
                include_str!("../../tests/fixtures/openalex_cites_all_search.json"),
            ),
        ])
        .await;
        let r = client(base)
            .get_citations(
                "doi:10.1016/j.jphotobiol.2014.02.009",
                2,
                &["doi:10.1016/j.jphotobiol.2014.02.008".to_string()],
                Some("yeast"),
            )
            .await
            .unwrap();
        assert_eq!(r.total, Some(16));
        assert_eq!(r.results.len(), 2);
        assert_eq!(
            r.results[1].doi.as_deref(),
            Some("10.1038/s41598-021-89753-9")
        );
        let seen = seen.lock().unwrap();
        assert!(seen[2].contains("filter=cites%3AW1995699286%2Ccites%3AW2005267953&"));
        assert!(seen[2].contains("&search=yeast"));
    }
}
