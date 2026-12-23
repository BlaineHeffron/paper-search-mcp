use super::{
    normalize_date_string, PaperResult, PaperSource, SearchOptions, SearchSort, SourceError,
};
use async_trait::async_trait;
use serde_json::Value;

const URL: &str = "https://api.openaire.eu/graph/v3/research-products";

pub struct OpenAireClient {
    base: String,
}

impl Default for OpenAireClient {
    fn default() -> Self {
        Self { base: URL.into() }
    }
}

impl OpenAireClient {
    fn get(&self) -> Result<reqwest::RequestBuilder, SourceError> {
        Ok(super::discovery_client()?.get(&self.base))
    }

    async fn publications(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<Vec<Result<PaperResult, SourceError>>, SourceError> {
        let request = request.query(&[("type", "publication")]);
        let body = super::discovery_json(request, None).await?;
        let results = body["results"]
            .as_array()
            .ok_or_else(|| SourceError::Parse("Missing OpenAIRE results".into()))?;
        Ok(results.iter().map(publication).collect())
    }
}

fn publication(record: &Value) -> Result<PaperResult, SourceError> {
    let field = |key: &str| {
        record[key]
            .as_str()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| SourceError::Parse(format!("Missing OpenAIRE {key}")))
    };
    let id = field("id")?;
    let published_at = record["publicationDate"]
        .as_str()
        .and_then(normalize_date_string);
    // A merged record can contain several versions. Never guess a canonical DOI.
    let mut dois = record["pids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["scheme"] == "doi")
        .filter_map(|p| p["value"].as_str().filter(|s| super::is_doi(s)));
    let doi = dois
        .next()
        .filter(|first| dois.all(|d| d.eq_ignore_ascii_case(first)))
        .map(str::to_owned);
    let mut url = reqwest::Url::parse(URL).unwrap();
    url.query_pairs_mut().append_pair("id", id);
    Ok(PaperResult {
        id: format!("openaire:{id}"),
        title: field("mainTitle")?.to_owned(),
        authors: record["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|author| author["fullName"].as_str().map(str::to_owned))
            .collect(),
        abstract_text: record["descriptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|v| !v.trim().is_empty())
            .map(|v| format!("[OpenAIRE description] {v}")),
        year: published_at.as_ref().and_then(|s| s.get(..4)?.parse().ok()),
        source: "openaire".into(),
        doi,
        arxiv_id: None,
        url: url.into(),
        pdf_url: None,
        citation_count: None,
        ranking_date: published_at.clone(),
        published_at,
    })
}

#[async_trait]
impl PaperSource for OpenAireClient {
    fn name(&self) -> &str {
        "openaire"
    }

    async fn search(
        &self,
        query: &str,
        max_results: u32,
        options: &SearchOptions,
    ) -> Result<Vec<PaperResult>, SourceError> {
        let mut req = self
            .get()?
            .query(&[("search", query)])
            .query(&[("pageSize", max_results.clamp(1, 100))]);
        for (name, date) in [
            ("fromPublicationDate", options.date_from),
            ("toPublicationDate", options.date_to),
        ] {
            if let Some(date) = date {
                req = req.query(&[(name, date.to_string())]);
            }
        }
        match options.sort {
            SearchSort::DateDesc => req = req.query(&[("sortBy", "publicationDate DESC")]),
            SearchSort::DateAsc => req = req.query(&[("sortBy", "publicationDate ASC")]),
            _ => {}
        }
        let (found, malformed): (Vec<_>, Vec<_>) = self
            .publications(req)
            .await?
            .into_iter()
            .partition(Result::is_ok);
        let mut errors = malformed.into_iter().filter_map(Result::err).peekable();
        if let (true, Some(_)) = (found.is_empty(), errors.peek()) {
            return Err(errors.next().unwrap());
        }
        for error in errors {
            tracing::warn!("OpenAIRE: dropped a record: {error}");
        }
        Ok(found.into_iter().flatten().collect())
    }

    async fn get_paper(&self, id: &str) -> Result<Option<PaperResult>, SourceError> {
        let Some(key) = id
            .strip_prefix("openaire:")
            .filter(|s| !s.trim().is_empty())
        else {
            return Ok(None);
        };
        let papers = self
            .publications(self.get()?.query(&[("id", key), ("pageSize", "1")]))
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        Ok(papers.into_iter().find(|p| p.id == id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn redirects_are_an_outage() {
        let (base, seen) = super::super::fixture_server(vec![
            ("search=moved", "HTTP/1.1 302 Found\r\nlocation: /?search=none\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            ("search=none", r#"{"results":[]}"#),
        ]).await;
        let client = OpenAireClient { base };
        let options = SearchOptions::default();
        assert!(client.search("none", 1, &options).await.unwrap().is_empty());
        let moved = client.search("moved", 1, &options).await.unwrap_err();
        assert!(moved.to_string().contains("redirect not followed"));
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn search_keeps_good_rows_and_lookup_is_strict() {
        let (base, seen) = super::super::fixture_server(vec![
            (
                "search=mixed",
                r#"{"results":[{"id":"a","mainTitle":"A"},{"id":"b"}]}"#,
            ),
            ("search=broken", r#"{"results":[{"id":"b"}]}"#),
            (
                "search=busy",
                "HTTP/1.1 429 Too Many Requests\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            ),
            ("?id=a&", r#"{"results":[{"id":"a","mainTitle":"A"}]}"#),
            ("?id=b&", r#"{"results":[{"id":"b"}]}"#),
            ("?id=c&", r#"{"results":[{"id":"a","mainTitle":"A"}]}"#),
        ])
        .await;
        let client = OpenAireClient { base };
        let options = SearchOptions {
            sort: SearchSort::DateDesc,
            date_from: chrono::NaiveDate::from_ymd_opt(2024, 6, 1),
            date_to: chrono::NaiveDate::from_ymd_opt(2025, 7, 2),
        };
        let found = client.search("mixed", 500, &options).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "openaire:a");
        let sent = seen.lock().unwrap()[0].clone();
        for param in [
            "pageSize=100",
            "fromPublicationDate=2024-06-01",
            "toPublicationDate=2025-07-02",
            "sortBy=publicationDate+DESC",
            "type=publication",
        ] {
            assert!(sent.contains(param), "{param}: {sent}");
        }
        assert!(client.search("broken", 1, &options).await.is_err());
        let busy = client.search("busy", 1, &options).await.unwrap_err();
        assert!(busy.to_string().contains("rate limited"));
        assert_eq!(
            client.get_paper("openaire:a").await.unwrap().unwrap().title,
            "A"
        );
        assert!(client.get_paper("openaire:b").await.is_err());
        assert!(client.get_paper("openaire:c").await.unwrap().is_none());
        assert!(client.get_paper("openaire:d").await.is_err());
    }

    #[test]
    fn keeps_graph_id_and_does_not_guess_among_versions() {
        let mut r = json!({"id":"doi_dedup___::sample","mainTitle":"Lifetime","authors":[{"fullName":"A. Author"}],"publicationDate":"2025-07-02","pids":[{"scheme":"doi","value":"10.1234/v1"}]});
        let paper = publication(&r).unwrap();
        assert_eq!(paper.id, "openaire:doi_dedup___::sample");
        assert_eq!(paper.year, Some(2025));
        assert_eq!(paper.authors, ["A. Author"]);
        assert_eq!(paper.doi.as_deref(), Some("10.1234/v1"));
        assert!(paper.abstract_text.is_none());
        let mut add = |doi: &str| {
            let pids = r["pids"].as_array_mut().unwrap();
            pids.push(json!({"scheme":"doi","value":doi}));
            publication(&r).unwrap().doi
        };
        assert_eq!(add("10.1234/V1").as_deref(), Some("10.1234/v1"));
        assert_eq!(add("10.1234/v2"), None);
        assert!(publication(&r).unwrap().doi.is_none());
        assert!(publication(&json!({"mainTitle":"Missing ID"})).is_err());
        for bad in ["10.bad/", "10.bad/x", "10.1234/", "10.1234/with spaces"] {
            r["pids"] = json!([{"scheme":"doi","value":bad}]);
            assert!(publication(&r).unwrap().doi.is_none(), "{bad}");
        }
    }
}
