use super::{
    discovery_client, discovery_json, doi_url, is_doi, PaperResult, PaperSource, SearchOptions,
    SourceError,
};
use async_trait::async_trait;
use serde_json::{json, Value};

pub struct ElicitClient {
    key: String,
    base: String,
}

impl ElicitClient {
    pub fn new(key: String) -> Self {
        Self {
            key,
            base: "https://elicit.com/api/v2".into(),
        }
    }
}

fn paper(p: &Value) -> Option<PaperResult> {
    let text = |k: &str| p[k].as_str().filter(|s| !s.trim().is_empty());
    let doi = text("doi").filter(|d| is_doi(d));
    let id = text("elicitId")
        .map(|id| format!("elicit:{id}"))
        .or_else(|| doi.map(|d| format!("doi:{d}")))
        .or_else(|| text("pmid").map(|id| format!("pmid:{id}")))?;
    Some(PaperResult {
        id,
        title: text("title")?.into(),
        authors: p["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_str().map(str::to_owned))
            .collect(),
        abstract_text: text("abstract").map(str::to_owned),
        year: p["year"].as_u64().and_then(|y| y.try_into().ok()),
        source: "elicit".into(),
        doi: doi.map(str::to_owned),
        arxiv_id: None,
        url: p["urls"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|u| !u.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| doi.map(doi_url))
            .unwrap_or_default(),
        pdf_url: text("fullTextUrl").map(str::to_owned),
        citation_count: p["citedByCount"].as_u64().and_then(|n| n.try_into().ok()),
        published_at: None,
        ranking_date: None,
    })
}

#[async_trait]
impl PaperSource for ElicitClient {
    fn name(&self) -> &str {
        "elicit"
    }

    async fn search(
        &self,
        query: &str,
        max_results: u32,
        options: &SearchOptions,
    ) -> Result<Vec<PaperResult>, SourceError> {
        let mut filters = serde_json::Map::new();
        for (name, date) in [("minYear", options.date_from), ("maxYear", options.date_to)] {
            if let Some(date) = date {
                filters.insert(name.into(), json!(chrono::Datelike::year(&date)));
            }
        }
        let request = discovery_client()?
            .post(format!("{}/search/papers", self.base))
            .bearer_auth(&self.key)
            .json(
                &json!({"query":query, "maxResults":max_results.clamp(1, 300), "filters":filters}),
            );
        let body = discovery_json(request, Some(&self.key)).await?;
        let papers = body["papers"]
            .as_array()
            .ok_or_else(|| SourceError::Parse("Missing Elicit papers".into()))?;
        // A record without a title or any ID cannot be checked, so it is dropped.
        let found: Vec<_> = papers.iter().filter_map(paper).collect();
        if found.len() < papers.len() {
            tracing::warn!("Elicit: dropped {} records", papers.len() - found.len());
        }
        if found.is_empty() && !papers.is_empty() {
            return Err(SourceError::Parse(
                "no Elicit record has a title and an ID".into(),
            ));
        }
        Ok(found)
    }

    async fn get_paper(&self, _: &str) -> Result<Option<PaperResult>, SourceError> {
        Err(SourceError::Api(
            "Elicit has no ID lookup, use the paper's DOI".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn maps_nullable_records_and_sends_the_documented_request() {
        let (base, seen) = super::super::fixture_server(vec![("POST /search/papers ", r#"{"papers":[
            {"elicitId":"e1","title":"T","authors":["A"],"year":2025,"abstract":null,"doi":"10.1234/a","pmid":null,"venue":null,"citedByCount":3,"urls":[],"fullTextUrl":null},
            {"elicitId":null,"title":"U","authors":[],"year":null,"abstract":"x","doi":"10.bad/","pmid":"7","citedByCount":null,"urls":["https://example.org/u"]},
            {"elicitId":"e2","title":"No authors","doi":"10.1234/a#b","urls":[null," "]},
            {"elicitId":"e3","title":"Null authors","authors":null,"doi":null,"urls":["","https://example.org/v"]},
            {"elicitId":"e4","title":null,"authors":["A"],"urls":[]},
            {"elicitId":null,"title":"No ID","authors":[],"doi":null,"pmid":null,"urls":[]}]}"#)]).await;
        let client = ElicitClient {
            key: "k".into(),
            base,
        };
        let options = SearchOptions {
            date_from: chrono::NaiveDate::from_ymd_opt(2024, 6, 1),
            ..Default::default()
        };
        let found = client.search("q", 5, &options).await.unwrap();
        assert_eq!(
            found.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["elicit:e1", "pmid:7", "elicit:e2", "elicit:e3"]
        );
        assert_eq!(found[2].url, "https://doi.org/10.1234/a%23b");
        assert_eq!(found[3].url, "https://example.org/v");
        assert_eq!(found[0].url, "https://doi.org/10.1234/a");
        assert!(found[0].abstract_text.is_none() && found[1].doi.is_none());
        let sent = seen.lock().unwrap()[0].clone();
        assert!(sent.contains("authorization: Bearer k") && sent.contains(r#""minYear":2024"#));
        assert!(sent.contains(r#""maxResults":5"#));
        assert!(client.get_paper("elicit:e1").await.is_err());
    }
}
