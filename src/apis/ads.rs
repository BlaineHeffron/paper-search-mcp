use super::{
    normalize_date_string, PaperResult, PaperSource, Relations, SearchOptions, SourceError,
};
use async_trait::async_trait;
use serde::Deserialize;

const BASE_URL: &str = "https://api.adsabs.harvard.edu/v1";

pub struct AdsClient {
    client: reqwest::Client,
    api_key: String,
}

impl AdsClient {
    pub fn new(api_key: String) -> Self {
        Self {
            client: reqwest::Client::builder()
                .user_agent("paper-search-mcp/0.1")
                .build()
                .unwrap(),
            api_key,
        }
    }
}

#[derive(Deserialize)]
struct AdsResponse {
    response: AdsBody,
}
#[derive(Deserialize)]
struct AdsBody {
    docs: Vec<AdsDoc>,
    #[serde(rename = "numFound")]
    num_found: Option<u64>,
}
#[derive(Deserialize)]
struct AdsDoc {
    bibcode: Option<String>,
    title: Option<Vec<String>>,
    author: Option<Vec<String>>,
    #[serde(rename = "abstract")]
    abstract_text: Option<String>,
    year: Option<String>,
    date: Option<String>,
    doi: Option<Vec<String>>,
    citation_count: Option<u32>,
}

fn doc_to_paper(doc: &AdsDoc) -> PaperResult {
    let bibcode = doc.bibcode.clone().unwrap_or_default();
    PaperResult {
        id: format!("ads:{}", bibcode),
        title: doc
            .title
            .as_ref()
            .and_then(|t| t.first())
            .cloned()
            .unwrap_or_default(),
        authors: doc.author.clone().unwrap_or_default(),
        abstract_text: doc.abstract_text.clone(),
        year: doc.year.as_ref().and_then(|y| y.parse::<u32>().ok()),
        source: "ads".to_string(),
        doi: doc.doi.as_ref().and_then(|d| d.first()).cloned(),
        arxiv_id: None,
        url: format!("https://ui.adsabs.harvard.edu/abs/{}", bibcode),
        pdf_url: None,
        citation_count: doc.citation_count,
        published_at: doc.date.as_deref().and_then(normalize_date_string),
        ranking_date: doc.date.as_deref().and_then(normalize_date_string),
    }
}

#[async_trait]
impl PaperSource for AdsClient {
    fn name(&self) -> &str {
        "ads"
    }

    async fn search(
        &self,
        query: &str,
        max_results: u32,
        _options: &SearchOptions,
    ) -> Result<Vec<PaperResult>, SourceError> {
        let rows = max_results.min(200).to_string();
        let resp: AdsResponse = self
            .client
            .get(&format!("{}/search/query", BASE_URL))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .query(&[
                ("q", query),
                (
                    "fl",
                    "bibcode,title,author,abstract,year,date,doi,citation_count",
                ),
                ("rows", rows.as_str()),
            ])
            .send()
            .await?
            .json()
            .await?;
        Ok(resp.response.docs.iter().map(doc_to_paper).collect())
    }

    async fn get_paper(&self, id: &str) -> Result<Option<PaperResult>, SourceError> {
        let bibcode = id.strip_prefix("ads:").unwrap_or(id);
        let q = format!("bibcode:{}", bibcode);
        let resp: AdsResponse = self
            .client
            .get(&format!("{}/search/query", BASE_URL))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .query(&[
                ("q", q.as_str()),
                (
                    "fl",
                    "bibcode,title,author,abstract,year,date,doi,citation_count",
                ),
            ])
            .send()
            .await?
            .json()
            .await?;
        Ok(resp.response.docs.first().map(doc_to_paper))
    }

    /// One page of up to 2000 rows (ADS's maximum).
    async fn get_citations(
        &self,
        id: &str,
        limit: u32,
        _also_cites: &[String],
        _search: Option<&str>,
    ) -> Result<Relations, SourceError> {
        let bibcode = id.strip_prefix("ads:").unwrap_or(id);
        let q = format!("citations(bibcode:{})", bibcode);
        let rows = limit.min(2000).to_string();
        let resp: AdsResponse = self
            .client
            .get(&format!("{}/search/query", BASE_URL))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .query(&[
                ("q", q.as_str()),
                (
                    "fl",
                    "bibcode,title,author,abstract,year,date,doi,citation_count",
                ),
                ("rows", rows.as_str()),
            ])
            .send()
            .await?
            .json()
            .await?;
        Ok(relations(resp))
    }

    async fn get_references(&self, id: &str, limit: u32) -> Result<Relations, SourceError> {
        let bibcode = id.strip_prefix("ads:").unwrap_or(id);
        let q = format!("references(bibcode:{})", bibcode);
        let rows = limit.min(2000).to_string();
        let resp: AdsResponse = self
            .client
            .get(&format!("{}/search/query", BASE_URL))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .query(&[
                ("q", q.as_str()),
                (
                    "fl",
                    "bibcode,title,author,abstract,year,date,doi,citation_count",
                ),
                ("rows", rows.as_str()),
            ])
            .send()
            .await?
            .json()
            .await?;
        Ok(relations(resp))
    }
}

fn relations(resp: AdsResponse) -> Relations {
    Relations {
        total: resp.response.num_found,
        results: resp.response.docs.iter().map(doc_to_paper).collect(),
    }
}
